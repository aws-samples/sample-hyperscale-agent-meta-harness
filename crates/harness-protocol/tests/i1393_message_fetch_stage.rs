//! Protocol 1.90.0 (issue 1393): a message's branch is staged off the request path. control-api stores the
//! message with its `fetchStage` pending (the branch and the key the repo-gateway writes) and answers at once; the gateway writes a git bundle
//! at the key, or, when the stage fails, a short text whose first line is `MESSAGE_STAGE_FAILED_HEAD` and whose second names the error. The
//! stored message, the claim, the owner's view (so `ham` shows the pending state) and the send's answer carry the stage; each leaves it out
//! when the message brings in no branch, so a 1.89.0 body writes back byte for byte.
#![allow(clippy::unwrap_used)]

use harness_protocol::messages::{
    ClaimedMessage, FetchStageState, MESSAGE_STAGE_FAILED_HEAD, MessageFetchStage, MessageItem,
    MessageView, SendMessageResponse, stage_failure_text, stage_object_of,
};
use serde_json::json;

const KEY: &str = "runs/01K5ZQ4T8M3N6P7R9S0V1W2X3Y/input/fetch/m-01M5A2R7K3C9XJ4D8E6F000001.bundle";

fn view_1_89() -> serde_json::Value {
    json!({
        "messageId": "01M5A2R7K3C9XJ4D8E6F000001", "seq": 1, "mode": "next", "state": "pending", "text": "merge",
        "epochNo": 0, "acceptedAt": "2026-12-16T10:00:00Z", "updatedAt": "2026-12-16T10:00:00Z"
    })
}

#[test]
fn int_p190_566fix_a_1_89_0_view_and_answer_write_back_unchanged_and_the_stage_is_left_out() {
    let v: MessageView = serde_json::from_value(view_1_89()).unwrap();
    assert_eq!(v.fetch_stage, None);
    assert_eq!(serde_json::to_value(&v).unwrap(), view_1_89());
    let answer = json!({"outcome": "accepted", "message": view_1_89()});
    let a: SendMessageResponse = serde_json::from_value(answer.clone()).unwrap();
    assert_eq!(a.fetch_stage, None);
    assert_eq!(serde_json::to_value(&a).unwrap(), answer);
}

#[test]
fn int_p190_566fix_the_stage_reads_and_writes_on_the_view_the_claim_the_item_and_the_answer() {
    let stage = MessageFetchStage {
        branch: "feature".into(),
        key: KEY.into(),
        state: FetchStageState::Pending,
        detail: None,
    };
    let wire = serde_json::to_value(&stage).unwrap();
    assert_eq!(
        wire,
        json!({"branch": "feature", "key": KEY, "state": "pending"})
    );
    let mut view = view_1_89();
    view["fetchStage"] = wire.clone();
    let v: MessageView = serde_json::from_value(view.clone()).unwrap();
    assert_eq!(v.fetch_stage.as_ref(), Some(&stage));
    assert_eq!(serde_json::to_value(&v).unwrap(), view);
    let claimed = json!({
        "messageId": "01M5A2R7K3C9XJ4D8E6F000001", "seq": 1, "mode": "next", "epochNo": 1, "attempt": 1,
        "text": "merge", "acceptedAt": "2026-12-16T10:00:00Z", "fetchStage": wire.clone()
    });
    let c: ClaimedMessage = serde_json::from_value(claimed.clone()).unwrap();
    assert_eq!(c.fetch_stage.as_ref(), Some(&stage));
    assert_eq!(serde_json::to_value(&c).unwrap(), claimed);
    let item = json!({
        "runId": "01K5ZQ4T8M3N6P7R9S0V1W2X3Y", "messageId": "01M5A2R7K3C9XJ4D8E6F000001", "seq": 1,
        "principalArn": "arn:aws:sts::123456789012:assumed-role/Admin/me", "text": "merge", "mode": "next", "epochNo": 0,
        "state": "pending", "payloadSha256": "cd", "acceptedAt": "2026-12-16T10:00:00Z", "updatedAt": "2026-12-16T10:00:00Z",
        "history": [], "version": 1, "attempt": 0, "fetchStage": wire.clone()
    });
    let m: MessageItem = serde_json::from_value(item.clone()).unwrap();
    assert_eq!(m.fetch_stage.as_ref(), Some(&stage));
    assert_eq!(serde_json::to_value(&m).unwrap(), item);
    assert_eq!(m.view().fetch_stage.as_ref(), Some(&stage));
    let failed = MessageFetchStage {
        state: FetchStageState::Failed,
        detail: Some("the invoke was refused".into()),
        ..stage.clone()
    };
    assert_eq!(serde_json::to_value(&failed).unwrap()["state"], "failed");
    assert_eq!(
        serde_json::to_value(FetchStageState::Ready).unwrap(),
        "ready"
    );
}

#[test]
fn int_p190_566fix_the_gateway_failure_text_reads_back_as_a_failure_and_a_bundle_does_not() {
    let text = stage_failure_text("--fetch-branch feature: feature does not exist in cc:x\nmore");
    assert!(text.starts_with(MESSAGE_STAGE_FAILED_HEAD), "{text}");
    assert_eq!(
        stage_object_of(text.as_bytes()),
        Err("--fetch-branch feature: feature does not exist in cc:x more".to_string())
    );
    assert_eq!(
        stage_object_of(b"# v2 git bundle\n0123 refs/hamh/fetch/m-x\n\nPACK"),
        Ok(())
    );
    // A failure text with no reason still reads as a failure, in one sentence.
    assert!(
        stage_object_of(MESSAGE_STAGE_FAILED_HEAD.as_bytes())
            .unwrap_err()
            .contains("no reason")
    );
}

/// Protocol 1.90.0 (issue 1393): the outcome `fetch-staged` is how agentd tells the ledger what became of the branch it was to bring in: ready
/// when it placed the bundle, failed with the reason when it delivered the failure text. Its wire form names the state and, for a failure, the
/// reason; the other outcomes keep their words.
#[test]
fn int_p190_566fixfix_the_outcome_fetch_staged_has_its_wire_form() {
    use harness_protocol::messages::MessageOutcome;
    let ready = MessageOutcome::FetchStaged {
        state: FetchStageState::Ready,
        detail: None,
    };
    assert_eq!(
        serde_json::to_value(&ready).unwrap(),
        json!({"kind": "fetch-staged", "state": "ready"})
    );
    let failed: MessageOutcome = serde_json::from_value(
        json!({"kind": "fetch-staged", "state": "failed", "detail": "feature does not exist"}),
    )
    .unwrap();
    assert_eq!(
        failed,
        MessageOutcome::FetchStaged {
            state: FetchStageState::Failed,
            detail: Some("feature does not exist".into())
        }
    );
    assert_eq!(
        serde_json::to_value(MessageOutcome::Submitted { turn: 2 }).unwrap(),
        json!({"kind": "submitted", "turn": 2})
    );
}
