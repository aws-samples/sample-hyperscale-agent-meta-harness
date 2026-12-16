//! Issue 1108: `ham pr <runId>` of a follow-up run that ended blocked, or was cleared, names the run it started from. The follow-up delivered
//! nothing, but the earlier run may have opened a pull request or delivered a zip that holds the work; the line says how to find them. A retry
//! of a blocked run carries the same link to a run that delivered nothing either, so the sentence follows the earlier run's status.
//!
//! The binary runs against the local `/v1` API, as in `b846_pr_words.rs`. The exit code stays 1; standard output is empty, or with `--json` one error object (issue 1367).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use home::{ham, home, new_run, text};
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

/// A follow-up run of `earlier`: its Run item names the run it continued, as control-api writes it for a follow-up and for a retry.
async fn follow_up(fake: &Fake, earlier: &str, label: &str) -> String {
    let run = new_run(fake, label).await;
    fake.mem
        .inner
        .lock()
        .unwrap()
        .runs
        .get_mut(&run)
        .unwrap()
        .continue_from = Some(earlier.to_string());
    run
}

/// The sentence for an earlier run that delivered (`finish_run` marks it complete).
fn names_the_earlier_run(err: &str, earlier: &str) {
    assert!(
        err.contains(&format!(
            "This run started from run {earlier}, which delivered its work: ham pr {earlier} shows its pull request if it opened one, \
             and ham pull {earlier} downloads its zip."
        )),
        "the line names the run it started from: {err}"
    );
}

#[tokio::test]
async fn i1108_pr_of_a_blocked_follow_up_names_the_run_it_continued() {
    let fake = Fake::start().await;
    let earlier = new_run(&fake, "i1108-earlier").await;
    fake.mem.finish_run(&earlier);
    let run = follow_up(&fake, &earlier, "i1108-follow-up").await;
    fake.mem.block_direct_run(
        &run,
        "bundle validation failed: buildspec buildspec.yml",
        None,
    );
    let h = home(&fake, "i1108-blocked");
    for err in no_pr_lines(&h, &run).await {
        // The sentences stay as they are, and the new one follows them.
        assert!(
            err.contains(&format!(
                "run {run} has no PR and opens none (status blocked): the run ended without a delivery."
            )),
            "{err}"
        );
        assert!(err.contains(&format!("ham pull {run} --snapshot")), "{err}");
        names_the_earlier_run(&err, &earlier);
    }
}

#[tokio::test]
async fn i1108_pr_of_a_cleared_follow_up_names_the_run_it_continued() {
    let fake = Fake::start().await;
    let earlier = new_run(&fake, "i1108-earlier-c").await;
    fake.mem.finish_run(&earlier);
    let run = follow_up(&fake, &earlier, "i1108-cleared").await;
    let h = home(&fake, "i1108-cleared");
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
        names_the_earlier_run(&err, &earlier);
    }
}

#[tokio::test]
async fn i1108_a_blocked_retry_names_the_blocked_run_and_its_saved_copy() {
    let fake = Fake::start().await;
    let earlier = new_run(&fake, "i1108-blocked-first").await;
    fake.mem.block_direct_run(
        &earlier,
        "bundle validation failed: buildspec buildspec.yml",
        None,
    );
    fake.mem
        .inner
        .lock()
        .unwrap()
        .runs
        .get_mut(&earlier)
        .unwrap()
        .status = harness_protocol::goal::GoalStatus::Blocked;
    let run = follow_up(&fake, &earlier, "i1108-retry").await;
    fake.mem.block_direct_run(
        &run,
        "bundle validation failed: buildspec buildspec.yml",
        None,
    );
    let h = home(&fake, "i1108-retry");
    for err in no_pr_lines(&h, &run).await {
        assert!(
            err.contains(&format!(
                "This run started from run {earlier}, which delivered nothing either: ham pull {earlier} --snapshot downloads its \
                 last saved copy, if it saved one."
            )),
            "{err}"
        );
        assert!(
            !err.contains(&format!("ham pr {earlier}")),
            "no dead end: {err}"
        );
    }
}

#[tokio::test]
async fn i1108_a_blocked_run_that_continued_no_run_names_none() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "i1108-alone").await;
    fake.mem.block_direct_run(
        &run,
        "bundle validation failed: buildspec buildspec.yml",
        None,
    );
    let h = home(&fake, "i1108-alone");
    for err in no_pr_lines(&h, &run).await {
        assert!(!err.contains("started from run"), "{err}");
        assert!(err.contains(&format!("ham pull {run} --snapshot")), "{err}");
    }
}
