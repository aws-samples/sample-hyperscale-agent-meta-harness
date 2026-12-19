//! Protocol 1.90.0 (issue 1393): the stage result reaches the user. A message that brings in a branch has its stage in the ledger: pending until
//! agentd tells what became of it (the outcome `fetch-staged`), then ready or failed with the reason. `ham say <runId> --status` (text and
//! `--json`) shows it beside the message's own state, and so do the lines of `ham watch` and `ham runs --json` (`shown_line`, `shown_json`).
//!
//! The binary runs against the local `/v1` API, which runs the real control-api handler and the real message ledger.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chatfx;
#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::tui::Msg;
use harness_protocol::messages::{
    ClaimResponse, FetchStageState, MessageFetchStage, MessageOutcome, SendMessageRequest,
};
use home::{ham, home, new_run, text};
use message_ledger::Ledger;
use serde_json::{Value, json};
use support::Fake;

const PRINCIPAL: &str = "arn:aws:iam::000000000000:user/test";
const GENERATION: &str = "01M9P0A1B2C3D4E5F6G7H8J9KM";
const EPOCH: &str = "sess-1";
const M_READY: &str = "01M9P0G1B2C3D4E5F6G7H8J9KN";
const M_FAILED: &str = "01M9P0G1B2C3D4E5F6G7H8J9KP";
const WHY: &str = "feature does not exist in cc:hamh-e2e-hamh";

/// A working run with two messages that bring in a branch, both delivered in turn 2; agentd told the ledger the first stage ready and the
/// second failed with `WHY`.
async fn run_with_two_stages(fake: &Fake) -> String {
    let run = new_run(fake, "int-p190-566fixfix-stage").await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    fake.mem.enable_messages(&run);
    let l = Ledger::new(fake.mem.msgs.clone());
    l.report_session(&run, GENERATION, EPOCH, 1).await.unwrap();
    for (id, state, detail) in [
        (M_READY, FetchStageState::Ready, None),
        (M_FAILED, FetchStageState::Failed, Some(WHY.to_string())),
    ] {
        let req: SendMessageRequest = serde_json::from_value(json!({
            "messageId": id, "text": "merge origin/feature into the work", "mode": "next", "fetchBranch": "feature"
        }))
        .unwrap();
        let stage = MessageFetchStage {
            branch: "feature".into(),
            key: format!("runs/{run}/input/fetch/m-{id}.bundle"),
            state: FetchStageState::Pending,
            detail: None,
        };
        l.admit_with_stage(&run, PRINCIPAL, &req, None, Some(stage))
            .await
            .unwrap();
        let attempt = match l
            .claim(&run, GENERATION, EPOCH, Some(id), 1, false)
            .await
            .unwrap()
        {
            ClaimResponse::Claimed { messages, .. } => messages[0].attempt,
            other => panic!("{other:?}"),
        };
        l.outcome(
            &run,
            GENERATION,
            EPOCH,
            id,
            attempt,
            &MessageOutcome::FetchStaged { state, detail },
        )
        .await
        .unwrap();
        l.outcome(
            &run,
            GENERATION,
            EPOCH,
            id,
            attempt,
            &MessageOutcome::Submitted { turn: 2 },
        )
        .await
        .unwrap();
    }
    run
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn int_p190_566fixfix_ham_say_status_shows_what_became_of_the_branch() {
    let fake = Fake::start().await;
    let run = run_with_two_stages(&fake).await;
    let h = home(&fake, "int-p190-566fixfix-status");
    let o = ham(&h, &["say", &run, "--status"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let out = text(&o.stdout);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines,
        [
            format!(
                "message {M_READY} for run {run} is delivered: delivered in turn 2; branch feature was staged"
            ),
            format!(
                "message {M_FAILED} for run {run} is delivered: delivered in turn 2; branch feature was not staged ({WHY})"
            ),
        ],
        "stdout: {out}\nstderr: {}",
        text(&o.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn int_p190_566fixfix_ham_say_status_json_carries_the_stage() {
    let fake = Fake::start().await;
    let run = run_with_two_stages(&fake).await;
    let h = home(&fake, "int-p190-566fixfix-status-json");
    let o = ham(&h, &["say", &run, "--status", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let lines: Vec<Value> = text(&o.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["fetchStage"]["state"], "ready", "{:?}", lines[0]);
    assert_eq!(lines[0]["fetchStage"]["branch"], "feature");
    assert_eq!(lines[1]["fetchStage"]["state"], "failed", "{:?}", lines[1]);
    assert_eq!(lines[1]["fetchStage"]["detail"], WHY);
}

// ---- the messages view of the TUI ---------------------------------------------------------------------------------------------------------

/// A page with one message in `state` that brings in the branch `feature`, its stage in `stage`.
fn page_with_stage(state: &str, stage: Value) -> Msg {
    let page: harness_protocol::messages::MessagesPage = serde_json::from_value(json!({
        "runId": chatfx::RUN, "admission": "open", "epoch": "s-1", "epochNo": 1, "watermark": 1,
        "messages": [{"messageId": "01M5A2R7K3C9XJ4D8E6FM00001", "seq": 1, "mode": "next", "state": state,
                      "text": "Merge origin/feature.", "epoch": "s-1", "epochNo": 1, "acceptedAt": chatfx::T0,
                      "updatedAt": chatfx::T0, "fetchStage": stage}]
    }))
    .unwrap();
    Msg::Ext(ham::tui::ext::Done::Messages {
        run_id: chatfx::RUN.into(),
        result: Ok(page),
    })
}

/// The messages view shows what became of the branch of a message: still being staged while it waits, and, once the ledger holds a result,
/// staged or not staged with the reason. A message that brings in no branch keeps its words.
#[test]
fn int_p190_566fixfix_the_messages_view_shows_what_became_of_the_branch() {
    use chatfx::*;
    let key = "runs/r/input/fetch/m-01M5A2R7K3C9XJ4D8E6FM00001.bundle";
    let mut app = ready(base_events());
    app.update(page_with_stage(
        "pending",
        json!({"branch": "feature", "key": key, "state": "pending"}),
    ));
    assert!(
        screen(&app, 220, 40).contains("branch feature is being staged"),
        "{}",
        screen(&app, 220, 40)
    );
    let mut app = ready(base_events());
    app.update(page_with_stage(
        "pending",
        json!({"branch": "feature", "key": key, "state": "failed", "detail": "feature does not exist in cc:x"}),
    ));
    assert!(
        screen(&app, 220, 40)
            .contains("branch feature was not staged (feature does not exist in cc:x)"),
        "{}",
        screen(&app, 220, 40)
    );
}

/// Issue 1393: the words of a pending stage (`is being staged`, the session gets it before the
/// text) only fit a message that can still go out, one that is pending or dispatching. A withdrawn, held, delivered or rejected row whose
/// stage is still stored pending shows none of them; a row that is pending does.
#[test]
fn int_p190_the_pending_stage_words_are_only_on_a_row_that_can_still_go_out() {
    use chatfx::*;
    let key = "runs/r/input/fetch/m-01M5A2R7K3C9XJ4D8E6FM00001.bundle";
    let pending = json!({"branch": "feature", "key": key, "state": "pending"});
    for state in ["pending", "dispatching"] {
        let mut app = ready(base_events());
        app.update(page_with_stage(state, pending.clone()));
        let s = screen(&app, 220, 40);
        assert!(s.contains("branch feature is being staged"), "{state}: {s}");
    }
    for state in ["withdrawn", "held", "rejected"] {
        let mut app = ready(base_events());
        app.update(page_with_stage(state, pending.clone()));
        let s = screen(&app, 220, 40);
        assert!(!s.contains("is being staged"), "{state}: {s}");
    }
}
