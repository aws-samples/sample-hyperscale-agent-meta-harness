//! `start-session` and the compute choice. The request's `compute` member, the stage policy and the Agent item
//! decide which runtime the session is invoked on; the choice is recorded on the Agent item before the first invoke and a retry reads it back,
//! so no later policy moves a run; an `instances` run claims one of the stage's slots, and a stage without the runtime refuses with the reason.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use dispatcher::ids::runtime_session_id;
use harness_protocol::orchestration::ExecutionEnd;
use run_session::compute::ComputePolicy;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use run_session::run_ended::{RunEnd, reap};
use serde_json::{Value, json};
use support::fakes::*;

async fn start(mem: &Mem) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .unwrap();
    handle(&mem.deps(), &op).await
}

fn seeded(compute: Option<Value>) -> Mem {
    let mem = Mem::default();
    match compute {
        Some(c) => mem.seed_with_members(repo_target(), "p", MODEL, json!({ "compute": c })),
        None => {
            mem.seed(repo_target(), "p", MODEL);
        }
    }
    mem
}

#[tokio::test]
async fn an_absent_member_uses_the_microvm_runtime_under_the_default_policy() {
    let mem = seeded(None);
    mem.instances_stage(ComputePolicy::Microvm, Some(4));
    start(&mem).await.unwrap();
    let targets = mem.invoke_targets();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].0, RUNTIME);
    assert_eq!(
        targets[0].1, "v7",
        "pinned to the version endpoint as before"
    );
    let agent = mem.agent().unwrap();
    assert_eq!(agent.compute.as_deref(), Some("microvm"));
    assert_eq!(agent.capacity_provider_id, None);
    assert_eq!(agent.runtime_arn, RUNTIME);
    assert!(
        mem.slot_calls().is_empty(),
        "a microVM run never counts as an Instances session"
    );
}

#[tokio::test]
async fn instances_in_the_request_uses_the_instances_runtime_and_records_the_choice() {
    let mem = seeded(Some(json!({"mode": "instances"})));
    mem.instances_stage(ComputePolicy::Microvm, None);
    start(&mem).await.unwrap();
    let targets = mem.invoke_targets();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].0, INSTANCES);
    assert_eq!(
        targets[0].1, "DEFAULT",
        "an Instances runtime with no endpoints is invoked at its default endpoint"
    );
    assert_eq!(targets[0].2, runtime_session_id(RUN, "direct", 1));
    let agent = mem.agent().unwrap();
    assert_eq!(agent.compute.as_deref(), Some("instances"));
    assert_eq!(agent.capacity_provider_id.as_deref(), Some(PROVIDER));
    assert_eq!(agent.runtime_arn, INSTANCES);
    assert_eq!(agent.runtime_session_id, targets[0].2);
    assert_eq!(mem.run().runtime_endpoint.as_deref(), Some("DEFAULT"));
}

#[tokio::test]
async fn the_agent_item_is_written_before_the_first_invoke_so_the_choice_is_durable() {
    let mem = seeded(Some(json!({"mode": "instances"})));
    mem.instances_stage(ComputePolicy::Microvm, None);
    mem.fail(
        "invoke",
        RunSessionError::Unavailable("AgentCore 503".into()),
    );
    start(&mem).await.unwrap_err();
    let agent = mem
        .agent()
        .expect("the Agent item exists although the invoke failed");
    assert_eq!(agent.compute.as_deref(), Some("instances"));
    assert_eq!(agent.capacity_provider_id.as_deref(), Some(PROVIDER));
    assert!(mem.invoke_targets().is_empty());
}

#[tokio::test]
async fn an_explicit_microvm_wins_over_an_instances_policy_and_auto_follows_it() {
    for (member, want_arn, want) in [
        (None, INSTANCES, "instances"),
        (Some(json!({"mode": "auto"})), INSTANCES, "instances"),
        (Some(json!({"mode": "microvm"})), RUNTIME, "microvm"),
        (Some(json!({"mode": "instances"})), INSTANCES, "instances"),
    ] {
        let mem = seeded(member.clone());
        mem.instances_stage(ComputePolicy::Instances, None);
        start(&mem).await.unwrap();
        assert_eq!(mem.invoke_targets()[0].0, want_arn, "{member:?}");
        assert_eq!(
            mem.agent().unwrap().compute.as_deref(),
            Some(want),
            "{member:?}"
        );
    }
}

#[tokio::test]
async fn a_stage_without_the_instances_runtime_refuses_with_the_reason_and_starts_nothing() {
    let mem = seeded(Some(json!({"mode": "instances"})));
    mem.capacity_provider(PROVIDER);
    mem.set_compute_stage(run_session::compute::ComputeStage {
        policy: ComputePolicy::Microvm,
        max_active: None,
    });
    let e = start(&mem).await.unwrap_err();
    assert!(matches!(e, RunSessionError::Invalid(_)), "{e:?}");
    assert!(
        e.to_string()
            .contains("the Instances worker runtime is not deployed"),
        "{e}"
    );
    assert!(mem.invoke_targets().is_empty());
    assert!(mem.agent().is_none());
    assert!(mem.slot_calls().is_empty());
}

#[tokio::test]
async fn a_stage_that_names_no_capacity_provider_refuses_by_variable() {
    let mem = seeded(Some(json!({"mode": "instances"})));
    mem.instances_runtime(INSTANCES);
    let e = start(&mem).await.unwrap_err();
    assert!(matches!(e, RunSessionError::Invalid(_)), "{e:?}");
    assert!(
        e.to_string().contains("CAPACITY_PROVIDER_ID_PARAMETER"),
        "{e}"
    );
    assert!(mem.invoke_targets().is_empty() && mem.agent().is_none());
}

#[tokio::test]
async fn a_retry_keeps_the_first_choice_whatever_the_policy_says_now() {
    let mem = seeded(None);
    mem.instances_stage(ComputePolicy::Instances, None);
    mem.fail(
        "invoke",
        RunSessionError::Unavailable("AgentCore 503".into()),
    );
    start(&mem).await.unwrap_err();
    assert_eq!(mem.agent().unwrap().compute.as_deref(), Some("instances"));
    // The policy changes between the attempts (a deploy); the request says nothing, so a fresh choice would now be the microVM.
    mem.instances_stage(ComputePolicy::Microvm, None);
    start(&mem).await.unwrap();
    let targets = mem.invoke_targets();
    assert_eq!(targets.len(), 1, "the failed first attempt sent nothing");
    assert_eq!(
        targets[0].0, INSTANCES,
        "the retry stays on the Instances runtime"
    );
    assert_eq!(mem.agent().unwrap().compute.as_deref(), Some("instances"));
    assert_eq!(
        targets[0].2,
        runtime_session_id(RUN, "direct", 1),
        "the same session id"
    );
}

#[tokio::test]
async fn a_retry_that_moves_to_the_microvm_does_not_reuse_the_default_pin_of_the_instances_runtime()
{
    // Issue 654: the first attempt chose Instances and pinned the run to the Instances runtime's `DEFAULT` endpoint (step 2), then failed before
    // it wrote the Agent item that records the choice (step 5). The retry finds no Agent item and chooses again under the policy of a later
    // deploy (tests/finalize_slots.rs holds that it may), so it runs on the microVM; it invoked the microVM runtime at `DEFAULT`, the pin of the
    // other runtime, past the microVM's `live` endpoint. The retry pins the microVM run to the microVM runtime's own endpoint.
    let mem = seeded(None);
    mem.instances_stage(ComputePolicy::Instances, None);
    mem.fail(
        "encrypt",
        RunSessionError::Unavailable("KMS throttled".into()),
    );
    start(&mem).await.unwrap_err();
    assert_eq!(mem.run().runtime_endpoint.as_deref(), Some("DEFAULT"));
    assert!(
        mem.agent().is_none(),
        "the attempt failed before the Agent item"
    );
    assert!(mem.invoke_targets().is_empty());
    mem.instances_stage(ComputePolicy::Microvm, None);
    start(&mem).await.unwrap();
    let targets = mem.invoke_targets();
    assert_eq!(targets.len(), 1);
    assert_eq!(
        (targets[0].0.as_str(), targets[0].1.as_str()),
        (RUNTIME, "v7"),
        "the microVM run is invoked at the microVM runtime's own pin"
    );
    assert_eq!(mem.agent().unwrap().compute.as_deref(), Some("microvm"));
    assert_eq!(mem.agent().unwrap().runtime_endpoint.as_deref(), Some("v7"));
    assert_eq!(mem.run().runtime_endpoint.as_deref(), Some("v7"));
}

#[tokio::test]
async fn an_instances_runtime_with_a_live_endpoint_is_pinned_like_the_microvm_one() {
    let mem = seeded(Some(json!({"mode": "instances"})));
    mem.instances_stage(ComputePolicy::Microvm, None);
    {
        let mut e = mem.0.instances_endpoints.lock().unwrap();
        for (name, v) in [("live", "3"), ("v3", "3")] {
            e.insert(
                name.into(),
                dispatcher::endpoints::EndpointState {
                    name: name.into(),
                    status: "READY".into(),
                    live_version: Some(v.into()),
                },
            );
        }
    }
    start(&mem).await.unwrap();
    assert_eq!(mem.invoke_targets()[0].1, "v3");
    assert_eq!(mem.run().runtime_endpoint.as_deref(), Some("v3"));
}

#[tokio::test]
async fn the_most_active_sessions_refuses_the_next_instances_run_and_a_repeat_does_not_count_twice()
{
    // Another run holds the only slot.
    let mem = seeded(Some(json!({"mode": "instances"})));
    mem.instances_stage(ComputePolicy::Microvm, Some(1));
    mem.hold_slot("01M4OTHER00000000000000000");
    let e = start(&mem).await.unwrap_err();
    assert!(matches!(e, RunSessionError::Invalid(_)), "{e:?}");
    let text = e.to_string();
    assert!(
        text.contains("most Instances sessions") && text.contains("--compute microvm"),
        "the refusal says what to do: {text}"
    );
    assert!(mem.invoke_targets().is_empty() && mem.agent().is_none());

    // With room, the run takes a slot; a retry of the same run holds one slot only.
    let mem = seeded(Some(json!({"mode": "instances"})));
    mem.instances_stage(ComputePolicy::Microvm, Some(2));
    mem.hold_slot("01M4OTHER00000000000000000");
    mem.fail(
        "invoke",
        RunSessionError::Unavailable("AgentCore 503".into()),
    );
    start(&mem).await.unwrap_err();
    start(&mem).await.unwrap();
    assert_eq!(mem.slot_holders().len(), 2, "{:?}", mem.slot_holders());
    assert!(mem.slot_holders().contains(&RUN.to_string()));
}

#[tokio::test]
async fn a_cap_is_not_asked_for_when_the_stage_sets_none() {
    let mem = seeded(Some(json!({"mode": "instances"})));
    mem.instances_stage(ComputePolicy::Microvm, None);
    start(&mem).await.unwrap();
    assert!(mem.slot_calls().is_empty(), "{:?}", mem.slot_calls());
}

// ---- the capacity provider's id is a parameter of the stage --------------------------------------

#[tokio::test]
async fn the_provider_id_is_read_from_its_parameter_when_an_instances_session_starts_and_recorded_for_the_end()
 {
    let mem = seeded(Some(json!({"mode": "instances"})));
    mem.instances_stage(ComputePolicy::Microvm, None);
    start(&mem).await.unwrap();
    assert_eq!(mem.provider_lookups(), 1);
    assert_eq!(
        mem.agent().unwrap().capacity_provider_id.as_deref(),
        Some(PROVIDER)
    );
    // The end deletes the session under the id that was recorded, whatever the parameter holds by then.
    mem.capacity_provider("ham_other_instances-ZyXwVuTsRq");
    reap(
        &mem.deps(),
        &RunEnd {
            run_id: RUN.into(),
            execution_arn: "arn:aws:states:us-east-1:123456789012:execution:hamh-direct-run:x"
                .into(),
            status: ExecutionEnd::Failed,
            error: Some("States.TaskFailed".into()),
            cause: None,
            stopped_at_ms: Some(1_790_000_600_000),
        },
    )
    .await
    .unwrap();
    assert_eq!(mem.provider_lookups(), 1, "the end reads no parameter");
    assert_eq!(
        mem.provider_deletes(),
        [(PROVIDER.to_string(), runtime_session_id(RUN, "direct", 1))]
    );
}

#[tokio::test]
async fn microvm_runs_never_ask_for_the_provider() {
    for member in [
        None,
        Some(json!({"mode": "microvm"})),
        Some(json!({"mode": "auto"})),
    ] {
        let mem = seeded(member.clone());
        mem.instances_stage(ComputePolicy::Microvm, Some(4));
        start(&mem).await.unwrap();
        assert_eq!(mem.provider_lookups(), 0, "{member:?}");
    }
}

#[tokio::test]
async fn a_provider_parameter_that_is_not_set_up_refuses_with_the_reason_and_starts_nothing() {
    let mem = seeded(Some(json!({"mode": "instances"})));
    mem.instances_runtime(INSTANCES);
    mem.capacity_provider_fails(RunSessionError::Invalid(
        "the Instances capacity provider is not set up: SSM parameter /hamh/direct/instances-capacity-provider-id does not exist".into(),
    ));
    let e = start(&mem).await.unwrap_err();
    assert!(matches!(e, RunSessionError::Invalid(_)), "{e:?}");
    assert!(
        e.to_string().contains("capacity provider is not set up"),
        "{e}"
    );
    assert!(mem.invoke_targets().is_empty() && mem.agent().is_none());
    assert!(mem.slot_calls().is_empty(), "no slot was claimed");
}

#[tokio::test]
async fn a_failed_provider_read_may_pass_so_the_op_is_retried_and_starts_nothing() {
    let mem = seeded(Some(json!({"mode": "instances"})));
    mem.instances_stage(ComputePolicy::Microvm, Some(2));
    mem.capacity_provider_fails(RunSessionError::Unavailable("SSM throttled".into()));
    let e = start(&mem).await.unwrap_err();
    assert!(matches!(e, RunSessionError::Unavailable(_)), "{e:?}");
    assert!(mem.invoke_targets().is_empty() && mem.agent().is_none());
    assert!(mem.slot_calls().is_empty());
    // The parameter is readable at the retry: the run starts.
    mem.capacity_provider(PROVIDER);
    start(&mem).await.unwrap();
    assert_eq!(mem.invoke_targets().len(), 1);
}

// ---- Issue 1247 part B: a run keeps the image of its pin, and the services answer it by that image's row -------------------------

/// A stage whose `live` serves `version`, with `v<version>` READY on it, and whose deploy wrote the protocol parameter of each version
/// in `protocols`.
fn stage_on(mem: &Mem, version: &str, protocols: &[(&str, &str)]) {
    use dispatcher::endpoints::EndpointState;
    let mut eps = mem.0.endpoints.lock().unwrap();
    eps.insert(
        "live".into(),
        EndpointState {
            name: "live".into(),
            status: "READY".into(),
            live_version: Some(version.into()),
        },
    );
    let name = format!("v{version}");
    eps.insert(
        name.clone(),
        EndpointState {
            name,
            status: "READY".into(),
            live_version: Some(version.into()),
        },
    );
    drop(eps);
    for (v, p) in protocols {
        mem.image_protocol(v, p);
    }
}

#[tokio::test]
async fn i1247_a_run_started_after_the_update_pins_v2_with_its_image_protocol_and_a_v1_run_keeps_v1()
 {
    // The new run: `live` serves version 2, `v2` is READY, and the deploy recorded the protocol of each version's image.
    let mem = seeded(None);
    stage_on(&mem, "2", &[("1", "1.81.0"), ("2", "1.83.0")]);
    start(&mem).await.unwrap();
    let run = mem.run();
    assert_eq!(run.runtime_endpoint.as_deref(), Some("v2"));
    assert_eq!(run.runtime_version.as_deref(), Some("2"));
    assert_eq!(
        mem.run_image_protocol().as_deref(),
        Some("1.83.0"),
        "the image protocol of version 2, beside the pin"
    );
    assert_eq!(mem.invoke_targets()[0].1, "v2");
    // A run that pinned v1 before the update keeps calling v1, with the image protocol of version 1, and the services write its Agent
    // item from that image's row.
    let old = seeded(None);
    stage_on(&old, "2", &[("1", "1.81.0"), ("2", "1.83.0")]);
    old.pin_run("v1", "1");
    start(&old).await.unwrap();
    assert_eq!(
        old.invoke_targets()[0].1,
        "v1",
        "a run pinned v1 keeps invoking v1"
    );
    assert_eq!(old.run().runtime_endpoint.as_deref(), Some("v1"));
    assert_eq!(old.run_image_protocol().as_deref(), Some("1.81.0"));
}

#[tokio::test]
async fn i1247_a_live_pin_writes_the_image_protocol_of_the_version_each_session_gets() {
    let mem = seeded(None);
    stage_on(&mem, "2", &[("2", "1.82.0"), ("3", "1.83.0")]);
    mem.pin_run("live", "1");
    start(&mem).await.unwrap();
    assert_eq!(mem.invoke_targets()[0].1, "live");
    assert_eq!(
        mem.run_image_protocol().as_deref(),
        Some("1.82.0"),
        "the version live serves at this session"
    );
}

#[tokio::test]
async fn i1247_no_repair_slice_goes_to_an_image_of_1_80_0_and_the_run_records_the_older_worker_words()
 {
    use harness_protocol::direct::{SecretFinding, s3};
    use run_session::slices::{Restore, RestoreKind, SlicePlan};
    let mem = seeded(None);
    stage_on(&mem, "2", &[("1", "1.80.0"), ("2", "1.83.0")]);
    mem.pin_run("v1", "1");
    start(&mem).await.unwrap();
    assert_eq!(mem.invocations().len(), 1);
    let plan = SlicePlan {
        slice: 2,
        engine_s: 600,
        last: true,
        restore: Restore {
            kind: RestoreKind::Base,
            key: s3::repo_bundle_key(RUN),
            head: Some(HEAD.to_string()),
        },
        recovery: None,
        base_sha: Some(BASE.to_string()),
        sessions_before: 1,
        brief: None,
        secret_findings: vec![SecretFinding {
            rule_id: "generic-api-key".into(),
            path: "docs/a.md".into(),
            line: 3,
            commit: HEAD.into(),
        }],
        secret_findings_left_out: 0,
        report_only: false,
        report_session_ok: false,
        planned_at_ms: T0,
    };
    mem.put_blob(
        &s3::slice_record_key(RUN, 2),
        serde_json::to_vec(&plan).unwrap(),
    );
    let op: Op = serde_json::from_value(
        json!({"op": "start-session", "runId": RUN, "taskToken": "t2", "staged": staged(), "slice": 2}),
    )
    .unwrap();
    let e = handle(&mem.deps(), &op).await.unwrap_err();
    assert!(matches!(e, RunSessionError::Invalid(_)), "{e:?}");
    assert_eq!(
        mem.invocations().len(),
        1,
        "the repair slice is not invoked"
    );
    let sentence = "This run's worker is older than the stage: it cannot take the repair of secret findings. The run goes on without it.";
    assert!(e.to_string().contains(sentence), "{e}");
    let said: Vec<Value> = mem
        .events()
        .into_iter()
        .filter(|(t, p)| t == "run.waiting" && p["kind"] == "older-worker")
        .map(|(_, p)| p)
        .collect();
    assert_eq!(said.len(), 1, "{:?}", mem.event_types());
    assert_eq!(said[0]["text"], sentence);
    assert_eq!(said[0]["imageProtocol"], "1.80.0");
}

#[tokio::test]
async fn i1247_the_repair_slice_goes_to_an_image_whose_protocol_is_not_recorded() {
    use harness_protocol::direct::{SecretFinding, s3};
    use run_session::slices::{Restore, RestoreKind, SlicePlan};
    let mem = seeded(None);
    mem.0.image_protocols.lock().unwrap().clear();
    start(&mem).await.unwrap();
    let plan = SlicePlan {
        slice: 2,
        engine_s: 600,
        last: true,
        restore: Restore {
            kind: RestoreKind::Base,
            key: s3::repo_bundle_key(RUN),
            head: Some(HEAD.to_string()),
        },
        recovery: None,
        base_sha: Some(BASE.to_string()),
        sessions_before: 1,
        brief: None,
        secret_findings: vec![SecretFinding {
            rule_id: "generic-api-key".into(),
            path: "docs/a.md".into(),
            line: 3,
            commit: HEAD.into(),
        }],
        secret_findings_left_out: 0,
        report_only: false,
        report_session_ok: false,
        planned_at_ms: T0,
    };
    mem.put_blob(
        &s3::slice_record_key(RUN, 2),
        serde_json::to_vec(&plan).unwrap(),
    );
    let op: Op = serde_json::from_value(
        json!({"op": "start-session", "runId": RUN, "taskToken": "t2", "staged": staged(), "slice": 2}),
    )
    .unwrap();
    handle(&mem.deps(), &op).await.unwrap();
    assert_eq!(mem.invocations().len(), 2);
    assert!(mem.invocations()[1]["slice"]["secretFindings"].is_array());
}
