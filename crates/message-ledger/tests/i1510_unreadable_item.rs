//! Issue 1510: one stored message item that cannot be read costs that message only. The close of a run, its seals, the user's cancel, a
//! claim, a session report and the list go on with the messages that can be read; the bad one is logged by its key, never by its content,
//! and the list names it as a message that could not be sent.
#![allow(clippy::unwrap_used)]

use crate::support;

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use harness_protocol::messages::{
    Admission, ClaimRefusal, ClaimResponse, MessageState, RejectReason, SealMode, SealResponse,
};
use harness_protocol::store::keys;
use message_ledger::dynamo::DynamoTable;
use message_ledger::{CloseReason, Ledger, ManualClock};
use serde_json::{Value, json};
use support::*;

/// What the bad item holds where a number belongs: serde's own error text would quote it.
const CONTENT: &str = "words-of-the-user";

/// Spoils the stored item of message `n`: its `seq` is no number any more.
fn spoil(r: &Rig, n: u32) {
    let mut i = r
        .table
        .item(&keys::run_pk(RUN), &keys::message_sk(&mid(n)))
        .unwrap();
    i.insert("seq".into(), json!(CONTENT));
    r.table.put_raw(i);
}

/// Session `s1` with messages 1 to 3 waiting and the stored item of message 2 spoiled.
async fn one_bad() -> Rig {
    let r = rig();
    r.session(1, "s1").await;
    for n in 1..=3 {
        r.admit(n, "m").await;
    }
    spoil(&r, 2);
    r
}

async fn both_good_are(r: &Rig, state: MessageState, reason: RejectReason) {
    for n in [1, 3] {
        let v = r.view(n).await;
        assert_eq!((v.state, v.reason), (state, Some(reason)), "{n}");
    }
}

#[tokio::test]
async fn i1510_the_close_of_a_run_settles_the_messages_that_can_be_read() {
    let r = one_bad().await;
    let closed = r.ledger.close(RUN, CloseReason::Finalize).await;
    assert_eq!(closed.map(|c| c.rejected), Ok(2));
    both_good_are(&r, MessageState::Rejected, RejectReason::RunSealed).await;
    // A close that is asked again finds nothing to do and writes nothing.
    let wrote = r.table.stats().committed;
    r.ledger.close(RUN, CloseReason::Finalize).await.unwrap();
    assert_eq!(r.table.stats().committed, wrote);
}

#[tokio::test]
async fn i1510_the_users_cancel_closes_the_run_around_a_bad_item() {
    let r = one_bad().await;
    let closed = r.ledger.close(RUN, CloseReason::Cancel).await;
    assert_eq!(closed.map(|c| c.rejected), Ok(2));
    both_good_are(&r, MessageState::Rejected, RejectReason::RunCancelled).await;
}

#[tokio::test]
async fn i1510_the_terminal_seal_closes_the_run_around_a_bad_item() {
    let r = one_bad().await;
    let sealed = r.ledger.seal(RUN, &gen_(1), "s1", SealMode::Terminal).await;
    assert!(
        matches!(sealed, Ok(SealResponse::Sealed { rejected: 2, .. })),
        "{sealed:?}"
    );
    both_good_are(&r, MessageState::Rejected, RejectReason::RunSealed).await;
}

/// The list the user reads names the bad message, says why it was not sent, and shows the others.
#[tokio::test]
async fn i1510_the_list_names_the_bad_message_beside_the_others() {
    let r = one_bad().await;
    let page = r.ledger.list(RUN).await.expect("the list is answered");
    assert_eq!(page.admission, Admission::Open);
    let state = |n: u32| {
        let id = mid(n);
        let m = page.messages.iter().find(|m| m.message_id == id).unwrap();
        (m.state, m.detail.clone().unwrap_or_default())
    };
    assert_eq!(state(1).0, MessageState::Pending);
    assert_eq!(state(3).0, MessageState::Pending);
    let (bad, detail) = state(2);
    assert_eq!(bad, MessageState::Failed);
    assert!(detail.contains("cannot be read"), "{detail}");
    assert!(!detail.contains(CONTENT), "{detail}");
}

/// A bad item whose stored state still reads `delivered` is not called unsent.
#[tokio::test]
async fn i1510_a_bad_item_keeps_the_end_its_stored_state_names() {
    let r = one_bad().await;
    let sk = keys::message_sk(&mid(2));
    let mut i = r.table.item(&keys::run_pk(RUN), &sk).unwrap();
    i.insert("state".into(), json!("delivered"));
    r.table.put_raw(i);
    let page = r.ledger.list(RUN).await.expect("the list is answered");
    let m = page.messages.iter().find(|m| m.message_id == mid(2));
    let m = m.expect("the bad message is listed");
    assert_eq!((m.state, m.detail.clone()), (MessageState::Delivered, None));
}

/// Point 3: a claim without an id takes the messages that can be read, also when the bad one is first and one message is asked for.
#[tokio::test]
async fn i1510_a_claim_without_an_id_skips_the_bad_item() {
    for (bad, limit, want) in [
        (2, 3, vec![mid(1), mid(3)]),
        (1, 1, vec![mid(2)]),
        (3, 2, vec![mid(1), mid(2)]),
    ] {
        let r = rig();
        r.session(1, "s1").await;
        for n in 1..=3 {
            r.admit(n, "m").await;
        }
        spoil(&r, bad);
        let g = gen_(1);
        let c = r.ledger.claim(RUN, &g, "s1", None, limit, false).await;
        let c = c.unwrap_or_else(|e| panic!("bad {bad}: {e}"));
        assert_eq!(ids(&claimed(c)), want, "bad {bad}");
    }
}

/// A message the worker holds stays held by it when another one it holds went bad, and the claim is answered again.
#[tokio::test]
async fn i1510_a_claim_that_is_asked_again_skips_a_claimed_item_that_went_bad() {
    let r = rig();
    r.session(1, "s1").await;
    for n in 1..=3 {
        r.admit(n, "m").await;
    }
    assert_eq!(claimed(r.claim(1, "s1", 2).await).len(), 2);
    spoil(&r, 1);
    let again = r
        .ledger
        .claim(RUN, &gen_(1), "s1", None, 3, false)
        .await
        .expect("the claim is answered");
    assert_eq!(ids(&claimed(again)), [mid(2)]);
}

/// The worker is told that the bad message is none to send, so the messages behind it in its queue go out.
#[tokio::test]
async fn i1510_a_claim_of_the_bad_message_by_its_id_is_a_refusal_not_a_fault() {
    let r = one_bad().await;
    let id = mid(2);
    let c = r
        .ledger
        .claim(RUN, &gen_(1), "s1", Some(&id), 1, false)
        .await;
    let failed = ClaimResponse::NotPending {
        state: MessageState::Failed,
    };
    assert_eq!(c, Ok(failed));
}

#[tokio::test]
async fn i1510_a_later_session_is_reported_around_a_bad_item() {
    let r = one_bad().await;
    let ack = r.ledger.report_session(RUN, &gen_(1), "s2", 2).await;
    assert_eq!(ack.map(|a| a.held), Ok(2));
}

/// The child of the test below: what a claim and a close print about a bad item.
#[tokio::test]
async fn i1510_child_a_claim_and_a_close_meet_a_bad_item() {
    let r = one_bad().await;
    let _ = r.ledger.claim(RUN, &gen_(1), "s1", None, 1, false).await;
    let _ = r.ledger.close(RUN, CloseReason::Finalize).await;
    if let Err(e) = r.ledger.get_message(RUN, &mid(2)).await {
        println!("{}", json!({"asked": e.to_string()}));
    }
}

#[test]
fn i1510_a_bad_item_is_logged_by_its_key_and_never_by_its_content() {
    let name = "i1510_unreadable_item::i1510_child_a_claim_and_a_close_meet_a_bad_item";
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("1 passed"), "the child ran: {stdout}");
    let lines: Vec<Value> = stdout
        .lines()
        .filter_map(|l| {
            l.find('{')
                .and_then(|i| serde_json::from_str::<Value>(&l[i..]).ok())
        })
        .collect();
    let key = format!("{}/{}", keys::run_pk(RUN), keys::message_sk(&mid(2)));
    let logged = lines
        .iter()
        .filter(|v| v["warning"] == json!("message-item-unreadable") && v["key"] == json!(key));
    assert_eq!(logged.count(), 2, "one line a call: {stdout}");
    let asked = lines.iter().find_map(|v| v["asked"].as_str()).unwrap();
    assert!(asked.contains(&mid(2)), "{asked}");
    assert!(!stdout.contains(CONTENT), "{stdout}");
}

/// The real table: an item with an attribute no JSON value holds (a binary one) is one bad item of the query, not the end of the query.
#[tokio::test]
async fn i1510_an_item_the_real_table_cannot_convert_is_one_bad_item() {
    let (pk, sk) = (keys::run_pk(RUN), keys::message_sk(&mid(1)));
    let ctl = json!({"Item": {"PK": {"S": pk}, "SK": {"S": keys::MESSAGE_CTL}, "runId": {"S": RUN}, "version": {"N": "1"},
        "admission": {"S": "open"}, "epochNo": {"N": "0"}, "seq": {"N": "1"}, "bytesTotal": {"N": "1"}, "rateMinute": {"N": "0"},
        "rateCount": {"N": "0"}, "open": {"L": []}}});
    let items = json!({"Count": 1, "ScannedCount": 1, "Items": [{"PK": {"S": pk}, "SK": {"S": sk}, "text": {"B": "AAEC"}}]});
    let events = [ctl, items].map(|body| {
        ReplayEvent::new(
            http::Request::builder()
                .uri("https://example.invalid/")
                .body(SdkBody::empty())
                .unwrap(),
            http::Response::builder()
                .status(200)
                .header("content-type", "application/x-amz-json-1.0")
                .body(SdkBody::from(body.to_string()))
                .unwrap(),
        )
    });
    use aws_sdk_dynamodb as sdk;
    let client = sdk::Client::from_conf(
        sdk::Config::builder()
            .behavior_version_latest()
            .region(sdk::config::Region::new("us-east-1"))
            .credentials_provider(sdk::config::Credentials::for_tests())
            .retry_config(sdk::config::retry::RetryConfig::disabled())
            .http_client(StaticReplayClient::new(Vec::from(events)))
            .build(),
    );
    let ledger = Ledger::with_clock(
        DynamoTable::new(client, "hamh-direct-harness"),
        ManualClock::at(T0),
    );
    let page = ledger.list(RUN).await.expect("the list is answered");
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].message_id, mid(1));
    assert_eq!(page.messages[0].state, MessageState::Failed);
}

/// A worker had taken the message, and the part of its item that cannot be read is the state: the list does not say that it was not sent,
/// before the run is closed and after.
#[tokio::test]
async fn i1510_a_bad_item_a_worker_had_taken_may_have_been_delivered() {
    let r = rig();
    r.session(1, "s1").await;
    r.admit(1, "m").await;
    claimed(r.claim(1, "s1", 1).await);
    let sk = keys::message_sk(&mid(1));
    let mut i = r.table.item(&keys::run_pk(RUN), &sk).unwrap();
    i.insert("state".into(), json!(7));
    r.table.put_raw(i);
    let before = r.ledger.list(RUN).await.unwrap().messages[0].state;
    assert_eq!(before, MessageState::Dispatching);
    r.ledger.close(RUN, CloseReason::Finalize).await.unwrap();
    let after = r.ledger.list(RUN).await.unwrap().messages[0].state;
    assert_eq!(after, MessageState::DeliveryUnknown);
}

/// What stays: a normal seal waits for a message that can go out, and a bad one alone does not hold it.
#[tokio::test]
async fn i1510_a_normal_seal_does_not_wait_for_a_message_that_can_never_go_out() {
    let r = one_bad().await;
    let g = gen_(1);
    let seal = || r.ledger.seal(RUN, &g, "s1", SealMode::Normal);
    let Ok(SealResponse::Pending { messages }) = seal().await else {
        panic!("two messages can still go out");
    };
    let waits: Vec<String> = messages.into_iter().map(|m| m.message_id).collect();
    assert_eq!(waits, [mid(1), mid(3)]);
    for n in [1, 3] {
        r.ledger.withdraw(RUN, &mid(n)).await.unwrap();
    }
    let sealed = seal().await;
    assert!(
        matches!(sealed, Ok(SealResponse::Sealed { .. })),
        "{sealed:?}"
    );
}

/// The part that cannot be read is who had taken the message, and no session holds the run: nobody sends it any more, so it is not shown as
/// being taken now.
#[tokio::test]
async fn i1510_a_taken_bad_item_that_names_no_worker_is_not_shown_as_being_taken() {
    let r = rig();
    r.admit(1, "m").await;
    let sk = keys::message_sk(&mid(1));
    let mut i = r.table.item(&keys::run_pk(RUN), &sk).unwrap();
    i.insert("state".into(), json!("dispatching"));
    i.insert("claimedBy".into(), json!(7));
    r.table.put_raw(i);
    let state = r.ledger.list(RUN).await.unwrap().messages[0].state;
    assert_eq!(state, MessageState::DeliveryUnknown);
}

/// Issue 1541: a waiting message that can be read and that the list lost is no bad item: the claim does not call it unreadable. It cannot go out
/// in this session, so a claim that names it is a refusal with the state it has, no fault that is asked again while the message behind it waits.
#[tokio::test]
async fn i1541_a_readable_message_the_list_does_not_name_is_not_called_unreadable() {
    let r = rig();
    r.session(1, "s1").await;
    for n in 1..=2 {
        r.admit(n, "m").await;
    }
    let mut ctl = r.table.item(&keys::run_pk(RUN), keys::MESSAGE_CTL).unwrap();
    ctl["open"].as_array_mut().unwrap().remove(0);
    r.table.put_raw(ctl);
    let (g, lost, behind) = (gen_(1), mid(1), mid(2));
    let claim = |id| r.ledger.claim(RUN, &g, "s1", Some(id), 1, false);
    let state = MessageState::Pending;
    assert_eq!(claim(&lost).await, Ok(ClaimResponse::NotPending { state }));
    assert_eq!(ids(&claimed(claim(&behind).await.unwrap())), [behind]);
}

/// Issue 1541: on a closed run the answer stays that the run takes no claim, also for a message the list lost.
#[tokio::test]
async fn i1541_a_lost_message_of_a_closed_run_is_refused_for_the_close() {
    let r = rig();
    r.session(1, "s1").await;
    r.admit(1, "m").await;
    let mut ctl = r.table.item(&keys::run_pk(RUN), keys::MESSAGE_CTL).unwrap();
    ctl.insert("open".into(), json!([]));
    r.table.put_raw(ctl);
    r.ledger.close(RUN, CloseReason::Cancel).await.unwrap();
    let (g, lost) = (gen_(1), mid(1));
    let c = r.ledger.claim(RUN, &g, "s1", Some(&lost), 1, false).await;
    let reason = ClaimRefusal::AdmissionClosed;
    assert_eq!(c, Ok(ClaimResponse::Refused { reason }));
}
