//! Issue 1400, the review's findings (D1400 fix): the scan of the attached files names every file it does not read, never counts it as
//! clean, and ends as its own notice however long it takes.
//!
//! - A binary file (one git takes for binary: a NUL byte in its first 8,000 bytes; the scan decides by the bytes alone, as git does, so a
//!   base64 item whose start holds no NUL byte is read) and a file larger than
//!   git's big-file threshold (pinned at 512 MiB in the code and given to the scanner's git) are files the scanner does not read. The
//!   clean, refused and allowed log lines and the `attachment-secrets` event name each one with its reason (`notRead: [{file, why}]`);
//!   they are left out of the count, and they never refuse the run. A clean text file beside them is still counted.
//! - The scanner's exit is worded as a number: "the scanner exited with code 2", in both scans.
//! - The candidate repository and the scanner's folder are gone after a scan that ran past its limit, and after a scan that was dropped.
//!
//! The scanner is the pinned gitleaks of the host (`GITLEAKS_BIN`, else `gitleaks` on `PATH`). Every sample is built at run time from parts
//! and random bytes: no secret-shaped value appears whole in a source line, and no value of the tests is a credential.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::attachments::AttachmentsHook;
use agentd::direct::hooks::{DirectHook, Hooks};
use direct_support::{Direct, Opts, RUN, sha};
use harness_protocol::direct::{Attachment, DirectOutcome, s3 as keys};
use harness_protocol::runtime::{InvocationResponse, TurnOutcome};
use harness_protocol::store::s3;
use serde_json::{Value, json};
use std::io::Read as _;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const KIND: &str = "attachment-secrets";
const RULE: &str = "generic-api-key";
const NOTES: &str = "notes.md";
const PICTURE: &str = "picture.dat";
const RAW: &str = "raw.dat";
const BINARY: &str = "binary";

fn gitleaks() -> PathBuf {
    if let Some(p) = std::env::var_os("GITLEAKS_BIN") {
        return PathBuf::from(p);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|d| d.join("gitleaks"))
        .find(|p| p.is_file())
        .expect("gitleaks on PATH or GITLEAKS_BIN: the pinned scanner of tools.lock")
}

/// `n` different letters and digits from `/dev/urandom`, three or more of them digits: a value of high entropy.
fn random_mixed(n: usize) -> String {
    let chars: Vec<char> = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"
        .chars()
        .collect();
    let mut urandom = std::fs::File::open("/dev/urandom").unwrap();
    loop {
        let mut out: Vec<char> = Vec::new();
        while out.len() < n {
            let mut b = [0u8; 1];
            urandom.read_exact(&mut b).unwrap();
            let c = chars[usize::from(b[0]) % chars.len()];
            if !out.contains(&c) {
                out.push(c);
            }
        }
        if out.iter().filter(|c| c.is_ascii_digit()).count() >= 3 {
            return out.into_iter().collect();
        }
    }
}

/// Whether the repository's rules flag the third line of `text` once as `generic-api-key` (gitleaks over the file as a directory scan).
fn rules_flag_line_three(text: &str) -> bool {
    let dir = common::scratch("d1400fix-draw");
    std::fs::write(dir.join("sample.md"), text).unwrap();
    let rules = dir.join("rules.toml");
    std::fs::write(&rules, harness_protocol::secret_scan::RULES_TOML).unwrap();
    let out = std::process::Command::new(gitleaks())
        .current_dir(&dir)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &dir)
        .args([
            "dir",
            "--no-banner",
            "--no-color",
            "--log-level=error",
            "--redact",
            "--exit-code=0",
            "--report-format=json",
            "--report-path=-",
        ])
        .arg(format!("--config={}", rules.display()))
        .arg(dir.join("sample.md"))
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let found = v.as_array().unwrap();
    found.len() == 1 && found[0]["RuleID"] == RULE && found[0]["StartLine"] == 3
}

/// A text whose third line the repository's rules flag once as `generic-api-key`, and the value they flag: a random value under a key
/// name, drawn again until the scanner flags it (at most 200 draws; a random value now and then holds a stop word of the rule).
fn flagged_text() -> (String, String) {
    let name = format!("{}_{}_{}", "service", "api", "key");
    for _ in 0..200 {
        let value = random_mixed(32);
        let text = format!("# Fixtures\n\n{name} = \"{value}\"\nThe rest of the notes.\n");
        if rules_flag_line_three(&text) {
            return (text, value);
        }
    }
    panic!("no draw of 200 was flagged by the repository's rules");
}

fn with_members(d: &mut Direct, members: Value) {
    let mut v: Value = serde_json::from_slice(&d.request_json).unwrap();
    for (k, val) in members.as_object().unwrap() {
        v[k] = val.clone();
    }
    let bytes = serde_json::to_vec(&v).unwrap();
    d.aws.put(&keys::request_key(RUN), bytes.clone());
    d.req.request.sha256 = sha(&bytes);
    d.request_json = bytes;
}

async fn run_with_hook(d: &Direct, hook: AttachmentsHook) -> InvocationResponse {
    let hook: Arc<dyn DirectHook> = Arc::new(hook);
    let deps = Deps {
        hooks: Some(Hooks::new(vec![hook])),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await
}

async fn run(d: &Direct) -> InvocationResponse {
    run_with_hook(d, AttachmentsHook::new()).await
}

async fn scanned() -> Direct {
    Direct::start(Opts {
        host_gitleaks: Some(Some(gitleaks())),
        ..Opts::default()
    })
    .await
}

fn secret_events(d: &Direct) -> Vec<Value> {
    d.aws.progress(KIND).into_iter().map(|(_, v)| v).collect()
}

fn scan_lines(d: &Direct) -> Vec<String> {
    d.log
        .lines()
        .into_iter()
        .filter(|l| l.starts_with("direct attachments secret scan"))
        .collect()
}

/// Bytes that git takes for binary (a NUL byte early) and that hold the flagged text after it: a scanner that read them as text would
/// flag them, so a finding would show that the file was read.
fn binary_with(text: &str) -> Vec<u8> {
    let mut bytes = b"\x00\x01\x02 picture header\n".to_vec();
    bytes.extend_from_slice(text.as_bytes());
    bytes
}

/// Every text a run left that a person or a later step reads holds no part of `value`: its events, its log lines, its summary and its
/// answer. The value, and its halves: each half alone is a random run of 16 letters and digits.
fn holds_nowhere(d: &Direct, resp: &InvocationResponse, value: &str) {
    let mut texts: Vec<String> = d.aws.events().iter().map(|(_, v)| v.to_string()).collect();
    texts.extend(d.log.lines());
    if let Some(bytes) = d.aws.get(&keys::summary_key(RUN)) {
        texts.push(String::from_utf8_lossy(&bytes).into_owned());
    }
    texts.push(format!("{resp:?}"));
    let (a, b) = value.split_at(value.len() / 2);
    for t in &texts {
        for part in [value, a, b] {
            assert!(!t.contains(part), "the value appears in: {t}");
        }
    }
}

/// The folders a scan of the attached files made in `scratch` (the candidate repository and the scanner's folder).
fn scan_folders(scratch: &Path) -> Vec<String> {
    std::fs::read_dir(scratch)
        .map(|rd| {
            rd.filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with("attachment-scan-"))
                .collect()
        })
        .unwrap_or_default()
}

/// A scanner that writes a line and then sleeps far past any limit of the tests.
fn slow_scanner(dir: &Path) -> PathBuf {
    let slow = dir.join("slow-scanner");
    std::fs::write(&slow, "#!/bin/sh\nexec sleep 600\n").unwrap();
    std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).unwrap();
    slow
}

/// A scanner that fails with exit code 2 and one line on its standard error.
fn failing_scanner(dir: &Path) -> PathBuf {
    let failing = dir.join("failing-scanner");
    std::fs::write(&failing, "#!/bin/sh\necho 'no rules here' >&2\nexit 2\n").unwrap();
    std::fs::set_permissions(&failing, std::fs::Permissions::from_mode(0o755)).unwrap();
    failing
}

/// A binary attachment (base64, `binary` in its row) beside a clean text file: the binary file is named as not read with the reason
/// `binary`, the clean file alone is counted, and the run goes on.
#[tokio::test(flavor = "multi_thread")]
async fn d1400fix_a_binary_attachment_is_named_not_read_and_the_clean_file_beside_it_is_counted() {
    let (text, value) = flagged_text();
    let mut d = scanned().await;
    with_members(
        &mut d,
        json!({"attachments": [
            Attachment::new(NOTES, "The notes of the fixture.\n"),
            Attachment::binary(PICTURE, &binary_with(&text)),
        ]}),
    );
    let resp = run(&d).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(d.summary().outcome, DirectOutcome::ReportedDone);
    assert_eq!(
        scan_lines(&d),
        [format!(
            "direct attachments secret scan clean: 1 file(s); not read: {PICTURE} ({BINARY})"
        )],
        "TRIGGER: the binary file was counted as scanned and not named"
    );
    let ev = secret_events(&d);
    assert_eq!(ev.len(), 1, "one notice names the file not read: {ev:?}");
    assert_eq!(
        ev[0]["notRead"],
        json!([{"file": PICTURE, "why": BINARY}]),
        "{}",
        ev[0]
    );
    assert!(ev[0].get("findings").is_none(), "{}", ev[0]);
    assert!(ev[0].get("notRun").is_none(), "{}", ev[0]);
    holds_nowhere(&d, &resp, &value);
}

/// An uploaded file that git takes for binary (an upload's row says nothing of its kind) is named as not read too.
#[tokio::test(flavor = "multi_thread")]
async fn d1400fix_an_uploaded_file_git_takes_for_binary_is_named_not_read() {
    let (text, value) = flagged_text();
    let bytes = binary_with(&text);
    let mut d = scanned().await;
    d.aws.put(&s3::upload_key(RUN, RAW), bytes.clone());
    with_members(
        &mut d,
        json!({
            "attachments": [Attachment::new(NOTES, "The notes of the fixture.\n")],
            "uploads": [{"name": RAW, "size": bytes.len(), "sha256": sha(&bytes)}],
        }),
    );
    let resp = run(&d).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(
        scan_lines(&d),
        [format!(
            "direct attachments secret scan clean: 1 file(s); not read: {RAW} ({BINARY})"
        )],
        "TRIGGER: the uploaded binary file was counted as scanned"
    );
    let ev = secret_events(&d);
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0]["notRead"], json!([{"file": RAW, "why": BINARY}]));
    holds_nowhere(&d, &resp, &value);
}

/// A finding beside a binary file: the refusal still names the finding, and its log line names the file not read; a file not read does
/// not refuse the run by itself.
#[tokio::test(flavor = "multi_thread")]
async fn d1400fix_the_refusal_line_names_the_file_not_read_beside_the_finding() {
    let (text, value) = flagged_text();
    let mut d = scanned().await;
    with_members(
        &mut d,
        json!({"attachments": [
            Attachment::new(NOTES, &text),
            Attachment::binary(PICTURE, b"\x00\x01 not text"),
        ]}),
    );
    let resp = run(&d).await;
    assert_ne!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedSetupFailed, "{s:?}");
    assert!(
        s.detail
            .as_deref()
            .is_some_and(|w| w.contains(&format!("{NOTES} line 3 ({RULE})"))),
        "{s:?}"
    );
    assert!(d.prompts_received().is_empty());
    assert_eq!(
        scan_lines(&d),
        [format!(
            "direct attachments secret scan refused the run: {NOTES} line 3 ({RULE}); not read: {PICTURE} ({BINARY})"
        )],
        "TRIGGER: the refusal's log line does not name the file not read"
    );
    let ev = secret_events(&d);
    assert_eq!(
        ev,
        [
            json!({"turn": 1, "kind": KIND, "notRead": [{"file": PICTURE, "why": BINARY}], "notReadCount": 1})
        ],
        "a refused set with a file not read writes the notice with notRead alone"
    );
    holds_nowhere(&d, &resp, &value);
}

/// With the member, the notice of the findings names the files not read too.
#[tokio::test(flavor = "multi_thread")]
async fn d1400fix_the_allowed_notice_names_the_file_not_read() {
    let (text, value) = flagged_text();
    let mut d = scanned().await;
    with_members(
        &mut d,
        json!({
            "attachments": [Attachment::new(NOTES, &text), Attachment::binary(PICTURE, b"\x00\x01 not text")],
            "allowAttachedSecrets": true,
        }),
    );
    let resp = run(&d).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let ev = secret_events(&d);
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(
        ev[0]["findings"],
        json!([{"file": NOTES, "line": 3, "rule": RULE}])
    );
    assert_eq!(ev[0]["allowed"], json!(true));
    assert_eq!(
        ev[0]["notRead"],
        json!([{"file": PICTURE, "why": BINARY}]),
        "TRIGGER: the allowed notice does not name the file not read: {}",
        ev[0]
    );
    assert!(
        scan_lines(&d)
            .iter()
            .any(|l| l.starts_with("direct attachments secret scan: ")
                && l.ends_with(&format!("; not read: {PICTURE} ({BINARY})"))),
        "{:?}",
        scan_lines(&d)
    );
    holds_nowhere(&d, &resp, &value);
}

/// A set of binary files only: nothing is read, so nothing is counted, and the notice names each file.
#[tokio::test(flavor = "multi_thread")]
async fn d1400fix_a_set_of_binary_files_only_counts_none_and_names_each() {
    let mut d = scanned().await;
    with_members(
        &mut d,
        json!({"attachments": [
            Attachment::binary("a.bin", b"\x00\x01 one"),
            Attachment::binary("b.bin", b"\x00\x02 two"),
        ]}),
    );
    let resp = run(&d).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(
        scan_lines(&d),
        ["direct attachments secret scan clean: 0 file(s); not read: a.bin (binary), b.bin (binary)".to_string()],
        "TRIGGER: files that were not read were counted"
    );
    let ev = secret_events(&d);
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(
        ev[0]["notRead"],
        json!([{"file": "a.bin", "why": BINARY}, {"file": "b.bin", "why": BINARY}])
    );
}

/// The scanner's exit reads as a number, not as Rust's text of an optional value.
#[tokio::test(flavor = "multi_thread")]
async fn d1400fix_a_failing_scanner_is_worded_with_its_exit_code() {
    let dir = common::scratch("d1400fix-failing");
    let mut d = Direct::start(Opts {
        host_gitleaks: Some(Some(failing_scanner(&dir))),
        ..Opts::default()
    })
    .await;
    with_members(
        &mut d,
        json!({"attachments": [Attachment::new(NOTES, "plain notes\n")]}),
    );
    let resp = run(&d).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let ev = secret_events(&d);
    assert_eq!(ev.len(), 1, "{ev:?}");
    let why = ev[0]["notRun"].as_str().unwrap_or_default();
    assert!(
        why.contains("the scanner exited with code 2: no rules here"),
        "TRIGGER: the exit is not worded as a number: {why}"
    );
    assert!(!why.contains("Some("), "{why}");
}

/// The end commit's scan (issue 1148) words a failing scanner the same way.
#[tokio::test]
async fn d1400fix_the_end_commit_scan_words_a_failing_scanner_with_its_exit_code() {
    use agentd::leave_out::{Scan, Scanned};
    use agentd::workspace::{TurnAuthor, commit_turn_as_scanned, prepare_local};
    let d = common::scratch("d1400fix-left-out");
    let src = common::python_calc(&d);
    let wt = prepare_local(&d.join("ws"), "run-left-out", "a1", &src)
        .await
        .unwrap();
    std::fs::write(wt.repo.join("notes.md"), "Notes of the session.\n").unwrap();
    let scan = Scan {
        gitleaks: failing_scanner(&d),
        scratch: d.join("agent-data"),
        limit: Duration::from_secs(60),
    };
    let author = TurnAuthor {
        role: "direct",
        agent: "direct",
        task: None,
    };
    let (_, found) = commit_turn_as_scanned(&wt, 1, &author, Some(&scan))
        .await
        .unwrap();
    assert_eq!(
        found,
        Scanned::NotRun("the scanner exited with code 2: no rules here".to_string()),
        "TRIGGER: the exit is not worded as a number"
    );
}

/// A scan that runs past its limit ends as the notice that it did not run, and the candidate repository and the scanner's folder under
/// agentd's data directory are gone.
#[tokio::test(flavor = "multi_thread")]
async fn d1400fix_a_scan_past_its_limit_ends_as_the_notice_and_leaves_no_scan_folder() {
    let dir = common::scratch("d1400fix-slow");
    let mut d = Direct::start(Opts {
        host_gitleaks: Some(Some(slow_scanner(&dir))),
        ..Opts::default()
    })
    .await;
    with_members(
        &mut d,
        json!({"attachments": [Attachment::new(NOTES, "plain notes\n")]}),
    );
    let resp = run_with_hook(&d, AttachmentsHook::with_scan_limit(Duration::from_secs(2))).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(d.summary().outcome, DirectOutcome::ReportedDone);
    let ev = secret_events(&d);
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert!(
        ev[0]["notRun"]
            .as_str()
            .is_some_and(|w| w.contains("did not end within 2 s")),
        "{}",
        ev[0]
    );
    assert_eq!(
        scan_folders(&d.agent_data()),
        Vec::<String>::new(),
        "the scan's folders are removed"
    );
}

/// A scan that is dropped while the scanner runs (the module's own limit fired, the run was ended) leaves no folder behind: the
/// candidate repository and the scanner's folder are removed by a guard that runs on drop too.
#[tokio::test(flavor = "multi_thread")]
async fn d1400fix_a_dropped_scan_leaves_no_scan_folder() {
    use agentd::direct::attachments::scan::scan_files;
    let dir = common::scratch("d1400fix-dropped");
    let file = dir.join(NOTES);
    std::fs::write(&file, "plain notes\n").unwrap();
    let scratch = dir.join("agent-data");
    let slow = slow_scanner(&dir);
    let files = vec![(NOTES.to_string(), file)];
    let started = std::time::Instant::now();
    let dropped = tokio::time::timeout(
        Duration::from_secs(3),
        scan_files(&files, Some(&slow), &scratch, Duration::from_secs(120), 0),
    )
    .await;
    assert!(
        dropped.is_err(),
        "the scan was dropped at the outer limit: {dropped:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(60));
    assert_eq!(
        scan_folders(&scratch),
        Vec::<String>::new(),
        "TRIGGER: a dropped scan left its folders under agentd's data directory"
    );
}

/// The module's limit of the scan part (issue 1400, the second review: it starts at the end of the placement, which no timer cuts) is the
/// scan's own limit and a margin, so the scan's limit always fires first and a long scan ends as the notice, never as a setup failure.
#[test]
fn d1400fix_the_module_limit_is_the_scan_and_a_margin() {
    use agentd::direct::attachments::scan::SCAN_LIMIT;
    let h = AttachmentsHook::new();
    assert_eq!(
        h.scan_part_limit(),
        SCAN_LIMIT + Duration::from_secs(15),
        "TRIGGER: no margin between the scan's limit and the module's"
    );
    let short = AttachmentsHook::with_scan_limit(Duration::from_secs(2));
    assert_eq!(short.scan_part_limit(), Duration::from_secs(2 + 15));
}

/// A file larger than git's big-file threshold (lowered here to 1 KiB; the product pins 512 MiB) is not read by the scanner: it is named
/// as not read with its reason and not counted, even though it holds the flagged text, and a file of exactly the threshold beside it is
/// still read and counted.
#[tokio::test(flavor = "multi_thread")]
async fn d1400fix_a_file_above_a_lowered_threshold_is_named_not_read_and_not_counted() {
    let (text, value) = flagged_text();
    let mut big = text.clone().into_bytes();
    big.resize(1025, b'.');
    let at_limit = vec![b'n'; 1024];
    let mut d = scanned().await;
    with_members(
        &mut d,
        json!({"attachments": [
            Attachment::new("big.txt", std::str::from_utf8(&big).unwrap()),
            Attachment::new(NOTES, std::str::from_utf8(&at_limit).unwrap()),
        ]}),
    );
    let resp = run_with_hook(&d, AttachmentsHook::new().with_big_file_threshold(1024)).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(
        scan_lines(&d),
        ["direct attachments secret scan clean: 1 file(s); not read: big.txt (larger than 1024 bytes)".to_string()],
        "TRIGGER: the file above the threshold was counted as scanned"
    );
    let ev = secret_events(&d);
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(
        ev[0]["notRead"],
        json!([{"file": "big.txt", "why": "larger than 1024 bytes"}])
    );
    holds_nowhere(&d, &resp, &value);
}

/// The pinned threshold is git's own default, 512 MiB, and its reason reads in MiB.
#[test]
fn d1400fix_the_pinned_threshold_is_512_mib() {
    use agentd::direct::attachments::scan::{BIG_FILE_THRESHOLD, larger_than};
    assert_eq!(BIG_FILE_THRESHOLD, 512 * 1024 * 1024);
    assert_eq!(larger_than(BIG_FILE_THRESHOLD), "larger than 512 MiB");
    assert_eq!(larger_than(1024), "larger than 1024 bytes");
}

/// The split before the scan follows git's own rules: a NUL byte in the first 8,000 bytes makes a file binary, one after them does not,
/// a text that is no UTF-8 (sent as base64 because of that) is still read, and a file of exactly the threshold is read while one byte more
/// is not. A file that cannot be measured stays among those read, so the scan itself says why it did not run.
#[test]
fn d1400fix_the_split_before_the_scan_follows_git() {
    use agentd::direct::attachments::scan::{NotRead, not_read};
    let dir = common::scratch("d1400fix-split");
    let put = |name: &str, bytes: &[u8]| {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    };
    let mut late = vec![b'a'; 8000];
    late.push(0);
    let mut early = vec![b'a'; 7999];
    early.push(0);
    let files = vec![
        (
            "latin.txt".to_string(),
            put("latin.txt", b"caf\xe9 notes\n"),
        ),
        ("late.txt".to_string(), put("late.txt", &late)),
        ("early.bin".to_string(), put("early.bin", &early)),
        ("at.txt".to_string(), put("at.txt", &vec![b'n'; 9000])),
        ("over.txt".to_string(), put("over.txt", &vec![b'n'; 9001])),
        ("gone.txt".to_string(), dir.join("gone.txt")),
    ];
    let (read, skipped) = not_read(&files, 9000);
    let read: Vec<&str> = read.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(read, ["latin.txt", "late.txt", "at.txt", "gone.txt"]);
    assert_eq!(
        skipped,
        [
            NotRead {
                file: "early.bin".into(),
                why: "binary".into()
            },
            NotRead {
                file: "over.txt".into(),
                why: "larger than 9000 bytes".into()
            },
        ]
    );
}

/// The notice names at most 20 files not read and counts all of them, and the log line names the rest by their number.
#[test]
fn d1400fix_the_files_not_read_are_listed_up_to_twenty_and_counted() {
    use agentd::direct::attachments::scan::{MAX_LISTED, NotRead, listed_not_read, not_read_tail};
    assert_eq!(not_read_tail(&[]), "");
    let many: Vec<NotRead> = (0..25)
        .map(|n| NotRead {
            file: format!("f{n:02}.bin"),
            why: "binary".into(),
        })
        .collect();
    let words = listed_not_read(&many);
    assert!(
        words.starts_with("f00.bin (binary), f01.bin (binary)"),
        "{words}"
    );
    assert!(
        words.ends_with(&format!("and {} more", 25 - MAX_LISTED)),
        "{words}"
    );
    assert!(!words.contains("f20.bin"), "{words}");
    assert_eq!(not_read_tail(&many[..1]), "; not read: f00.bin (binary)");
}

/// A text file whose name the scanner skips (its rules leave out paths such as `*.pdf` and `package-lock.json` unread) is named as not
/// read with that reason and is not counted, although it holds the flagged text; the clean file beside it is counted.
#[tokio::test(flavor = "multi_thread")]
async fn d1400fix_a_file_whose_name_the_scanner_skips_is_named_not_read() {
    let (text, value) = flagged_text();
    let mut d = scanned().await;
    with_members(
        &mut d,
        json!({"attachments": [
            Attachment::new("report.pdf", &text),
            Attachment::new(NOTES, "The notes of the fixture.\n"),
            Attachment::new("package-lock.json", &text),
        ]}),
    );
    let resp = run(&d).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(
        scan_lines(&d),
        ["direct attachments secret scan clean: 1 file(s); not read: report.pdf (a name the scanner skips), package-lock.json (a name the scanner skips)".to_string()],
        "TRIGGER: a file the scanner skips by its name was counted as scanned"
    );
    let ev = secret_events(&d);
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(
        ev[0]["notRead"],
        json!([
            {"file": "report.pdf", "why": "a name the scanner skips"},
            {"file": "package-lock.json", "why": "a name the scanner skips"},
        ])
    );
    assert_eq!(ev[0]["notReadCount"], json!(2));
    holds_nowhere(&d, &resp, &value);
}

/// A binary row whose start cannot be read (here a directory in the file's place, which opens and gives an error on the read) is no file
/// git takes for binary: it stays among the files the scanner is given, so the scan says why it did not run, and no reason that may be
/// false names it.
#[test]
fn d1400fix_a_binary_row_that_cannot_be_read_stays_among_the_files_read() {
    use agentd::direct::attachments::scan::not_read;
    let dir = common::scratch("d1400fix-unreadable");
    let unreadable = dir.join("unreadable.dat");
    std::fs::create_dir(&unreadable).unwrap();
    let (read, skipped) = not_read(
        &[("unreadable.dat".to_string(), unreadable.clone())],
        1 << 20,
    );
    assert!(
        skipped.is_empty(),
        "TRIGGER: a file that could not be read was named binary: {skipped:?}"
    );
    assert_eq!(read, [("unreadable.dat".to_string(), unreadable)]);
}

// ---- the second review (D1400fixfix): placement cut by no timer, the branches no test reached --------------------------------------

/// Ruling 1 of the second review: placing the files is cut by no timer, as before the scan came. The hook seam sets none over the module
/// (its startup limit is the longest duration there is); the module times its scan alone, from the end of the placement.
#[test]
fn d1400fixfix_the_hook_seam_sets_no_timer_over_the_placement() {
    let shared = agentd::direct::hooks::Limits::default().startup;
    assert_eq!(
        AttachmentsHook::new().startup_limit(shared),
        Duration::MAX,
        "TRIGGER: a timer of the hook seam covers the placement"
    );
    assert_eq!(
        AttachmentsHook::with_scan_limit(Duration::from_secs(2)).startup_limit(shared),
        Duration::MAX
    );
}

/// Ruling 2: a set of files whose names the scanner skips, and nothing else: the probe leaves no file to read, so nothing is counted and
/// the notice names the file, although it holds the flagged text.
#[tokio::test(flavor = "multi_thread")]
async fn d1400fixfix_a_set_of_names_the_scanner_skips_only_counts_none_and_names_it() {
    let (text, value) = flagged_text();
    let mut d = scanned().await;
    with_members(
        &mut d,
        json!({"attachments": [Attachment::new("a.pdf", &text)]}),
    );
    let resp = run(&d).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(
        scan_lines(&d),
        ["direct attachments secret scan clean: 0 file(s); not read: a.pdf (a name the scanner skips)".to_string()]
    );
    let ev = secret_events(&d);
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(
        ev[0]["notRead"],
        json!([{"file": "a.pdf", "why": "a name the scanner skips"}])
    );
    assert_eq!(ev[0]["notReadCount"], json!(1));
    holds_nowhere(&d, &resp, &value);
}

/// A scanner that leaves a folder it cannot be removed from in its working folder (a file in a folder without write permission), so the
/// removal of the scan's folders fails and is tried again, 20 ms apart, then prints an empty report, or sleeps when `sleeps`.
fn locking_scanner(dir: &Path, sleeps: bool) -> PathBuf {
    let path = dir.join(if sleeps { "locking-slow" } else { "locking" });
    let tail = if sleeps {
        "exec sleep 600"
    } else {
        "echo '[]'"
    };
    std::fs::write(
        &path,
        format!("#!/bin/sh\nmkdir -p locked && : > locked/f && chmod 555 locked\n{tail}\n"),
    )
    .unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// Opens what [`locking_scanner`] locked under `scratch` again and removes it.
fn unlock(scratch: &Path) {
    for name in scan_folders(scratch) {
        let locked = scratch.join(&name).join("locked");
        let _ = std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755));
        let _ = std::fs::remove_dir_all(scratch.join(&name));
    }
}

/// Watches `scratch` every millisecond until `ended`: whether it ever saw the scan's removal under way while the scan had not ended (the
/// candidate repository was there and is gone, the scanner's folder is still there). Only a removal off the thread that runs the scan
/// lets the watch run then.
fn watch_removal(
    scratch: PathBuf,
    ended: Arc<std::sync::atomic::AtomicBool>,
) -> tokio::task::JoinHandle<bool> {
    use std::sync::atomic::Ordering;
    tokio::spawn(async move {
        let mut seen_repo = false;
        let mut seen_under_way = false;
        while !ended.load(Ordering::SeqCst) {
            let names = scan_folders(&scratch);
            let repo = names.iter().any(|n| n.ends_with(".git"));
            let cwd = names.iter().any(|n| n.ends_with(".cwd"));
            seen_repo |= repo;
            if seen_repo && !repo && cwd && !ended.load(Ordering::SeqCst) {
                seen_under_way = true;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        seen_under_way
    })
}

fn not_root() -> bool {
    if rustix::process::geteuid().as_raw() == 0 {
        eprintln!("NOT RUN: a folder without write permission - root removes it anyway");
        return false;
    }
    true
}

/// Ruling 4 of the second review: at the end of a scan the removal of its folders (a copy of every attached file, up to several GiB) runs
/// on the blocking pool, not on the thread that runs the scan: on a runtime of one thread another task goes on while it runs.
#[tokio::test]
async fn d1400fixfix_the_removal_at_the_end_of_a_scan_leaves_the_runtime_thread_free() {
    use agentd::direct::attachments::scan::scan_files;
    if !not_root() {
        return;
    }
    let dir = common::scratch("d1400fixfix-end");
    let file = dir.join(NOTES);
    std::fs::write(&file, "plain notes\n").unwrap();
    let scratch = dir.join("agent-data");
    std::fs::create_dir_all(&scratch).unwrap();
    let scanner = locking_scanner(&dir, false);
    let ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watch = watch_removal(scratch.clone(), ended.clone());
    let files = vec![(NOTES.to_string(), file)];
    let found = scan_files(
        &files,
        Some(&scanner),
        &scratch,
        Duration::from_secs(120),
        0,
    )
    .await;
    ended.store(true, std::sync::atomic::Ordering::SeqCst);
    let seen = watch.await.unwrap();
    unlock(&scratch);
    assert!(
        matches!(
            found,
            agentd::direct::attachments::scan::Scanned::Clean { files: 0 }
        ),
        "{found:?}"
    );
    assert!(
        seen,
        "TRIGGER: the removal of the scan's folders ran on the thread of the scan"
    );
}

/// Ruling 4: a scan dropped before its end (the run was ended) removes its folders without holding the async worker: on a runtime of one
/// worker another task goes on while the removal runs, and the folders it can remove are gone when the drop returns.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn d1400fixfix_the_removal_of_a_dropped_scan_leaves_the_worker_free() {
    use agentd::direct::attachments::scan::scan_files;
    if !not_root() {
        return;
    }
    let dir = common::scratch("d1400fixfix-dropped");
    let file = dir.join(NOTES);
    std::fs::write(&file, "plain notes\n").unwrap();
    let scratch = dir.join("agent-data");
    std::fs::create_dir_all(&scratch).unwrap();
    let scanner = locking_scanner(&dir, true);
    let ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watch = watch_removal(scratch.clone(), ended.clone());
    let (s, e) = (scratch.clone(), ended.clone());
    let scan = tokio::spawn(async move {
        let files = vec![(NOTES.to_string(), file)];
        let dropped = tokio::time::timeout(
            Duration::from_secs(2),
            scan_files(&files, Some(&scanner), &s, Duration::from_secs(120), 0),
        )
        .await;
        e.store(true, std::sync::atomic::Ordering::SeqCst);
        dropped.is_err()
    });
    let dropped = scan.await.unwrap();
    let seen = watch.await.unwrap();
    let left = scan_folders(&scratch);
    unlock(&scratch);
    assert!(dropped, "the scan was dropped at the outer limit");
    assert!(
        !left.iter().any(|n| n.ends_with(".git")),
        "the candidate repository is gone: {left:?}"
    );
    assert!(
        seen,
        "TRIGGER: the removal of a dropped scan's folders held the async worker"
    );
}

/// Ruling 2: a scanner that is ended by a signal (here it ends itself with SIGKILL) is named so, in the words both scans share
/// (`leave_out::exit_words`), and the run goes on with the notice.
#[tokio::test(flavor = "multi_thread")]
async fn d1400fixfix_a_scanner_ended_by_a_signal_is_named_so() {
    let dir = common::scratch("d1400fixfix-signal");
    let killed = dir.join("killed-scanner");
    std::fs::write(&killed, "#!/bin/sh\nkill -9 $$\n").unwrap();
    std::fs::set_permissions(&killed, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut d = Direct::start(Opts {
        host_gitleaks: Some(Some(killed)),
        ..Opts::default()
    })
    .await;
    with_members(
        &mut d,
        json!({"attachments": [Attachment::new(NOTES, "plain notes\n")]}),
    );
    let resp = run(&d).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let ev = secret_events(&d);
    assert_eq!(ev.len(), 1, "{ev:?}");
    let why = ev[0]["notRun"].as_str().unwrap_or_default();
    assert!(
        why.starts_with("the scanner was ended by a signal"),
        "{why}"
    );
}

/// Ruling 1 of the second review: a placement that takes two hours (a fake place step that waits on a paused clock, then places the files
/// as the product does) still starts the run: the module's startup through the hooks' own call returns `Ok`, the engine gets the folder
/// and the `attachments` event names the file. The old bound of 60 s would have stopped it.
#[test]
fn d1400fixfix_a_placement_slower_than_the_old_60_s_still_starts_the_run() {
    use agentd::direct::attachments::{ENV_DIR, PlaceStep, Placement};
    use agentd::direct::hooks::HookEnv;
    use agentd::events::{EventRecorder, TurnControls};
    const SLOW: Duration = Duration::from_secs(2 * 60 * 60);
    // The rig runs on a runtime of its own; the module runs on a runtime of one thread whose clock is paused, so two hours pass at once.
    let rig = tokio::runtime::Runtime::new().unwrap();
    let d = rig.block_on(async {
        let mut d = Direct::start(Opts {
            host_gitleaks: Some(None),
            ..Opts::default()
        })
        .await;
        with_members(
            &mut d,
            json!({"attachments": [Attachment::new(NOTES, "plain notes\n")]}),
        );
        d
    });
    let rec = EventRecorder::new(RUN, "direct");
    let (controls, _) = TurnControls::new();
    let env = HookEnv::new(&d.app, &d.req, &rec, &controls);
    // The setup of a run makes agent data before the modules start.
    std::fs::create_dir_all(&env.agent_data).unwrap();
    let request = serde_json::from_slice(&d.request_json).unwrap();
    let slow: PlaceStep = Arc::new(|job: Placement| {
        Box::pin(async move {
            tokio::time::sleep(SLOW).await;
            job.place()
        })
    });
    let paused = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    let mut engine_env = std::collections::BTreeMap::new();
    let (result, waited) = paused.block_on(async {
        let started = tokio::time::Instant::now();
        let result = AttachmentsHook::new()
            .with_place_step(slow)
            .start_with(&env, &request, &mut engine_env)
            .await;
        (result, started.elapsed())
    });
    assert!(waited >= SLOW, "the slow step ran: {waited:?}");
    assert_eq!(
        result,
        Ok(()),
        "TRIGGER: a placement slower than 60 s stopped the run"
    );
    assert!(engine_env.contains_key(ENV_DIR), "{engine_env:?}");
    let names: Vec<Value> = rec
        .drain()
        .into_iter()
        .filter_map(|e| match e.payload {
            harness_protocol::envelope::Payload::Inline { value }
                if value["kind"] == "attachments" =>
            {
                Some(value["names"].clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(names, [json!([NOTES])]);
    drop(rig);
}

/// Ruling 2: the words of a scanner's exit for a status that has no code, a child ended by SIGKILL.
#[test]
fn d1400fixfix_exit_words_of_a_status_ended_by_a_signal() {
    use agentd::leave_out::exit_words;
    let status = std::process::Command::new("sh")
        .args(["-c", "kill -9 $$"])
        .status()
        .unwrap();
    assert_eq!(status.code(), None, "{status:?}");
    assert_eq!(exit_words(&status), "was ended by a signal");
    let coded = std::process::Command::new("sh")
        .args(["-c", "exit 3"])
        .status()
        .unwrap();
    assert_eq!(exit_words(&coded), "exited with code 3");
}

/// Ruling 2: the retry branch of the removal of a scan's folders. A folder that cannot be removed is tried three times, 20 ms apart, and
/// the error of the last try comes back; a folder that is not there is removed already; an open folder is removed.
#[test]
fn d1400fixfix_the_removal_of_a_scan_folder_tries_three_times() {
    use agentd::direct::attachments::scan::remove_scan_folder;
    if !not_root() {
        return;
    }
    let dir = common::scratch("d1400fixfix-retry");
    let folder = dir.join("attachment-scan-1-1.cwd");
    let locked = folder.join("locked");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::write(locked.join("f"), "x").unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
    let started = std::time::Instant::now();
    let failed = remove_scan_folder(&folder);
    let took = started.elapsed();
    assert!(failed.is_err(), "{failed:?}");
    assert!(
        took >= Duration::from_millis(40),
        "two pauses of 20 ms: {took:?}"
    );
    assert!(folder.is_dir());
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(remove_scan_folder(&folder).is_ok());
    assert!(!folder.exists());
    assert!(remove_scan_folder(&folder).is_ok(), "a folder that is gone");
}

/// Ruling 1 of the second review: the module's own timer covers the scan part alone, from the end of the placement, and a scan part that
/// runs past it (here the module's limit is lowered below the scan's own limit) ends as the notice that the scan did not run, never as a
/// setup failure; the scan's folders are gone.
#[tokio::test(flavor = "multi_thread")]
async fn d1400fixfix_a_scan_part_past_the_modules_limit_ends_as_the_notice() {
    let dir = common::scratch("d1400fixfix-module-limit");
    let mut d = Direct::start(Opts {
        host_gitleaks: Some(Some(slow_scanner(&dir))),
        ..Opts::default()
    })
    .await;
    with_members(
        &mut d,
        json!({"attachments": [Attachment::new(NOTES, "plain notes\n")]}),
    );
    let hook = AttachmentsHook::with_scan_limit(Duration::from_secs(120))
        .with_scan_part_limit(Duration::from_secs(2));
    let resp = run_with_hook(&d, hook).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(d.summary().outcome, DirectOutcome::ReportedDone);
    let ev = secret_events(&d);
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(
        ev[0]["notRun"],
        json!("the scan did not end within the module's limit of 2 s")
    );
    assert_eq!(
        scan_lines(&d),
        ["direct attachments secret scan not run: the scan did not end within the module's limit of 2 s".to_string()]
    );
    assert_eq!(scan_folders(&d.agent_data()), Vec::<String>::new());
}

/// Ruling 1 of the second review, through a whole run: the uploaded file of 64 MiB whose SHA-256 check outlasted the 1 ms bound of the
/// first review is placed with no bound at all, scanned after the placement, and the engine gets the prompt; nothing names a placement
/// that did not end.
#[tokio::test(flavor = "multi_thread")]
async fn d1400fixfix_an_upload_whose_check_takes_long_is_placed_and_scanned() {
    let bytes = vec![b'x'; 64 * 1024 * 1024];
    let mut d = scanned().await;
    d.aws.put(&s3::upload_key(RUN, RAW), bytes.clone());
    with_members(
        &mut d,
        json!({"uploads": [{"name": RAW, "size": bytes.len(), "sha256": sha(&bytes)}]}),
    );
    let resp = run(&d).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone, "{s:?}");
    assert!(
        !s.detail
            .as_deref()
            .is_some_and(|w| w.contains("placing the files")),
        "{s:?}"
    );
    assert!(
        !d.prompts_received().is_empty(),
        "the engine got the prompt"
    );
    assert_eq!(
        scan_lines(&d),
        ["direct attachments secret scan clean: 1 file(s)".to_string()]
    );
    let placed: Vec<Value> = d
        .aws
        .progress("attachments")
        .into_iter()
        .map(|(_, v)| v)
        .collect();
    assert_eq!(placed.len(), 1, "{placed:?}");
    assert_eq!(placed[0]["names"], json!([RAW]));
    assert_eq!(placed[0]["bytes"], json!(bytes.len()));
    assert!(secret_events(&d).is_empty(), "{:?}", secret_events(&d));
}

/// Starts a scan with a scanner that never ends as a task of `rt`, waits until the scanner runs (its folder is there), then shuts the runtime
/// down, which drops the scan: what is under the scratch folder 3 s later.
fn dropped_at_shutdown(rt: tokio::runtime::Runtime, label: &str) -> Vec<String> {
    use agentd::direct::attachments::scan::scan_files;
    let dir = common::scratch(label);
    let file = dir.join(NOTES);
    std::fs::write(&file, "plain notes\n").unwrap();
    let scratch = dir.join("agent-data");
    std::fs::create_dir_all(&scratch).unwrap();
    let slow = slow_scanner(&dir);
    let s = scratch.clone();
    rt.spawn(async move {
        let files = vec![(NOTES.to_string(), file)];
        let _ = scan_files(&files, Some(&slow), &s, Duration::from_secs(600), 0).await;
    });
    // The task runs on the runtime's own threads (several workers) or while this thread drives it (one thread).
    rt.block_on(async {
        let started = std::time::Instant::now();
        while !scan_folders(&scratch).iter().any(|n| n.ends_with(".cwd"))
            && started.elapsed() < Duration::from_secs(30)
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    });
    assert!(!scan_folders(&scratch).is_empty(), "the scan had started");
    drop(rt);
    std::thread::sleep(Duration::from_secs(3));
    scan_folders(&scratch)
}

/// Ruling 4 of the second review keeps the guarantee of the guard: a scan that its runtime of one thread drops when it shuts down still
/// leaves no copy of the attached files under agentd's data directory.
#[test]
fn d1400fixfix_a_scan_dropped_when_a_one_thread_runtime_shuts_down_leaves_no_folder() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let left = dropped_at_shutdown(rt, "d1400fixfix-shutdown-one");
    assert_eq!(
        left,
        Vec::<String>::new(),
        "TRIGGER: a scan dropped at the shutdown of its runtime left its folders"
    );
}

/// The same on a runtime of several workers: the drop at shutdown neither panics nor leaves a folder.
#[test]
fn d1400fixfix_a_scan_dropped_when_a_multi_thread_runtime_shuts_down_leaves_no_folder() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let left = dropped_at_shutdown(rt, "d1400fixfix-shutdown-multi");
    assert_eq!(
        left,
        Vec::<String>::new(),
        "TRIGGER: a scan dropped at the shutdown of its runtime left its folders"
    );
}

/// The review of the second fix: placing the files (the size and SHA-256 check of each upload, up to 5,368,709,120 bytes each) runs off the
/// runtime's thread, as the removal does, with no timer. On a runtime of one thread a ticker task goes on while an upload of 128 MiB is
/// checked and placed: its longest gap is far below the time the startup took.
#[test]
fn d1400fixfix_placing_the_files_leaves_the_runtime_thread_free() {
    use agentd::direct::hooks::HookEnv;
    use agentd::events::{EventRecorder, TurnControls};
    use std::sync::atomic::{AtomicBool, Ordering};
    let rig = tokio::runtime::Runtime::new().unwrap();
    let bytes = vec![b'x'; 128 * 1024 * 1024];
    let d = rig.block_on(async {
        let mut d = Direct::start(Opts {
            host_gitleaks: Some(None),
            ..Opts::default()
        })
        .await;
        with_members(
            &mut d,
            json!({"uploads": [{"name": RAW, "size": bytes.len(), "sha256": sha(&bytes)}]}),
        );
        d
    });
    let rec = EventRecorder::new(RUN, "direct");
    let (controls, _) = TurnControls::new();
    let env = HookEnv::new(&d.app, &d.req, &rec, &controls);
    // The setup of a run makes agent data and reads each upload into its folder before the modules start.
    let file = agentd::direct::attachments::uploads::path(&env.agent_data, RAW);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, &bytes).unwrap();
    let request = serde_json::from_slice(&d.request_json).unwrap();
    let one = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut engine_env = std::collections::BTreeMap::new();
    let (result, took, gap) = one.block_on(async {
        let done = Arc::new(AtomicBool::new(false));
        let seen = done.clone();
        let ticker = tokio::spawn(async move {
            let mut last = std::time::Instant::now();
            let mut gap = Duration::ZERO;
            while !seen.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(1)).await;
                gap = gap.max(last.elapsed());
                last = std::time::Instant::now();
            }
            gap
        });
        tokio::task::yield_now().await;
        let started = std::time::Instant::now();
        let result = AttachmentsHook::new()
            .start_with(&env, &request, &mut engine_env)
            .await;
        let took = started.elapsed();
        done.store(true, Ordering::SeqCst);
        (result, took, ticker.await.unwrap())
    });
    assert_eq!(result, Ok(()));
    assert!(engine_env.contains_key(agentd::direct::attachments::ENV_DIR));
    assert!(
        took >= Duration::from_millis(200),
        "the check took {took:?}"
    );
    assert!(
        gap < took / 2,
        "TRIGGER: placing the files held the runtime's thread: the ticker stood still {gap:?} of {took:?}"
    );
    drop(rig);
}

/// A place step that panics on the blocking pool is raised again on the module's task, so the hooks' guard stops the run with its own
/// words (`module attachments panicked in on_startup`) before any prompt, as a panic of an inline placement did.
#[tokio::test(flavor = "multi_thread")]
async fn d1400fixfix_a_place_step_that_panics_off_the_runtime_stops_the_run_with_the_guards_words()
{
    use agentd::direct::attachments::{PlaceStep, Placement, place_off_the_runtime};
    let mut d = scanned().await;
    with_members(
        &mut d,
        json!({"attachments": [Attachment::new(NOTES, "plain notes\n")]}),
    );
    let panics: PlaceStep = Arc::new(|_job: Placement| {
        Box::pin(place_off_the_runtime(|| {
            panic!("a placement that fails hard")
        }))
    });
    let resp = run_with_hook(&d, AttachmentsHook::new().with_place_step(panics)).await;
    assert_ne!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedSetupFailed, "{s:?}");
    assert!(
        s.detail
            .as_deref()
            .is_some_and(|w| w.contains("module attachments panicked in on_startup")),
        "{s:?}"
    );
    assert!(d.prompts_received().is_empty());
}
