//! `ham pr <runId>` for a run with no pull request says what is true for the state the run is in.
//! A run that ended blocked and a paused zip-only run both read "has no PR yet", as if one would come:
//!
//! - a zip-only run that delivered has none by design, whatever status it ended with (`complete`, `paused`, `stalled`);
//! - a repository run that delivered a zip and no pull request says that none was opened, how it ended and why;
//! - a run that ended blocked or was cleared delivered nothing and opens none, and the line says where its saved work is;
//! - a repository run that still works may get one: "no PR yet"; a zip-only run that still works has none by design.
//!
//! The binary runs against the local `/v1` API, as in `commands.rs`. The exit code stays 1; standard output is empty, or with `--json` one error object (issue 1367).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use harness_protocol::envelope::EventType;
use home::{ham, home, new_run, text};
use serde_json::json;
use support::Fake;

/// The line `ham pr` writes to standard error for a run with no pull request: plain and with `--json`, exit code 1 both times.
async fn no_pr_lines(h: &home::Home, run: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for args in [vec!["pr", run], vec!["pr", run, "--json"]] {
        let o = ham(h, &args).await;
        assert_eq!(o.status.code(), Some(1), "{args:?}: exit 1 stays");
        let stdout = text(&o.stdout);
        if args.contains(&"--json") {
            // Issue 1367: under --json the error is also one JSON object on standard output, and nothing else is there.
            let v: serde_json::Value = serde_json::from_str(stdout.trim())
                .unwrap_or_else(|_| panic!("{args:?}: one error object on stdout: {stdout}"));
            assert_eq!(stdout.lines().count(), 1, "{args:?}: {stdout}");
            assert_eq!(v["error"]["code"], "error", "{args:?}: {stdout}");
        } else {
            assert!(stdout.is_empty(), "{args:?}: nothing on stdout");
        }
        lines.push(text(&o.stderr));
    }
    lines
}

/// What the service writes when a zip-only run stops with `status` and delivers its zip: no pull request link.
fn deliver_stopped(fake: &Fake, run: &str, status: &str, label: &str) {
    fake.mem.harness(
        run,
        EventType::GoalStatus,
        json!({"status": status, "phase": "delivering"}),
    );
    fake.mem.harness(
        run,
        EventType::DeliveryReady,
        json!({"artifactId": "01M5A2R7K3C9XJ4D8E6F0000AA", "sha256": "ab".repeat(32), "sizeBytes": 1234}),
    );
    fake.mem.harness(
        run,
        EventType::RunCompleted,
        json!({"status": status, "outcome": "stopped_timeout", "label": label}),
    );
}

#[tokio::test]
async fn b846_pr_of_a_run_that_ended_blocked_says_it_opens_none_and_where_its_work_is() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "pr-blocked").await;
    fake.mem.block_direct_run(
        &run,
        "bundle validation failed: buildspec buildspec.yml",
        None,
    );
    let h = home(&fake, "pr-blocked");
    for err in no_pr_lines(&h, &run).await {
        assert!(
            err.contains(&format!(
                "run {run} has no PR and opens none (status blocked): the run ended without a delivery."
            )),
            "{err}"
        );
        assert!(
            err.contains(&format!("ham pull {run} --snapshot")),
            "the line says where the saved work is: {err}"
        );
        assert!(!err.contains("no PR yet"), "{err}");
        assert!(!err.contains("by design"), "{err}");
    }
}

#[tokio::test]
async fn b846_pr_of_a_paused_or_stalled_zip_only_run_says_it_has_none_by_design() {
    let fake = Fake::start().await;
    let h = home(&fake, "pr-stopped");
    for (status, label) in [
        ("paused", "Cline stopped: the run reached its time limit"),
        ("stalled", "Cline stopped: the session was lost"),
    ] {
        let run = new_run(&fake, &format!("pr-{status}")).await;
        deliver_stopped(&fake, &run, status, label);
        for err in no_pr_lines(&h, &run).await {
            assert!(
                err.contains(&format!("run {run} has no PR by design (status {status})")),
                "{err}"
            );
            assert!(err.contains(&format!("ham pull {run}")), "{err}");
            assert!(err.contains(&format!("ham clone {run}")), "{err}");
            assert!(!err.contains("no PR yet"), "{err}");
        }
    }
}

#[tokio::test]
async fn b846_pr_of_a_cleared_run_says_it_opens_none() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "pr-cleared").await;
    let h = home(&fake, "pr-cleared");
    // A cancel of a run with no live session clears it.
    let o = ham(&h, &["cancel", &run]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    for err in no_pr_lines(&h, &run).await {
        assert!(
            err.contains(&format!(
                "run {run} has no PR and opens none (status cleared): the run ended without a delivery."
            )),
            "{err}"
        );
        assert!(!err.contains("no PR yet"), "{err}");
    }
}

#[tokio::test]
async fn b846_pr_of_a_run_that_still_works_says_no_pr_yet() {
    // A repository run that still works may get a pull request.
    let fake = Fake::start().await;
    let run = new_repo_run(&fake, "pr-working").await;
    let h = home(&fake, "pr-working");
    for err in no_pr_lines(&h, &run).await {
        assert!(
            err.contains(&format!("run {run} has no PR yet (status active)")),
            "{err}"
        );
    }
}

/// Issue 876: `ham pr` said "has no PR yet (status active)" for a zip-only run that still works, while its screen says the run delivers a
/// zip. Such a run opens no pull request at any time: the line says so and names the commands that get its code once it has delivered.
#[tokio::test]
async fn i876_pr_of_a_zip_only_run_that_still_works_says_it_opens_none() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "pr-working-zip").await;
    let h = home(&fake, "pr-working-zip");
    for err in no_pr_lines(&h, &run).await {
        assert!(!err.contains("no PR yet"), "{err}");
        assert!(
            err.contains(&format!("run {run} has no PR by design (status active)")),
            "{err}"
        );
        assert!(err.contains("delivers the zip"), "{err}");
        assert!(err.contains(&format!("ham pull {run}")), "{err}");
    }
}

/// A run on a CodeCommit repository, started through the service as `ham --repo cc:<name>` starts one.
async fn new_repo_run(fake: &Fake, prompt: &str) -> String {
    fake.mem.allow_repo("cc:hamh-e2e-python-calc");
    let api = ham::api::Api::new(std::sync::Arc::new(
        ham::https::HttpsPlane::new(
            &fake.endpoint,
            ham::sigv4::Signer::new(support::REGION, support::creds()),
        )
        .unwrap(),
    ));
    api.start_direct_run(
        &serde_json::from_value(json!({
            "prompt": prompt, "target": {"mode": "repo", "repo": "cc:hamh-e2e-python-calc"},
            "model": "global.anthropic.claude-sonnet-5-5"
        }))
        .unwrap(),
        &format!("k-{prompt}"),
    )
    .await
    .unwrap()
    .run_id
}

// Issue 1075: a repository run that the harness ended and that changed no file delivered its zip and opened no pull request. Its
// line said "no PR by design", the words of a zip-only run, and did not name how the run ended.
#[tokio::test]
async fn i1075_pr_of_a_delivered_repository_run_without_a_link_says_none_was_opened_and_names_the_outcome()
 {
    let fake = Fake::start().await;
    let run = new_repo_run(&fake, "pr-repo-unchanged").await;
    let h = home(&fake, "pr-repo-unchanged");
    let label = "Cline stopped: the harness ended the run (Cline made no progress in 20 minutes)";
    fake.mem.harness(
        &run,
        EventType::GoalStatus,
        json!({"status": "complete", "phase": "delivering"}),
    );
    fake.mem.harness(
        &run,
        EventType::DeliveryReady,
        json!({"artifactId": "01M5A2R7K3C9XJ4D8E6F0000AB", "sha256": "cd".repeat(32), "sizeBytes": 1234}),
    );
    fake.mem.harness(
        &run,
        EventType::RunCompleted,
        json!({"status": "complete", "outcome": "stopped_other", "label": label,
               "detail": "The harness ended the run: Cline made no progress in 20 minutes. No pull request: Cline left the repository unchanged"}),
    );
    for err in no_pr_lines(&h, &run).await {
        assert!(
            err.contains(&format!(
                "run {run} has no PR (status complete): no pull request was opened for this repository run."
            )),
            "{err}"
        );
        assert!(
            err.contains(label),
            "the line names how the run ended: {err}"
        );
        assert!(
            err.contains(&format!(
                "run {run} has no PR (status complete): no pull request was opened for this repository run. How the run ended: {label}. \
                 The harness ended the run: Cline made no progress in 20 minutes. No pull request: Cline left the repository unchanged. \
                 Get the code with `ham pull {run}` (the zip) or `ham clone {run}` (a git repository on this machine)"
            )),
            "the whole line, each part a sentence of its own: {err}"
        );
        assert!(
            err.contains("No pull request: Cline left the repository unchanged"),
            "the line says why none was opened: {err}"
        );
        assert!(err.contains(&format!("ham pull {run}")), "{err}");
        assert!(err.contains(&format!("ham clone {run}")), "{err}");
        assert!(
            !err.contains("by design"),
            "only a zip-only run has none by design: {err}"
        );
        assert!(!err.contains("no PR yet"), "{err}");
    }
}

// Issue 1075, its check: a run whose detail is only the no-pull-request part reads it as a sentence of its own, with a capital letter.
#[tokio::test]
async fn i1075_pr_of_a_delivered_repository_run_whose_detail_is_only_the_no_pr_part_reads_it_as_a_sentence()
 {
    let fake = Fake::start().await;
    let run = new_repo_run(&fake, "pr-repo-detail-alone").await;
    let h = home(&fake, "pr-repo-detail-alone");
    fake.mem.harness(
        &run,
        EventType::GoalStatus,
        json!({"status": "complete", "phase": "delivering"}),
    );
    fake.mem.harness(
        &run,
        EventType::DeliveryReady,
        json!({"artifactId": "01M5A2R7K3C9XJ4D8E6F0000AC", "sha256": "cd".repeat(32), "sizeBytes": 1234}),
    );
    fake.mem.harness(
        &run,
        EventType::RunCompleted,
        json!({"status": "complete", "outcome": "reported_done", "label": "Cline reported done",
               "detail": "no pull request: Cline left the repository unchanged"}),
    );
    for err in no_pr_lines(&h, &run).await {
        assert!(
            err.contains(&format!(
                "run {run} has no PR (status complete): no pull request was opened for this repository run. How the run ended: \
                 Cline reported done. No pull request: Cline left the repository unchanged. Get the code with `ham pull {run}`"
            )),
            "the detail is a sentence of its own: {err}"
        );
        assert!(!err.contains(". no pull request:"), "{err}");
    }
}

// Issue 1075: when the run's target cannot be read, the line does not claim that the run has no pull request by design.
#[tokio::test]
async fn i1075_pr_of_a_delivered_run_whose_target_cannot_be_read_claims_no_design_and_names_the_commands()
 {
    let fake = Fake::start().await;
    let run = new_repo_run(&fake, "pr-target-unread").await;
    let h = home(&fake, "pr-target-unread");
    deliver_stopped(&fake, &run, "complete", "Cline reported done");
    fake.faults
        .run_get_500
        .store(u32::MAX, std::sync::atomic::Ordering::SeqCst);
    for err in no_pr_lines(&h, &run).await {
        assert!(
            err.contains(&format!("run {run} has no PR (status complete)")),
            "{err}"
        );
        assert!(err.contains("Cline reported done"), "{err}");
        assert!(err.contains(&format!("ham pull {run}")), "{err}");
        assert!(err.contains(&format!("ham clone {run}")), "{err}");
        assert!(!err.contains("by design"), "{err}");
    }
}
