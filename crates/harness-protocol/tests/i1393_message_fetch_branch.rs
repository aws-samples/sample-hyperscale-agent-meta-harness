//! Issue 1393 (protocol 1.90.0): a running session can receive another branch of its own repository. `ham say <runId> '<text>'
//! --fetch-branch <branch>` sends a message with the optional `fetchBranch`; control-api has the repo-gateway stage the branch as
//! `runs/<run>/input/fetch/m-<messageId>.bundle` and stores the message with the staged branch, which the claim hands agentd. The harness
//! control `message.fetch-branch` is what an Agent registers when its agentd takes such a message; the image row of 1.90.0 holds it and
//! the rows before do not. A 1.89.0 body without the member parses, writes back and digests byte for byte as before.

#![allow(clippy::unwrap_used)]

use harness_protocol::image_rows::{ROWS, row_of, this_build};
use harness_protocol::messages::{
    ClaimedMessage, MESSAGE_FETCH_BRANCH_CONTROL, MESSAGE_NEXT_CONTROL, MESSAGE_NOW_CONTROL,
    MessageItem, SendMessageRequest, StagedMessageBranch, validate_send,
};
use serde_json::json;

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

/// A literal 1.89.0 body: no member of 1.90.0.
const BODY_1_89: &str = r#"{"messageId":"01M5A2R7K3C9XJ4D8E6F000001","text":"merge origin/feature next","mode":"next"}"#;

#[test]
fn i1393_a_1_89_0_message_parses_writes_back_and_digests_as_before() {
    let r: SendMessageRequest = serde_json::from_str(BODY_1_89).unwrap();
    assert_eq!(serde_json::to_string(&r).unwrap(), BODY_1_89);
    // The digest of 1.89.0: the head fields and the text, nothing after it.
    use sha2::{Digest, Sha256};
    let canonical = "4:next\n0:\n0:\nmerge origin/feature next";
    let want: String = Sha256::digest(canonical.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(r.payload_sha256(), want);
}

#[test]
fn i1393_the_branch_member_reads_writes_back_and_changes_the_digest() {
    let mut v: serde_json::Value = serde_json::from_str(BODY_1_89).unwrap();
    v["fetchBranch"] = json!("feature");
    let r: SendMessageRequest = serde_json::from_value(v).unwrap();
    assert_eq!(r.fetch_branch.as_deref(), Some("feature"));
    let back = serde_json::to_value(&r).unwrap();
    assert_eq!(back["fetchBranch"], json!("feature"));
    let plain: SendMessageRequest = serde_json::from_str(BODY_1_89).unwrap();
    assert_ne!(r.payload_sha256(), plain.payload_sha256());
    // The branch is held apart from the text: a text that ends like the branch digests otherwise.
    let mut other = plain.clone();
    other.text = format!("{}feature", plain.text);
    assert_ne!(r.payload_sha256(), other.payload_sha256());
    // With a model too, each changes the digest.
    let mut both = r.clone();
    both.model = Some("global.anthropic.claude-sonnet-5-5".into());
    assert_ne!(both.payload_sha256(), r.payload_sha256());
}

#[test]
fn i1393_a_branch_that_is_no_branch_name_is_refused_before_anything_is_read() {
    let mut r: SendMessageRequest = serde_json::from_str(BODY_1_89).unwrap();
    for bad in ["", "-x", "a..b", "refs/tags/v1", "has space"] {
        r.fetch_branch = Some(bad.into());
        assert!(validate_send(&r).is_err(), "{bad:?}");
    }
    r.fetch_branch = Some("refs/heads/feature/x".into());
    assert!(validate_send(&r).is_ok());
}

/// The clone holds `refs/remotes/origin/HEAD`, a symbolic ref to the base branch: a message's branch `HEAD` would be fetched through it
/// over `origin/<base>`, and one inside the folder `HEAD` cannot sit beside it. Both are refused as the start's `--fetch-branch` refuses
/// them (`direct::check_fetch_branches`), with the start's words.
#[test]
fn i1393_a_message_branch_head_or_inside_head_is_refused_as_at_start() {
    let mut r: SendMessageRequest = serde_json::from_str(BODY_1_89).unwrap();
    for head in ["HEAD", "refs/heads/HEAD", "HEAD/x"] {
        r.fetch_branch = Some(head.into());
        let e = validate_send(&r).expect_err(head).to_string();
        let start = harness_protocol::direct::check_fetch_branches(&[head.to_string()])
            .unwrap_err()
            .to_string();
        assert_eq!(e, start, "{head:?}");
    }
}

#[test]
fn i1393_the_claimed_and_stored_message_carry_the_staged_branch_only_when_staged() {
    let staged = StagedMessageBranch {
        branch: "feature".into(),
        git_ref: "refs/heads/feature".into(),
        sha: SHA.into(),
        key: "runs/01K5ZQ4T8M3N6P7R9S0V1W2X3Y/input/fetch/m-01M5A2R7K3C9XJ4D8E6F000001.bundle"
            .into(),
        size_bytes: 1234,
        sha256: "ab".repeat(32),
    };
    let claimed = json!({
        "messageId": "01M5A2R7K3C9XJ4D8E6F000001", "seq": 1, "mode": "next", "epochNo": 1, "attempt": 1,
        "text": "merge origin/feature next", "acceptedAt": "2026-12-16T10:00:00Z"
    });
    let c: ClaimedMessage = serde_json::from_value(claimed.clone()).unwrap();
    assert_eq!(c.fetch_branch, None);
    assert_eq!(
        serde_json::to_value(&c).unwrap(),
        claimed,
        "a 1.89.0 claim writes back unchanged"
    );
    let mut with = claimed.clone();
    with["fetchBranch"] = serde_json::to_value(&staged).unwrap();
    assert_eq!(with["fetchBranch"]["ref"], json!("refs/heads/feature"));
    let c: ClaimedMessage = serde_json::from_value(with).unwrap();
    assert_eq!(c.fetch_branch.as_ref(), Some(&staged));
    let item = json!({
        "runId": "01K5ZQ4T8M3N6P7R9S0V1W2X3Y", "messageId": "01M5A2R7K3C9XJ4D8E6F000001", "seq": 1,
        "principalArn": "arn:aws:sts::123456789012:assumed-role/Admin/me", "text": "merge", "mode": "next", "epochNo": 0,
        "state": "pending", "payloadSha256": "cd", "acceptedAt": "2026-12-16T10:00:00Z", "updatedAt": "2026-12-16T10:00:00Z",
        "history": [], "version": 1, "attempt": 0
    });
    let m: MessageItem = serde_json::from_value(item.clone()).unwrap();
    assert_eq!(m.fetch_branch, None);
    assert_eq!(
        serde_json::to_value(&m).unwrap(),
        item,
        "a 1.89.0 item writes back unchanged"
    );
}

#[test]
fn i1393_the_control_is_in_the_row_of_1_90_0_and_in_no_row_before() {
    assert_eq!(MESSAGE_FETCH_BRANCH_CONTROL, "message.fetch-branch");
    assert_eq!(this_build().protocol, "1.93.0");
    assert_eq!(
        this_build().controls,
        // Issue 1354's `message.check` follows it in the same 1.90.0 row.
        [
            MESSAGE_NEXT_CONTROL,
            MESSAGE_NOW_CONTROL,
            MESSAGE_FETCH_BRANCH_CONTROL,
            harness_protocol::messages::MESSAGE_CHECK_CONTROL
        ]
    );
    // Issue 514 (protocol 1.91.0), issue 1490 (1.92.0) and issue 1375 (1.93.0) keep the controls of 1.90.0.
    for row in ROWS
        .iter()
        .filter(|r| !["1.90.0", "1.91.0", "1.92.0", "1.93.0"].contains(&r.protocol))
    {
        assert!(
            !row.controls.contains(&MESSAGE_FETCH_BRANCH_CONTROL),
            "{}",
            row.protocol
        );
    }
    assert!(
        !row_of("1.89.0")
            .unwrap()
            .controls
            .contains(&MESSAGE_FETCH_BRANCH_CONTROL)
    );
}

#[test]
fn i1393_this_build_registers_the_control() {
    let h = harness_protocol::transcript::HarnessCapabilities::this_build();
    assert!(
        h.controls.iter().any(|c| c == MESSAGE_FETCH_BRANCH_CONTROL),
        "{h:?}"
    );
}
