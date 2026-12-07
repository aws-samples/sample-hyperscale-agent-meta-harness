//! Issue 967 in the client: a failed command named no space left on device and the worker's own test write after it worked.
//!
//! The worker then says so in a `turn.progress` event of kind `notify` with the reason `no_space_named`
//! (`crates/agentd/src/direct/storage_watch.rs`, `NAMED_REASON`). These tests hold the notice line (the worker's sentence alone),
//! the run view's list of what the run said about its disks (which `ham watch` prints and its JSON view carries as `diskNotices`)
//! and the `Storage` rows of the card of a run that ended. A run with a refused test write keeps the rows it had.
#![allow(clippy::unwrap_used)]

use ham_core::notice::{NOTICE_MAX_CHARS, NoticeKind, notice_of};
use ham_core::state::{RunState, RunView};
use ham_core::storage_notice;
use harness_protocol::envelope::Envelope;
use serde_json::{Value, json};

const RUN: &str = "01M88EMAFQ41X2S6X4YFVRNTG2";
/// The reason word on the wire. The test names it itself, so that it builds against a client without the reason and fails there on
/// an assertion.
const REASON: &str = "no_space_named";
/// What the client shows for an event of that reason without a sentence.
const FALLBACK: &str =
    "A command failed with no space left on device; a file it wrote can be empty.";
const SENTENCE: &str = "A command failed with no space left on device, and ham's own test write right after it worked. A file the command wrote can be empty.";

fn id(n: u32) -> String {
    format!("01M5A2R7K3C9XJ4D8E6F{n:06}")
}

fn event(n: u32, ty: &str, authority: &str, value: Value) -> Envelope {
    let agent = (authority == "agent").then_some("direct");
    serde_json::from_value(json!({
        "schemaVersion": 1, "eventId": id(n), "runId": RUN, "agentId": agent, "seq": n,
        "ts": format!("2026-11-25T04:{:02}:45Z", 20 + n), "type": ty, "authority": authority,
        "payload": {"kind": "inline", "value": value}
    }))
    .unwrap()
}

fn named(n: u32, detail: Option<&str>) -> Envelope {
    event(
        n,
        "turn.progress",
        "agent",
        json!({"turn": 1, "kind": "notify", "reason": REASON, "outageMinutes": null, "detail": detail}),
    )
}

fn completed(n: u32) -> Envelope {
    event(
        n,
        "run.completed",
        "harness",
        json!({"status": "complete", "outcome": "reported_done", "label": "Cline reported done", "detail": "The engine ended its turn."}),
    )
}

fn view_of(events: &[Envelope]) -> RunView {
    let mut s = RunState::new(RUN);
    for e in events {
        s.apply(e.clone());
    }
    s.view()
}

#[test]
fn i967_the_notice_reads_the_workers_sentence_alone() {
    let n = notice_of(&named(1, Some(SENTENCE))).unwrap();
    assert_eq!(n.kind, NoticeKind::Notify);
    assert_eq!(
        n.text, SENTENCE,
        "I967 SYMPTOM: the notice is not the worker's sentence"
    );
    assert!(SENTENCE.chars().count() <= NOTICE_MAX_CHARS);
    assert_eq!(notice_of(&named(1, None)).unwrap().text, FALLBACK);
}

#[test]
fn i967_the_reason_word_is_the_workers() {
    let src = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../agentd/src/direct/storage_watch.rs"),
    )
    .unwrap();
    assert!(src.contains(&format!("pub const NAMED_REASON: &str = \"{REASON}\";")));
    let client = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/notice.rs"),
    )
    .unwrap();
    assert!(
        client.contains(&format!("pub const NO_SPACE_NAMED: &str = \"{REASON}\";")),
        "the client's reason word is the worker's"
    );
    assert!(
        src.contains(&format!("pub const NAMED_SENTENCE: &str = \"{SENTENCE}\";")),
        "the sentence these tests use is the worker's"
    );
}

#[test]
fn i967_ham_watch_gets_the_notice_in_the_disk_notices() {
    let v = view_of(&[named(1, Some(SENTENCE))]);
    let got: Vec<(&str, &str)> = v
        .disk_notices
        .iter()
        .map(|n| (n.reason, n.text.as_str()))
        .collect();
    assert_eq!(got, vec![(REASON, SENTENCE)]);
    assert_eq!(v.disk_notices[0].event_id, id(1));
}

#[test]
fn i967_the_card_of_a_run_that_ended_has_storage_rows() {
    let rows = storage_notice::card_rows(
        &view_of(&[named(1, Some(SENTENCE)), completed(9)]).storage,
        RUN,
    );
    assert_eq!(
        rows,
        vec![
            "Storage   A command failed with no space left on device (2026-11-25 04:21 UTC) and ham's own test write after it worked.".to_string(),
            "          A file the command wrote can be empty.".to_string(),
            format!("          ham pull {RUN} --snapshot downloads the newest copy, with the files as they are."),
        ],
        "I967 SYMPTOM: the card has no Storage row"
    );
    // A run that still works has no rows yet; a run without the notice has none.
    assert!(ham_core::render::storage_rows(&view_of(&[named(1, Some(SENTENCE))])).is_empty());
    assert!(storage_notice::card_rows(&view_of(&[completed(9)]).storage, RUN).is_empty());
}

#[test]
fn i967_a_run_with_a_refused_write_keeps_its_rows() {
    let refused = event(
        2,
        "turn.progress",
        "agent",
        json!({"turn": 1, "kind": "notify", "reason": "storage_refused", "outageMinutes": null,
               "detail": "The session's storage refused a write while its files add up to 165 MiB of 1024 MiB (no space left on device).",
               "storage": {"session": 1, "stretch": 1, "seen": "tool", "usedMb": 165, "partial": false, "quotaMb": 1024}}),
    );
    let alone = storage_notice::card_rows(&view_of(&[refused.clone(), completed(9)]).storage, RUN);
    let both = storage_notice::card_rows(
        &view_of(&[named(1, Some(SENTENCE)), refused, completed(9)]).storage,
        RUN,
    );
    assert_eq!(both, alone);
}
