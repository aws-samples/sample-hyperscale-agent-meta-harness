//! Issue 1488, the follow-up: the worker log of the issue's run named the cause. The root volume had turned read-only while the report's
//! commands ran (`direct report not written: Read-only file system (os error 30)`), so the local write of `test-report.json` was refused,
//! the shorter report met the same refusal, and nothing was stored. The report's bytes exist in memory at that moment, so a write that the
//! storage refuses (`end_files::refused_by_storage`) keeps them in an anonymous memory file (`end_files::MemoryFile`, issue 1406) and every
//! put reads that file: the report is stored whole and the run says so with today's sentence; only the log names the disk.
//!
//! A test cannot make a file system read-only, so the data folder refuses the file in a real way: a file of mode 0o400 stands at the
//! report's name and the kernel answers its write with `Permission denied` (os error 13), one of the refusals of the storage. As root a
//! mode refuses nothing, so those tests skip as root first. A folder at the report's name is no refusal of the storage and keeps the path
//! of the first run. The sentences of a report stored without the outputs or not at all fit the 160 characters of the client's notice line
//! (`ham_core::notice::NOTICE_MAX_CHARS`) with every fixed reason filled in.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use crate::i1488_report_saved::{
    WHOLE_RAN, ended_of, pin_of, run_with, settings, start, stored, ten_loud_commands,
};
use agentd::direct::report::progress::ended_text;
use agentd::direct::report::store::{self, Saved};
use direct_support::{Direct, RUN, sha};
use harness_protocol::direct::{
    DEFAULT_REPORT_TAIL_BYTES, TestReport, TestReportStatus, s3 as keys,
};
use harness_protocol::output_pins::OutputPin;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

/// The longest line the client shows of a report event (`ham_core::notice::NOTICE_MAX_CHARS`); agentd does not depend on ham-core.
const NOTICE_MAX_CHARS: usize = 160;

/// The words of the log line that says the report's file was refused and its bytes are stored from memory.
const FROM_MEMORY: &str = "it is stored from memory";

/// Whether this test runs as root, and so is skipped: as root a mode of 0o400 refuses no write.
fn skipped_as_root(why: &str) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let root = std::fs::metadata("/proc/self")
        .map(|m| m.uid())
        .unwrap_or(1)
        == 0;
    if root {
        eprintln!("SKIPPED: running as root, {why}");
    }
    root
}

/// Makes the data folder refuse the report's file: an empty file of mode 0o400 stands at its name, so its write answers `Permission
/// denied` (os error 13). Returns the path.
fn refuse_the_report_file(d: &Direct) -> PathBuf {
    let data = d.agent_data();
    std::fs::create_dir_all(&data).unwrap();
    let file = data.join("test-report.json");
    std::fs::write(&file, b"").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o400)).unwrap();
    file
}

/// The log lines that say the report's file at `file` was refused and the report is stored from memory.
fn memory_lines(d: &Direct, file: &Path) -> Vec<String> {
    d.log
        .lines()
        .into_iter()
        .filter(|l| {
            l.starts_with("direct report not written: ")
                && l.contains(&file.display().to_string())
                && l.contains("os error 13")
                && l.contains(FROM_MEMORY)
        })
        .collect()
}

/// (a) The data folder refuses the report's file: the report is stored whole from memory, with its outputs, its SHA-256 and record those
/// of the bytes put, and the ended event says today's sentence. The file on the disk stays as the refusal left it.
#[tokio::test(flavor = "multi_thread")]
async fn i1488_a_report_whose_file_the_disk_refuses_is_stored_whole_from_memory() {
    if skipped_as_root("a mode of 0o400 refuses no write") {
        return;
    }
    let d = start(ten_loud_commands()).await;
    let file = refuse_the_report_file(&d);
    run_with(&d, settings(DEFAULT_REPORT_TAIL_BYTES)).await;
    let key = keys::test_report_key(RUN);
    let bytes = stored(&d).expect("the whole report is in the store");
    // TRIGGER PRESENT: the disk refused the file, so nothing the store holds came from it.
    assert_eq!(std::fs::metadata(&file).unwrap().len(), 0);
    assert_eq!(d.aws.put_attempts(&key), 1);
    assert!(bytes.len() > 2_000_000, "{}", bytes.len());
    let r: TestReport = serde_json::from_slice(&bytes).unwrap();
    r.validate(RUN, &r.head_sha).unwrap();
    assert_eq!(r.steps.len(), 10);
    for s in &r.steps {
        assert!(s.output_tail.len() >= 200_000, "{}", s.output_tail.len());
        assert!(!s.output_truncated);
    }
    let pin = pin_of(&d).expect("turn-complete carries the record of the report");
    assert_eq!(pin.sha256, sha(&bytes));
    assert_eq!(
        pin.version_id.as_deref(),
        Some(d.aws.versions_of(&key)[0].0.as_str())
    );
    let ended = ended_of(&d);
    assert_eq!(ended.status, Some(TestReportStatus::Ran));
    assert_eq!(ended.text, WHOLE_RAN);
    assert_eq!(memory_lines(&d, &file).len(), 1, "{:?}", d.log.lines());
}

/// (b) The same refusal while the key holds another writer's object: the conflict is recorded once and agentd's whole report, read from
/// memory, replaces it with its own record.
#[tokio::test(flavor = "multi_thread")]
async fn i1488_a_foreign_object_is_replaced_by_the_whole_report_from_memory() {
    if skipped_as_root("a mode of 0o400 refuses no write") {
        return;
    }
    let d = start(ten_loud_commands()).await;
    let key = keys::test_report_key(RUN);
    d.aws.put(&key, b"{\"forged\":true}".to_vec());
    let file = refuse_the_report_file(&d);
    run_with(&d, settings(DEFAULT_REPORT_TAIL_BYTES)).await;
    assert_eq!(
        d.aws.put_attempts(&key),
        2,
        "the refused put, then the replacement"
    );
    assert_eq!(d.aws.progress("upload-conflict").len(), 1);
    let bytes = stored(&d).unwrap();
    let r: TestReport =
        serde_json::from_slice(&bytes).expect("agentd's report replaced the forged one");
    assert_eq!(r.steps.len(), 10);
    assert!(r.steps.iter().all(|s| s.output_tail.len() >= 200_000));
    let pin = pin_of(&d).unwrap();
    assert_eq!(pin.sha256, sha(&bytes));
    let versions = d.aws.versions_of(&key);
    assert_eq!(
        versions.len(),
        2,
        "the forged object stays as an earlier version"
    );
    assert_eq!(pin.version_id.as_deref(), Some(versions[1].0.as_str()));
    assert_eq!(ended_of(&d).text, WHOLE_RAN);
    let lines = d.log.lines();
    assert_eq!(memory_lines(&d, &file).len(), 1, "{lines:?}");
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("direct report replaced: ")),
        "{lines:?}"
    );
}

/// (c) The same refusal and a store that refuses the whole report three times: the shorter report, also refused by the disk, is stored
/// from memory, without the outputs, and said so.
#[tokio::test(flavor = "multi_thread")]
async fn i1488_the_shorter_report_is_stored_from_memory_too() {
    if skipped_as_root("a mode of 0o400 refuses no write") {
        return;
    }
    let d = start(ten_loud_commands()).await;
    let key = keys::test_report_key(RUN);
    d.aws.fail_puts("test-report.json", 3);
    let file = refuse_the_report_file(&d);
    run_with(&d, settings(DEFAULT_REPORT_TAIL_BYTES)).await;
    assert_eq!(d.aws.put_attempts(&key), 4);
    let bytes = stored(&d).expect("the report without the outputs is in the store");
    let r: TestReport = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(r.steps.len(), 10);
    for (i, s) in r.steps.iter().enumerate() {
        let n = u32::try_from(i + 1).unwrap();
        assert_eq!(s.output_tail, "", "step {n}");
        assert!(s.output_truncated, "step {n}");
        assert_eq!(s.counts.map(|c| c.passed), Some(n), "step {n}");
    }
    assert_eq!(pin_of(&d).unwrap().sha256, sha(&bytes));
    let ended = ended_of(&d);
    assert_eq!(ended.status, Some(TestReportStatus::Ran));
    assert_eq!(
        ended.text,
        "The test report is saved without the commands' output (the store refused it three times); it goes into the zip when one is delivered."
    );
    // One line for each candidate the disk refused: the whole report and the shorter one.
    assert_eq!(memory_lines(&d, &file).len(), 2, "{:?}", d.log.lines());
}

/// (d) Control, green on the base: a folder at the report's name is no refusal of the storage, so the path of the first run stays: no
/// memory file, no put, and the run says the report could not be saved because it could not be written to the worker's disk.
#[tokio::test(flavor = "multi_thread")]
async fn i1488_a_write_error_that_is_no_refusal_of_the_storage_keeps_the_first_runs_path() {
    let d = start(ten_loud_commands()).await;
    std::fs::create_dir_all(d.agent_data().join("test-report.json/held")).unwrap();
    run_with(&d, settings(DEFAULT_REPORT_TAIL_BYTES)).await;
    assert!(stored(&d).is_none());
    assert_eq!(pin_of(&d), None);
    assert_eq!(d.aws.put_attempts(&keys::test_report_key(RUN)), 0);
    let ended = ended_of(&d);
    assert_eq!(ended.status, Some(TestReportStatus::NotRun));
    assert!(
        ended.text.contains(store::WHY_NOT_WRITTEN),
        "{}",
        ended.text
    );
    let lines = d.log.lines();
    assert!(lines.iter().all(|l| !l.contains(FROM_MEMORY)), "{lines:?}");
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("direct report not written: ")),
        "{lines:?}"
    );
}

// ---- the sentences of the ended event -------------------------------------------------------------------------------------------

/// Every fixed reason of `store.rs` (`pub const WHY_...`), as the source writes it, so a new reason cannot miss the pin below.
fn why_phrases_of_the_source() -> Vec<String> {
    include_str!("../src/direct/report/store.rs")
        .lines()
        .filter(|l| l.starts_with("pub const WHY_"))
        .map(|l| {
            let start = l.find("= \"").unwrap() + 3;
            let end = l.rfind("\";").unwrap();
            l[start..end].to_string()
        })
        .collect()
}

/// Finding 2: the news comes first and each sentence fits the client's notice line with every fixed reason filled in.
#[test]
fn i1488_every_ended_sentence_fits_the_notice_line_with_each_reason() {
    let whys = [
        store::WHY_OVER_BOUND,
        store::WHY_BROKE_BOUNDS,
        store::WHY_REFUSED,
        store::WHY_NO_CREDENTIALS,
        store::WHY_NOT_WRITTEN,
        store::WHY_NO_TIME,
        store::WHY_NOT_PREPARED,
        store::WHY_NO_RECORD,
    ];
    let mut listed: Vec<String> = whys.iter().map(|w| (*w).to_string()).collect();
    let mut found = why_phrases_of_the_source();
    listed.sort();
    found.sort();
    assert_eq!(
        listed, found,
        "every WHY_ phrase of store.rs is pinned here"
    );
    let pin = OutputPin {
        sha256: "0".repeat(64),
        version_id: Some("v1".into()),
    };
    for why in whys {
        let saved = Saved::WithoutOutputs {
            pin: pin.clone(),
            why,
        };
        let (status, text) = ended_text(TestReportStatus::Ran, &saved);
        assert_eq!(status, TestReportStatus::Ran);
        assert_eq!(
            text,
            format!(
                "The test report is saved without the commands' output ({why}); it goes into the zip when one is delivered."
            )
        );
        let n = text.chars().count();
        assert!(n <= NOTICE_MAX_CHARS, "{n}: {text}");
        let (status, text) = ended_text(TestReportStatus::Ran, &Saved::Not { why });
        assert_eq!(status, TestReportStatus::NotRun);
        assert_eq!(
            text,
            format!("The test report could not be saved ({why}), so the zip has none.")
        );
        let n = text.chars().count();
        assert!(n <= NOTICE_MAX_CHARS, "{n}: {text}");
    }
    // A report stored whole keeps today's sentences, which fit too.
    for status in [
        TestReportStatus::Ran,
        TestReportStatus::TimedOut,
        TestReportStatus::NoCommand,
        TestReportStatus::NotRun,
    ] {
        let (_, text) = ended_text(status, &Saved::Whole { pin: pin.clone() });
        assert!(text.chars().count() <= NOTICE_MAX_CHARS, "{text}");
    }
}
