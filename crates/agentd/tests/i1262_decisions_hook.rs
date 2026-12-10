//! Issue 1262: agentd posts the decisions a run raises ahead. At a turn end and at the run's end the module reads `<records>/decisions/`
//! and records one `decision.records` event (agent authority) with every record when the set changed; a run with no record posts nothing,
//! the same set is not posted twice, a run whose `records` file names another folder is read there, and `off` reads none. The event
//! changes no status and the module votes nothing.
#![allow(clippy::unwrap_used)]

use crate::hook_support::Rig;
use agentd::acp::Watched;
use agentd::direct::classify::{Classified, PromptDone, RawEnd, classify};
use agentd::direct::decisions::DecisionsHook;
use agentd::direct::hooks::{DirectHook, Shutdown, TurnEnd, TurnVote};
use harness_protocol::decisions::DecisionRecordsPayload;
use harness_protocol::envelope::{Authority, EventType};
use std::time::Duration;

const RECORD: &str = "Question: Which market first?\nOptions:\n- eu: the team in Berlin starts\n- us: the team in Austin starts\nPick: eu\nNeeded by: 2026-12-11T09:00Z\nWithout an answer: the run builds for eu\n";

fn raw() -> RawEnd {
    RawEnd {
        watched: Watched::Done(Ok(PromptDone {
            stop_reason: "end_turn".into(),
            usage: None,
        })),
        cancel_sent: false,
        message: "All done.".into(),
        setup_error: None,
    }
}

async fn turn_end(h: &DecisionsHook) -> TurnVote {
    let raw = raw();
    let classified: Classified = classify(&raw);
    let end = TurnEnd {
        n: 1,
        session_id: Some("s1"),
        session: 1,
        raw: &raw,
        classified: &classified,
        files_changed: Some(1),
        interrupted: false,
        engine_working: false,
        time_left: Duration::from_secs(600),
        tool_calls: 1,
    };
    h.on_turn_end(&end).await
}

async fn shutdown(h: &DecisionsHook, rig: &Rig) {
    let classified: Classified = classify(&raw());
    h.on_shutdown(&Shutdown {
        env: &rig.env,
        classified: &classified,
    })
    .await;
}

fn posted(rig: &Rig) -> Vec<DecisionRecordsPayload> {
    rig.env
        .rec
        .drain()
        .into_iter()
        .filter(|e| e.event_type == EventType::DecisionRecords)
        .map(|e| {
            assert_eq!(e.authority, Authority::Agent);
            match e.payload {
                harness_protocol::envelope::Payload::Inline { value } => {
                    serde_json::from_value(value).unwrap()
                }
                other => panic!("{other:?}"),
            }
        })
        .collect()
}

fn write(rig: &Rig, rel: &str, text: &str) {
    let path = rig.repo.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[tokio::test]
async fn i1262_the_turn_end_and_the_runs_end_post_the_records_when_they_changed() {
    let rig = Rig::new().await;
    let h = DecisionsHook::at(&rig.env, &rig.repo);
    write(&rig, ".ham/decisions/market.md", RECORD);
    write(&rig, ".ham/decisions/notes.txt", "not a record");
    assert_eq!(
        turn_end(&h).await,
        TurnVote::Done,
        "the module votes nothing"
    );
    let first = posted(&rig);
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(first[0].records.len(), 1);
    assert_eq!(first[0].records[0].path, ".ham/decisions/market.md");
    assert_eq!(first[0].records[0].text, RECORD);
    // The same set again at the next turn end is not posted twice.
    turn_end(&h).await;
    assert!(posted(&rig).is_empty());
    // The engine adds the answer it was given; the run's end posts the new set.
    write(
        &rig,
        ".ham/decisions/market.md",
        &format!("{RECORD}Answer: us\n"),
    );
    shutdown(&h, &rig).await;
    let last = posted(&rig);
    assert_eq!(last.len(), 1);
    assert!(last[0].records[0].text.ends_with("Answer: us\n"));
}

#[tokio::test]
async fn i1262_a_run_with_no_record_posts_nothing() {
    let rig = Rig::new().await;
    let h = DecisionsHook::at(&rig.env, &rig.repo);
    turn_end(&h).await;
    shutdown(&h, &rig).await;
    assert!(posted(&rig).is_empty());
    // An empty folder is no record either.
    std::fs::create_dir_all(rig.repo.join(".ham/decisions")).unwrap();
    turn_end(&h).await;
    assert!(posted(&rig).is_empty());
}

#[tokio::test]
async fn i1262_the_records_follow_the_runs_records_folder_and_off_reads_none() {
    let rig = Rig::new().await;
    write(&rig, ".ham/records", "docs\n");
    write(&rig, "docs/decisions/market.md", RECORD);
    let h = DecisionsHook::at(&rig.env, &rig.repo);
    turn_end(&h).await;
    let got = posted(&rig);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].records[0].path, "docs/decisions/market.md");

    let rig = Rig::new().await;
    write(&rig, ".ham/records", "off\n");
    write(&rig, ".ham/decisions/market.md", RECORD);
    let h = DecisionsHook::at(&rig.env, &rig.repo);
    turn_end(&h).await;
    shutdown(&h, &rig).await;
    assert!(posted(&rig).is_empty(), "records off: no record is read");
}
