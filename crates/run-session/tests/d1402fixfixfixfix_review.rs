//! Issue 1420, the callback pause, fourth round of review: AgentCore's generic "Failed to launch EC2 instance" is a start that did not run
//! for the cause `no EC2 capacity or vCPU limit`, but the reason of a blocked run leads with the capacity sentences only when
//! the words also name capacity or vCPU. A launch that failed for another cause (a subnet, a parameter, a permission) gets no advice to
//! start again later.
#![allow(clippy::unwrap_used)]

use run_session::finalize::{CAPACITY_REASON, blocked_reason};
use run_session::ops::StatesFailure;
use run_session::slices::start_failure;
use serde_json::{Value, json};

fn lambda_failure(message: &str) -> Value {
    json!({
        "Error": "RunSessionUnavailable",
        "Cause": json!({"errorType": "RunSessionUnavailable", "errorMessage": message}).to_string()
    })
}

fn start(message: &str) -> StatesFailure {
    StatesFailure {
        error: Some("RunSessionUnavailable".into()),
        cause: Some(
            json!({"errorMessage": message, "errorType": "RunSessionUnavailable"}).to_string(),
        ),
    }
}

/// AgentCore's launch failure for a cause that is no capacity: a subnet that does not exist.
const LAUNCH_OTHER: &str = "InvokeAgentRuntime: service error: RuntimeClientError: Failed to launch EC2 instance: \
                            The subnet ID 'subnet-0abc' does not exist";
/// The same failure for a capacity cause, in words that no other entry of the capacity words holds.
const LAUNCH_CAPACITY: &str = "InvokeAgentRuntime: service error: RuntimeClientError: Failed to launch EC2 instance: \
                               not enough capacity in the Availability Zone";
/// The same failure for the account's vCPU quota, in words that no other entry holds.
const LAUNCH_VCPU: &str = "InvokeAgentRuntime: service error: RuntimeClientError: Failed to launch EC2 instance: \
                           the vCPU quota of the account is used";

#[test]
fn d1402fixfixfixfix_a_launch_failure_for_another_cause_gets_no_capacity_advice() {
    let reason = blocked_reason(&json!({"failure": lambda_failure(LAUNCH_OTHER)}));
    assert!(
        !reason.starts_with(CAPACITY_REASON),
        "a subnet fault reads as no capacity: {reason}"
    );
    assert!(reason.contains(LAUNCH_OTHER), "{reason}");
    let state = json!({"session": {"failure": lambda_failure(LAUNCH_OTHER)}, "plan": {"result": {"reason": "nothing was delivered"}}});
    let reason = blocked_reason(&state);
    assert!(!reason.starts_with(CAPACITY_REASON), "{reason}");
    // The start that did not run keeps its cause: AgentCore could not launch a machine.
    assert_eq!(
        start_failure(Some(&start(LAUNCH_OTHER))),
        "no EC2 capacity or vCPU limit"
    );
}

#[test]
fn d1402fixfixfixfix_a_launch_failure_that_names_capacity_or_vcpu_gets_the_capacity_advice() {
    for said in [LAUNCH_CAPACITY, LAUNCH_VCPU] {
        let reason = blocked_reason(&json!({"failure": lambda_failure(said)}));
        assert!(reason.starts_with(CAPACITY_REASON), "{reason}");
        assert!(
            reason.ends_with(&format!("The service said: {said}")),
            "{reason}"
        );
        assert_eq!(
            start_failure(Some(&start(said))),
            "no EC2 capacity or vCPU limit"
        );
    }
}
