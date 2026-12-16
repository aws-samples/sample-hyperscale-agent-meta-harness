//! Review of issue 1367: under `--json` the error object of a stage that predates a route carries the client's own code
//! `stage-predates-route` with the stage's `httpStatus`, never the stage's `not-found`, which a script reads as a run the stage does not hold.
//! The four commands that say "this stage predates ..." in a sentence of their own (`ham tag`, `ham costs`, `ham decisions` and the check of a
//! start) run against the local stand-in stage (`support::Fake`, the real control-api handler) with the route answered as a stage of a release
//! before it: 404 `not-found` "no such route". Standard error and the exit code stay as without `--json`. A start request over what one request
//! carries is refused by `ham` before it is sent, as a usage error with no `httpStatus`. The AWS identity is a test-only stand-in in a
//! `credential_process` profile; nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use serde_json::Value;
use std::sync::atomic::Ordering;
use support::Fake;

/// A model this client lists as selectable, by its full id (as `i1201_check_start.rs`).
const MODEL: &str = "us.openai.gpt-6.1-sol";

/// What one call of the compiled `ham` printed.
struct Said {
    code: Option<i32>,
    out: String,
    err: String,
}

impl std::fmt::Display for Said {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "exit {:?}\n--- stdout\n{}--- stderr\n{}",
            self.code, self.out, self.err
        )
    }
}

async fn shell(h: &home::Home, args: &[&str]) -> Said {
    let o = home::ham(h, args).await;
    Said {
        code: o.status.code(),
        out: home::text(&o.stdout),
        err: home::text(&o.stderr),
    }
}

/// The one JSON object standard output holds, and its `error` member.
fn error_object(s: &Said) -> Value {
    let lines: Vec<&str> = s.out.lines().collect();
    assert_eq!(lines.len(), 1, "one line on stdout\n{s}");
    let v: Value = serde_json::from_str(lines[0]).unwrap_or_else(|e| panic!("{e}\n{s}"));
    let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["error"], "one member, error\n{s}");
    v["error"].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1367fix_a_stage_that_predates_the_route_does_not_read_as_an_unknown_run() {
    let fake = Fake::start().await;
    let run = home::new_run(&fake, "d1367fix-older-stage").await;
    for flag in [
        &fake.faults.tags_edit_missing,
        &fake.faults.costs_missing,
        &fake.faults.decisions_missing,
        &fake.faults.check_missing,
    ] {
        flag.store(true, Ordering::SeqCst);
    }
    let h = home::home(&fake, "d1367fix-older-stage");
    let check = [
        "Build the backlog item",
        "--s3-only",
        "--direct",
        "--model",
        MODEL,
        "--no-rules",
        "--check",
    ];
    let cases: [Vec<&str>; 4] = [
        vec!["tag", &run, "topic:x"],
        vec!["costs"],
        vec!["decisions"],
        check.to_vec(),
    ];
    for plain in cases {
        let mut args = plain.clone();
        args.push("--json");
        let with = shell(&h, &args).await;
        assert_eq!(with.code, Some(1), "{args:?}\n{with}");
        let e = error_object(&with);
        assert_ne!(
            e["code"], "not-found",
            "a stage without the route is no unknown run\n{args:?}\n{with}"
        );
        assert_eq!(e["code"], "stage-predates-route", "{args:?}\n{with}");
        assert_eq!(e["httpStatus"], 404, "{args:?}\n{with}");
        let message = e["message"].as_str().unwrap();
        assert!(message.contains("ham update"), "{args:?}\n{with}");
        assert_eq!(
            with.err,
            format!("ham: {message}\n"),
            "the message is the stderr line\n{args:?}\n{with}"
        );
        let without = shell(&h, &plain).await;
        assert_eq!(without.code, with.code, "{plain:?}\n{without}");
        assert_eq!(
            without.err, with.err,
            "stderr as before\n{plain:?}\n{without}"
        );
        assert_eq!(without.out, "", "{plain:?}\n{without}");
    }
}

/// Issue 1367, the costs finding (the second form): a stage of the protocol raise that declares `GET /v1/costs` without
/// serving it answers 422 `costs-not-served`. `ham costs --json` prints the sentence that names `ham update` on standard error, as without
/// `--json`, and the object keeps the stage's own code and status: `stage-predates-route` is the 404 of a stage without the route alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1367fixfix_a_stage_that_declares_the_cost_route_without_serving_it_keeps_its_code() {
    let fake = Fake::start().await;
    fake.faults.costs_not_served.store(true, Ordering::SeqCst);
    let h = home::home(&fake, "d1367fixfix-costs-422");
    let with = shell(&h, &["costs", "--json"]).await;
    assert_eq!(with.code, Some(1), "{with}");
    let e = error_object(&with);
    assert_eq!(
        e["code"], "costs-not-served",
        "the stage's own code\n{with}"
    );
    assert_eq!(e["httpStatus"], 422, "{with}");
    assert_eq!(
        e["message"],
        ham::costs_cmd::PREDATES,
        "the sentence of the stderr line\n{with}"
    );
    assert_eq!(
        with.err,
        format!("ham: {}\n", ham::costs_cmd::PREDATES),
        "{with}"
    );
    let without = shell(&h, &["costs"]).await;
    assert_eq!(without.code, with.code, "{without}");
    assert_eq!(without.err, with.err, "stderr as before\n{without}");
    assert_eq!(without.out, "", "{without}");
}

/// Review of issue 1367, the second point (a guard: it passes at the base too): a start request over what one request carries is refused by
/// `ham` before a byte is sent (`cli::request_fits`). Under `--json` that refusal is a usage error (exit 2) whose object has no `httpStatus`,
/// as no stage answered. The later refusal of `Api::start_direct_run_once` keeps its 413, which the user guide names.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1367fix_a_start_too_large_for_one_request_has_no_http_status() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "d1367fix-too-large");
    let prompt = h.root.join("prompt.txt");
    std::fs::write(
        &prompt,
        "x".repeat(harness_protocol::direct::MAX_REQUEST_BYTES + 1),
    )
    .unwrap();
    let file = prompt.to_str().unwrap();
    let args = [
        "--prompt-file",
        file,
        "--s3-only",
        "--direct",
        "--model",
        MODEL,
        "--no-rules",
        "--json",
    ];
    let with = shell(&h, &args).await;
    assert_eq!(with.code, Some(2), "{with}");
    let e = error_object(&with);
    assert_eq!(e["code"], "usage", "{with}");
    assert!(e.get("httpStatus").is_none(), "no stage answered\n{with}");
    assert!(
        fake.mem.posts("/v1/direct/runs").is_empty(),
        "nothing was sent\n{with}"
    );
}
