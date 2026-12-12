//! Issue 1302: the three places that named the backend of a run with the run map's `backend_of`, which knows no backend for a run that
//! one stage holds under two aliases. Each is driven with the compiled `ham` against one stand-in stage (the real control-api handler,
//! `tests/support`) reached under two aliases, `work` (its 127.0.0.1 address) and `spare` (its `localhost` address): `ham watch` without
//! a run id names the backend of the newest run, `ham watch --session <name> --ack` names the backend of the acknowledged run, and
//! `ham watch <id> --once` of a run blocked for no EC2 capacity names the backend that cannot take it and offers only another stage.
//! Each names the stage's aliases as `ham runs` does (`work,spare`) or the first of them, and never prints `?`. Nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use harness_protocol::envelope::{EventType, Payload};
use home::{Home, ham, json_lines, text};
use serde_json::json;
use std::process::Output;
use std::sync::Arc;
use std::time::Duration;
use support::{Fake, REGION, creds};

fn said(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        text(&o.stdout),
        text(&o.stderr)
    )
}

/// The same stage under another address: its `localhost` name in place of 127.0.0.1.
fn other_address(fake: &Fake) -> String {
    fake.endpoint.replacen("127.0.0.1", "localhost", 1)
}

/// A home whose config names `backends` (alias, endpoint) as `[[backend]]` tables.
fn home_of(label: &str, backends: &[(&str, &str)]) -> Home {
    let h = home::home_with(backends[0].1, label, "ham-test");
    let mut config = "configVersion = 1\n".to_string();
    for (alias, endpoint) in backends {
        config.push_str(&format!(
            "\n[[backend]]\nalias = \"{alias}\"\napiEndpoint = \"{endpoint}\"\nregion = \"{REGION}\"\nawsProfile = \"ham-test\"\n"
        ));
    }
    std::fs::write(h.config.join("ham/config.toml"), config).unwrap();
    h
}

/// A run of session `s1` started on `fake`'s stage.
async fn start(fake: &Fake, prompt: &str) -> String {
    let req = serde_json::from_value::<harness_protocol::api::v1::StartDirectRunRequest>(
        json!({"prompt": prompt, "target": {"mode": "s3-only"}, "model": support::MODEL, "watchSession": "s1"}),
    )
    .unwrap();
    let key: String = prompt.chars().filter(char::is_ascii_alphanumeric).collect();
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 2,
        base: Duration::from_millis(5),
    })
    .start_direct_run(&req, &format!("k-{key}"))
    .await
    .unwrap()
    .run_id
}

/// The run completed with its zip. Returns its transition id (its harness `goal.status` of `complete`).
fn complete(fake: &Fake, run: &str) -> String {
    fake.mem.complete_run(run, true).unwrap();
    fake.mem.finish_run(run);
    let g = fake.mem.inner.lock().unwrap();
    g.events
        .iter()
        .filter(|e| e.run_id == run && e.event_type == EventType::GoalStatus)
        .find(|e| matches!(&e.payload, Payload::Inline { value } if value["status"] == "complete"))
        .map(|e| e.event_id.clone())
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1302_watch_without_a_run_id_names_both_aliases_of_the_newest_runs_stage() {
    let stage = Fake::start().await;
    let run = start(&stage, "Write file a1").await;
    complete(&stage, &run);
    let spare = other_address(&stage);
    let h = home_of(
        "i1302-sites-newest",
        &[("work", &stage.endpoint), ("spare", &spare)],
    );
    let o = ham(&h, &["watch", "--once", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let err = text(&o.stderr);
    assert!(
        err.contains(&format!(
            "ham: watching {run}, the newest run, on backend work,spare"
        )),
        "{}",
        said(&o)
    );
    assert!(!err.contains("on backend ?"), "{}", said(&o));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1302_an_ack_names_both_aliases_of_the_runs_stage() {
    let stage = Fake::start().await;
    let run = start(&stage, "Write file a1").await;
    let transition = complete(&stage, &run);
    let spare = other_address(&stage);
    let h = home_of(
        "i1302-sites-ack",
        &[("work", &stage.endpoint), ("spare", &spare)],
    );
    let ack = format!("{run}:{transition}");
    let o = ham(&h, &["watch", "--session", "s1", "--ack", &ack, "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let line = &json_lines(&o)[0];
    assert_eq!(line["ack"]["recorded"], json!(true), "{line}");
    assert_eq!(line["ack"]["backend"], json!("work,spare"), "{line}");
    let o = ham(&h, &["watch", "--session", "s1", "--ack", &ack]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    assert_eq!(
        text(&o.stdout).trim_end(),
        format!(
            "session s1: run {run} on work,spare transition {transition} was already acknowledged"
        )
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1302_a_run_blocked_for_no_capacity_names_its_backend_and_offers_only_another_stage() {
    let stage = Fake::start().await;
    let lab = Fake::start().await;
    let run = start(&stage, "Write file a1").await;
    let reason = format!(
        "{} The service said: InvokeAgentRuntime: service error: RuntimeClientError: Insufficient EC2 capacity",
        ham_core::backends::CAPACITY_SENTENCE
    );
    stage.mem.block_direct_run(&run, &reason, None);
    stage.mem.set_status(&run, "blocked", Some(&reason));
    let spare = other_address(&stage);
    let h = home_of(
        "i1302-sites-capacity",
        &[
            ("work", &stage.endpoint),
            ("spare", &spare),
            ("lab", &lab.endpoint),
        ],
    );
    let o = ham(&h, &["watch", &run, "--once"]).await;
    let err = text(&o.stderr);
    let lines: Vec<&str> = err
        .lines()
        .filter(|l| l.contains("cannot take this run now"))
        .collect();
    assert_eq!(
        lines,
        [
            "ham: backend work cannot take this run now (EC2 had no free capacity for the machine of --compute instances); you can start it on lab with --backend lab. Nothing moves a run by itself."
        ],
        "{}",
        said(&o)
    );
    assert!(!err.contains("--backend spare"), "{}", said(&o));
}
