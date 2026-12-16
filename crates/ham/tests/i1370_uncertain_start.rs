//! Issue 1370: a start whose outcome is uncertain says how to resend it safely. When every try of a start ends in an answer the client
//! retries (HTTP 429 or 5xx, a dropped connection, a timeout), the stage may still have made the run, so `ham` prints one more line on
//! standard error after the failure line: it names `HAMH_IDEMPOTENCY_NONCE=<the value this start used>` (set by the caller or the random
//! one), says that resending the same start with it returns the run if the stage made one and starts no second one, and names `ham runs`.
//! Standard output and the exit code stay as they were, in text and `--json` mode alike (under `--json` the one error object of issue 1367). A definite refusal (a 4xx other than 429) prints
//! no such line. The real binary runs against the local `/v1` API.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use home::{assert_no_secrets, ham_env, text};
use serde_json::Value;
use std::collections::BTreeSet;
use std::process::Output;
use std::sync::atomic::Ordering;
use support::Fake;

const POSTS: &str = "/v1/direct/runs";
const VAR: &str = "HAMH_IDEMPOTENCY_NONCE";
const PROMPT: &str = "a prompt that must never be printed 1370";
/// A model this client lists as selectable, which the stand-in can refuse as a stage whose list lacks it (422 `unknown-model`).
const MODEL: &str = "us.openai.gpt-6.1-sol";

/// Issue 1367 merged with issue 1370: under `--json` a failed start prints one line on standard output, the error object of issue 1367, and
/// issue 1370 adds nothing to it: the line has the one member `error` and names no value of `HAMH_IDEMPOTENCY_NONCE` (the resend line is on
/// standard error alone).
fn assert_json_error_only(o: &Output, label: &str) {
    let out = text(&o.stdout);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(
        lines.len(),
        1,
        "{label}: one line on standard output: {out}"
    );
    let v: Value = serde_json::from_str(lines[0]).unwrap();
    let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["error"], "{label}: {out}");
    assert!(
        !out.contains(VAR),
        "{label}: standard output names no value: {out}"
    );
    assert!(!out.contains("resend"), "{label}: {out}");
}

fn argv(json: bool) -> Vec<&'static str> {
    let mut a = vec![PROMPT, "--s3-only", "--direct", "--no-rules", "--no-follow"];
    if json {
        a.push("--json");
    }
    a
}

/// The standard-error lines that name the variable with a value.
fn nonce_lines(o: &Output) -> Vec<String> {
    text(&o.stderr)
        .lines()
        .filter(|l| l.contains(&format!("{VAR}=")))
        .map(str::to_string)
        .collect()
}

/// The value the line names: the word after `HAMH_IDEMPOTENCY_NONCE=`.
fn named_value(line: &str) -> String {
    let word = line
        .split_whitespace()
        .find_map(|w| w.strip_prefix(&format!("{VAR}=")))
        .unwrap_or_else(|| panic!("no {VAR}= word in {line:?}"));
    word.to_string()
}

fn keys(fake: &Fake) -> BTreeSet<String> {
    fake.mem
        .posts(POSTS)
        .iter()
        .map(|p| p.headers["idempotency-key"].clone())
        .collect()
}

fn assert_resend_line(o: &Output, value: &str) {
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stderr));
    let err = text(&o.stderr);
    let lines = nonce_lines(o);
    assert_eq!(lines.len(), 1, "one line names the value:\n{err}");
    let line = &lines[0];
    assert_eq!(named_value(line), value, "{line}");
    assert!(line.contains("ham runs"), "{line}");
    assert!(line.contains("no second"), "{line}");
    // After the failure line.
    let all: Vec<&str> = err.lines().collect();
    let fail = all
        .iter()
        .position(|l| l.starts_with("ham: POST /v1/direct/runs: HTTP 503"))
        .unwrap_or_else(|| panic!("no failure line:\n{err}"));
    let at = all.iter().position(|l| l == line).unwrap();
    assert!(at > fail, "the line follows the failure line:\n{err}");
    assert!(!err.contains(PROMPT) && !text(&o.stdout).contains(PROMPT));
    assert_no_secrets(o);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1370_an_uncertain_start_names_the_set_nonce_and_its_resend_makes_one_run() {
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "i1370-set");
    let value = "i1370-coordinator-7";
    fake.faults.post_503.store(100, Ordering::SeqCst);
    let o = ham_env(&h, &argv(true), &[(VAR, value)]).await;
    // `--json`: standard output holds what it held before the change: the error object of issue 1367 alone.
    assert_json_error_only(&o, "set");
    assert_resend_line(&o, value);
    let failed = keys(&fake);
    assert_eq!(failed.len(), 1, "every try reused one key");

    // The answer comes back: the same start with the same value sends the same key, and the stage has one run, twice over.
    fake.faults.post_503.store(0, Ordering::SeqCst);
    let mut ids = BTreeSet::new();
    for _ in 0..2 {
        let o = ham_env(&h, &argv(true), &[(VAR, value)]).await;
        assert_ne!(o.status.code(), Some(1), "{}", text(&o.stderr));
        assert!(nonce_lines(&o).is_empty(), "{}", text(&o.stderr));
        let line: Value = serde_json::from_str(text(&o.stdout).lines().next().unwrap()).unwrap();
        ids.insert(line["runId"].as_str().unwrap().to_string());
    }
    assert_eq!(
        keys(&fake),
        failed,
        "the resend sends the key of the failed tries"
    );
    assert_eq!(ids.len(), 1, "one run id");
    assert_eq!(fake.mem.inner.lock().unwrap().started.len(), 1, "one run");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1370_an_uncertain_start_names_its_random_nonce_and_a_resend_with_it_makes_one_run() {
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "i1370-random");
    fake.faults.post_503.store(100, Ordering::SeqCst);
    let o = ham_env(&h, &argv(false), &[]).await;
    assert_eq!(text(&o.stdout), "", "standard output");
    let lines = nonce_lines(&o);
    assert_eq!(lines.len(), 1, "{}", text(&o.stderr));
    let value = named_value(&lines[0]);
    assert_eq!(value.len(), 32, "the random value of the start: {value}");
    assert_resend_line(&o, &value);
    let failed = keys(&fake);
    assert_eq!(failed.len(), 1, "every try reused one key");

    fake.faults.post_503.store(0, Ordering::SeqCst);
    let o = ham_env(&h, &argv(false), &[(VAR, &value)]).await;
    assert_ne!(o.status.code(), Some(1), "{}", text(&o.stderr));
    assert!(nonce_lines(&o).is_empty(), "{}", text(&o.stderr));
    assert_eq!(
        keys(&fake),
        failed,
        "the resend sends the key of the failed tries"
    );
    assert_eq!(fake.mem.inner.lock().unwrap().started.len(), 1, "one run");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1370_a_refused_start_names_no_nonce_and_an_uncertain_one_does() {
    let fake = Fake::start_with(true).await;
    *fake.faults.lacks_model.lock().unwrap() = Some(MODEL.to_string());
    let h = home::home(&fake, "i1370-refused");
    let value = "i1370-refused-1";
    let mut refused = argv(true);
    refused.extend(["--model", MODEL]);
    let o = ham_env(&h, &refused, &[(VAR, value)]).await;
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stderr));
    let err = text(&o.stderr);
    assert!(
        err.contains("HTTP 422") && err.contains("unknown-model"),
        "{err}"
    );
    assert!(
        !err.contains(VAR),
        "a definite refusal names no value:\n{err}"
    );
    assert_json_error_only(&o, "refused");
    assert_eq!(fake.mem.inner.lock().unwrap().started.len(), 0, "no run");

    // The same client, the same value, an answer that leaves the outcome open: the line is there.
    fake.faults.post_503.store(100, Ordering::SeqCst);
    let o = ham_env(&h, &argv(true), &[(VAR, value)]).await;
    assert_json_error_only(&o, "uncertain");
    assert_resend_line(&o, value);
}

/// The stage made the run on every try and every answer was lost (the connection drops after the run is recorded), so the start ends
/// with a network error. The resend with the value the line names returns that run and the stage has one run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1370_a_start_the_stage_made_but_never_answered_returns_that_run_on_the_resend() {
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "i1370-made");
    fake.faults
        .post_drop_after_commit
        .store(100, Ordering::SeqCst);
    let o = ham_env(&h, &argv(true), &[]).await;
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stderr));
    assert_json_error_only(&o, "made");
    let lines = nonce_lines(&o);
    assert_eq!(lines.len(), 1, "{}", text(&o.stderr));
    let value = named_value(&lines[0]);
    assert_eq!(
        fake.mem.inner.lock().unwrap().started.len(),
        1,
        "the stage made the run"
    );
    let made: Vec<String> = fake.mem.run_ids();

    fake.faults
        .post_drop_after_commit
        .store(0, Ordering::SeqCst);
    let o = ham_env(&h, &argv(true), &[(VAR, &value)]).await;
    let line: Value = serde_json::from_str(text(&o.stdout).lines().next().unwrap()).unwrap();
    assert_eq!(
        vec![line["runId"].as_str().unwrap().to_string()],
        made,
        "the run it made"
    );
    assert_eq!(
        fake.mem.inner.lock().unwrap().started.len(),
        1,
        "no second run"
    );
}

/// A start that builds another request each time it is sent (`--every` takes its first time from the clock when no `--start-at` names it;
/// `--ref` carries the run list of the ticket, which then holds the run the first start made) gets another key with the same value, so
/// `ham` names no value for it: the line says to look with `ham runs` first. Sent again anyway, such a start makes a second run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1370_a_start_that_cannot_be_rebuilt_names_no_value_and_points_at_ham_runs() {
    for (label, extra) in [
        ("i1370-every", ["--every", "24h"]),
        ("i1370-ref", ["--ref", "jira:PROJ-1370"]),
    ] {
        let fake = Fake::start_with(true).await;
        let h = home::home(&fake, label);
        let mut args = argv(true);
        args.extend(extra);
        let value = "i1370-series-1";
        fake.faults
            .post_drop_after_commit
            .store(100, Ordering::SeqCst);
        let o = ham_env(&h, &args, &[(VAR, value)]).await;
        assert_eq!(o.status.code(), Some(1), "{label}: {}", text(&o.stderr));
        assert_json_error_only(&o, label);
        let err = text(&o.stderr);
        assert!(
            nonce_lines(&o).is_empty(),
            "{label}: no value is offered:\n{err}"
        );
        let hint: Vec<&str> = err.lines().filter(|l| l.contains("ham runs")).collect();
        assert_eq!(hint.len(), 1, "{label}: one line names ham runs:\n{err}");
        assert!(
            hint[0].contains(extra[0]),
            "{label}: the line names {}: {}",
            extra[0],
            hint[0]
        );
        assert!(!err.contains(PROMPT));
        assert_no_secrets(&o);
        // A held run (`--every`) has a run record and no execution yet: the record is what the stage made.
        assert_eq!(
            fake.mem.run_ids().len(),
            1,
            "{label}: the stage made the run"
        );

        // Why no value is offered: the same line with the same value is another request, and the stage makes a second run.
        fake.faults
            .post_drop_after_commit
            .store(0, Ordering::SeqCst);
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        // The stand-in holds no series (its answer to `--every` is a 503 after the record), so the exit code is not asserted here: the
        // second key and the second run record are the point.
        ham_env(&h, &args, &[(VAR, value)]).await;
        assert_eq!(keys(&fake).len(), 2, "{label}: the resend sent another key");
        assert_eq!(fake.mem.run_ids().len(), 2, "{label}: a second run");
    }
}

/// The words after `flag` in `line`, if the line names it.
fn flag_value(line: &str, flag: &str) -> Option<String> {
    let words: Vec<&str> = line.split_whitespace().collect();
    words
        .iter()
        .position(|w| w.trim_start_matches('`') == flag)
        .and_then(|i| words.get(i + 1))
        .map(|w| w.trim_end_matches(['`', ',', ':', ')']).to_string())
}

/// Issue 1370: a start whose model and engine nothing on its line or in `config.toml` chose (the stage's list or the built-in default chose
/// them) can resolve another model or engine when another `ham` resends it, and send another request. Its line names the model and the
/// engine it resolved as `--model <id> --engine <name>`, and the resend with them and the value sends the same key and makes one run. A
/// start that names both on its line gets no such words.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1370_an_uncertain_start_names_the_model_and_engine_it_resolved_for_the_resend() {
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "i1370-pins");
    let value = "i1370-pins-1";
    fake.faults.post_503.store(100, Ordering::SeqCst);
    let o = ham_env(&h, &argv(true), &[(VAR, value)]).await;
    assert_resend_line(&o, value);
    let line = nonce_lines(&o).remove(0);
    let model = flag_value(&line, "--model").unwrap_or_else(|| {
        panic!("TRIGGER PRESENT: the line names no --model for a model the stage's list or a default chose: {line}")
    });
    let engine = flag_value(&line, "--engine")
        .unwrap_or_else(|| panic!("the line names no --engine: {line}"));
    let failed = keys(&fake);
    assert_eq!(failed.len(), 1);

    // The resend with the named model and engine is the same request: the same key, one run.
    fake.faults.post_503.store(0, Ordering::SeqCst);
    let mut pinned = argv(true);
    pinned.extend(["--model", model.as_str(), "--engine", engine.as_str()]);
    let o = ham_env(&h, &pinned, &[(VAR, value)]).await;
    assert_ne!(o.status.code(), Some(1), "{}", text(&o.stderr));
    assert_eq!(
        keys(&fake),
        failed,
        "the resend with the named model and engine sends the key of the failed tries"
    );
    assert_eq!(fake.mem.inner.lock().unwrap().started.len(), 1, "one run");

    // A start that names both on its line is resent as it is: no such words.
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "i1370-pinned");
    fake.faults.post_503.store(100, Ordering::SeqCst);
    let o = ham_env(&h, &pinned, &[(VAR, value)]).await;
    assert_resend_line(&o, value);
    let line = nonce_lines(&o).remove(0);
    assert!(
        flag_value(&line, "--model").is_none() && flag_value(&line, "--engine").is_none(),
        "{line}"
    );
}
