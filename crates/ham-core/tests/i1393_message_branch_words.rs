//! Protocol 1.90.0 (issue 1393): what `ham` itself decides about a message that brings in a branch, before anything is sent
//! and after the stage answered. `ham say` takes `--fetch-branch` once and never with `--request` (a branch goes with a message, not an
//! answer); the line it rebuilds names the branch again; a name the start's check refuses is refused in its words; and the stage of a
//! branch staged off the request path is said in one line (`messages::stage_words`).
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::messages::{plain, stage_words, with_fetch_branch};
use harness_protocol::messages::{FetchStageState, MessageFetchStage, MessageMode};

#[test]
fn int_p190_566fix_fetch_branch_is_taken_once_and_never_with_request() {
    let twice = parse(&[
        "say",
        "R1",
        "go",
        "--fetch-branch",
        "a",
        "--fetch-branch",
        "b",
    ]);
    assert_eq!(
        twice.unwrap_err().to_string(),
        "usage: --fetch-branch is given twice for ham say"
    );
    let answer = parse(&["say", "R1", "go", "--fetch-branch", "a", "--request", "Q1"]);
    assert!(
        answer
            .unwrap_err()
            .to_string()
            .contains("--fetch-branch sends a message that brings in a branch"),
    );
    let inv = parse(&["say", "R1", "go", "--fetch-branch", "feature/x", "--now"]).unwrap();
    match &inv.command {
        Command::Say {
            fetch_branch, now, ..
        } => {
            assert_eq!(fetch_branch.as_deref(), Some("feature/x"));
            assert!(*now);
        }
        other => panic!("{other:?}"),
    }
    let argv = inv.to_argv();
    let at = argv.iter().position(|a| a == "--fetch-branch").unwrap();
    assert_eq!(argv[at + 1], "feature/x");
    assert_eq!(parse(&argv).unwrap(), inv);
}

#[test]
fn int_p190_566fix_a_name_that_is_no_branch_is_refused_before_anything_is_sent() {
    let request = || plain("01M5A2R7K3C9XJ4D8E6F000001".into(), "go", MessageMode::Next);
    let e = with_fetch_branch(request(), "a..b").unwrap_err();
    assert!(e.contains("a..b"), "{e}");
    assert_eq!(
        with_fetch_branch(request(), "main")
            .unwrap()
            .fetch_branch
            .as_deref(),
        Some("main")
    );
}

#[test]
fn int_p190_566fix_the_stage_of_a_branch_is_said_in_one_line() {
    let stage = |state, detail: Option<&str>| MessageFetchStage {
        branch: "feature".into(),
        key: "runs/R/input/fetch/m-M.bundle".into(),
        state,
        detail: detail.map(str::to_string),
    };
    assert_eq!(
        stage_words(&stage(FetchStageState::Pending, None)),
        "branch feature is being staged; the session gets it as origin/feature before the text"
    );
    assert_eq!(
        stage_words(&stage(FetchStageState::Ready, None)),
        "branch feature is staged"
    );
    let failed = stage_words(&stage(
        FetchStageState::Failed,
        Some("the repo-gateway could not be asked\nto stage it"),
    ));
    assert_eq!(
        failed,
        "branch feature was not staged (the repo-gateway could not be asked to stage it); the text goes without it"
    );
    assert!(!failed.contains('\n'));
}

/// Protocol 1.90.0 (issue 1393): what became of the branch of a message follows the words of its state: `branch <b> was staged` for a ready
/// stage and `branch <b> was not staged (<why>)` for a failed one; a pending stage and a message with no branch add nothing there. The JSON of
/// a message carries the stage as it is stored.
#[test]
fn int_p190_566fixfix_the_words_of_a_message_follow_the_stage_result() {
    use ham_core::messages::{shown_json, shown_line, with_stage};
    use harness_protocol::messages::MessageView;
    let key = "runs/r/input/fetch/m-01M5A2R7K3C9XJ4D8E6FM00001.bundle";
    let view = |stage: serde_json::Value| -> MessageView {
        let mut v = serde_json::json!({
            "messageId": "01M5A2R7K3C9XJ4D8E6FM00001", "seq": 1, "mode": "next", "state": "delivered", "deliveredTurn": 2,
            "text": "go", "epochNo": 1, "acceptedAt": "2026-12-18T10:00:00Z", "updatedAt": "2026-12-18T10:00:00Z"
        });
        if !stage.is_null() {
            v["fetchStage"] = stage;
        }
        serde_json::from_value(v).unwrap()
    };
    let none = view(serde_json::Value::Null);
    assert_eq!(
        shown_line(None, &none, 1, None),
        "delivered in turn 2",
        "a message with no branch keeps its words"
    );
    assert!(shown_json(None, &none, 1, None).get("fetchStage").is_none());
    let ready = view(serde_json::json!({"branch": "feature", "key": key, "state": "ready"}));
    assert_eq!(
        shown_line(None, &ready, 1, None),
        "delivered in turn 2; branch feature was staged"
    );
    let failed = view(
        serde_json::json!({"branch": "feature", "key": key, "state": "failed", "detail": "feature does not exist in cc:x"}),
    );
    assert_eq!(
        shown_line(None, &failed, 1, None),
        "delivered in turn 2; branch feature was not staged (feature does not exist in cc:x)"
    );
    let j = shown_json(None, &failed, 1, None);
    assert_eq!(j["fetchStage"]["state"], "failed");
    assert_eq!(j["fetchStage"]["detail"], "feature does not exist in cc:x");
    let pending = view(serde_json::json!({"branch": "feature", "key": key, "state": "pending"}));
    assert_eq!(with_stage(&pending, "waiting".into()), "waiting");
}
