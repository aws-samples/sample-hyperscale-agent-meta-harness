//! Issue 1525: the driver did not send the prompt the module voted (the model of the session is blocked and no other takes it), and the run goes
//! on with the user's answer. The message never reached the engine, so it goes out at the next turn end, once and before a later one.
#![allow(clippy::unwrap_used)]

use crate::d1354pfix_check_hold::check;
use crate::direct_messages_hardening::Rig;
use crate::direct_messages_world::directive;
use crate::direct_support::{Answer, MODEL};
use crate::i1493_now_message_meets_a_provider_failure::Setup;
use crate::i1493fix_late_hand_out::{message, spec, until};
use agentd::direct::check_hold::CheckHold;
use agentd::direct::hooks::TurnVote;
use agentd::direct::messages::{Mode, State};
use harness_protocol::api::internal::PendingControl;
use harness_protocol::direct::InstructAction;
use std::sync::Arc;
use std::time::Duration;

#[tokio::test]
async fn i1525_a_message_whose_prompt_was_never_sent_goes_out_at_the_next_question() {
    let first = || TurnVote::Prompt("first".into());
    for seal in [false, true] {
        let r = Rig::new().await;
        r.accept("m1", "first", Mode::Next);
        r.hand_out();
        assert_eq!(r.turn_end().await, first());
        r.accept("m2", "second", Mode::Next);
        r.hand_out();
        // The prompt that went out in its place is the user's answer.
        r.sent(2, "s1", "the answer");
        r.replied(2, "s1");
        let vote = if seal {
            r.seal().await
        } else {
            r.turn_end().await
        };
        assert_eq!(vote, first(), "seal {seal}: {:?}", r.store.calls());
        r.sent(3, "s1", "first");
        r.replied(3, "s1");
        assert_eq!(r.turn_end().await, TurnVote::Prompt("second".into()));
        r.sent(4, "s1", "second");
        r.replied(4, "s1");
        assert_eq!(r.turn_end().await, TurnVote::Done);
        assert_eq!(r.seal().await, TurnVote::Done);
        r.hook.close().await;
        assert_eq!(r.store.state("m1"), Some(State::Delivered { turn: 3 }));
        assert_eq!(r.store.state("m2"), Some(State::Delivered { turn: 4 }));
    }
}

/// A `now` message that was claimed meanwhile and found no prompt to interrupt still goes before it.
#[tokio::test]
async fn i1525_a_now_message_goes_before_the_message_whose_prompt_was_never_sent() {
    let r = Rig::new().await;
    r.accept("m1", "first", Mode::Next);
    r.hand_out();
    assert_eq!(r.turn_end().await, TurnVote::Prompt("first".into()));
    r.sent(2, "s1", "the answer");
    r.hook.pretend_prompt_open(true);
    r.accept("m2", "stop", Mode::Now);
    r.hand_out();
    let claimed = || r.store.state("m2") == Some(State::Dispatching);
    for _ in 0..200 {
        if claimed() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(claimed(), "TRIGGER PRESENT: {:?}", r.store.calls());
    r.hook.pretend_prompt_open(false);
    r.replied(2, "s1");
    assert_eq!(r.turn_end().await, TurnVote::Prompt("stop".into()));
    r.sent(3, "s1", "stop");
    r.replied(3, "s1");
    assert_eq!(r.turn_end().await, TurnVote::Prompt("first".into()));
}

/// The whole path in the driver. The content filter blocked the run's model, the user moved the run to another one, and a message asks for the
/// blocked model: its prompt is not sent, the run asks its user again and goes on with the answer. Then the message goes out.
#[tokio::test(flavor = "multi_thread")]
async fn i1525_a_message_that_asks_for_a_blocked_model_goes_out_after_the_users_answer() {
    const SOL: &str = "us.openai.gpt-6.1-sol";
    const BLOCKED: &str = r#"{"message": "Internal error: Model returned no content because the response was blocked by a content filter."}"#;
    let prompt = directive(&format!(r#"{{"error": {BLOCKED}}}"#));
    let mut setup = Setup::new(prompt.clone());
    setup.window = Some(30);
    setup.failover = vec![spec(SOL)];
    let r = setup.rig().await;
    let answers = [
        r#"Use the other model @fake{"work_ms": 3000}"#,
        "Then go on",
    ];
    for (n, text) in (1..).zip(answers) {
        let answer = Answer::new(InstructAction::TryModel).model(SOL).text(text);
        let controls = vec![answer.control()];
        r.d.aws
            .instruct_rule("needs-input", n, "needs-input", controls, 1);
    }
    let run = r.run(Vec::new(), Vec::new());
    let open = || r.engine_log().matches("prompt-open").count() == 2;
    until("the prompt of the answer", 60, open, || r.why()).await;
    r.canceller.deliver(&[PendingControl::SwitchModel {
        message_id: "m1".into(),
        model: MODEL.into(),
    }]);
    let session = r.store.current_epoch().unwrap();
    r.store
        .accept(message("m1", "first", Mode::Next, &session))
        .unwrap();
    r.hook.offer(r.store.handout());
    run.await.unwrap();
    let want = [prompt.as_str(), answers[0], answers[1], "first"];
    assert_eq!(r.d.prompts_received(), want, "{}", r.why());
    assert!(matches!(r.store.state("m1"), Some(State::Delivered { .. })));
}

/// A failed check result whose prompt was not sent goes out too, and the owner is told once what the run did with it.
#[tokio::test]
async fn i1525_a_check_result_whose_prompt_was_never_sent_is_told_once() {
    let r = Rig::new().await;
    r.hook.hold_checks(Arc::new(CheckHold::new(Duration::ZERO)));
    let m = message("m1", "The round failed.", Mode::Next, "s1");
    let head = "a".repeat(40);
    r.store
        .accept_with_check(m, check(&head, "failed"))
        .unwrap();
    r.hand_out();
    let TurnVote::Prompt(first) = r.turn_end().await else {
        panic!("a failed result goes to the engine")
    };
    r.sent(2, "s1", "the answer");
    r.replied(2, "s1");
    assert_eq!(r.turn_end().await, TurnVote::Prompt(first));
    let events = r.rec.drain();
    let told = events
        .iter()
        .filter(|e| format!("{:?}", e.payload).contains("check-result"));
    assert_eq!(told.count(), 1, "{events:#?}");
}

/// A message that brings in a branch: the branch is tried once, and the text goes out again with the same line before it.
#[tokio::test]
async fn i1525_the_branch_of_a_message_whose_prompt_was_never_sent_is_fetched_once() {
    let r = Rig::new().await;
    r.accept("m1", "merge it", Mode::Next);
    let staged = serde_json::json!({"branch": "feature", "ref": "refs/heads/feature", "sha": "a".repeat(40),
        "key": "m-m1.bundle", "sizeBytes": 1, "sha256": ""});
    r.store
        .stage_branch("m1", serde_json::from_value(staged).unwrap());
    r.hand_out();
    let TurnVote::Prompt(first) = r.turn_end().await else {
        panic!("the message goes out")
    };
    assert!(
        first.ends_with("merge it") && first != "merge it",
        "{first}"
    );
    r.sent(2, "s1", "the answer");
    r.replied(2, "s1");
    assert_eq!(r.turn_end().await, TurnVote::Prompt(first));
    let lines = r.log.lines();
    let tried = lines
        .iter()
        .filter(|l| l.contains("branch feature not fetched"));
    assert_eq!(tried.count(), 1, "{lines:#?}");
}
