//! Issue 637: `POST /v1/direct/runs/check` of a start that leaves the machine to the stage says, in the member `machine`, which machine Rust work
//! would get. The stage is asked whether it has Instances machines; the check reads no file of the repository, so what only the start finds out
//! (a Cargo.toml, a container signal, a full stage) stands in the sentence as its condition.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;

const REPO: &str = "cc:hamh-e2e-hamh";
const WARNING: &str = "a Rust build may not fit on the microVM's session storage of about 1 GB, and a session whose disk fills can end without a record of its files";

async fn check(w: &World, extra: Value) -> Value {
    let mut body = json!({"prompt": "p", "target": {"mode": "repo", "repo": REPO}, "model": SONNET, "rules": []});
    for (k, v) in extra.as_object().unwrap() {
        body[k] = v.clone();
    }
    let r = request(ME, "POST", "/v1/direct/runs/check", &[], &body.to_string());
    let (out, _) = control_api::handler::handle_logged(r, &deps(w)).await;
    assert_eq!(out.status, 200, "{}", out.body);
    serde_json::from_str(&out.body).unwrap()
}

fn stage(instances: bool) -> World {
    let w = World::new();
    w.allow(REPO);
    w.instances.store(instances, Ordering::SeqCst);
    w
}

#[tokio::test]
async fn i637_the_check_says_which_machine_a_start_would_get() {
    let cargo = json!({"testCommand": "cargo test"});
    for (instances, extra, want) in [
        (true, cargo.clone(), "A start would run on an Instances machine, because the test command runs cargo, unless the work needs containers, the stage is full or EC2 has no free capacity.".to_string()),
        (true, json!({}), "A start would run on an Instances machine if its start commit holds a Cargo.toml, unless the work needs containers, the stage is full or EC2 has no free capacity.".to_string()),
        (false, cargo, format!("A start would run on the microVM, because the stage has no Instances machines, and the test command runs cargo: {WARNING}.")),
        (false, json!({}), format!("A start would run on the microVM, because the stage has no Instances machines; if its start commit holds a Cargo.toml, {WARNING}.")),
    ] {
        let v = check(&stage(instances), extra).await;
        assert_eq!((&v["admissible"], &v["machine"]), (&json!(true), &json!(want)));
    }
}

/// A start reads the sent file for containers as well, so the check says the microVM where the file runs docker.
#[tokio::test]
async fn i637_the_check_says_that_a_test_command_with_docker_keeps_the_microvm() {
    let why = "the test command matches the container signal \".ham/test-command runs docker\"";
    let docker = "setup: docker run -d postgres:16\n";
    for (line, want) in [
        (
            "cargo test",
            format!(
                "A start would run on the microVM, because {why}, and the test command runs cargo: {WARNING}."
            ),
        ),
        (
            "make test",
            format!(
                "A start would run on the microVM, because {why}; if its start commit holds a Cargo.toml, {WARNING}."
            ),
        ),
    ] {
        let v = check(
            &stage(true),
            json!({"testCommand": format!("{docker}{line}\n")}),
        )
        .await;
        assert_eq!(
            (&v["admissible"], &v["machine"]),
            (&json!(true), &json!(want))
        );
    }
    // The run's list has no such signal.
    let off = json!({"testCommand": format!("{docker}cargo test\n"), "compute": {"mode": "auto", "containerSignals": []}});
    let v = check(&stage(true), off).await;
    let said = v["machine"].as_str().unwrap();
    assert!(
        said.starts_with("A start would run on an Instances machine"),
        "{said}"
    );
}

#[tokio::test]
async fn i637_the_check_says_nothing_where_the_rule_decides_nothing() {
    // TRIGGER PRESENT: the same stage speaks for a start of its own choice.
    assert!(check(&stage(true), json!({})).await["machine"].is_string());
    for signals in [
        json!({"mode": "microvm"}),
        json!({"mode": "instances"}),
        json!({"mode": "auto", "containerSignals": ["default", "no-rust-on-instances"]}),
    ] {
        let v = check(&stage(true), json!({"compute": signals})).await;
        assert!(v.get("machine").is_none(), "{v}");
    }
    // An empty start commit holds no Cargo.toml.
    let v = check(&stage(true), json!({"target": {"mode": "s3-only"}})).await;
    assert!(v.get("machine").is_none(), "{v}");
    // A lookup that fails refuses nothing: the start asks again.
    let w = stage(true);
    w.instances_down.store(true, Ordering::SeqCst);
    let v = check(&w, json!({})).await;
    assert_eq!((&v["admissible"], v.get("machine")), (&json!(true), None));
    // A start that would be refused gets its reasons alone.
    let v = check(&World::new(), json!({})).await;
    assert_eq!((&v["admissible"], v.get("machine")), (&json!(false), None));
}
