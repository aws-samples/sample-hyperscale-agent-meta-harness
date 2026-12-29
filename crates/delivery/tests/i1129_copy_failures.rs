//! EVIDENCE.md and the copies of the work that could not be saved (issue 1129).
//!
//! A run whose session failed to save a copy of the work said so only in the worker's log and in a count of the summary: EVIDENCE.md,
//! the pull request and its comments said nothing. "What the harness did" now says how many copies failed, when the first and the last
//! did, why the last one did, and how many were stored, with the command that downloads the newest stored copy. A run whose copies all
//! saved has the section it had, byte for byte.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

use delivery::packager::{PackageRequest, render_evidence};
use harness_protocol::direct::{
    DirectCopyFailure, DirectEvidence, DirectOutcome, DirectRuleRef, DirectSnapshots, HeadSource,
};

const RUN: &str = "01K6A0000000000000000000S7";
const HEAD: &str = "cccccccccccccccccccccccccccccccccccccccc";

fn evidence(copies: Option<DirectSnapshots>) -> DirectEvidence {
    DirectEvidence {
        refused_storage_writes: 0,
        message_before_review: None,
        outcome: DirectOutcome::ReportedDone,
        label: DirectOutcome::ReportedDone.label().into(),
        detail: None,
        stop_reason: Some("end_turn".into()),
        cline_message: Some("Added pct(a, b).".into()),
        model_id: "us.anthropic.claude-opus-5-5".into(),
        engine_version: None,
        rules: vec![DirectRuleRef {
            name: "00-my-rules.md".into(),
            sha256: "ab".repeat(32),
            bytes: Some(22),
        }],
        usage: None,
        wall_s: Some(3731),
        head_source: HeadSource::Final,
        final_model_id: None,
        model_switches: 0,
        test_report: None,
        review: None,
        flow: None,
        engine: None,
        delivery_note: None,
        copies,
        backend_version: None,
        placed_attachments: Vec::new(),
    }
}

fn md(copies: Option<DirectSnapshots>) -> String {
    render_evidence(&PackageRequest {
        with_report: false,
        run_id: RUN.into(),
        repo: "python-calc".into(),
        base_sha: None,
        judged_base_sha: None,
        head_sha: HEAD.into(),
        objective: "Add percent_change(a, b)".into(),
        target: Default::default(),
        workflow_files: false,
        pr_url: None,
        direct: evidence(copies),
    })
}

/// The text of "What the harness did", up to the next heading.
fn section(md: &str) -> String {
    let from = md.find("## What the harness did\n").unwrap();
    let to = md[from..].find("## Contents").unwrap() + from;
    md[from..to].to_string()
}

const PLAIN: &str = "## What the harness did\n\nThe harness hosted the session, scanned the commits for secrets and packaged this zip. It ran no test and made no judgment on the work.\n\n";

fn copies(
    count: u32,
    failures: u32,
    first: Option<&str>,
    last: Option<&str>,
    why: Option<DirectCopyFailure>,
) -> DirectSnapshots {
    DirectSnapshots {
        count,
        last_at: Some("2026-12-03T07:30:15Z".into()),
        failures,
        first_failed_at: first.map(str::to_string),
        last_failed_at: last.map(str::to_string),
        last_failure: why,
    }
}

#[test]
fn i1129_a_run_whose_copies_all_saved_has_the_section_it_had() {
    assert_eq!(section(&md(None)), PLAIN);
}

#[test]
fn i1129_one_failed_copy_is_named_with_its_time_and_its_reason() {
    let text = md(Some(copies(
        45,
        1,
        Some("2026-12-03T07:28:45Z"),
        Some("2026-12-03T07:28:45Z"),
        Some(DirectCopyFailure::NoSpace),
    )));
    assert_eq!(
        section(&text),
        format!(
            "{PLAIN}In this session, 1 copy of the work could not be saved, at 2026-12-03 07:28 UTC, because the disk had no space left. 45 copies were stored; `ham pull {RUN} --snapshot` downloads the newest of them.\n\n"
        )
    );
}

#[test]
fn i1129_several_failed_copies_name_the_first_and_the_last_and_why_the_last_one_failed() {
    let text = md(Some(copies(
        1,
        3,
        Some("2026-12-03T07:28:45Z"),
        Some("2026-12-03T07:41:02Z"),
        Some(DirectCopyFailure::TimeLimit),
    )));
    assert_eq!(
        section(&text),
        format!(
            "{PLAIN}In this session, 3 copies of the work could not be saved, the first at 2026-12-03 07:28 UTC and the last at 2026-12-03 07:41 UTC; the last one because the copy was not confirmed within its time. 1 copy was stored; `ham pull {RUN} --snapshot` downloads it.\n\n"
        )
    );
}

#[test]
fn i1129_a_session_that_stored_no_copy_says_so_and_names_no_download() {
    let text = md(Some(copies(
        0,
        2,
        Some("2026-12-03T07:28:45Z"),
        Some("2026-12-03T07:41:02Z"),
        Some(DirectCopyFailure::Other),
    )));
    let s = section(&text);
    assert_eq!(
        s,
        format!(
            "{PLAIN}In this session, 2 copies of the work could not be saved, the first at 2026-12-03 07:28 UTC and the last at 2026-12-03 07:41 UTC; the last one because the copy could not be made or stored. No copy was stored in this session.\n\n"
        )
    );
    assert!(!s.contains("ham pull"), "{s}");
}

#[test]
fn i1129_the_summary_of_an_older_worker_gives_the_count_alone() {
    let text = md(Some(copies(5, 2, None, None, None)));
    assert_eq!(
        section(&text),
        format!(
            "{PLAIN}In this session, 2 copies of the work could not be saved. 5 copies were stored; `ham pull {RUN} --snapshot` downloads the newest of them.\n\n"
        )
    );
}

#[test]
fn i1129_a_read_only_disk_is_named_as_such() {
    let text = md(Some(copies(
        2,
        1,
        Some("2026-12-03T07:28:45Z"),
        Some("2026-12-03T07:28:45Z"),
        Some(DirectCopyFailure::ReadOnly),
    )));
    assert!(
        section(&text).contains(", because the disk was read-only. 2 copies were stored;"),
        "{text}"
    );
}
