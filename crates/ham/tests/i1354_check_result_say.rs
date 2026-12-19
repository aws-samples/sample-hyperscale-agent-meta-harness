//! Issue 1354 (protocol 1.90.0): `ham say <runId> <text> --check-result <file>` through the compiled binary against the local `/v1` API,
//! which runs the real control-api handler and the real message ledger.
//!
//! * A good file (the JSON of `CheckResult`, camelCase) goes out as the message's `check` member, in a `--next` message: the stage stores
//!   it on the message item.
//! * A file the shared validator refuses (a head that is no commit id, an unknown member of the check) is refused before anything is
//!   sent, with exit 1, and so is a file that is no JSON or cannot be read.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use home::{ham, home, new_run, text};
use serde_json::{Value, json};
use support::Fake;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

/// A run whose direct agent works and takes messages with a check result (`message.check`).
async fn working(fake: &Fake, label: &str) -> String {
    let run = new_run(fake, label).await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    fake.mem.enable_check_messages(&run);
    run
}

/// `body` written as the check file of `h`.
fn check_file(h: &home::Home, body: &str) -> String {
    let p = h.root.join("check.json");
    std::fs::write(&p, body).unwrap();
    p.to_string_lossy().into_owned()
}

/// The run's messages as the stage's ledger stores them, in their wire form.
async fn stored(fake: &Fake, run: &str) -> Vec<Value> {
    message_ledger::Ledger::new(fake.mem.msgs.clone())
        .list(run)
        .await
        .unwrap()
        .messages
        .into_iter()
        .map(|m| serde_json::to_value(m).unwrap())
        .collect()
}

fn posts(fake: &Fake, run: &str) -> usize {
    fake.mem.posts(&format!("/v1/runs/{run}/messages")).len()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1354_say_check_result_sends_the_check_with_the_message() {
    let fake = Fake::start().await;
    let run = working(&fake, "i1354-say-check").await;
    let h = home(&fake, "i1354-say-check");
    let file = check_file(
        &h,
        &json!({
            "roundId": "R-17",
            "headSha": HEAD,
            "outcome": "failed",
            "failingTests": ["tests/test_calc.py::test_percent"],
            "uncoveredLines": ["calc.py:12-14"],
            "logRefs": ["s3://fleet/R-17/log.txt"]
        })
        .to_string(),
    );
    let o = ham(
        &h,
        &["say", &run, "Round R-17 failed.", "--check-result", &file],
    )
    .await;
    assert_eq!(
        o.status.code(),
        Some(0),
        "TRIGGER: {}{}",
        text(&o.stderr),
        text(&o.stdout)
    );
    assert_eq!(posts(&fake, &run), 1);
    let sent = stored(&fake, &run).await;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0]["mode"], "next", "{}", sent[0]);
    assert_eq!(sent[0]["text"], "Round R-17 failed.");
    let check = &sent[0]["check"];
    assert_eq!(check["roundId"], "R-17", "{}", sent[0]);
    assert_eq!(check["headSha"], HEAD);
    assert_eq!(check["outcome"], "failed");
    assert_eq!(check["failingTests"][0], "tests/test_calc.py::test_percent");
    assert_eq!(check["uncoveredLines"][0], "calc.py:12-14");
    assert_eq!(check["logRefs"][0], "s3://fleet/R-17/log.txt");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1354_say_check_result_with_a_bad_file_sends_nothing() {
    let fake = Fake::start().await;
    let run = working(&fake, "i1354-say-bad").await;
    let h = home(&fake, "i1354-say-bad");
    for (body, words) in [
        (
            json!({"roundId": "R-1", "headSha": "not-a-head", "outcome": "passed"}).to_string(),
            "headSha",
        ),
        (
            json!({"roundId": "R-1", "headSha": HEAD, "outcome": "passed", "verdict": "ok"})
                .to_string(),
            "verdict",
        ),
        (
            json!({"roundId": "R-1", "headSha": HEAD, "outcome": "passed",
                   "uncoveredLines": ["calc.py"]})
            .to_string(),
            "uncovered line",
        ),
        ("{ not json".to_string(), "check result"),
    ] {
        let file = check_file(&h, &body);
        let o = ham(&h, &["say", &run, "Round R-1.", "--check-result", &file]).await;
        let err = text(&o.stderr);
        assert_eq!(o.status.code(), Some(1), "TRIGGER: {body}: {err}");
        assert!(
            err.contains(words) && err.contains("the message was not sent"),
            "{body}: {err}"
        );
    }
    let o = ham(
        &h,
        &[
            "say",
            &run,
            "Round R-1.",
            "--check-result",
            "/nonexistent/check.json",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stderr));
    assert!(
        text(&o.stderr).contains("the message was not sent"),
        "{}",
        text(&o.stderr)
    );
    assert_eq!(posts(&fake, &run), 0, "nothing was sent");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1354_say_check_result_does_not_answer_a_question_and_needs_a_file() {
    let fake = Fake::start().await;
    let run = working(&fake, "i1354-say-request").await;
    let h = home(&fake, "i1354-say-request");
    let o = ham(
        &h,
        &[
            "say",
            &run,
            "Round R-1.",
            "--check-result",
            "x.json",
            "--request",
            "q1",
        ],
    )
    .await;
    let err = text(&o.stderr);
    assert_eq!(o.status.code(), Some(2), "{err}");
    assert!(
        err.contains("--request")
            && err.contains("--check-result")
            && err.contains("use one or the other"),
        "TRIGGER: {err}"
    );
    let o = ham(&h, &["say", &run, "Round R-1.", "--check-result"]).await;
    let err = text(&o.stderr);
    assert_eq!(o.status.code(), Some(2), "{err}");
    assert!(
        err.contains("--check-result") && !err.contains("unknown option"),
        "{err}"
    );
    assert_eq!(posts(&fake, &run), 0);
}

/// A delivered zip whose `evidence/direct.json` records `check` under `summary`, as run-session writes it.
fn zip_with_check(run: &str, check: Option<Value>) -> Vec<u8> {
    use std::io::Write as _;
    let mut summary =
        json!({"schemaVersion": 1, "runId": run, "clineMessage": "Done.", "flow": "quick"});
    if let Some(c) = check {
        summary["check"] = c;
    }
    let evidence = json!({"schemaVersion": 1, "runId": run, "outcome": "reported_done",
        "label": "Cline reported done", "summary": summary});
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    w.start_file(format!("calc-{run}-0123456/evidence/direct.json"), opts)
        .unwrap();
    w.write_all(&serde_json::to_vec(&evidence).unwrap())
        .unwrap();
    w.finish().unwrap().into_inner()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1354_pull_and_watch_show_the_check_row_of_the_delivered_head() {
    let fake = Fake::start().await;
    let h = home(&fake, "i1354-check-row");
    let run = new_run(&fake, "i1354-check-row").await;
    fake.mem.inner.lock().unwrap().deliverable = Some(zip_with_check(
        &run,
        Some(json!({"headSha": HEAD, "state": "passed", "roundId": "R-17", "holds": 2})),
    ));
    fake.mem.complete_direct_run(
        &run,
        harness_protocol::direct::DirectOutcome::ReportedDone,
        None,
    );
    let row = "Check     Check result: passed on 0123456789ab (round R-17)";
    for args in [vec!["pull", run.as_str()], vec!["watch", run.as_str()]] {
        let o = ham(&h, &args).await;
        assert_eq!(o.status.code(), Some(0), "{args:?}: {}", text(&o.stderr));
        let out = text(&o.stdout);
        assert_eq!(
            out.lines().filter(|l| *l == row).count(),
            1,
            "{args:?}: {out}"
        );
        assert!(
            out.lines().any(|l| l == "Outcome   Cline reported done"),
            "the label is the engine's: {out}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1354_a_run_without_the_hold_shows_no_check_row() {
    let fake = Fake::start().await;
    let h = home(&fake, "i1354-no-check-row");
    let run = new_run(&fake, "i1354-no-check-row").await;
    fake.mem.inner.lock().unwrap().deliverable = Some(zip_with_check(&run, None));
    fake.mem.complete_direct_run(
        &run,
        harness_protocol::direct::DirectOutcome::ReportedDone,
        None,
    );
    let o = ham(&h, &["pull", &run]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert!(!text(&o.stdout).contains("Check "), "{}", text(&o.stdout));
}
