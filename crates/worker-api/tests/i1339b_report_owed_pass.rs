//! Issue 1339 (done-when 2): worker-api passes the turn-complete member `reportOwed` to the run's state whole, as it passes `handoff`: run-session
//! reads it from `$.session.turn` to start the report session. worker-api reads the request with the protocol's type and writes it back with
//! serde, so the member arrives as the worker sent it, and a turn-complete without it reaches the state without it.
#![allow(clippy::unwrap_used)]

use crate::handler::{
    deps, direct_complete_body, direct_post, keyed_store, run_key, sent_to_step_functions, with_key,
};
use worker_api::handler::handle;

#[tokio::test]
async fn i1339b_a_turn_complete_that_owes_the_report_reaches_the_state_with_the_member() {
    let mut body: serde_json::Value = serde_json::from_str(&direct_complete_body()).unwrap();
    body["reportOwed"] = serde_json::json!(true);
    let d = deps(keyed_store());
    let resp = handle(
        with_key(
            direct_post("/internal/turn-complete", body.to_string()),
            Some(&run_key()),
        ),
        &d,
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    assert_eq!(sent_to_step_functions(&d).report_owed, Some(true));
    // A turn-complete of protocol 1.89.0 reaches the state without the member.
    let d = deps(keyed_store());
    let resp = handle(
        with_key(
            direct_post("/internal/turn-complete", direct_complete_body()),
            Some(&run_key()),
        ),
        &d,
    )
    .await;
    assert_eq!(resp.status, 200, "{}", resp.body);
    let sent = sent_to_step_functions(&d);
    assert_eq!(sent.report_owed, None);
    let wire = serde_json::to_value(&sent).unwrap();
    assert!(wire.get("reportOwed").is_none(), "{wire}");
}
