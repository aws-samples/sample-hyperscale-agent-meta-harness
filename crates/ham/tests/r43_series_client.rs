//! Row R43: the client side of a run that repeats on a clock. `ham run ... --every <interval>` sends the protocol's `schedule` member; the
//! waiting run of a series is listed by `ham runs` with what it waits for and `repeats every <interval>`, its `--json` carries the schedule
//! and the series id (`scheduledFrom`), the Runs screen's note says the same of the selected run, and `ham cancel` of the waiting run
//! stops the series (the client says it knows schedules with `schedule=1`, so the stage does not answer the 409 of an older client).
//! A stage that predates the member (its strict request type refuses it) or declares it without serving it (422 `schedule-not-served`)
//! is answered with one sentence that names `ham update`, and the start is not sent again without the member: a run meant to repeat must
//! not start once.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;
#[allow(unused_imports)]
use crate::tagsfx;

use ham::api::{Api, ApiError, predates_schedule_words};
use ham::cli::{run_json, runs_line};
use ham::http::{ControlPlane, Response, TransportError};
use ham::start::start_direct;
use ham_core::command::{Command, parse};
use ham_core::config::parse_config;
use ham_core::request::{DirectInputs, resolve_run_settings};
use harness_protocol::api::v1::{RunSummary, StartDirectRunRequest};
use harness_protocol::goal::GoalStatus;
use home::{ham, home, json_lines, text};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use support::Fake;

const RUN: &str = "01K6A0000000000000000000S7";
const SERIES: &str = "01K6A0000000000000000000S1";

fn summary(extra: Value) -> RunSummary {
    let mut v = json!({
        "runId": RUN, "status": "active", "phase": "planning", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-04T00:00:00Z", "ownerPrincipalArn": "arn:aws:iam::123456789012:role/dev",
        "startWhen": {"at": "2026-12-05T09:00:00Z"},
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

#[test]
fn r43_ham_runs_says_a_waiting_run_of_a_series_repeats() {
    for (every_s, words) in [
        (86_400, "repeats every day"),
        (604_800, "repeats every week"),
        (43_200, "repeats every 12h"),
        (90_000, "repeats every 25h"),
        (7_200, "repeats every 2h"),
        (150, "repeats every 150 s"),
    ] {
        let line = runs_line(&summary(json!({
            "schedule": {"firstAt": "2026-12-04T09:00:00Z", "everyS": every_s},
            "scheduledFrom": SERIES,
        })));
        assert!(
            line.contains(&format!(
                " \u{b7} waits to start at 2026-12-05T09:00:00Z \u{b7} {words}"
            )),
            "{every_s}: {line}"
        );
        assert!(
            line.starts_with(RUN),
            "the id stays the first field: {line}"
        );
    }
    let line = runs_line(&summary(json!({
        "schedule": {"firstAt": "2026-12-04T09:00:00Z", "everyS": 86_400, "until": "2027-01-04T09:00:00Z"},
    })));
    assert!(
        line.contains(" \u{b7} repeats every day until 2027-01-04T09:00:00Z"),
        "{line}"
    );
    // A run of a series that started is no longer the waiting run: its line says nothing of the series.
    let mut started = summary(json!({
        "schedule": {"firstAt": "2026-12-04T09:00:00Z", "everyS": 86_400},
    }));
    started.start_when = None;
    started.phase = harness_protocol::goal::GoalPhase::Green;
    assert!(
        !runs_line(&started).contains("repeats"),
        "{}",
        runs_line(&started)
    );
    // A held run without a schedule reads as it always did.
    let plain = runs_line(&summary(json!({})));
    assert!(!plain.contains("repeats"), "{plain}");
}

#[test]
fn r43_ham_runs_json_carries_the_schedule_and_the_series_id() {
    let row: ham_core::run_index::RunRow = serde_json::from_value(json!({
        "runId": RUN, "status": "active", "phase": "planning", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-04T00:00:00Z", "ownerPrincipalArn": "arn:aws:iam::123456789012:role/dev",
        "startWhen": {"at": "2026-12-05T09:00:00Z"},
        "schedule": {"firstAt": "2026-12-04T09:00:00Z", "everyS": 86_400},
        "scheduledFrom": SERIES,
    }))
    .unwrap();
    let v = run_json(&row);
    assert_eq!(
        v["schedule"],
        json!({"firstAt": "2026-12-04T09:00:00Z", "everyS": 86_400}),
        "{v}"
    );
    assert_eq!(v["scheduledFrom"], json!(SERIES), "{v}");
    assert_eq!(v["seriesId"], json!(SERIES), "{v}");
    assert_eq!(v["phase"], json!("held"), "{v}");
    // The first run of a series names no `scheduledFrom`: its own id is the series id.
    let mut first = row.clone();
    first.summary.scheduled_from = None;
    assert_eq!(run_json(&first)["seriesId"], json!(RUN));
    // A run of no series carries neither.
    let mut plain = row;
    plain.summary.schedule = None;
    plain.summary.scheduled_from = None;
    let v = run_json(&plain);
    assert!(
        v.get("seriesId").is_none() && v.get("schedule").is_none(),
        "{v}"
    );
}

/// A stage of an older release: it parses the start with the strict request type of the protocol after the member's name is replaced by
/// a name of the same length that the type does not know (`tests/i1145_held_start.rs` reads it the same way), or, with `declared`, it
/// knows the member and does not serve it (the 422 of protocol 1.84.0 before this change).
struct OlderStage {
    declared: bool,
    bodies: Mutex<Vec<Value>>,
}

impl OlderStage {
    fn new(declared: bool) -> Arc<OlderStage> {
        Arc::new(OlderStage {
            declared,
            bodies: Mutex::new(Vec::new()),
        })
    }
}

impl ControlPlane for OlderStage {
    async fn call(
        &self,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.bodies
            .lock()
            .unwrap()
            .push(serde_json::from_slice(&body).unwrap());
        let text = String::from_utf8(body).unwrap();
        let (status, answer) = if self.declared && text.contains("\"schedule\"") {
            let (code, message) = harness_protocol::planned::not_served(
                harness_protocol::planned::NotServed::Schedule,
            );
            (422, json!({"code": code, "message": message}))
        } else {
            let renamed = text.replace("\"schedule\"", "\"schedulE\"");
            match serde_json::from_str::<StartDirectRunRequest>(&renamed) {
                Ok(_) => (201, json!({"runId": RUN, "status": "active"})),
                Err(e) => (
                    400,
                    json!({
                        "code": "bad-request",
                        "message": format!("StartDirectRunRequest: the body has a member this API does not know (line {}, column {})", e.line(), e.column()),
                    }),
                ),
            }
        };
        Ok(Response {
            status,
            headers: BTreeMap::new(),
            body: answer.to_string().into_bytes(),
        })
    }
    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        Err(TransportError::Refused("not used".into()))
    }
}

/// The request `ham` builds for a start with these options, through the one function that resolves a run.
fn request(extra: &[&str]) -> StartDirectRunRequest {
    let mut a = vec!["Run the nightly dependency audit", "--s3-only", "--direct"];
    a.extend_from_slice(extra);
    let Command::StartDirect(args) = parse(&a).unwrap().command else {
        panic!("not a start");
    };
    let cfg = parse_config("configVersion = 1\n").unwrap();
    let run = resolve_run_settings(&cfg, &|_| None, &args, false).unwrap();
    run.request(DirectInputs::default()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r43_a_stage_without_the_member_refuses_every_with_the_update_sentence() {
    for declared in [false, true] {
        let stage = OlderStage::new(declared);
        let api = Api::new(stage.clone());
        let e = start_direct(&api, &request(&["--every", "day"]), "n1")
            .await
            .unwrap_err();
        let bodies = stage.bodies.lock().unwrap().clone();
        assert_eq!(
            bodies[0]["schedule"]["everyS"],
            json!(86_400),
            "{}",
            bodies[0]
        );
        let shown = e.to_string();
        assert!(
            shown.contains(&predates_schedule_words()),
            "{declared}: {shown}"
        );
        assert!(shown.contains("run ham update"), "{declared}: {shown}");
        assert!(
            !shown.contains("schedule-not-served") && !shown.contains("\"schedule\""),
            "{shown}"
        );
        assert!(
            matches!(&e, ApiError::Http { error, .. } if error.code == "stage-predates-schedules"),
            "{declared}: {e:?}"
        );
        assert_eq!(
            bodies.len(),
            1,
            "the start is not sent again without the member"
        );
    }
    assert_eq!(
        predates_schedule_words(),
        "this stage predates repeating runs, so it cannot start this run again on a clock; start the run without --every, or update the stage (run ham update; ask the person who runs the stage if that is not you)"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn r43_a_start_without_every_starts_on_a_stage_without_the_member() {
    let stage = OlderStage::new(false);
    let api = Api::new(stage.clone());
    let started = start_direct(&api, &request(&[]), "n1").await.unwrap();
    assert_eq!(started.run_id, RUN);
    assert!(stage.bodies.lock().unwrap()[0].get("schedule").is_none());
}

#[tokio::test]
async fn r43_ham_cancel_of_the_waiting_run_stops_the_series() {
    let fake = Fake::start().await;
    // The waiting run of a series, as the stage holds it: active, its condition, its schedule and the series id.
    let run = home::new_run(&fake, "r43-series").await;
    {
        let mut g = fake.mem.inner.lock().unwrap();
        let r = g.runs.get_mut(&run).unwrap();
        r.start_when = Some(Box::new(harness_protocol::api::v1::StartWhen {
            at: Some("2030-01-02T09:00:00Z".into()),
            after_run: None,
        }));
        r.schedule = Some(Box::new(harness_protocol::api::v1::Schedule {
            first_at: "2030-01-01T09:00:00Z".into(),
            every_s: 86_400,
            until: None,
        }));
        r.scheduled_from = Some(SERIES.into());
    }
    let h = home(&fake, "r43-series");
    let o = ham(&h, &["runs"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let listed = text(&o.stdout);
    let row = listed
        .lines()
        .find(|l| l.starts_with(run.as_str()))
        .expect("the run is listed");
    assert!(row.contains("active (held)"), "{row}");
    assert!(row.contains(" \u{b7} repeats every day"), "{row}");
    let o = ham(&h, &["runs", "--json"]).await;
    let mine = json_lines(&o)[0]["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["runId"] == json!(run))
        .cloned()
        .unwrap();
    assert_eq!(mine["seriesId"], json!(SERIES), "{mine}");
    assert_eq!(mine["schedule"]["everyS"], json!(86_400), "{mine}");
    // The cancel says the client knows schedules, so the stage does not answer an older client's 409: the waiting run ends, and with it
    // the series, and the output says so.
    let o = ham(&h, &["cancel", &run]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let out = text(&o.stdout);
    assert!(out.starts_with(&format!("run {run} cleared")), "{out}");
    assert!(
        out.contains(&format!(
            "The series of run {run} is stopped: the stage starts no further run of it."
        )),
        "{out}"
    );
    let sent = fake.mem.posts(&format!("/v1/runs/{run}/cancel"));
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].query, "schedule=1", "{sent:?}");
    let status = fake.mem.inner.lock().unwrap().runs[&run].status;
    assert_eq!(status, GoalStatus::Cleared);
    // A cancel of any other run sends the same word and prints no word about a series.
    let other = home::new_run(&fake, "r43-plain").await;
    let o = ham(&h, &["cancel", &other]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert!(!text(&o.stdout).contains("series"), "{}", text(&o.stdout));
    assert_eq!(
        fake.mem.posts(&format!("/v1/runs/{other}/cancel"))[0].query,
        "schedule=1"
    );
}

#[test]
fn r43_the_runs_screen_note_says_the_selected_run_repeats() {
    use crate::tagsfx::{app_with, bottom_two, entry, id, s3_only, screen_text};
    let mut v = serde_json::to_value(s3_only(&id(1), "2026-10-21T07:01:00Z")).unwrap();
    v["status"] = json!("active");
    v["startWhen"] = json!({"at": "2026-10-22T09:00:00Z"});
    v["schedule"] = json!({"firstAt": "2026-10-21T09:00:00Z", "everyS": 604_800});
    let held: RunSummary = serde_json::from_value(v).unwrap();
    let app = app_with(vec![held], vec![entry(&id(1), Some(&[]))]);
    let note = bottom_two(&screen_text(&app, 200, 24)).0;
    assert!(
        note.starts_with("1 runs \u{b7} repeats every week"),
        "{note}"
    );
}
