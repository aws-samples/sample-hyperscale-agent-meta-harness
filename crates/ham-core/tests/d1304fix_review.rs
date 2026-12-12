//! Issue 1304: the notice of a lost session promises only what the stage does, and the help of
//! `ham watch --session` names the key and the notice that every transition line carries.
//!
//! The stage starts a new session for a lost one only when the run has time left: from its latest saved copy, from the run's first files
//! when there is no copy, or not at all when the run ends because it lost too many sessions in a row (`lost_session`, crates/ham-core/AGENTS.md).
#![allow(clippy::unwrap_used)]

use ham_core::help;
use ham_core::session_watch::{Readiness, transitions};
use harness_protocol::api::v1::RunSummary;
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
use serde_json::{Value, json};

const RUN: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1N";

fn summary() -> RunSummary {
    serde_json::from_value(json!({
        "runId": RUN, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-09T09:00:00Z", "ownerPrincipalArn": "caller", "watchSession": "s1"
    }))
    .unwrap()
}

fn harness(n: u32, t: EventType, value: Value) -> Envelope {
    Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: format!("01M5A2R7K30000000000000{n:03}"),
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

/// The text with every run of white space as one space: the help wraps, and a sentence may break at a line end.
fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn d1304fix_the_lost_notice_starts_a_new_session_only_when_the_run_has_time_left() {
    let events = vec![
        harness(1, EventType::RunCreated, json!({})),
        harness(
            2,
            EventType::RunWaiting,
            json!({"kind": "session-lost", "session": 1}),
        ),
    ];
    let t = transitions(&summary(), &events, true).remove(0);
    for late in [false, true] {
        let n = t.notice(late);
        assert_eq!(n.readiness, Readiness::NotReady, "{}", n.text);
        assert!(
            n.text
                .starts_with("the stage starts a new session by itself when the run has time left"),
            "{}",
            n.text
        );
        // The three places a new session starts from (`lost_session::FROM_RECOVERED`, `FROM_COPY`, `FROM_START`), and the run's end
        // otherwise, which is a transition of its own.
        for from in [
            "the files it read back from the lost session's storage",
            "its latest saved copy",
            "the run's first files",
            "otherwise the run ends",
        ] {
            assert!(n.text.contains(from), "{from}: {}", n.text);
        }
        assert!(
            !n.text
                .contains("a new session from the run's latest saved copy by itself"),
            "the notice promises a new session from a saved copy in every case: {}",
            n.text
        );
        assert!(n.text.contains(&format!("ham watch {RUN}")), "{}", n.text);
    }
}

/// The user guide's table of notices quotes the `lost` notice as the code words it (the text before `; ham watch`), so the page and the
/// notice cannot say different things about where a new session starts.
#[test]
fn d1304fix_the_guide_quotes_the_lost_notice_of_the_code() {
    let events = vec![harness(
        2,
        EventType::RunWaiting,
        json!({"kind": "session-lost", "session": 1}),
    )];
    let t = transitions(&summary(), &events, true).remove(0);
    let text = t.notice(false).text;
    let said = text.split("; ham watch").next().unwrap();
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/user-guide.md");
    let guide = std::fs::read_to_string(path).unwrap();
    let row = guide
        .lines()
        .find(|l| l.starts_with("| `lost` | `not_ready` |"))
        .unwrap_or_else(|| panic!("no `lost` row in the table of notices of {path}"));
    assert!(row.contains(said), "{row}\nthe code says: {said}");
}

#[test]
fn d1304fix_the_watch_session_help_names_the_key_and_the_notice_of_each_line() {
    let text = squash(&help::command_text("watch").unwrap());
    assert!(
        text.contains("its key and a notice: ready, not ready or a blocker"),
        "{text}"
    );
}
