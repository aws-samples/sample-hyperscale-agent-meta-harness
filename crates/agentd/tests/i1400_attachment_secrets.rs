//! Issue 1400: the files of `--attach` are scanned before the engine starts. The attachments module scans the files it placed (the inline
//! `attachments` of the request and the `uploads` the setup read from the run's input) with the delivery's scanner and rules; a finding ends
//! the run `stopped_setup_failed` before any model call with one sentence that names each file, its line and the rule, never the matched
//! text, unless the request holds `allowAttachedSecrets: true`: then one `attachment-secrets` event records the findings and the run goes
//! on. A clean set writes one log line and no event; a run without attachments has no scan at all; a scan that cannot run lets the run go
//! on with one `attachment-secrets` event that says why (the delivery's own scan still judges every commit).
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
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const KIND: &str = "attachment-secrets";
const RULE: &str = "generic-api-key";
const NOTES: &str = "notes.md";
const UPLOADED: &str = "fixtures.txt";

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
    panic!("no draw of 200 is flagged by the rules at line 3");
}

/// Whether the repository's rules flag `text` once, as `generic-api-key` at line 3.
fn rules_flag_line_three(text: &str) -> bool {
    let dir = common::scratch("i1400-draw");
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

/// Puts members into the request the run fetches, and the hash the invocation carries.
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

/// A run whose scanner is the host's pinned gitleaks.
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
        .filter(|l| l.contains("secret scan"))
        .collect()
}

/// Every text a run left that a person or a later step reads: its events, its log lines, its summary and its answer. None holds the value.
fn holds_nowhere(d: &Direct, resp: &InvocationResponse, value: &str) {
    let mut texts: Vec<String> = d.aws.events().iter().map(|(_, v)| v.to_string()).collect();
    texts.extend(d.log.lines());
    if let Some(bytes) = d.aws.get(&keys::summary_key(RUN)) {
        texts.push(String::from_utf8_lossy(&bytes).into_owned());
    }
    texts.push(format!("{resp:?}"));
    // The value, and its halves: each half alone is a random run of 16 letters and digits.
    let (a, b) = value.split_at(value.len() / 2);
    for t in &texts {
        for part in [value, a, b] {
            assert!(!t.contains(part), "the value appears in: {t}");
        }
    }
}

async fn stopped(d: &Direct) -> (String, InvocationResponse) {
    let resp = run(d).await;
    assert_ne!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedSetupFailed,
        "TRIGGER: the run went on to the engine: {s:?}"
    );
    assert!(
        d.prompts_received().is_empty(),
        "the engine never got a prompt"
    );
    (s.detail.unwrap(), resp)
}

#[tokio::test(flavor = "multi_thread")]
async fn i1400_an_inline_attachment_with_a_secret_shape_stops_the_run_before_any_prompt() {
    let (text, value) = flagged_text();
    let mut d = scanned().await;
    with_members(
        &mut d,
        json!({"attachments": [Attachment::new(NOTES, &text)]}),
    );
    let (detail, resp) = stopped(&d).await;
    assert!(
        detail.contains(&format!("{NOTES} line 3 ({RULE})")),
        "the file, the line and the rule: {detail}"
    );
    assert!(detail.contains("--allow-attached-secrets"), "{detail}");
    assert!(detail.contains("ham update"), "{detail}");
    holds_nowhere(&d, &resp, &value);
    assert!(secret_events(&d).is_empty(), "a refusal writes no notice");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1400_an_uploaded_file_with_a_secret_shape_stops_the_run_before_any_prompt() {
    let (text, value) = flagged_text();
    let mut d = scanned().await;
    d.aws
        .put(&s3::upload_key(RUN, UPLOADED), text.clone().into_bytes());
    with_members(
        &mut d,
        json!({"uploads": [{"name": UPLOADED, "size": text.len(), "sha256": sha(text.as_bytes())}]}),
    );
    let (detail, resp) = stopped(&d).await;
    assert!(
        detail.contains(&format!("{UPLOADED} line 3 ({RULE})")),
        "the file, the line and the rule: {detail}"
    );
    holds_nowhere(&d, &resp, &value);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1400_with_the_member_the_run_goes_on_with_one_notice() {
    let (text, value) = flagged_text();
    let mut d = scanned().await;
    with_members(
        &mut d,
        json!({"attachments": [Attachment::new(NOTES, &text)], "allowAttachedSecrets": true}),
    );
    let resp = run(&d).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(d.summary().outcome, DirectOutcome::ReportedDone);
    assert_eq!(d.prompts_received().len(), 1, "the engine got the prompt");
    let ev = secret_events(&d);
    assert_eq!(ev.len(), 1, "TRIGGER: one notice: {ev:?}");
    assert_eq!(ev[0]["allowed"], json!(true), "{}", ev[0]);
    assert_eq!(
        ev[0]["findings"],
        json!([{"file": NOTES, "line": 3, "rule": RULE}]),
        "{}",
        ev[0]
    );
    assert!(
        scan_lines(&d)
            .iter()
            .any(|l| l.starts_with("direct attachments secret scan: ")),
        "{:?}",
        d.log.lines()
    );
    holds_nowhere(&d, &resp, &value);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1400_a_clean_attachment_passes_with_no_notice() {
    let mut d = scanned().await;
    with_members(
        &mut d,
        json!({"attachments": [Attachment::new(NOTES, "The API takes a page token.\nSecond line.\n")]}),
    );
    let resp = run(&d).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(d.summary().outcome, DirectOutcome::ReportedDone);
    assert!(secret_events(&d).is_empty(), "{:?}", secret_events(&d));
    assert_eq!(
        scan_lines(&d),
        ["direct attachments secret scan clean: 1 file(s)".to_string()],
        "TRIGGER: the scan ran and said so once"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1400_a_run_without_attachments_writes_no_notice_and_no_scan_line() {
    let d = scanned().await;
    let resp = run(&d).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert!(secret_events(&d).is_empty());
    assert!(scan_lines(&d).is_empty(), "{:?}", scan_lines(&d));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1400_a_missing_scanner_lets_the_run_go_on_and_the_notice_says_why() {
    let (text, value) = flagged_text();
    let dir = common::scratch("i1400-missing");
    let mut d = Direct::start(Opts {
        host_gitleaks: Some(Some(dir.join("no-such-scanner"))),
        ..Opts::default()
    })
    .await;
    with_members(
        &mut d,
        json!({"attachments": [Attachment::new(NOTES, &text)]}),
    );
    let resp = run(&d).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(d.prompts_received().len(), 1, "the engine got the prompt");
    let ev = secret_events(&d);
    assert_eq!(ev.len(), 1, "TRIGGER: one notice: {ev:?}");
    let why = ev[0]["notRun"].as_str().unwrap_or_default().to_string();
    assert!(why.contains("scanner"), "{}", ev[0]);
    assert!(ev[0].get("findings").is_none(), "{}", ev[0]);
    assert!(
        scan_lines(&d)
            .iter()
            .any(|l| l == &format!("direct attachments secret scan not run: {why}")),
        "{:?}",
        d.log.lines()
    );
    holds_nowhere(&d, &resp, &value);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1400_no_scanner_configured_lets_the_run_go_on_and_the_notice_says_why() {
    let mut d = Direct::start(Opts {
        host_gitleaks: Some(None),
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
    assert_eq!(ev.len(), 1, "TRIGGER: one notice: {ev:?}");
    assert!(
        ev[0]["notRun"]
            .as_str()
            .is_some_and(|w| w.contains("no scanner")),
        "{}",
        ev[0]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1400_a_scanner_that_does_not_end_is_ended_at_its_limit_and_the_run_goes_on() {
    let dir = common::scratch("i1400-slow");
    let slow = dir.join("slow-scanner");
    std::fs::write(&slow, "#!/bin/sh\nexec sleep 600\n").unwrap();
    std::fs::set_permissions(&slow, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut d = Direct::start(Opts {
        host_gitleaks: Some(Some(slow)),
        ..Opts::default()
    })
    .await;
    with_members(
        &mut d,
        json!({"attachments": [Attachment::new(NOTES, "plain notes\n")]}),
    );
    let started = std::time::Instant::now();
    let resp = run_with_hook(&d, AttachmentsHook::with_scan_limit(Duration::from_secs(2))).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert!(
        started.elapsed() < Duration::from_secs(120),
        "the scan was ended at its limit"
    );
    let ev = secret_events(&d);
    assert_eq!(ev.len(), 1, "TRIGGER: one notice: {ev:?}");
    assert!(
        ev[0]["notRun"]
            .as_str()
            .is_some_and(|w| w.contains("did not end within 2 s")),
        "{}",
        ev[0]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1400_the_products_own_module_set_scans_too() {
    // No `Deps.hooks`: the driver registers `Hooks::standard`, the modules of the product, and the attachments module is among them.
    let (text, value) = flagged_text();
    let mut d = scanned().await;
    with_members(
        &mut d,
        json!({"attachments": [Attachment::new(NOTES, &text)]}),
    );
    let resp = agentd::direct::run_with(&d.app, d.req.clone(), &Deps::default()).await;
    assert_ne!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedSetupFailed,
        "TRIGGER: {s:?}"
    );
    assert!(d.prompts_received().is_empty());
    holds_nowhere(&d, &resp, &value);
}

#[test]
fn i1400_the_sentence_names_each_finding_once_in_order_and_counts_the_rest() {
    use agentd::direct::attachments::scan::{
        AttachedFinding, MAX_LISTED, listed, refusal, report_findings,
    };
    let hit = |file: &str, line: u64| json!({"RuleID": RULE, "File": file, "StartLine": line, "Secret": "REDACTED", "Match": "REDACTED"});
    let report = json!([
        hit("b.md", 9),
        hit("a.md", 3),
        hit("b.md", 9),
        hit("a.md", 1)
    ])
    .to_string();
    let found = report_findings(&report, &["a.md", "b.md"]).unwrap();
    assert_eq!(
        listed(&found),
        format!("a.md line 1 ({RULE}), a.md line 3 ({RULE}), b.md line 9 ({RULE})")
    );
    // A finding that names no attached file is no finding the run can name: the scan says it could not judge the set.
    assert!(report_findings(&report, &["a.md"]).is_err());
    let many: Vec<AttachedFinding> = (1..=40)
        .map(|n| AttachedFinding {
            file: NOTES.into(),
            line: n,
            rule: RULE.into(),
        })
        .collect();
    let words = refusal(&many);
    assert!(words.contains("found 40 line(s)"), "{words}");
    assert!(
        words.contains(&format!("and {} more", 40 - MAX_LISTED)),
        "{words}"
    );
    assert!(words.contains("--allow-attached-secrets"), "{words}");
    assert!(
        words.chars().count() <= harness_protocol::direct::MAX_DIRECT_DETAIL_CHARS,
        "{} characters: {words}",
        words.chars().count()
    );
}

/// The scan's candidate repository holds a copy of every attached file: when that copy does not fit on the session's disk beside its
/// low-room mark, the scan does not run (it would fill the disk the run needs), and the run goes on with the notice that says why.
#[tokio::test(flavor = "multi_thread")]
async fn i1400_a_scan_whose_copy_would_not_fit_on_the_disk_does_not_run_and_says_why() {
    let (text, value) = flagged_text();
    let mut d = Direct::start(Opts {
        host_gitleaks: Some(Some(gitleaks())),
        // The low-room mark at its ceiling (16 TiB): no disk keeps that much free beside the copy.
        edit_cfg: Some(Box::new(|c: &mut agentd::config::Config| {
            c.direct.disk_low_mb = agentd::direct::disk::MAX_MB;
        })),
        ..Opts::default()
    })
    .await;
    with_members(
        &mut d,
        json!({"attachments": [Attachment::new(NOTES, &text)]}),
    );
    let resp = run(&d).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let ev = secret_events(&d);
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert!(
        ev[0]["notRun"]
            .as_str()
            .is_some_and(|w| w.contains("does not fit on the session's disk")),
        "TRIGGER: the scan did not run for want of room: {}",
        ev[0]
    );
    holds_nowhere(&d, &resp, &value);
}

/// A scanner that exits with an error: the run goes on, and the notice says the scanner exited with its code.
#[tokio::test(flavor = "multi_thread")]
async fn i1400_a_scanner_that_fails_lets_the_run_go_on_and_the_notice_names_its_exit() {
    let dir = common::scratch("i1400-failing");
    let failing = dir.join("failing-scanner");
    std::fs::write(&failing, "#!/bin/sh\necho 'no rules here' >&2\nexit 2\n").unwrap();
    std::fs::set_permissions(&failing, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut d = Direct::start(Opts {
        host_gitleaks: Some(Some(failing)),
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
    assert!(
        ev[0]["notRun"]
            .as_str()
            .is_some_and(|w| w.contains("the scanner exited with code 2")),
        "{}",
        ev[0]
    );
}

/// A later session of a run that went on with the member places the files again and scans them again: its own events hold one notice.
#[tokio::test(flavor = "multi_thread")]
async fn i1400_a_later_session_scans_the_files_again_and_records_its_own_notice() {
    use harness_protocol::direct::{DirectSlice, validate_direct_invocation};
    use harness_protocol::runtime::RepoSource;
    let (text, value) = flagged_text();
    let members =
        json!({"attachments": [Attachment::new(NOTES, &text)], "allowAttachedSecrets": true});
    let mut d1 = scanned().await;
    with_members(&mut d1, members.clone());
    let resp = run(&d1).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(secret_events(&d1).len(), 1);
    let s = d1.summary();
    let head = s.git.head_sha.clone().expect("session 1 delivered a head");
    let base = s.git.base_sha.clone().expect("session 1 has a base");
    let bundle = d1
        .aws
        .get(&keys::bundle_key(RUN))
        .expect("session 1 bundled its work");
    let mut d2 = scanned().await;
    d2.aws.put(&keys::bundle_key_t(RUN, 1), bundle);
    d2.req.turn = 2;
    d2.req.runtime_session_id = format!("{RUN}-direct-g00000002");
    d2.req.repo = RepoSource::S3Bundle {
        uri: keys::uri(direct_support::BUCKET, &keys::bundle_key_t(RUN, 1)),
    };
    d2.req.slice = Some(DirectSlice {
        last: true,
        base_sha: Some(base),
        restore_head: Some(head),
        sessions_before: Some(1),
        brief: None,
        secret_findings: Vec::new(),
        secret_findings_left_out: 0,
        report_only: false,
        report_session_ok: false,
    });
    validate_direct_invocation(&d2.req).expect("the invocation of session 2 is valid");
    with_members(&mut d2, members);
    let resp = run(&d2).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let ev = secret_events(&d2);
    assert_eq!(
        ev.len(),
        1,
        "session 2 scans again and records its own notice: {ev:?}"
    );
    assert_eq!(
        ev[0]["findings"],
        json!([{"file": NOTES, "line": 3, "rule": RULE}])
    );
    holds_nowhere(&d2, &resp, &value);
}
