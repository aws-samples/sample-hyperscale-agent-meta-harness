//! Issue 1354 (protocol 1.90.0): an official check round's result reaches the run that can still fix it, before delivery.
//!
//! * `StartDirectRunRequest.checkWaitS` and `DirectInvocationRequest.checkWaitS`: the most seconds a run waits at its last seal for one check
//!   result from its owner, 1 to `MAX_INPUT_WAIT_S`. Absent means no hold, and the request is byte for byte one of 1.89.0.
//! * `SendMessageRequest.check`, `MessageView.check`, `ClaimedMessage.check` and `MessageItem.check`: the check result a message carries
//!   (`CheckResult`), read leniently. A message without it is byte for byte one of 1.89.0, and so is its payload digest.
//! * The outcome `check-taken` of `MessageOutcome`, the control `message.check` of the 1.90.0 image row, and `DirectSummary.check`.
//!
//! The tests read and write JSON, so that each one fails on the base for the behaviour it names.

#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{
    DirectInvocationRequest, DirectSummary, MAX_INPUT_WAIT_S, validate_direct_invocation,
};
use harness_protocol::image_rows::{row_of, this_build, unread_invocation, unread_request};
use harness_protocol::messages::{
    ClaimedMessage, MAX_MESSAGE_TEXT_BYTES, MessageItem, MessageOutcome, MessageView,
    SendMessageRequest, validate_send,
};
use serde_json::{Value, json};

/// A made-up head of 40 lowercase hex characters.
const HEAD: &str = "3b1f0c9d2e4a6b8c0d1e2f3a4b5c6d7e8f901234";
const TEXT: &str = "Round R-17 failed on the head; fix it.";
const MODEL: &str = "global.anthropic.claude-sonnet-5-5";
const MID: &str = "01M5A2R7K3C9XJ4D8E6F000001";
const SUMMARY_1_89: &str = include_str!("fixtures/i1354-summary-1.89.0.json");

fn merged(mut v: Value, extra: Value) -> Value {
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

fn start(extra: Value) -> Result<StartDirectRunRequest, serde_json::Error> {
    serde_json::from_value(merged(
        json!({"prompt": "Add percent_change(a, b) with tests", "target": {"mode": "repo", "repo": "cc:hamh-e2e-app"}, "model": MODEL}),
        extra,
    ))
}

fn invocation(extra: Value) -> Value {
    let run = "01M5A2R7K3C9XJ4D8E6FQ0WT1N";
    let bucket = "hamh-direct-harness-bucket";
    merged(
        json!({
            "kind": "direct", "runId": run, "agentId": "direct", "turn": 1,
            "runtimeSessionId": format!("{run}-direct-g00000001"),
            "credentials": {"Version": 1, "AccessKeyId": "ASIAEXAMPLEEXAMPLE", "SecretAccessKey": "s", "SessionToken": "t",
                            "Expiration": "2026-11-03T18:10:00Z"},
            "nonce": "n", "internalApiUrl": "https://abc.execute-api.us-east-1.amazonaws.com/direct", "region": "us-east-1",
            "engine": "cline",
            "model": {"id": "us.anthropic.claude-sonnet-5-5", "region": "us-east-1", "contextTokens": 200000,
                      "maxOutputTokens": 64000, "protocol": "converse"},
            "request": {"uri": format!("s3://{bucket}/runs/{run}/input/request.json"), "sha256": "ab".repeat(32)},
            "repo": {"kind": "s3Bundle", "uri": format!("s3://{bucket}/runs/{run}/input/repo.bundle")},
            "timeoutS": 600
        }),
        extra,
    )
}

fn check(outcome: &str) -> Value {
    json!({"roundId": "R-17", "headSha": HEAD, "outcome": outcome, "failingTests": ["scripts.tests.test_x::test_y"],
           "uncoveredLines": ["crates/a/src/lib.rs:12-14"], "logRefs": ["log-17"]})
}

fn send(extra: Value) -> Result<SendMessageRequest, serde_json::Error> {
    serde_json::from_value(merged(
        json!({"messageId": MID, "text": TEXT, "mode": "next"}),
        extra,
    ))
}

/// The sentence `validate_send` gives for a message whose check is `c`.
fn refused(c: &Value) -> String {
    let req = send(json!({ "check": c })).expect("TRIGGER: a message reads check");
    validate_send(&req)
        .expect_err("TRIGGER ABSENT: the check is not refused")
        .to_string()
}

fn summary_1_89() -> Value {
    serde_json::from_str(SUMMARY_1_89).unwrap()
}

// ---- the start member --------------------------------------------------------------------------------------------------------

#[test]
fn i1354_the_start_request_takes_check_wait_s_and_writes_it_back() {
    let r =
        start(json!({"checkWaitS": 7200})).expect("TRIGGER: the start request reads checkWaitS");
    assert_eq!(serde_json::to_value(&r).unwrap()["checkWaitS"], 7200);
}

#[test]
fn i1354_the_invocation_takes_check_wait_s_within_the_longest_run() {
    let ok: DirectInvocationRequest =
        serde_json::from_value(invocation(json!({"checkWaitS": 600})))
            .expect("TRIGGER: the invocation reads checkWaitS");
    assert!(validate_direct_invocation(&ok).is_ok());
    assert_eq!(serde_json::to_value(&ok).unwrap()["checkWaitS"], 600);
    for bad in [0u64, u64::from(MAX_INPUT_WAIT_S) + 1] {
        let r: DirectInvocationRequest =
            serde_json::from_value(invocation(json!({ "checkWaitS": bad }))).unwrap();
        let e = validate_direct_invocation(&r).unwrap_err().to_string();
        assert_eq!(
            e,
            format!("checkWaitS must be 1 to {MAX_INPUT_WAIT_S}"),
            "{bad}"
        );
    }
    let max: DirectInvocationRequest =
        serde_json::from_value(invocation(json!({ "checkWaitS": MAX_INPUT_WAIT_S }))).unwrap();
    assert!(validate_direct_invocation(&max).is_ok());
}

/// Guard: a start without the member is byte for byte one of 1.89.0, and so is an invocation.
#[test]
fn i1354_a_start_and_an_invocation_without_the_member_are_those_of_1_89_0() {
    let body = json!({"prompt": "Add percent_change(a, b) with tests", "target": {"mode": "repo", "repo": "cc:hamh-e2e-app"},
                      "model": MODEL, "rules": [], "inputWaitS": 600});
    let r: StartDirectRunRequest = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(serde_json::to_value(&r).unwrap(), body);
    let inv: DirectInvocationRequest = serde_json::from_value(invocation(json!({}))).unwrap();
    assert_eq!(serde_json::to_value(&inv).unwrap(), invocation(json!({})));
}

#[test]
fn i1354_the_1_89_0_row_does_not_read_check_wait_s_and_the_1_90_0_row_does() {
    let stored =
        json!({"prompt": "p", "target": {"mode": "s3-only"}, "model": MODEL, "checkWaitS": 600});
    let body = invocation(json!({"checkWaitS": 600}));
    let older = row_of("1.89.0").unwrap();
    assert_eq!(unread_request(&stored, older), ["checkWaitS"]);
    assert_eq!(unread_invocation(&body, older), ["checkWaitS"]);
    let newer = row_of("1.90.0").expect("TRIGGER: the table has a row of 1.90.0");
    assert!(unread_request(&stored, newer).is_empty());
    assert!(unread_invocation(&body, newer).is_empty());
    assert_eq!(this_build().protocol, harness_protocol::PROTOCOL_VERSION);
    // A request without the member starts on a 1.89.0 image as on the base.
    let plain = json!({"prompt": "p", "target": {"mode": "s3-only"}, "model": MODEL});
    assert!(unread_request(&plain, older).is_empty());
    assert!(unread_invocation(&invocation(json!({})), older).is_empty());
}

#[test]
fn i1354_the_1_90_0_row_holds_the_check_control_and_the_rows_before_do_not() {
    assert_eq!(
        this_build().controls,
        // Issue 1393's `message.fetch-branch` is in the same 1.90.0 row, before this control.
        [
            "message.next",
            "message.now",
            "message.fetch-branch",
            "message.check"
        ],
        "TRIGGER: this build's agentd takes check results"
    );
    for v in ["1.76.0", "1.85.0", "1.89.0"] {
        assert_eq!(
            row_of(v).unwrap().controls,
            ["message.next", "message.now"],
            "{v}"
        );
    }
}

// ---- the check member --------------------------------------------------------------------------------------------------------

#[test]
fn i1354_a_message_carries_a_check_result_and_writes_it_back_in_the_order_of_the_type() {
    let r = send(json!({"check": check("failed")})).expect("TRIGGER: a message reads check");
    assert!(validate_send(&r).is_ok(), "{:?}", validate_send(&r));
    assert_eq!(serde_json::to_value(&r).unwrap()["check"], check("failed"));
    // Empty lists are left out, and the members are written in the order of the type (the bytes of the type itself, not of a JSON map,
    // whose order depends on serde_json's `preserve_order` feature in the build).
    let lean = send(
        json!({"check": {"roundId": "R-18", "headSha": HEAD, "outcome": "passed", "logRefs": []}}),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_string(lean.check.as_ref().unwrap()).unwrap(),
        format!(r#"{{"roundId":"R-18","headSha":"{HEAD}","outcome":"passed"}}"#)
    );
}

#[test]
fn i1354_each_rule_of_the_check_refuses_in_one_sentence() {
    let base = |extra: Value| {
        merged(
            json!({"roundId": "R-1", "headSha": HEAD, "outcome": "failed"}),
            extra,
        )
    };
    let cases: Vec<(Value, &str)> = vec![
        (base(json!({"roundId": " "})), "roundId"),
        (base(json!({"roundId": "R\u{7}1"})), "roundId"),
        (base(json!({"headSha": HEAD.to_uppercase()})), "headSha"),
        (base(json!({"headSha": &HEAD[..39]})), "headSha"),
        (base(json!({"failingTests": [""]})), "failing test"),
        (base(json!({"failingTests": ["a\nb"]})), "failing test"),
        (base(json!({"logRefs": ["\t"]})), "log reference"),
        (
            base(json!({"uncoveredLines": ["/etc/x.rs:1"]})),
            "uncovered line",
        ),
        (
            base(json!({"uncoveredLines": ["a/../b.rs:1"]})),
            "uncovered line",
        ),
        (
            base(json!({"uncoveredLines": ["a.rs:0"]})),
            "uncovered line",
        ),
        (
            base(json!({"uncoveredLines": ["a.rs:9-3"]})),
            "uncovered line",
        ),
        (base(json!({"uncoveredLines": ["a.rs"]})), "uncovered line"),
        (
            base(json!({"uncoveredLines": ["a.rs:x"]})),
            "uncovered line",
        ),
        (base(json!({"uncoveredLines": [":4"]})), "uncovered line"),
    ];
    for (c, word) in cases {
        let e = refused(&c);
        assert!(e.contains(word), "{c}: {e}");
        assert!(!e.contains('\n') && !e.contains(". "), "one sentence: {e}");
    }
    let ok = send(json!({"check": base(json!({"uncoveredLines": ["a.rs:1", "crates/x/src/y.rs:3-3", "b.rs:4-90"]}))})).unwrap();
    assert!(validate_send(&ok).is_ok(), "{:?}", validate_send(&ok));
}

#[test]
fn i1354_the_text_stays_required_and_the_text_with_its_check_keeps_the_limit_of_a_message() {
    let blank = send(json!({"text": "  ", "check": check("passed")}))
        .expect("TRIGGER: a message reads check");
    assert!(
        validate_send(&blank)
            .unwrap_err()
            .to_string()
            .contains("blank")
    );
    let text = "x".repeat(MAX_MESSAGE_TEXT_BYTES - 10);
    let plain = send(json!({ "text": text })).unwrap();
    assert!(validate_send(&plain).is_ok());
    let both = send(json!({"text": text, "check": check("failed")})).unwrap();
    let e = validate_send(&both).unwrap_err().to_string();
    assert!(
        e.contains("check result") && e.contains(&MAX_MESSAGE_TEXT_BYTES.to_string()),
        "{e}"
    );
}

#[test]
fn i1354_the_payload_digest_changes_only_with_a_check() {
    // Two messages of 1.89.0 keep their digests.
    let plain = send(json!({})).unwrap();
    assert_eq!(
        plain.payload_sha256(),
        "037dbac7971fd8664d6a330994b4db2518c2701d46501462543e2f2f4f819be6"
    );
    let model = send(json!({ "model": MODEL })).unwrap();
    assert_eq!(
        model.payload_sha256(),
        "baaa925f32196d6d34e39ad6c37e8ed169739901a3e894ae7c116572cc71cc23"
    );
    // A check alone and a check with a model differ from both and from each other.
    let checked = send(json!({"check": check("failed")})).expect("TRIGGER: a message reads check");
    assert_eq!(
        checked.payload_sha256(),
        "00d1fd720cdff49208fe2bb70e5cd9d70cc545a975c1f21a3e6a7150e21e129a"
    );
    let both = send(json!({"model": MODEL, "check": check("failed")})).unwrap();
    assert_eq!(
        both.payload_sha256(),
        "3e8aa40de99c521389ce52345291462d4b33811745b70b39a9c5615896ad829a"
    );
    // The retry of the same check is the same payload, whatever order its members came in.
    let reordered = send(json!({"check": {"logRefs": ["log-17"], "outcome": "failed",
        "uncoveredLines": ["crates/a/src/lib.rs:12-14"], "failingTests": ["scripts.tests.test_x::test_y"],
        "headSha": HEAD, "roundId": "R-17"}}))
    .unwrap();
    assert_eq!(reordered.payload_sha256(), checked.payload_sha256());
    let passed = send(json!({"check": check("passed")})).unwrap();
    assert_ne!(passed.payload_sha256(), checked.payload_sha256());
}

#[test]
fn i1354_the_view_the_claim_and_the_item_carry_the_check() {
    let view: MessageView = serde_json::from_value(json!({"messageId": MID, "seq": 1, "mode": "next", "state": "delivered",
        "text": TEXT, "epochNo": 1, "acceptedAt": "2026-12-17T00:00:00Z", "updatedAt": "2026-12-17T00:00:01Z",
        "check": check("passed")}))
    .unwrap();
    assert_eq!(
        serde_json::to_value(&view).unwrap()["check"],
        check("passed"),
        "TRIGGER: the view keeps the check"
    );
    let claimed: ClaimedMessage = serde_json::from_value(json!({"messageId": MID, "seq": 1, "mode": "next", "epochNo": 1,
        "attempt": 1, "text": TEXT, "acceptedAt": "2026-12-17T00:00:00Z", "check": check("failed")}))
    .unwrap();
    assert_eq!(
        serde_json::to_value(&claimed).unwrap()["check"],
        check("failed")
    );
    let item: MessageItem = serde_json::from_value(item_json(Some(check("failed")))).unwrap();
    assert_eq!(
        serde_json::to_value(&item).unwrap()["check"],
        check("failed")
    );
    assert_eq!(
        serde_json::to_value(item.view()).unwrap()["check"],
        check("failed")
    );
}

fn item_json(check: Option<Value>) -> Value {
    let mut v = json!({"runId": "01M4ZHFBV5SDX7J92E6YRH4QTW", "messageId": MID, "seq": 1,
        "principalArn": "arn:aws:sts::000000000000:assumed-role/Admin/me", "text": TEXT, "mode": "next", "epochNo": 1,
        "state": "pending", "attempt": 0, "payloadSha256": "ab".repeat(32), "acceptedAt": "2026-12-17T00:00:00Z",
        "updatedAt": "2026-12-17T00:00:00Z", "history": [], "version": 1});
    if let Some(c) = check {
        v["check"] = c;
    }
    v
}

#[test]
fn i1354_the_outcome_check_taken_is_a_word_of_the_wire() {
    let o: MessageOutcome = serde_json::from_value(json!({"kind": "check-taken"}))
        .expect("TRIGGER: check-taken is an outcome");
    assert_eq!(
        serde_json::to_value(&o).unwrap(),
        json!({"kind": "check-taken"})
    );
}

#[test]
fn i1354_the_summary_names_the_check_of_the_delivered_head() {
    for c in [
        json!({"headSha": HEAD, "state": "passed", "roundId": "R-17", "messageId": MID, "holds": 2}),
        json!({"headSha": HEAD, "state": "failed", "roundId": "R-17", "messageId": MID, "holds": 1}),
        json!({"headSha": HEAD, "state": "none", "holds": 1}),
    ] {
        let mut v = summary_1_89();
        v["check"] = c.clone();
        let s: DirectSummary = serde_json::from_value(v).unwrap();
        assert_eq!(
            serde_json::to_value(&s).unwrap()["check"],
            c,
            "TRIGGER: the summary keeps its check member"
        );
    }
}

/// The maintainers' decision on issue 1354: a result the run refused (`continuation-limit`) is named in `refused`, and a check without it
/// writes back exactly as before.
#[test]
fn i1354_the_check_names_a_refused_result_and_a_check_without_it_is_unchanged() {
    let refused = json!({"headSha": HEAD, "state": "failed", "roundId": "R-17", "messageId": MID, "holds": 1,
        "refused": "continuation-limit"});
    let plain = json!({"headSha": HEAD, "state": "none", "holds": 1});
    for c in [refused, plain.clone()] {
        let mut v = summary_1_89();
        v["check"] = c.clone();
        let s: DirectSummary = serde_json::from_value(v).unwrap();
        assert_eq!(
            serde_json::to_value(&s).unwrap()["check"],
            c,
            "TRIGGER: the check keeps the refusal it names"
        );
    }
    let mut v = summary_1_89();
    v["check"] = plain;
    let s: DirectSummary = serde_json::from_value(v).unwrap();
    assert!(!serde_json::to_string(&s).unwrap().contains("refused"));
}

// ---- 1.89.0 bodies stay byte for byte --------------------------------------------------------------------------------------------

#[test]
fn i1354_the_bodies_of_1_89_0_parse_and_write_back_byte_for_byte() {
    let msg = json!({"messageId": MID, "text": TEXT, "mode": "now", "model": MODEL});
    let r: SendMessageRequest = serde_json::from_value(msg.clone()).unwrap();
    assert_eq!(serde_json::to_value(&r).unwrap(), msg);
    let view = json!({"messageId": MID, "seq": 1, "mode": "next", "state": "delivered", "text": TEXT, "epochNo": 1,
        "deliveredTurn": 2, "acceptedAt": "2026-12-17T00:00:00Z", "updatedAt": "2026-12-17T00:00:01Z"});
    let v: MessageView = serde_json::from_value(view.clone()).unwrap();
    assert_eq!(serde_json::to_value(&v).unwrap(), view);
    let claimed = json!({"messageId": MID, "seq": 1, "mode": "next", "epochNo": 1, "attempt": 1, "text": TEXT,
        "acceptedAt": "2026-12-17T00:00:00Z"});
    let c: ClaimedMessage = serde_json::from_value(claimed.clone()).unwrap();
    assert_eq!(serde_json::to_value(&c).unwrap(), claimed);
    let i: MessageItem = serde_json::from_value(item_json(None)).unwrap();
    assert_eq!(serde_json::to_value(&i).unwrap(), item_json(None));
    let summary: DirectSummary = serde_json::from_value(summary_1_89()).unwrap();
    let back = serde_json::to_string_pretty(&summary).unwrap();
    let want = serde_json::to_string_pretty(&summary_1_89()).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&back).unwrap(),
        serde_json::from_str::<Value>(&want).unwrap()
    );
    assert!(!back.contains("\"check\""), "{back}");
}
