//! Issue 1525: a message at each place it can be in a session (stored, handed out, claimed, in a prompt, held) meets each thing that can
//! happen to that session. The worker's real module, the real ledger and the real ops of run-session work on one table. Whatever happens, the
//! engine gets the message at most once, the owner reads one end of it, and the run's card names it exactly when no engine is known to have it.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use crate::i1507_messages_across_sessions::*;
use agentd::acp::{AcpError, Watched};
use agentd::direct::classify::classify;
use agentd::direct::hooks::{DirectHook, Event, SessionStarted, TurnEnd, TurnVote};
use harness_protocol::envelope::EventType;
use harness_protocol::messages::{MessageMode, RejectReason};
use harness_protocol::store::keys;
use message_ledger::CloseReason;
use serde_json::{Value, json};
use std::time::Duration;
use support::fakes::*;

const PLACES: [&str; 5] = ["stored", "handed-out", "claimed", "in-prompt", "held"];

/// One column for each of [`PLACES`]: the end the owner reads and, behind `*`, that the card names it.
const TABLE: &str = "
done:           delivered delivered delivered delivered run-sealed*
review-round:   delivered delivered delivered delivered run-sealed*
provider-error: run-sealed* run-sealed* failed* delivered run-sealed*
cancel:         run-cancelled run-cancelled failed* delivered run-cancelled
hand-over:      delivered delivered delivered delivered run-sealed*
lost:           delivered delivered delivery-unknown* delivered run-sealed*
restart:        run-sealed* run-sealed* run-sealed* delivered run-sealed*
handed-twice:   delivered delivered delivered delivered run-sealed*
unreadable:     failed* failed* delivered delivered failed*
";

const TEXT: &str = "keep the file";

#[derive(Clone, Copy, PartialEq)]
enum Ask {
    TurnEnd,
    SealBeforeRound,
    Seal,
}

/// What the module answers the driver, as the prompt that goes out.
async fn ask(w: &Worker, what: Ask) -> Option<String> {
    let raw = done_raw();
    let classified = classify(&raw);
    let end = TurnEnd {
        n: 1,
        session_id: Some(&w.epoch),
        session: 1,
        raw: &raw,
        classified: &classified,
        files_changed: Some(1),
        interrupted: false,
        engine_working: false,
        time_left: Duration::from_secs(10_000),
        tool_calls: 1,
    };
    let vote = match what {
        Ask::TurnEnd => w.hook.on_turn_end(&end).await,
        Ask::SealBeforeRound => w.hook.on_seal_before_round(&end).await,
        Ask::Seal => w.hook.on_seal(&end).await,
    };
    match vote {
        TurnVote::Prompt(text) => Some(text),
        _ => None,
    }
}

/// Asks as the driver does at the end of its turns, and sends each prompt that comes back, until the module has none.
async fn turns(w: &Worker, asks: &[Ask], got: &mut Vec<String>) {
    for what in asks {
        while let Some(text) = ask(w, *what).await {
            got.push(text.clone());
            w.sent(u32::try_from(got.len()).unwrap() + 1, &text).await;
        }
    }
}

async fn new_engine_session(w: &mut Worker, number: u32) {
    w.epoch = format!("{}-again", w.epoch);
    w.hook.on_event(&Event::SessionStarted(SessionStarted {
        session_id: &w.epoch,
        number,
        response: &json!({}),
        cwd: "/w",
        trigger: None,
    }));
    w.hook.flush().await;
}

/// The message is at `place` when `event` comes, and the run ends: the end the owner reads and the prompts the engines got.
async fn run(place: &str, event: &str, mode: MessageMode) -> (String, usize) {
    let mem = seeded(9_000);
    start_session(&mem, 1).await;
    let mut one = Worker::start(&mem).await;
    let mut got = Vec::new();
    send(&mem, 1, TEXT, mode).await.unwrap();
    if place == "held" {
        new_engine_session(&mut one, 2).await;
    } else if place != "stored" {
        one.hand_out(&mem).await;
    }
    if matches!(place, "claimed" | "in-prompt") {
        let text = ask(&one, Ask::TurnEnd).await.expect("the message goes out");
        if place == "in-prompt" {
            got.push(text.clone());
            one.sent(2, &text).await;
        }
    }
    let done = classify(&done_raw());
    let mut ends = (one, done.clone());
    let mut slice = 1;
    match event {
        "done" => {}
        "review-round" => {
            turns(&ends.0, &[Ask::TurnEnd, Ask::SealBeforeRound], &mut got).await;
            ends.0.sent(9, "review").await;
        }
        "provider-error" => {
            ends.1 = classify(&raw(Watched::Done(Err(AcpError::Closed))));
        }
        "cancel" => {
            let cancel = CloseReason::Cancel;
            mem.ledger().close(RUN, cancel).await.unwrap();
            ends.0.hook.offer_batch(true, Vec::new());
        }
        "restart" => new_engine_session(&mut ends.0, 3).await,
        "handed-twice" => {
            ends.0.hand_out(&mem).await;
            ends.0.hand_out(&mem).await;
        }
        "unreadable" => {
            let (pk, sk) = (keys::run_pk(RUN), keys::message_sk(&mid(1)));
            let mut item = mem.0.msgs.item(&pk, &sk).unwrap();
            item.insert("seq".into(), json!("one"));
            mem.0.msgs.put_raw(item);
        }
        "hand-over" | "lost" => {
            let session = if event == "lost" {
                mem.set_now_ms(T0 + 1_300_000);
                mem.put_snapshot_t(1, HEAD);
                lost()
            } else {
                ends.0.driver_ended();
                ends.0.end(&timed_out()).await;
                handed_over(&mem, 1)
            };
            next_slice(&mem, 1, session).await;
            start_session(&mem, 2).await;
            slice = 2;
            ends.0 = Worker::start(&mem).await;
            if let Some(p) = ends.0.first_prompt().await {
                ends.0.sent(1, &p).await;
                got.push(p);
            }
        }
        other => panic!("{other}"),
    }
    // A provider error and the user's cancel end the run with no further question to the modules.
    if !matches!(event, "provider-error" | "cancel") {
        if place != "stored" {
            ends.0.hand_out(&mem).await;
        }
        turns(&ends.0, &[Ask::TurnEnd, Ask::Seal], &mut got).await;
    }
    ends.0.end(&ends.1).await;
    let mut session = handed_over(&mem, slice);
    session["turn"].as_object_mut().unwrap().remove("handoff");
    let p = plan(&mem, slice, session).await;
    op(
        &mem,
        json!({"op": "finalize", "runId": RUN, "plan": p, "validated": {"pass": true},
            "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096},
            "prLink": {}, "prFailure": {}}),
    )
    .await;
    let card = mem.events_of(EventType::RunCompleted).pop().unwrap();
    let named = card["observations"].as_array().cloned().unwrap_or_default();
    let of = |o: &&Value| o["messageId"] == json!(mid(1));
    let named = named.iter().filter(of).count();
    assert!(named <= 1, "{place}, {event}: {card}");
    let page = mem.ledger().list(RUN).await.unwrap();
    let [m] = page.messages.as_slice() else {
        panic!("{place}, {event}: the owner reads the message once")
    };
    let told = m.reason.map_or(m.state.word(), |r: RejectReason| r.word());
    let star = if named == 1 { "*" } else { "" };
    let sent = got.iter().map(|p| p.matches(TEXT).count()).sum();
    (format!("{told}{star}"), sent)
}

#[tokio::test]
async fn i1525_a_message_at_every_place_ends_once_and_the_card_names_what_no_engine_got() {
    let mut wrong = Vec::new();
    let mut rows = 0;
    for row in TABLE.trim().lines() {
        let (event, ends) = row.split_once(':').unwrap();
        let ends: Vec<&str> = ends.split_whitespace().collect();
        assert_eq!(ends.len(), PLACES.len(), "{event}");
        for (place, want) in PLACES.iter().zip(ends) {
            for mode in [MessageMode::Next, MessageMode::Now] {
                let (told, sent) = run(place, event, mode).await;
                if told != want || sent != usize::from(want == "delivered") {
                    wrong.push(format!(
                        "{place}, {event}, {mode:?}: {told}, sent {sent} times; want {want}"
                    ));
                }
            }
        }
        rows += 1;
    }
    assert_eq!(rows, 9);
    assert!(wrong.is_empty(), "{} cells: {wrong:#?}", wrong.len());
}
