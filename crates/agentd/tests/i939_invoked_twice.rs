//! Issue 939: a session that is invoked a second time on the same machine goes on numbering its copies after the copies of its
//! first invocation, so that a number names one copy of the run.
//!
//! The real driver in process, the fake engine, a fake AWS whose bucket keeps versions. Session 1 is invoked once and runs to its
//! end, which saves the copy of the end and its record (`.../turns/1/snapshot.json`). The same session is then invoked again on
//! the same machine: it finds the checkout of its first invocation and saves copies of its own under the same key. Every record
//! of the key names another number, and each is larger than the one before.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::s3 as keys;
use harness_protocol::runtime::TurnOutcome;
use serde_json::Value;

/// The numbers of every version of the record of the copies of session 1, oldest first.
fn numbers_of_session_one(d: &Direct) -> Vec<u64> {
    d.aws
        .versions_of(&keys::snapshot_json_key_t(RUN, 1))
        .iter()
        .map(|(_, b)| {
            serde_json::from_slice::<Value>(b).unwrap()["count"]
                .as_u64()
                .unwrap()
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn i939_a_second_invocation_of_a_session_goes_on_from_the_number_of_the_copy_of_the_end() {
    let d = Direct::start(Opts::default()).await;
    let deps = agentd::direct::Deps::default();
    let first = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    assert_eq!(first.outcome, TurnOutcome::Completed, "{first:?}");
    let after_first = numbers_of_session_one(&d);
    assert!(
        !after_first.is_empty(),
        "the first invocation stored no record of a copy"
    );
    std::fs::write(
        d.worktree().join("late.txt"),
        "written before the second invocation\n",
    )
    .unwrap();
    let second = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    // A second invocation ends with an error of its own (the session's summary is in the bucket already); its engine worked.
    assert_eq!(
        second.stop_reason.as_deref(),
        Some("end_turn"),
        "the second invocation did not run its engine: {second:?}"
    );
    let all = numbers_of_session_one(&d);
    assert!(
        all.len() > after_first.len(),
        "the second invocation stored no record of a copy: {all:?}"
    );
    let end_of_first = *after_first.last().unwrap();
    let later = &all[after_first.len()..];
    assert!(
        all.windows(2).all(|w| w[0] < w[1]),
        "a number names more than one copy of the session: the copy of the end of the first invocation is copy \
         {end_of_first}, and the copies of the second invocation are {later:?} (every record: {all:?})"
    );
    assert_eq!(
        later[0],
        end_of_first + 1,
        "the first copy of the second invocation follows the copy of the end of the first: {all:?}"
    );
}
