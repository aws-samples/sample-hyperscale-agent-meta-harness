//! Issue 1527: with `run.report_after_delivery` on, a start asks for the delivery before the clean-checkout test report with the query word
//! `reportAfter=1`; off, the call is the one of before. The zip of such a run says that the report is not in it, and `ham pull` takes the later
//! zip, which has it. The starts are made by the real binary against the local `/v1` API.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::pull::select;
use ham::report::tests_text;
use ham_core::command::PullArtifact;
use harness_protocol::api::v1::ArtifactView;
use harness_protocol::direct::{TestReport, TestReportStatus, report_not_ready_reason};
use harness_protocol::store::ArtifactKind;
use home::{ham_env, home, text};
use std::io::Write;
use support::Fake;

const RUN: &str = "01K6A0000000000000000000S7";

/// The query and the body of the start that `ham` sends with this `[run]` table, and how the command ended.
async fn sent(label: &str, run_table: &str) -> (String, Vec<u8>) {
    let fake = Fake::start_with(true).await;
    let h = home(&fake, label);
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(h.config.join("ham/config.toml"))
        .unwrap();
    write!(file, "\n[run]\nrules = false\nskills = false\n{run_table}").unwrap();
    let words = ["Repair the parser", "--s3-only", "--direct", "--json"];
    let o = ham_env(&h, &words, &[("HAMH_IDEMPOTENCY_NONCE", "i1527")]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let start = fake.mem.posts("/v1/direct/runs").remove(0);
    (start.query, start.body)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1527_the_start_says_it_only_while_the_switch_is_on() {
    let off = sent("i1527-unset", "").await;
    assert_eq!(off.0, "duringUpdate=wait");
    assert_eq!(
        sent("i1527-off", "report_after_delivery = false\n").await,
        off
    );
    let on = sent("i1527-on", "report_after_delivery = true\n").await;
    assert_eq!(on.0, "duringUpdate=wait&reportAfter=1");
    assert_eq!(on.1, off.1, "the request is the same");
    let alone = "report_after_delivery = true\nwait_for_stage_update = false\n";
    assert_eq!(sent("i1527-alone", alone).await.0, "reportAfter=1");
}

#[test]
fn i1527_the_tests_line_names_the_command_that_shows_the_result() {
    let why = report_not_ready_reason(RUN);
    let report =
        TestReport::without_steps(RUN, &"a".repeat(40), TestReportStatus::NotRun, Some(why));
    assert_eq!(
        tests_text(&report.summary()),
        format!(
            "The clean-checkout test report is not in this zip: this zip was made before the report was ready; `ham pull {RUN}` downloads the zip with the report once it is stored."
        )
    );
}

#[test]
fn i1527_ham_pull_takes_the_zip_with_the_report() {
    let one = |id: String, kind| ArtifactView {
        artifact_id: id,
        kind,
        s3_uri: "s3://b/k.zip".into(),
        sha256: "ab".repeat(32),
        size_bytes: 1,
    };
    // The first zip's id is the largest a content hash can give.
    let list = [
        one(format!("zip-{}", "f".repeat(20)), ArtifactKind::Zip),
        one(format!("zip-report-{}", "0".repeat(20)), ArtifactKind::Zip),
        one(
            format!("evidence-{}", "f".repeat(20)),
            ArtifactKind::Evidence,
        ),
        one(
            format!("evidence-report-{}", "0".repeat(20)),
            ArtifactKind::Evidence,
        ),
    ];
    let id = |which| select(&list, &which).unwrap().artifact_id;
    assert_eq!(
        id(PullArtifact::Zip),
        format!("zip-report-{}", "0".repeat(20))
    );
    assert_eq!(
        id(PullArtifact::Evidence),
        format!("evidence-report-{}", "0".repeat(20))
    );
}
