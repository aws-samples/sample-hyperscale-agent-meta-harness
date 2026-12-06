//! `ham resume <runId>` and `ham resume --all [--dry-run]`. `--all` reads the caller's runs, takes the paused and stalled ones that no run of
//! the list continues, and sends `POST /v1/runs/{runId}/resume` for each with the key `resume-<run id>` and an empty body; a named run is sent as it
//! stands and the service decides. `--dry-run` sends no POST. Every run gets a line (or a JSON object) that says what it did, a refusal is told in
//! the service's words with exit code 1, and `ham runs --json` carries the reason, the resume mode and the session of a run that stopped.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, Retry};
use ham::cli::{ExecContext, run_captured};
use ham::http::{ControlPlane, Response, TransportError};
use ham_core::command::parse;
use ham_core::config::Config;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use harness_protocol::store::event_shard;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const ARN: &str = "arn:aws:sts::111122223333:assumed-role/Admin/tester";
const R1: &str = "01M5A00000000000000000R001";
const R2: &str = "01M5A00000000000000000R002";
const R3: &str = "01M5A00000000000000000R003";
const R4: &str = "01M5A00000000000000000R004";
const R5: &str = "01M5A00000000000000000R005";
const N1: &str = "01M5B00000000000000000N001";
const N2: &str = "01M5B00000000000000000N002";

type Call = (String, String, Vec<(String, String)>, String);

#[derive(Default)]
struct Scripted {
    calls: Mutex<Vec<Call>>,
    replies: Mutex<VecDeque<(u16, Value)>>,
    /// The run's events, answered by shard on `GET /v1/runs/{runId}/events` (issue 1115: a dry run reads what each run delivered). A real
    /// service answers that route with 200, so it takes no answer of the queue; none by default.
    events: Mutex<Vec<Value>>,
    /// Every read of the events route answers 503.
    events_down: Mutex<bool>,
}

impl ControlPlane for Scripted {
    async fn call(
        &self,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.calls.lock().unwrap().push((
            method.to_string(),
            path.to_string(),
            headers.to_vec(),
            String::from_utf8_lossy(&body).to_string(),
        ));
        let (route, query) = path.split_once('?').unwrap_or((path, ""));
        if method == "GET" && route.ends_with("/events") {
            let (status, body) = if *self.events_down.lock().unwrap() {
                (503, json!({"code": "unavailable", "message": "try again"}))
            } else {
                let q: BTreeMap<&str, &str> = query
                    .split('&')
                    .filter_map(|kv| kv.split_once('='))
                    .collect();
                let shard: u8 = q["shard"].parse().unwrap();
                let after = q.get("after").copied();
                let mut mine: Vec<Value> = self
                    .events
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|e| {
                        let env: Envelope = serde_json::from_value((*e).clone()).unwrap();
                        event_shard(env.authority, env.agent_id.as_deref()) == shard
                    })
                    .filter(|e| after.is_none_or(|a| e["eventId"].as_str().unwrap() > a))
                    .cloned()
                    .collect();
                mine.sort_by(|a, b| a["eventId"].as_str().cmp(&b["eventId"].as_str()));
                (200, json!({"events": mine}))
            };
            return Ok(Response {
                status,
                headers: BTreeMap::new(),
                body: serde_json::to_vec(&body).unwrap(),
            });
        }
        let (status, body) = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or((500, json!({"code": "unscripted", "message": path})));
        Ok(Response {
            status,
            headers: BTreeMap::new(),
            body: serde_json::to_vec(&body).unwrap(),
        })
    }

    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        unreachable!("ham resume fetches nothing")
    }
}

fn run(id: &str, status: &str, mode: Option<&str>, continues: Option<&str>) -> Value {
    let mut v = json!({"runId": id, "status": status, "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-11-03T08:00:00Z", "ownerPrincipalArn": ARN});
    if let Some(m) = mode {
        v["resumeMode"] = json!(m);
        v["statusReason"] = json!("total_time: the run used the total time it was given");
        v["session"] = json!(3);
    }
    if let Some(c) = continues {
        v["continueFrom"] = json!(c);
    }
    v
}

struct Printed {
    code: i32,
    out: String,
}

async fn ham(replies: Vec<(u16, Value)>, argv: &[&str]) -> (Printed, Arc<Scripted>) {
    ham_events(replies, Vec::new(), false, argv).await
}
/// [`ham`] with the events the run's events route answers, or with that route down.
async fn ham_events(
    replies: Vec<(u16, Value)>,
    events: Vec<Value>,
    events_down: bool,
    argv: &[&str],
) -> (Printed, Arc<Scripted>) {
    let plane = Arc::new(Scripted::default());
    *plane.replies.lock().unwrap() = replies.into();
    *plane.events.lock().unwrap() = events;
    *plane.events_down.lock().unwrap() = events_down;
    let api = Api::new(plane.clone()).with_retry(Retry {
        attempts: 1,
        base: Duration::from_millis(1),
    });
    let argv: Vec<String> = argv.iter().map(ToString::to_string).collect();
    let invocation = parse(&argv).unwrap();
    let env = |_: &str| None;
    let downloads = std::env::temp_dir();
    let out = run_captured(
        &invocation,
        &ExecContext {
            api: &api,
            cfg: &Config::default(),
            downloads: &downloads,
            chunk: 16 << 20,
            env: &env,
            stdin: None,
        },
    )
    .await;
    (
        Printed {
            code: out.code,
            out: out.stdout_text(),
        },
        plane,
    )
}

fn started(id: &str) -> (u16, Value) {
    (201, json!({"runId": id, "status": "active"}))
}

fn list(runs: Vec<Value>) -> (u16, Value) {
    (200, json!({"runs": runs}))
}

fn posts(plane: &Scripted) -> Vec<Call> {
    plane
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.0 == "POST")
        .cloned()
        .collect()
}

fn key(call: &Call) -> &str {
    call.2
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("idempotency-key"))
        .map(|(_, v)| v.as_str())
        .unwrap()
}

#[tokio::test]
async fn b689_resume_all_posts_one_resume_for_each_paused_or_stalled_run_with_its_key() {
    let runs = vec![
        run(R1, "paused", Some("follow_up"), None),
        run(R2, "stalled", Some("follow_up"), None),
        run(R3, "complete", None, None),
        run(R4, "active", None, None),
    ];
    let (p, plane) = ham(
        vec![list(runs), started(N1), started(N2)],
        &["resume", "--all"],
    )
    .await;
    assert_eq!(p.code, 0, "{}", p.out);
    let calls = plane.calls.lock().unwrap().clone();
    assert_eq!(
        (calls[0].0.as_str(), calls[0].1.as_str()),
        ("GET", "/v1/runs")
    );
    let posts = posts(&plane);
    assert_eq!(posts.len(), 2, "{calls:?}");
    assert_eq!(posts[0].1, format!("/v1/runs/{R1}/resume"));
    assert_eq!(posts[1].1, format!("/v1/runs/{R2}/resume"));
    assert_eq!(key(&posts[0]), format!("resume-{R1}"));
    assert_eq!(
        posts[0].3, "{}",
        "no prompt, rules or settings leave the client"
    );
    assert!(
        p.out.contains(R1) && p.out.contains(N1) && p.out.contains(R2) && p.out.contains(N2),
        "{}",
        p.out
    );
}

#[tokio::test]
async fn b689_a_dry_run_names_the_plan_and_sends_no_post() {
    let runs = vec![
        run(R1, "paused", Some("follow_up"), None),
        run(R2, "stalled", Some("none"), None),
    ];
    let (p, plane) = ham(vec![list(runs)], &["resume", "--all", "--dry-run"]).await;
    assert_eq!(p.code, 0, "{}", p.out);
    assert!(posts(&plane).is_empty());
    assert!(
        p.out
            .contains(&format!("run {R1}: would start a follow-up run")),
        "{}",
        p.out
    );
    assert!(p.out.contains(&format!("run {R2}: skipped")), "{}", p.out);
}

#[tokio::test]
async fn b689_a_run_that_a_run_of_the_list_continues_is_left_alone() {
    let runs = vec![
        run(R5, "stalled", Some("follow_up"), Some(R1)),
        run(R1, "paused", Some("follow_up"), None),
    ];
    let (p, plane) = ham(vec![list(runs), started(N1)], &["resume", "--all"]).await;
    assert_eq!(p.code, 0, "{}", p.out);
    let posts = posts(&plane);
    assert_eq!(posts.len(), 1);
    assert_eq!(
        posts[0].1,
        format!("/v1/runs/{R5}/resume"),
        "the newest run of the line goes on"
    );
    assert!(p.out.contains(&format!("run {R1}: skipped")), "{}", p.out);
}

/// The row of a named run that the check of provider data sharing reads before the resume (`GET /v1/runs?q=<run id>`): it names no model here,
/// so no account is looked at.
fn row(id: &str) -> (u16, Value) {
    list(vec![run(id, "paused", Some("follow_up"), None)])
}

#[tokio::test]
async fn b689_a_named_run_is_sent_as_it_stands_and_no_plan_is_made_from_the_list() {
    // A run of any status is sent: the service decides. The one read before it is the run's own row, for the model the stored request names.
    let (p, plane) = ham(
        vec![list(vec![run(R1, "complete", None, None)]), started(N1)],
        &["resume", R1],
    )
    .await;
    assert_eq!(p.code, 0, "{}", p.out);
    let calls = plane.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(
        (calls[0].0.as_str(), calls[0].1.as_str()),
        ("GET", format!("/v1/runs?q={R1}").as_str())
    );
    assert_eq!(
        (calls[1].0.as_str(), calls[1].1.as_str()),
        ("POST", format!("/v1/runs/{R1}/resume").as_str())
    );
    assert!(p.out.contains(N1), "{}", p.out);
}

#[tokio::test]
async fn b689_a_refusal_is_told_in_the_services_words_and_the_exit_code_is_1() {
    let refused = (
        409,
        json!({"code": "run-active", "message": format!("run {R1} has not ended; there is nothing to resume yet")}),
    );
    let (p, _) = ham(vec![row(R1), refused], &["resume", R1]).await;
    assert_eq!(p.code, 1);
    assert!(p.out.contains("has not ended"), "{}", p.out);
    assert!(p.out.contains("not started"), "{}", p.out);
}

#[tokio::test]
async fn b689_json_prints_one_object_per_run() {
    let runs = vec![
        run(R1, "paused", Some("follow_up"), None),
        run(R2, "stalled", Some("none"), None),
    ];
    let (p, _) = ham(
        vec![list(runs), started(N1)],
        &["resume", "--all", "--json"],
    )
    .await;
    assert_eq!(p.code, 0);
    let lines: Vec<Value> = p
        .out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        lines[0],
        json!({"runId": R1, "result": "resumed", "mode": "follow_up", "newRunId": N1})
    );
    assert_eq!(lines[1]["runId"], json!(R2));
    assert_eq!(lines[1]["result"], json!("skipped"));
}

#[tokio::test]
async fn b689_ham_runs_json_carries_the_reason_the_mode_and_the_session_of_a_stopped_run() {
    let runs = vec![run(R1, "stalled", Some("follow_up"), None)];
    let (p, _) = ham(vec![list(runs)], &["runs", "--json"]).await;
    assert_eq!(p.code, 0, "{}", p.out);
    let v: Value = serde_json::from_str(p.out.lines().next().unwrap()).unwrap();
    let r = &v["runs"][0];
    assert_eq!(r["status"], json!("stalled"));
    assert_eq!(
        r["statusReason"],
        json!("total_time: the run used the total time it was given")
    );
    assert_eq!(r["resumeMode"], json!("follow_up"));
    assert_eq!(r["session"], json!(3));
}

#[tokio::test]
async fn b689_a_list_that_cannot_be_read_fails_resume_all_and_posts_nothing() {
    let down = (503, json!({"code": "unavailable", "message": "try again"}));
    let (p, plane) = ham(vec![down], &["resume", "--all"]).await;
    assert_ne!(p.code, 0, "{}", p.out);
    assert!(posts(&plane).is_empty());
}

#[tokio::test]
async fn b689_a_dry_run_as_json_prints_the_plan_one_object_per_run() {
    let runs = vec![
        run(R1, "paused", Some("follow_up"), None),
        run(R2, "stalled", Some("none"), None),
    ];
    let (p, plane) = ham(
        vec![list(runs)],
        &["resume", "--all", "--dry-run", "--json"],
    )
    .await;
    assert_eq!(p.code, 0, "{}", p.out);
    assert!(posts(&plane).is_empty());
    let lines: Vec<Value> = p
        .out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        lines[0],
        json!({"runId": R1, "result": "would-resume", "mode": "follow_up"})
    );
    assert_eq!(lines[1]["result"], json!("skipped"));
}

#[tokio::test]
async fn b689_a_list_with_nothing_to_resume_says_so_in_a_dry_run_and_in_a_real_run() {
    for argv in [
        vec!["resume", "--all", "--dry-run"],
        vec!["resume", "--all"],
    ] {
        let runs = vec![
            run(R1, "complete", None, None),
            run(R2, "active", None, None),
        ];
        let (p, plane) = ham(vec![list(runs)], &argv).await;
        assert_eq!(p.code, 0, "{argv:?}: {}", p.out);
        assert!(
            p.out.contains("no paused or stalled run to resume"),
            "{argv:?}: {}",
            p.out
        );
        assert!(posts(&plane).is_empty(), "{argv:?}");
    }
}

#[tokio::test]
async fn b689_an_answer_that_cannot_be_read_says_the_resume_may_not_have_reached_the_service() {
    let (p, _) = ham(
        vec![row(R1), (201, json!({"unexpected": true}))],
        &["resume", R1],
    )
    .await;
    assert_eq!(p.code, 1, "{}", p.out);
    assert!(p.out.contains("not started"), "{}", p.out);
    assert!(
        p.out.contains("may not have reached the service"),
        "{}",
        p.out
    );
}

/// A run on a model that needs provider data sharing, on a stage with no AWS account behind it (this stand-in): there is no mode to read, so
/// the resume goes as it always did, after the read of the run's row.
#[tokio::test]
async fn fix515_a_run_on_a_model_that_needs_sharing_resumes_as_before_on_a_stage_with_no_account() {
    let mut paused = run(R1, "paused", Some("follow_up"), None);
    paused["model"] = json!("global.anthropic.claude-fable-5-2");
    let (p, plane) = ham(vec![list(vec![paused]), started(N1)], &["resume", R1]).await;
    assert_eq!(p.code, 0, "{}", p.out);
    let calls = plane.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(
        (calls[1].0.as_str(), calls[1].1.as_str()),
        ("POST", format!("/v1/runs/{R1}/resume").as_str())
    );
    assert!(p.out.contains(N1), "{}", p.out);
}

// Issue 1115: `ham runs --json` and `ham runs` list a stalled run that delivered as delivered; the service stored the phase `delivering`.
#[tokio::test]
async fn i1115_ham_runs_lists_a_stalled_run_that_delivered_as_delivered() {
    let mut row = run(R1, "stalled", Some("follow_up"), None);
    row["phase"] = json!("delivering");
    let (p, _) = ham(vec![list(vec![row.clone()])], &["runs", "--json"]).await;
    assert_eq!(p.code, 0, "{}", p.out);
    let v: Value = serde_json::from_str(p.out.lines().next().unwrap()).unwrap();
    assert_eq!(v["runs"][0]["status"], json!("stalled"));
    assert_eq!(v["runs"][0]["phase"], json!("delivered"));
    let (p, _) = ham(vec![list(vec![row])], &["runs"]).await;
    assert_eq!(p.code, 0, "{}", p.out);
    assert!(p.out.contains("stalled (delivered)"), "{}", p.out);
    assert!(!p.out.contains("(delivering)"), "{}", p.out);
}

const PR: &str = "https://example.com/repo/pull-requests/7";

/// The events the harness wrote for `run_id`: the run, its pull request and its zip.
fn delivered(run_id: &str) -> Vec<Value> {
    let event = |n: u8, t: EventType, v: Value| {
        serde_json::to_value(Envelope {
            schema_version: 1,
            event_id: format!("01J9ZZZZZZ00000000000000{n:02}"),
            run_id: run_id.into(),
            task_id: None,
            agent_id: None,
            seq: u64::from(n),
            ts: "2026-11-01T12:00:00Z".into(),
            event_type: t,
            authority: Authority::Harness,
            payload: Payload::Inline { value: v },
        })
        .unwrap()
    };
    vec![
        event(1, EventType::RunCreated, json!({})),
        event(2, EventType::DeliveryPr, json!({"url": PR})),
        event(
            3,
            EventType::DeliveryReady,
            json!({"artifactId": "zip-5ad1f0c3e7b2a9d4c6e8", "prUrl": PR,
                   "sha256": "5ad1f0c3e7b2a9d4c6e8f1a3b5d7c9e0f2a4b6c8d0e2f4a6b8c0d2e4f6a8b0c2",
                   "sizeBytes": 4_200_000}),
        ),
    ]
}

// Issue 1115: a dry run reads each run's delivery events and names the pull request and the zip before the line of the follow-up it
// would start; it posts nothing.
#[tokio::test]
async fn i1115_a_dry_run_names_the_pull_request_and_the_zip_before_the_follow_up_it_would_start() {
    let runs = vec![run(R1, "stalled", Some("follow_up"), None)];
    let (p, plane) = ham_events(
        vec![list(runs)],
        delivered(R1),
        false,
        &["resume", "--all", "--dry-run"],
    )
    .await;
    assert_eq!(p.code, 0, "{}", p.out);
    assert!(posts(&plane).is_empty());
    let lines: Vec<&str> = p.out.lines().collect();
    let pr = format!("run {R1}: delivered pull request {PR}; `ham pull {R1}` gets the zip");
    let start = format!("run {R1}: would start a follow-up run, a new run billed like any run");
    let at = |want: &str| lines.iter().position(|l| *l == want);
    assert!(
        matches!((at(&pr), at(&start)), (Some(a), Some(b)) if a < b),
        "{}",
        p.out
    );
}

// Issue 1115: the same dry run of a named run as JSON: the object with the pull request and the zip.
#[tokio::test]
async fn i1115_a_dry_run_as_json_carries_the_pull_request_and_the_zip() {
    let (p, plane) = ham_events(
        Vec::new(),
        delivered(R1),
        false,
        &["resume", R1, "--dry-run", "--json"],
    )
    .await;
    assert_eq!(p.code, 0, "{}", p.out);
    assert!(posts(&plane).is_empty());
    let v: Value = serde_json::from_str(p.out.lines().next().unwrap()).unwrap();
    assert_eq!(
        v,
        json!({"runId": R1, "result": "would-resume", "mode": "follow_up", "prUrl": PR,
               "zip": {"artifactId": "zip-5ad1f0c3e7b2a9d4c6e8",
                       "sha256": "5ad1f0c3e7b2a9d4c6e8f1a3b5d7c9e0f2a4b6c8d0e2f4a6b8c0d2e4f6a8b0c2",
                       "sizeBytes": 4_200_000}})
    );
}

// Issue 1115: when the events cannot be read, the dry run says that what the run delivered is not known, as text and as JSON, and still
// starts nothing.
#[tokio::test]
async fn i1115_a_dry_run_whose_events_cannot_be_read_says_so_and_posts_nothing() {
    let (p, plane) = ham_events(Vec::new(), Vec::new(), true, &["resume", R1, "--dry-run"]).await;
    assert_eq!(p.code, 0, "{}", p.out);
    assert!(posts(&plane).is_empty());
    assert!(
        p.out
            .contains(&format!("run {R1}: what it delivered could not be read (")),
        "{}",
        p.out
    );
    assert!(
        p.out
            .contains(&format!("run {R1}: would start a follow-up run")),
        "{}",
        p.out
    );
    let (p, _) = ham_events(
        Vec::new(),
        Vec::new(),
        true,
        &["resume", R1, "--dry-run", "--json"],
    )
    .await;
    let v: Value = serde_json::from_str(p.out.lines().next().unwrap()).unwrap();
    assert_eq!(v["result"], json!("would-resume"));
    assert!(v["deliveryUnread"].is_string(), "{v}");
    assert!(v.get("prUrl").is_none() && v.get("zip").is_none(), "{v}");
}

// Issue 1157, point 3: a paused run started with files ham uploaded would be refused by the service, so the plan leaves it with the
// sentence that says what to do, and nothing is sent for it.
#[tokio::test]
async fn i1157_a_dry_run_of_all_leaves_a_run_whose_files_were_uploaded() {
    let mut up = run(R1, "paused", Some("follow_up"), None);
    up["uploads"] = json!(2);
    let runs = vec![up, run(R2, "paused", Some("follow_up"), None)];
    let (p, plane) = ham(vec![list(runs)], &["resume", "--all", "--dry-run"]).await;
    assert_eq!(p.code, 0, "{}", p.out);
    assert!(posts(&plane).is_empty());
    assert!(p.out.contains(&format!("run {R1}: skipped: ")), "{}", p.out);
    assert!(p.out.contains(&format!("ham continue {R1}")), "{}", p.out);
    assert!(
        !p.out.contains(&format!("run {R1}: would start")),
        "{}",
        p.out
    );
    assert!(
        p.out
            .contains(&format!("run {R2}: would start a follow-up run")),
        "{}",
        p.out
    );
}

#[tokio::test]
async fn i1157_resume_all_sends_nothing_for_a_run_whose_files_were_uploaded() {
    let mut up = run(R1, "paused", Some("follow_up"), None);
    up["uploads"] = json!(1);
    let runs = vec![up, run(R2, "stalled", Some("follow_up"), None)];
    let (p, plane) = ham(vec![list(runs), started(N2)], &["resume", "--all"]).await;
    assert_eq!(p.code, 0, "{}", p.out);
    let sent: Vec<String> = posts(&plane).iter().map(|c| c.1.clone()).collect();
    assert_eq!(sent, vec![format!("/v1/runs/{R2}/resume")], "{}", p.out);
    assert!(p.out.contains(&format!("run {R1}: skipped: ")), "{}", p.out);
}

#[tokio::test]
async fn i1157_a_dry_run_of_a_named_run_whose_files_were_uploaded_says_it_is_left() {
    let mut up = run(R1, "paused", Some("follow_up"), None);
    up["uploads"] = json!(1);
    let (p, plane) = ham(vec![list(vec![up])], &["resume", R1, "--dry-run"]).await;
    assert_eq!(p.code, 0, "{}", p.out);
    assert!(posts(&plane).is_empty());
    assert!(p.out.contains(&format!("run {R1}: skipped: ")), "{}", p.out);
    assert!(p.out.contains(&format!("ham continue {R1}")), "{}", p.out);
    assert!(!p.out.contains("would start"), "{}", p.out);
}
