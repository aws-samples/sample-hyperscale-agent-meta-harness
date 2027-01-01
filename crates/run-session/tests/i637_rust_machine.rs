//! Issue 637: Rust work gets a machine whose disk holds its build output. A run that leaves the machine to the stage (`auto` or no member) goes
//! to an Instances machine when the start commit holds a Cargo.toml or the request's test command runs `cargo`. A stage without such machines,
//! a full stage and a repository that needs containers keep it on the microVM with a warning. An explicit word wins, the entry
//! `no-rust-on-instances` of the request switches the rule off, and every other run stays where it was.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::delivery_common;
use crate::i1515_one_last_event::polls;
#[allow(unused_imports)]
use crate::support;

use delivery::gateway::Gateway;
use delivery::git::Git;
use delivery_common::{
    FakeAllowlist, FakeCodeCommit, LocalRemotes, MemBlobs, publish, tmp, work_repo,
};
use harness_protocol::envelope::EventType;
use run_session::compute::ComputePolicy;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const WARNING: &str = "a Rust build may not fit on the microVM's session storage of about 1 GB, and a session whose disk fills can end without a record of its files";
const OFF: &str = "no-rust-on-instances";

async fn op(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

/// The container signals `prepare` sends the repo-gateway; `null` for none.
async fn asked(mem: &Mem) -> Value {
    let out = op(mem, json!({"op": "prepare", "runId": RUN})).await;
    out.unwrap()["stage"]["containerSignals"].clone()
}

async fn start(mem: &Mem, check: Value) -> Result<Value, RunSessionError> {
    let mut s = staged();
    s["containerCheck"] = check;
    op(
        mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": s}),
    )
    .await
}

/// The gateway's answer for a start commit with a Cargo.toml and no container signal.
fn cargo_toml() -> Value {
    json!({"found": {"signal": "rust-repository", "path": "Cargo.toml"}})
}

/// A run whose stored request holds `members`, on a stage of the microVM policy that has Instances machines, at most one at once.
fn seeded(members: Value) -> Mem {
    let mem = Mem::default();
    mem.seed_with_members(repo_target(), "p", MODEL, members);
    mem.instances_stage(ComputePolicy::Microvm, Some(1));
    mem
}

/// The Instances runtime serves its version 3 at `live` and `v3`.
fn version_3(mem: &Mem) {
    instances_version(mem, "3");
}

fn instances_version(mem: &Mem, version: &str) {
    for name in ["live".to_string(), format!("v{version}")] {
        let state = dispatcher::endpoints::EndpointState {
            name: name.clone(),
            status: "READY".into(),
            live_version: Some(version.into()),
        };
        let mut endpoints = mem.0.instances_endpoints.lock().unwrap();
        endpoints.insert(name, state);
    }
}

/// The runtimes that were invoked.
fn ran_on(mem: &Mem) -> Vec<String> {
    mem.invoke_targets().into_iter().map(|t| t.0).collect()
}

/// The sentences the run's events and its row of the run list say about the machine.
fn said(mem: &Mem) -> (Vec<String>, Option<String>) {
    let events = mem.events_of(EventType::RunWaiting);
    let events = events.iter().filter(|v| v["kind"] == "machine");
    (
        events
            .map(|v| v["text"].as_str().unwrap().to_string())
            .collect(),
        mem.search_item()
            .and_then(|i| i.get("machineReason").cloned()),
    )
}

fn once(sentence: &str) -> (Vec<String>, Option<String>) {
    (vec![sentence.to_string()], Some(sentence.to_string()))
}

#[tokio::test]
async fn i637_the_gateway_is_asked_whether_the_work_is_rust() {
    let word = "rust-repository";
    for (members, want) in [
        (json!({}), json!([word, "default", word])),
        (
            json!({"compute": {"mode": "auto", "containerSignals": ["compose.yml"]}}),
            json!([word, "compose.yml", word]),
        ),
        // The request says that the work is Rust, so only the containers are asked for.
        (json!({"testCommand": "cargo test"}), json!(["default"])),
        // As before: an explicit word, and a run whose rule is off.
        (json!({"compute": {"mode": "microvm"}}), Value::Null),
        (
            json!({"compute": {"mode": "instances"}}),
            json!(["default"]),
        ),
        (
            json!({"compute": {"mode": "auto", "containerSignals": ["default", OFF]}}),
            Value::Null,
        ),
    ] {
        assert_eq!(asked(&seeded(members.clone())).await, want, "{members}");
    }
}

#[tokio::test]
async fn i637_a_rust_repository_runs_on_an_instances_machine_and_the_run_says_why_once() {
    for members in [json!({}), json!({"compute": {"mode": "auto"}})] {
        let mem = seeded(members);
        // The first try fails at the invoke; the second keeps the machine and says nothing more.
        mem.fail("invoke", RunSessionError::Unavailable("503".into()));
        start(&mem, cargo_toml()).await.unwrap_err();
        start(&mem, cargo_toml()).await.unwrap();
        assert_eq!(ran_on(&mem), [INSTANCES]);
        assert_eq!(
            said(&mem),
            once("The session runs on an Instances machine: the repository holds a Cargo.toml.")
        );
    }
}

/// Issue 1502: the Region of the model goes with the run to the Instances machine, and one the model lacks stops it before a machine starts.
#[tokio::test]
async fn i1502_rust_work_calls_its_model_in_the_named_region_on_an_instances_machine() {
    let mem = seeded(json!({"modelRegion": "us-east-1"}));
    start(&mem, cargo_toml()).await.unwrap();
    assert_eq!(ran_on(&mem), [INSTANCES]);
    assert_eq!(mem.invocations()[0]["model"]["region"], "us-east-1");
    let mem = seeded(json!({"modelRegion": "eu-west-1"}));
    let e = start(&mem, cargo_toml()).await.unwrap_err().to_string();
    assert!(e.contains("Region \"eu-west-1\""), "{e}");
    assert!(ran_on(&mem).is_empty());
}

#[tokio::test]
async fn i637_tests_that_call_cargo_are_rust_work_without_a_cargo_toml() {
    let mem = seeded(json!({"testCommand": "setup: npm ci\ncargo nextest run\n"}));
    start(&mem, json!({})).await.unwrap();
    assert_eq!(ran_on(&mem), [INSTANCES]);
    assert_eq!(
        said(&mem),
        once("The session runs on an Instances machine: the test command runs cargo.")
    );
}

#[tokio::test]
async fn i637_a_stage_without_instances_machines_keeps_rust_on_the_microvm_with_the_warning() {
    let mem = Mem::default();
    mem.seed(repo_target(), "p", MODEL);
    start(&mem, cargo_toml()).await.unwrap();
    assert_eq!(ran_on(&mem), [RUNTIME]);
    assert_eq!(
        said(&mem),
        once(&format!(
            "The session runs on the microVM: the Instances worker runtime is not deployed; {WARNING}."
        ))
    );
}

/// The parameter names of the stage stay in the log: the sentence ends where the refusal starts to name them.
#[tokio::test]
async fn i637_a_stage_without_a_capacity_provider_keeps_rust_on_the_microvm_with_the_warning() {
    let mem = seeded(json!({}));
    let why = "the Instances capacity provider is not set up: SSM parameter /hamh/x does not exist";
    mem.capacity_provider_fails(RunSessionError::Invalid(why.into()));
    start(&mem, cargo_toml()).await.unwrap();
    assert_eq!(ran_on(&mem), [RUNTIME]);
    assert_eq!(
        said(&mem),
        once(&format!(
            "The session runs on the microVM: the Instances capacity provider is not set up; {WARNING}."
        ))
    );
    // A lookup that may pass on a retry is no reason for the smaller machine.
    let mem = seeded(json!({}));
    mem.capacity_provider_fails(RunSessionError::Unavailable("throttled".into()));
    start(&mem, cargo_toml()).await.unwrap_err();
    assert!(mem.agent().is_none() && ran_on(&mem).is_empty());
}

#[tokio::test]
async fn i637_a_full_stage_keeps_rust_on_the_microvm_with_the_warning() {
    let mem = seeded(json!({}));
    mem.hold_slot("another-run");
    start(&mem, cargo_toml()).await.unwrap();
    assert_eq!(ran_on(&mem), [RUNTIME]);
    assert_eq!(
        said(&mem),
        once(&format!(
            "The session runs on the microVM: the stage is running the most Instances sessions it allows (1); {WARNING}."
        ))
    );
}

#[tokio::test]
async fn i637_rust_work_that_needs_containers_stays_on_the_microvm_with_the_warning() {
    let hit = |signal| json!({"found": {"signal": signal, "path": "dev/compose.yml"}});
    for (members, signal) in [
        (json!({}), "rust-repository compose.yml"),
        (json!({"testCommand": "cargo test"}), "compose.yml"),
    ] {
        let mem = seeded(members);
        start(&mem, hit(signal)).await.unwrap();
        assert_eq!(ran_on(&mem), [RUNTIME]);
        assert_eq!(
            said(&mem),
            once(&format!(
                "The session runs on the microVM: dev/compose.yml matches the container signal \"compose.yml\"; {WARNING}."
            ))
        );
    }
}

/// The file sent with `--test-command` takes the place of `.ham/test-command` for the run, so a signal about that file reads it too.
#[tokio::test]
async fn i637_a_sent_test_command_that_runs_docker_keeps_the_microvm_with_the_warning() {
    let setup = "setup: docker run -d -p 5432:5432 postgres:16\ncargo test\n";
    let auto = |signals: Value| json!({"mode": "auto", "containerSignals": signals});
    for (members, check, tool) in [
        (json!({"testCommand": setup}), json!({}), "docker"),
        (
            json!({"testCommand": setup, "compute": auto(json!(["go.mod", "default"]))}),
            json!({}),
            "docker",
        ),
        // The Cargo.toml says that the work is Rust, the sent file that it needs containers.
        (
            json!({"testCommand": "docker-compose up -d\nmake test\n"}),
            cargo_toml(),
            "docker-compose",
        ),
    ] {
        let mem = seeded(members.clone());
        start(&mem, check).await.unwrap();
        assert_eq!(ran_on(&mem), [RUNTIME], "{members}");
        assert_eq!(
            said(&mem),
            once(&format!(
                "The session runs on the microVM: the test command matches the container signal \".ham/test-command runs {tool}\"; {WARNING}."
            ))
        );
    }
}

/// What stays: a list without that signal turns it off for the sent file too, a word that only names docker is no command, and an explicit
/// word wins.
#[tokio::test]
async fn i637_a_sent_test_command_without_a_container_signal_changes_no_machine() {
    let docker = "docker run -d postgres:16\ncargo test\n";
    for members in [
        json!({"testCommand": docker, "compute": {"mode": "auto", "containerSignals": []}}),
        json!({"testCommand": "# docker run\ncargo test --test docker_files\n"}),
        json!({"testCommand": docker, "compute": {"mode": "instances"}}),
    ] {
        let mem = seeded(members.clone());
        start(&mem, json!({})).await.unwrap();
        assert_eq!(ran_on(&mem), [INSTANCES], "{members}");
    }
}

/// A user's signal may begin with the letters of the service's word: it is no Rust work, on a stage whose own policy is `instances` too.
#[tokio::test]
async fn i637_a_signal_whose_file_name_begins_with_the_word_is_no_rust_work() {
    for signal in ["rust-repository.yml", "rust-repository contains docker"] {
        let mem = seeded(json!({"compute": {"mode": "auto", "containerSignals": [signal]}}));
        mem.instances_stage(ComputePolicy::Instances, None);
        let hit = json!({"found": {"signal": signal, "path": "rust-repository.yml"}});
        start(&mem, hit).await.unwrap();
        assert_eq!(
            (ran_on(&mem), said(&mem)),
            (vec![RUNTIME.to_string()], (vec![], None)),
            "{signal}"
        );
    }
}

#[tokio::test]
async fn i637_an_explicit_word_and_the_switch_win_over_the_rule() {
    let cargo = |compute: Value| json!({"testCommand": "cargo test", "compute": compute});
    // TRIGGER PRESENT: the same work with no word of its own goes to Instances.
    let mem = seeded(cargo(json!({"mode": "auto"})));
    start(&mem, json!({})).await.unwrap();
    assert_eq!(ran_on(&mem), [INSTANCES]);
    for compute in [
        json!({"mode": "microvm"}),
        json!({"mode": "auto", "containerSignals": ["default", OFF]}),
    ] {
        let mem = seeded(cargo(compute));
        start(&mem, Value::Null).await.unwrap();
        assert_eq!(ran_on(&mem), [RUNTIME]);
        assert_eq!(said(&mem), (vec![], None));
    }
    // An explicit `instances` on a full stage is refused, as before: it never becomes a microVM run.
    let mem = seeded(cargo(json!({"mode": "instances"})));
    mem.hold_slot("another-run");
    let e = start(&mem, json!({})).await.unwrap_err();
    assert!(e.to_string().contains("most Instances sessions"), "{e}");
    assert!(ran_on(&mem).is_empty());
}

/// Guard, green on the base too: a run that is not Rust goes where it went and says nothing.
#[tokio::test]
async fn i637_a_run_that_is_not_rust_stays_where_it_was() {
    for members in [json!({}), json!({"testCommand": "pytest\n# cargo test\n"})] {
        let mem = seeded(members);
        start(&mem, json!({})).await.unwrap();
        assert_eq!(ran_on(&mem), [RUNTIME]);
        assert_eq!(said(&mem), (vec![], None));
        assert!(mem.slot_calls().is_empty());
    }
    // A gateway of an earlier release knows no word: its container signal says nothing about Rust.
    let mem = seeded(json!({}));
    let hit = json!({"found": {"signal": "compose.yml", "path": "compose.yml"}});
    start(&mem, hit).await.unwrap();
    assert_eq!(
        (ran_on(&mem), said(&mem)),
        (vec![RUNTIME.to_string()], (vec![], None))
    );
}

/// The machine is fixed by the first write of the start: a slot that comes free before the retry moves no run.
#[tokio::test]
async fn i637_a_retry_keeps_the_machine_the_first_try_picked() {
    let mem = seeded(json!({}));
    mem.hold_slot("another-run");
    mem.fail("encrypt", RunSessionError::Unavailable("KMS".into()));
    start(&mem, cargo_toml()).await.unwrap_err();
    assert!(mem.agent().is_none());
    mem.0.slots.lock().unwrap().clear();
    start(&mem, cargo_toml()).await.unwrap();
    assert_eq!(ran_on(&mem), [RUNTIME]);
    assert_eq!(mem.run().runtime_endpoint.as_deref(), Some("v7"));
    assert_eq!(mem.slot_holders(), Vec::<String>::new());
    assert_eq!(
        said(&mem),
        once(&format!(
            "The session runs on the microVM: the stage is running the most Instances sessions it allows (1); {WARNING}."
        ))
    );
}

/// Image protocols of the two runtimes: their rows give the worker different controls.
const OLD_IMAGE: &str = "1.80.0";
const NEW_IMAGE: &str = harness_protocol::PROTOCOL_VERSION;

/// What is wrong with a run whose start is over: a machine that its Agent item does not name, a pin or an image of the other runtime, or a
/// sentence that is not said once.
fn faults(mem: &Mem, version: &str) -> Vec<&'static str> {
    let agent = mem.agent().unwrap();
    let own = format!("v{version}");
    let (endpoint, protocol) = match agent.runtime_arn == INSTANCES {
        true => (own.as_str(), NEW_IMAGE),
        false => ("v7", OLD_IMAGE),
    };
    let targets = mem.invoke_targets();
    let here =
        |(arn, at, _): &(String, String, String)| *arn == agent.runtime_arn && at == endpoint;
    let row = harness_protocol::image_rows::row_for(Some(protocol)).unwrap();
    let fine = [
        ("machine", !targets.is_empty() && targets.iter().all(here)),
        ("agent", agent.runtime_endpoint.as_deref() == Some(endpoint)),
        (
            "pin",
            mem.run().runtime_endpoint.as_deref() == Some(endpoint),
        ),
        ("image", agent.harness_controls == row.controls),
        (
            "protocol",
            mem.run_image_protocol().as_deref() == Some(protocol),
        ),
        ("sentence", said(mem).0.len() == 1),
        (
            "a stopped microVM",
            !mem.0
                .stopped_on
                .lock()
                .unwrap()
                .iter()
                .any(|a| a == RUNTIME),
        ),
    ];
    fine.iter()
        .filter(|(_, ok)| !ok)
        .map(|(what, _)| *what)
        .collect()
}

/// Two attempts of one start that overlap, where a slot comes free between them: the first is stopped in front of each of its calls, the second
/// runs from there to each of its own and goes on, or dies there with `dies`, then the first ends. The start is asked again only after an
/// attempt that failed or died, as the machine does. With `moved` the slot is free all the time and the Instances runtime goes to that version
/// between the two.
async fn overlap(version: &str, moved: Option<&str>, dies: bool) {
    let (mut orders, mut wrong) = (0, Vec::new());
    for at in 1.. {
        let mut first_ended = false;
        for then in 1.. {
            let mem = seeded(json!({}));
            instances_version(&mem, version);
            mem.image_protocol("7", OLD_IMAGE);
            for v in [Some(version), moved].into_iter().flatten() {
                mem.image_protocol(&format!("instances/{v}"), NEW_IMAGE);
            }
            if moved.is_none() {
                mem.hold_slot("another-run");
            }
            mem.step_calls();
            let mut first = Box::pin(start(&mem, cargo_toml()));
            let mut second = Box::pin(start(&mem, cargo_toml()));
            first_ended = polls(&mut first, at).await.is_some();
            if first_ended {
                break;
            }
            mem.0.slots.lock().unwrap().clear();
            if let Some(v) = moved {
                instances_version(&mem, v);
            }
            let early = polls(&mut second, then).await;
            let second_ended = early.is_some();
            let mut answers = vec![polls(&mut first, usize::MAX).await.unwrap()];
            answers.extend(early);
            if !second_ended && !dies {
                answers.push(polls(&mut second, usize::MAX).await.unwrap());
            }
            drop((first, second));
            let mut again = answers.len() < 2;
            for e in answers.into_iter().filter_map(Result::err) {
                assert_eq!(e.error_type(), "RunSessionConflict", "{e}");
                again = true;
            }
            if again {
                start(&mem, cargo_toml()).await.unwrap();
            }
            orders += 1;
            let at_moved = |v: &&str| mem.run().runtime_version.as_deref() == Some(*v);
            let faults = faults(&mem, moved.filter(at_moved).unwrap_or(version));
            if !faults.is_empty() {
                wrong.push(format!("first at {at}, second at {then}: {faults:?}"));
            }
            if second_ended {
                break;
            }
        }
        if first_ended {
            break;
        }
    }
    assert!(orders > 50, "{orders} orders");
    assert!(
        wrong.is_empty(),
        "{} of {orders} orders leave a run that is not one machine's: {}",
        wrong.len(),
        wrong[0]
    );
}

#[tokio::test]
async fn i637_two_attempts_that_overlap_start_one_machine() {
    overlap("3", None, false).await;
}

/// Both runtimes serve a version 7, so the two pins read the same and only the machine tells the images apart.
#[tokio::test]
async fn i637_two_attempts_whose_pins_read_the_same_get_the_image_of_their_machine() {
    overlap("7", None, false).await;
}

/// An attempt that dies, or whose next call fails, leaves its pin on the Run item. The next start takes the pin of the machine the run has.
#[tokio::test]
async fn i637_an_attempt_that_dies_beside_another_leaves_no_pin_of_its_machine() {
    overlap("3", None, true).await;
}

/// The Instances runtime goes to a new version between the two: both attempts pick that runtime, at two endpoints.
#[tokio::test]
async fn i637_two_attempts_around_an_update_of_the_runtime_start_one_session() {
    overlap("3", Some("4"), false).await;
}

/// A version whose parameter is gone since the run was pinned: the protocol on the Run item still says what its image reads.
#[tokio::test]
async fn i637_a_retry_without_the_parameter_keeps_the_protocol_of_the_run() {
    let mem = seeded(json!({}));
    instances_version(&mem, "3");
    mem.image_protocol("instances/3", OLD_IMAGE);
    mem.fail("invoke", RunSessionError::Unavailable("503".into()));
    start(&mem, cargo_toml()).await.unwrap_err();
    mem.0.image_protocols.lock().unwrap().clear();
    start(&mem, cargo_toml()).await.unwrap();
    let row = harness_protocol::image_rows::row_for(Some(OLD_IMAGE)).unwrap();
    let unread = harness_protocol::image_rows::unread_invocation(&mem.invocations()[0], row);
    assert_eq!(unread, Vec::<String>::new());
    assert_eq!(mem.run_image_protocol().as_deref(), Some(OLD_IMAGE));
}

/// Guard, green on the base too: a retry of a run that is not Rust keeps the pin and the protocol of its Run item, whatever else says.
#[tokio::test]
async fn i637_a_retry_of_a_run_that_is_not_rust_keeps_the_pin_of_its_run_item() {
    let mem = seeded(json!({}));
    mem.image_protocol("7", OLD_IMAGE);
    mem.fail("invoke", RunSessionError::Unavailable("503".into()));
    start(&mem, json!({})).await.unwrap_err();
    mem.pin_run("v6", "6");
    mem.image_protocol("6", NEW_IMAGE);
    start(&mem, json!({})).await.unwrap();
    assert_eq!(mem.invoke_targets()[0].1, "v6");
    assert_eq!(mem.run_image_protocol().as_deref(), Some(OLD_IMAGE));
}

const NO_CAPACITY: &str =
    "InvokeAgentRuntime: service error: RuntimeClientError: Insufficient EC2 capacity";
const VCPU_LIMIT: &str = "InvokeAgentRuntime: service error: RuntimeClientError: Failed to launch EC2 instance: You have requested more vCPU capacity than your current vCPU limit of 1152";

/// EC2 has no machine for Rust work that named none: the same start goes on to the microVM, like a run of a full stage.
#[tokio::test]
async fn i637_rust_work_without_ec2_capacity_goes_to_the_microvm_with_the_warning() {
    for words in [NO_CAPACITY, VCPU_LIMIT] {
        let mem = seeded(json!({}));
        version_3(&mem);
        mem.image_protocol("7", OLD_IMAGE);
        mem.image_protocol("instances/3", NEW_IMAGE);
        mem.fail("invoke", RunSessionError::Unavailable(words.into()));
        // The microVM's own first call may fail too: the retry stays there.
        mem.fail("invoke", RunSessionError::Unavailable("503".into()));
        start(&mem, cargo_toml()).await.unwrap_err();
        start(&mem, cargo_toml()).await.unwrap();
        assert_eq!(ran_on(&mem), [RUNTIME], "{words}");
        assert_eq!(faults(&mem, "3"), Vec::<&str>::new(), "{words}");
        let agent = mem.agent().unwrap();
        assert_eq!(agent.compute.as_deref(), Some("microvm"));
        assert_eq!(agent.capacity_provider_id, None);
        assert_eq!(mem.slot_holders(), Vec::<String>::new());
        assert!(!mem.provider_deletes().is_empty(), "{words}");
        assert_eq!(
            said(&mem),
            once(&format!(
                "The session runs on the microVM: EC2 has no free capacity for an Instances machine; {WARNING}."
            ))
        );
    }
}

/// The version of the microVM has no recorded protocol: the run keeps none, not the one of the Instances image.
#[tokio::test]
async fn i637_a_run_that_leaves_instances_drops_the_protocol_of_that_image() {
    let mem = seeded(json!({}));
    version_3(&mem);
    mem.0.image_protocols.lock().unwrap().clear();
    mem.image_protocol("instances/3", OLD_IMAGE);
    mem.fail("invoke", RunSessionError::Unavailable(NO_CAPACITY.into()));
    start(&mem, cargo_toml()).await.unwrap();
    assert_eq!(ran_on(&mem), [RUNTIME]);
    assert_eq!(mem.run_image_protocol(), None);
}

/// The start may die in front of any of its calls on the way from one machine to the other; the next one ends on the microVM.
#[tokio::test]
async fn i637_a_start_that_dies_while_it_leaves_instances_ends_on_the_microvm() {
    for at in 1.. {
        let mem = seeded(json!({}));
        version_3(&mem);
        mem.image_protocol("7", OLD_IMAGE);
        mem.image_protocol("instances/3", NEW_IMAGE);
        *mem.0.no_capacity.lock().unwrap() = true;
        mem.step_calls();
        let ended = polls(&mut Box::pin(start(&mem, cargo_toml())), at).await;
        if ended.is_none() {
            start(&mem, cargo_toml()).await.unwrap();
        }
        assert_eq!(ran_on(&mem).last().unwrap(), RUNTIME, "dies at {at}");
        assert_eq!(faults(&mem, "3"), Vec::<&str>::new(), "dies at {at}");
        assert_eq!(mem.slot_holders(), Vec::<String>::new(), "dies at {at}");
        if let Some(answer) = ended {
            answer.unwrap();
            assert!(at > 20, "{at} calls");
            break;
        }
    }
}

/// The first call may fail for another cause and the retry meet the shortage: the run names the machine it got, not the one it left.
#[tokio::test]
async fn i637_a_shortage_at_the_retry_leaves_the_sentence_of_the_microvm_alone() {
    let mem = seeded(json!({}));
    mem.fail("invoke", RunSessionError::Unavailable("503".into()));
    start(&mem, cargo_toml()).await.unwrap_err();
    *mem.0.no_capacity.lock().unwrap() = true;
    start(&mem, cargo_toml()).await.unwrap();
    assert_eq!(ran_on(&mem), [RUNTIME]);
    assert_eq!(
        said(&mem),
        once(&format!(
            "The session runs on the microVM: EC2 has no free capacity for an Instances machine; {WARNING}."
        ))
    );
}

/// Two attempts that overlap while EC2 has no machine, or gets one between the two: one of them leaves the machine, and the run ends on one.
#[tokio::test]
async fn i637_two_attempts_without_ec2_capacity_start_one_machine() {
    for comes_back in [false, true] {
        let (mut orders, mut wrong) = (0, Vec::new());
        for at in 1.. {
            let mut first_ended = false;
            for then in 1.. {
                let mem = seeded(json!({}));
                version_3(&mem);
                mem.image_protocol("7", OLD_IMAGE);
                mem.image_protocol("instances/3", NEW_IMAGE);
                *mem.0.no_capacity.lock().unwrap() = true;
                mem.step_calls();
                let mut first = Box::pin(start(&mem, cargo_toml()));
                let mut second = Box::pin(start(&mem, cargo_toml()));
                first_ended = polls(&mut first, at).await.is_some();
                if first_ended {
                    break;
                }
                *mem.0.no_capacity.lock().unwrap() = !comes_back;
                let early = polls(&mut second, then).await;
                let second_ended = early.is_some();
                let mut answers = vec![polls(&mut first, usize::MAX).await.unwrap()];
                answers.extend(early);
                if !second_ended {
                    answers.push(polls(&mut second, usize::MAX).await.unwrap());
                }
                drop((first, second));
                if answers.iter().any(Result::is_err) {
                    start(&mem, cargo_toml()).await.unwrap();
                }
                orders += 1;
                let mut faults = faults(&mem, "3");
                // A machine that was started and deleted again is no second machine.
                let on = mem.agent().unwrap().runtime_arn;
                let lives = *mem.0.machine_lives.lock().unwrap();
                if ran_on(&mem).contains(&on) && lives == (on == INSTANCES) {
                    faults.retain(|what| *what != "machine");
                }
                if !faults.is_empty() {
                    wrong.push(format!("first at {at}, second at {then}: {faults:?}"));
                }
                if second_ended {
                    break;
                }
            }
            if first_ended {
                break;
            }
        }
        assert!(orders > 50, "{orders} orders");
        assert!(
            wrong.is_empty(),
            "{} of {orders} orders (capacity comes back: {comes_back}) leave a run that is not one machine's: {}",
            wrong.len(),
            wrong.join("\n")
        );
    }
}

/// An attempt that got a machine died, and the one beside it had left for the microVM: the next start ends that machine.
#[tokio::test]
async fn i637_a_start_that_left_instances_ends_the_machine_of_a_dead_attempt() {
    let mem = seeded(json!({}));
    mem.step_calls();
    for calls in 1.. {
        if !ran_on(&mem).is_empty() {
            break;
        }
        let _ = polls(&mut Box::pin(start(&mem, cargo_toml())), calls).await;
    }
    assert!(*mem.0.machine_lives.lock().unwrap());
    let key = format!("runs/{RUN}/slices/machine.json");
    let left = json!({"compute": "microvm", "said": "left"}).to_string();
    mem.0.blobs.lock().unwrap().insert(key, left.into_bytes());
    start(&mem, cargo_toml()).await.unwrap();
    assert_eq!(ran_on(&mem), [INSTANCES, RUNTIME]);
    assert!(!*mem.0.machine_lives.lock().unwrap());
}

/// Another write reaches the Agent item while a start leaves Instances: the item never keeps the machine the run has left.
#[tokio::test]
async fn i637_a_start_that_leaves_instances_does_not_lose_the_agent_item() {
    for at in 1.. {
        let mem = seeded(json!({}));
        version_3(&mem);
        mem.image_protocol("7", OLD_IMAGE);
        mem.image_protocol("instances/3", NEW_IMAGE);
        *mem.0.no_capacity.lock().unwrap() = true;
        mem.step_calls();
        let mut only = Box::pin(start(&mem, cargo_toml()));
        if polls(&mut only, at).await.is_some() {
            assert!(at > 20, "{at} calls");
            break;
        }
        for agent in mem.0.agents.lock().unwrap().values_mut() {
            agent.version += 1;
        }
        if let Err(e) = only.await {
            assert_eq!(e.error_type(), "RunSessionConflict", "{e}");
            start(&mem, cargo_toml()).await.unwrap();
        }
        assert_eq!(faults(&mem, "3"), Vec::<&str>::new(), "write at {at}");
    }
}

/// A start read the pin of the Instances runtime; the attempt beside it moved the run and died before its invoke.
#[tokio::test]
async fn i637_a_start_that_read_the_pin_before_the_run_moved_takes_the_new_one() {
    for more in 1.. {
        let mem = seeded(json!({}));
        version_3(&mem);
        mem.image_protocol("7", OLD_IMAGE);
        mem.image_protocol("instances/3", NEW_IMAGE);
        *mem.0.no_capacity.lock().unwrap() = true;
        mem.step_calls();
        let mut first = Box::pin(start(&mem, cargo_toml()));
        while mem.agent().is_none() {
            assert!(polls(&mut first, 1).await.is_none());
        }
        let mut second = Box::pin(start(&mem, cargo_toml()));
        assert!(polls(&mut second, 2).await.is_none());
        let ended = polls(&mut first, more).await.is_some();
        drop(first);
        if let Err(e) = second.await {
            assert_eq!(e.error_type(), "RunSessionConflict", "{e}");
            start(&mem, cargo_toml()).await.unwrap();
        }
        let mut faults = faults(&mem, "3");
        // The one that died may have been the one to speak.
        faults.retain(|what| ended || *what != "sentence");
        assert_eq!(
            faults,
            Vec::<&str>::new(),
            "the first dies after {more} more"
        );
        if ended {
            break;
        }
    }
}

/// Guard: a run that is not Rust, or that names its machine, neither reads nor writes the record of the machine.
#[tokio::test]
async fn i637_only_the_rule_uses_the_record_of_the_machine() {
    let key = format!("runs/{RUN}/slices/machine.json");
    for (members, check, uses) in [
        (json!({}), cargo_toml(), true),
        (json!({}), json!({}), false),
        (
            json!({"testCommand": "cargo test", "compute": {"mode": "instances"}}),
            json!({}),
            false,
        ),
    ] {
        let mem = seeded(members.clone());
        start(&mem, check.clone()).await.unwrap();
        assert_eq!(mem.blob(&key).is_some(), uses, "{members}");
        let mem = seeded(members.clone());
        mem.0.deny_read.lock().unwrap().insert(key.clone());
        assert_eq!(start(&mem, check).await.is_err(), uses, "{members}");
    }
}

/// What stays: an explicit word is no choice of the rule, and a launch that failed for another cause is no shortage.
#[tokio::test]
async fn i637_only_a_shortage_moves_rust_work_that_named_no_machine() {
    let subnet = "Failed to launch EC2 instance: the subnet has no free addresses";
    for (members, words) in [
        (json!({"compute": {"mode": "instances"}}), NO_CAPACITY),
        (json!({}), subnet),
    ] {
        let mem = seeded(members);
        let check = match words == subnet {
            true => cargo_toml(),
            false => json!({}),
        };
        mem.fail("invoke", RunSessionError::Unavailable(words.into()));
        let e = start(&mem, check.clone()).await.unwrap_err();
        assert!(e.to_string().contains(words), "{e}");
        start(&mem, check).await.unwrap();
        assert_eq!(ran_on(&mem), [INSTANCES], "{words}");
    }
}

/// Point 4 of the issue: a follow-up and the next run of a series follow the rule of a start.
#[tokio::test]
async fn i637_a_follow_up_and_the_next_run_of_a_series_follow_the_rule_of_a_start() {
    let source = "01K5ZQ4T8M3N6P7R9S0V1W2X4Z";
    let mem = seeded(json!({"continueFrom": {"runId": source, "headSha": BASE}}));
    let mut earlier = mem.run();
    earlier.run_id = source.into();
    mem.0.runs.lock().unwrap().insert(source.into(), earlier);
    let word = "rust-repository";
    assert_eq!(asked(&mem).await, json!([word, "default", word]));
    start(&mem, cargo_toml()).await.unwrap();
    assert_eq!(ran_on(&mem), [INSTANCES]);
    // The next run of a series starts from a copy of the stored request (`r43_series_hold.rs`), so its switch comes with it.
    let mem = seeded(json!({"compute": {"mode": "auto", "containerSignals": ["default", OFF]}}));
    {
        let mut runs = mem.0.runs.lock().unwrap();
        let run = runs.get_mut(RUN).unwrap();
        run.scheduled_from = Some(source.into());
    }
    assert_eq!(asked(&mem).await, Value::Null);
    let mem = seeded(json!({}));
    mem.0
        .runs
        .lock()
        .unwrap()
        .get_mut(RUN)
        .unwrap()
        .scheduled_from = Some(source.into());
    start(&mem, cargo_toml()).await.unwrap();
    assert_eq!(ran_on(&mem), [INSTANCES]);
}

/// The whole way through the repo-gateway of this tree: what `prepare` asks, what `stage` answers about the start commit, what the session gets.
#[tokio::test]
async fn i637_the_real_gateway_tells_a_rust_repository_and_its_containers() {
    let tmp = tmp();
    let dir = |n: &str| {
        let d = tmp.path().join(n);
        std::fs::create_dir_all(&d).unwrap();
        d
    };
    let (remotes, home, name) = (dir("codecommit"), dir("home"), "hamh-e2e-python-calc");
    let gw = Gateway {
        codecommit: FakeCodeCommit::new(&remotes),
        allowlist: FakeAllowlist::with(&[&format!("cc:{name}")]),
        blobs: MemBlobs::default(),
        remotes: LocalRemotes::new(&remotes),
        git: Git::new("git", &home),
        stage: "direct".into(),
        owner: "team-a".into(),
        bucket: BUCKET.into(),
        work_root: dir("work"),
        gitleaks_bin: "gitleaks".into(),
        clock: || 1_790_337_600,
        repo_names: Default::default(),
        throttle: Default::default(),
    };
    let cargo = ("tools/gen/Cargo.toml", "[package]\n");
    let compose = ("dev/compose.yml", "services: {}\n");
    for (label, files, runtime, words) in [
        ("rust", vec![cargo], INSTANCES, "on an Instances machine"),
        (
            "both",
            vec![cargo, compose],
            RUNTIME,
            "dev/compose.yml matches",
        ),
        ("other", vec![compose], RUNTIME, ""),
    ] {
        let (repo, _) = work_repo(tmp.path(), label, &[&files]);
        let bare = publish(&repo, &remotes, name);
        let mem = seeded(json!({}));
        let out = op(&mem, json!({"op": "prepare", "runId": RUN})).await;
        let request = serde_json::from_value(out.unwrap()["stage"].clone()).unwrap();
        let staged = gw.handle(request).await.unwrap();
        std::fs::remove_dir_all(bare).unwrap();
        start(&mem, staged["containerCheck"].clone()).await.unwrap();
        assert_eq!(ran_on(&mem), [runtime], "{label}: {staged}");
        let text = said(&mem).1.unwrap_or_default();
        assert!(
            text.contains(words) && words.is_empty() == text.is_empty(),
            "{label}: {text}"
        );
    }
}
