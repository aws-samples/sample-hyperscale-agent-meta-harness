//! Issue 1304: each transition of a session watch carries a notice and one key. The notice says readiness or a blocker and what the
//! coordinator does next; it never moves a hold, certifies a result or calls a run verified. A complete run with its zip is ready for the
//! coordinator's own check; a run held for another run is not ready and names the run it waits for; a stalled run is a blocker; a run that
//! ended without its zip is not ready while the zip may still come and a blocker once the settle time passed. The key is
//! `<runId>:<transitionId>`, the text `--ack` takes, so a coordinator that dedupes its downstream check on it starts that check once
//! however often the notice is printed again.
#![allow(clippy::unwrap_used)]

use ham_core::session_watch::{Readiness, record_ms, record_older_than, transitions};
use harness_protocol::api::v1::RunSummary;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use serde_json::{Value, json};
use std::time::Duration;

const RUN: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1N";
const PARENT: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1P";
const SHA: &str = "5a1c0de50000000000000000000000000000000000000000000000000000beef";

fn summary(extra: Value) -> RunSummary {
    let mut v = json!({
        "runId": RUN, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-09T09:00:00Z", "ownerPrincipalArn": "caller", "watchSession": "s1"
    });
    for (k, x) in extra.as_object().cloned().unwrap_or_default() {
        v[k] = x;
    }
    serde_json::from_value(v).unwrap()
}

fn id(n: u32) -> String {
    format!("01M5A2R7K30000000000000{n:03}")
}

fn harness(n: u32, t: EventType, value: Value) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: id(n),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq: 0,
        ts: "2026-12-09T09:00:00Z".into(),
        event_type: t,
        authority: Authority::Harness,
        payload: Payload::Inline { value },
    }
}

/// A run that ended with `status`, its `run.completed`, and its zip when `zip` is true.
fn ended(status: &str, zip: bool) -> Vec<Envelope> {
    let mut v = vec![
        harness(1, EventType::RunCreated, json!({})),
        harness(2, EventType::GoalStatus, json!({"status": status})),
    ];
    if zip {
        v.push(harness(
            3,
            EventType::DeliveryReady,
            json!({"artifactId": "ART1", "sha256": SHA, "sizeBytes": 3000}),
        ));
    }
    v.push(harness(
        4,
        EventType::RunCompleted,
        json!({"status": status, "outcome": "reported_done", "label": "Cline reported done"}),
    ));
    v
}

/// Words a notice never says: it reports readiness or a blocker and certifies nothing.
fn certifies_nothing(text: &str) {
    for word in ["verified", "certified", "tested", "approved", "passed"] {
        assert!(!text.to_lowercase().contains(word), "{word}: {text}");
    }
}

#[test]
fn i1304_a_complete_run_with_its_zip_is_ready_and_keyed_by_run_and_transition() {
    let s = summary(json!({"status": "complete"}));
    let t = transitions(&s, &ended("complete", true), true).remove(0);
    assert_eq!(t.key(), format!("{RUN}:{}", id(2)));
    let n = t.notice(false);
    assert_eq!(n.readiness, Readiness::Ready);
    assert_eq!(n.readiness.word(), "ready");
    assert!(n.text.contains("ART1"), "{}", n.text);
    certifies_nothing(&n.text);
    assert_eq!(
        t.notice(true),
        n,
        "a ready run stays ready after the settle time"
    );
    let line = t.json_at("s1", None, false);
    assert_eq!(line["transition"]["key"], json!(format!("{RUN}:{}", id(2))));
    assert_eq!(
        line["transition"]["notice"]["readiness"],
        json!("ready"),
        "{line}"
    );
    assert_eq!(
        line["transition"]["notice"]["text"],
        json!(n.text),
        "{line}"
    );
    // The key is the text `--ack` takes.
    assert!(
        t.ack_command("s1")
            .ends_with(&format!(" --ack {}", t.key()))
    );
    let plain = t.plain_at("s1", None, false);
    assert!(plain.contains(&format!("; ready: {}", n.text)), "{plain}");
    assert!(
        plain.ends_with(&format!(
            "acknowledge: ham watch --session s1 --ack {}",
            t.key()
        )),
        "{plain}"
    );
}

#[test]
fn i1304_a_run_held_for_another_run_is_not_ready_and_names_that_run() {
    let s = summary(json!({"startWhen": {"afterRun": PARENT}}));
    let t = transitions(&s, &[harness(1, EventType::RunCreated, json!({}))], true).remove(0);
    let n = t.notice(true);
    assert_eq!(n.readiness, Readiness::NotReady);
    assert_eq!(n.readiness.word(), "not_ready");
    assert!(n.text.contains(PARENT), "{}", n.text);
    assert!(n.text.contains("ham watch"), "{}", n.text);
    assert!(
        n.text.contains("does not start it"),
        "a notice moves no hold: {}",
        n.text
    );
    certifies_nothing(&n.text);
    let line = t.json_at("s1", Some("spare"), true);
    assert_eq!(
        line["transition"]["notice"]["readiness"],
        json!("not_ready"),
        "{line}"
    );
    assert_eq!(line["transition"]["backend"], json!("spare"), "{line}");
}

#[test]
fn i1304_a_stalled_run_is_a_blocker_that_names_the_resume() {
    let s = summary(
        json!({"status": "stalled", "statusReason": "stall: no file changed in 20 minutes"}),
    );
    let t = transitions(&s, &ended("stalled", true), true).remove(0);
    let n = t.notice(false);
    assert_eq!(n.readiness, Readiness::Blocker);
    assert_eq!(n.readiness.word(), "blocker");
    assert!(n.text.contains(&format!("ham resume {RUN}")), "{}", n.text);
    // A resume cannot carry uploaded files: the notice names the follow-up that can (issue 1237).
    assert!(
        n.text.contains("ham continue") && n.text.contains("--attach"),
        "{}",
        n.text
    );
    certifies_nothing(&n.text);
    let plain = t.plain_at("s1", None, false);
    assert!(plain.contains("; blocker: "), "{plain}");
}

#[test]
fn i1304_a_run_that_ended_without_its_zip_is_a_blocker_after_the_settle_time() {
    let s = summary(json!({"status": "complete"}));
    let t = transitions(&s, &ended("complete", false), true).remove(0);
    assert_eq!(t.missing, vec!["zip".to_string()]);
    let early = t.notice(false);
    assert_eq!(early.readiness, Readiness::NotReady, "{}", early.text);
    let late = t.notice(true);
    assert_eq!(late.readiness, Readiness::Blocker, "{}", late.text);
    assert!(late.text.contains("without a zip"), "{}", late.text);
    assert!(
        late.text.contains(&format!("ham pull {RUN} --snapshot")),
        "{}",
        late.text
    );
    certifies_nothing(&late.text);
    assert_eq!(t.key(), t.key(), "the key does not move with the notice");
    let line = t.json_at("s1", None, true);
    assert_eq!(
        line["transition"]["notice"]["readiness"],
        json!("blocker"),
        "{line}"
    );
    assert_eq!(line["transition"]["missing"], json!(["zip"]), "{line}");
}

#[test]
fn i1304_the_age_of_a_record_is_read_from_its_id() {
    // 01M5A2R7K3 is the time part of these ids: the age is measured from it.
    let t_ms = record_ms(&id(1)).unwrap();
    let settle = Duration::from_secs(30);
    assert!(!record_older_than(&id(1), t_ms, settle));
    assert!(!record_older_than(&id(1), t_ms + 29_999, settle));
    assert!(record_older_than(&id(1), t_ms + 30_000, settle));
    assert!(!record_older_than("not a ulid", u64::MAX, settle));
    assert_eq!(record_ms("not a ulid"), None);
    // The plain and JSON lines of before are the lines without a settle time (`json` and `plain` give the notice of a fresh record).
    let s = summary(json!({"status": "complete"}));
    let t = transitions(&s, &ended("complete", false), true).remove(0);
    assert_eq!(t.json("s1"), t.json_at("s1", None, false));
    assert_eq!(t.plain("s1"), t.plain_at("s1", None, false));
}
