//! Issue 1375: a session was lost, the next one was announced, and its start was refused before any session ran (issue 1402). The refusal is
//! no lost session, so no word about a session tells it. The real ops run here: the event of the delivery that follows says that the run
//! ends, and a reader of the run's events no longer waits for a new session.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct_input::{Follows, SessionWord};
use harness_protocol::target::RunTarget;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

async fn op(mem: &Mem, v: Value) -> Value {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await.unwrap()
}

async fn next_slice(mem: &Mem, n: u32, failure: Value) -> Value {
    let v = json!({"op": "next-slice", "runId": RUN, "staged": staged(), "session": {"turn": {}, "failure": failure},
        "loop": {"slice": n, "lost": 0, "empty": 0, "continue": true, "endReason": null}});
    op(mem, v).await
}

#[tokio::test]
async fn i1375_a_refused_start_after_a_lost_session_tells_that_the_run_ends() {
    let mem = Mem::default();
    mem.set_now_ms(T0);
    mem.set_slice_deadline(600);
    let extra = json!({"maxRunS": 8_000});
    mem.seed_with_members(RunTarget::S3Only, "Add percent_change(a, b)", MODEL, extra);
    let start = json!({"op": "start-session", "runId": RUN, "taskToken": "t1", "staged": staged(), "slice": 1});
    op(&mem, start).await;
    mem.put_snapshot_t(1, HEAD);
    mem.set_now_ms(T0 + 700_000);
    let lost = json!({"Error": "States.HeartbeatTimeout", "Cause": ""});
    assert_eq!(next_slice(&mem, 1, lost).await["continue"], json!(true));
    let word = |mem: &Mem| SessionWord::of(&mem.envelopes()).after(1);
    assert_eq!(word(&mem), Some(Follows::Session), "TRIGGER ABSENT");

    mem.set_now_ms(T0 + 730_000);
    let refused = json!({"Error": "RunSessionInvalid", "Cause": "{\"errorMessage\": \"the runtime refused the request\"}"});
    assert_eq!(
        next_slice(&mem, 2, refused.clone()).await["continue"],
        json!(false)
    );
    let v = json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": {"turn": {}, "failure": refused},
        "loop": {"slice": 2, "lost": 0, "empty": 0, "continue": false, "endReason": null}});
    op(&mem, v).await;
    assert_eq!(word(&mem), Some(Follows::End), "{:?}", mem.events());
    // A repeated plan writes the same events, and no event of a kind that an earlier client does not know.
    let kinds = mem.events().into_iter().map(|(_, v)| v["kind"].clone());
    let known = [json!("session-lost"), json!("artifact-ready"), Value::Null];
    assert!(
        kinds.clone().all(|k| known.contains(&k)),
        "{:?}",
        kinds.collect::<Vec<_>>()
    );
}
