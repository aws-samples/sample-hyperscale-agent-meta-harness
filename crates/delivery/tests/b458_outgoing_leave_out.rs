//! Issue 470, second review, findings N1, N2 and N4: a text the engine wrote that the secret scan flags never blocks the delivery. The
//! harness leaves that text out of what leaves (the pull request description and its comments, EVIDENCE.md, the zip's copies of
//! `evidence/direct.json` and `evidence/test-report.json`), puts a sentence of its own in its place that names the rule, the field and
//! the line and says the text stays in the run's events, and delivers the code.
//!
//! The credential is built at run time: no key-shaped literal is committed.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::gateway::{Gateway, PushPrRequest};
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager};
use harness_protocol::store::s3;
use harness_protocol::store::s3::verified_bundle_key;
use std::io::{Cursor, Read};
use std::path::PathBuf;

/// An AWS access key id pattern built at run time: a real credential shape.
fn planted_key() -> String {
    format!("{}{}", "AKIA", "Q3VZ7WJ2XK5M4NPL")
}

/// The engine's message: its second line holds the credential.
fn leaking_message() -> String {
    format!(
        "I removed the key from src/settings.py.\nIt was KEY_ID = '{}'.\nAll tests pass.",
        planted_key()
    )
}

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    remotes: PathBuf,
    base: String,
    head: String,
    bundle: Vec<u8>,
}

fn world() -> World {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let remotes = root.join("codecommit");
    std::fs::create_dir_all(&remotes).unwrap();
    std::fs::create_dir_all(root.join("home")).unwrap();
    let (work, shas) = work_repo(
        &root,
        "work",
        &[&[("src/calc.py", "def add(a, b):\n    return a + b\n")]],
    );
    publish(&work, &remotes, FIXTURE);
    commit(
        &work,
        &[("src/calc.py", Some("def add(a, b):\n    return b + a\n"))],
        "agent turn",
    );
    let f = root.join("verified.bundle");
    let head = verified_bundle(&work, RUN, &f);
    World {
        _tmp: tmp,
        bundle: std::fs::read(&f).unwrap(),
        root,
        remotes,
        base: shas[0].clone(),
        head,
    }
}

impl World {
    fn gateway(&self) -> Gateway<FakeCodeCommit, FakeAllowlist, MemBlobs, LocalRemotes> {
        let home = self.root.join("home");
        let gw = Gateway {
            codecommit: FakeCodeCommit::new(&self.remotes),
            allowlist: FakeAllowlist::with(&[&format!("cc:{FIXTURE}")]),
            blobs: MemBlobs::default(),
            remotes: LocalRemotes::new(&self.remotes),
            git: Git::new("git", &home),
            stage: "live".into(),
            owner: "team-a".into(),
            bucket: BUCKET.into(),
            work_root: self.root.join("gw"),
            gitleaks_bin: common_gitleaks_bin(),
            clock: || 1_790_337_600,
            repo_names: Default::default(),
            throttle: Default::default(),
        };
        gw.blobs
            .insert(&verified_bundle_key(RUN), self.bundle.clone());
        gw
    }
    fn packager(&self) -> Packager<MemBlobs, FakeArtifacts> {
        let home = self.root.join("home");
        let p = Packager {
            blobs: MemBlobs::default(),
            artifacts: FakeArtifacts::default(),
            git: Git::new("git", &home),
            bucket: BUCKET.into(),
            work_root: self.root.join("pk"),
            gitleaks_bin: common_gitleaks_bin(),
        };
        p.blobs
            .insert(&verified_bundle_key(RUN), self.bundle.clone());
        p
    }
    fn push(&self, description: &str, comments: Vec<String>) -> PushPrRequest {
        PushPrRequest {
            run_id: RUN.into(),
            target: format!("cc:{FIXTURE}").parse().unwrap(),
            head_sha: self.head.clone(),
            title: "Deliver".into(),
            description: description.into(),
            comments,
            source_ref: None,
            follow_up: None,
            aim_base: None,
            workflow_files: false,
            workflow_base: None,
            risk_base: None,
        }
    }
    fn package(&self, direct: serde_json::Value) -> PackageRequest {
        serde_json::from_value(serde_json::json!({
            "runId": RUN, "repo": FIXTURE, "baseSha": self.base, "headSha": self.head,
            "objective": "o", "direct": direct,
        }))
        .unwrap()
    }
    /// Every entry of the zip the packager stored, by its path below the top directory.
    fn zip_entries(&self, p: &Packager<MemBlobs, FakeArtifacts>) -> Vec<(String, Vec<u8>)> {
        let key = s3::deliverable_key(RUN, FIXTURE, &self.head[..7]);
        let zip = p.blobs.get(&key).expect("the zip is stored");
        let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
        let mut out = Vec::new();
        for i in 0..a.len() {
            let mut f = a.by_index(i).unwrap();
            let name = f.name().unwrap().to_string();
            let rel = name
                .split_once('/')
                .map_or(name.clone(), |(_, r)| r.to_string());
            let mut bytes = Vec::new();
            f.read_to_end(&mut bytes).unwrap();
            out.push((rel, bytes));
        }
        out
    }
}

fn direct_with(message: &str) -> serde_json::Value {
    serde_json::json!({
        "outcome": "reported_done", "label": "Cline reported done", "modelId": "m", "rules": [], "headSource": "final",
        "clineMessage": message,
    })
}

/// The description run-session writes: the label, the run line, the message quoted under its heading, the closing sentence.
fn description_with(message: &str) -> String {
    format!(
        "Cline reported done\nRun {RUN}. Model m.\n\nCline's last message:\n{}\n\nThe harness made no judgment of the work.",
        quoted(message)
    )
}

fn quoted(message: &str) -> String {
    message
        .lines()
        .map(|l| format!("> {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The harness sentence that stands where the flagged text was: rule, field and line, and where the text stays.
fn assert_sentence(text: &str, field: &str, line: u64) {
    assert!(text.contains("aws-access-token"), "names the rule: {text}");
    assert!(
        text.contains(&format!("{field} line {line}")),
        "names the field {field:?} and the line {line}: {text}"
    );
    assert!(
        text.contains("stays in the run's"),
        "says where the text stays: {text}"
    );
    assert!(!text.contains(&planted_key()), "never the value: {text}");
}

/// The sentence for the engine's message says the message stays in the run's events.
fn assert_message_sentence(text: &str, field: &str, line: u64) {
    assert_sentence(text, field, line);
    assert!(
        text.contains("The message stays in the run's events"),
        "says the message stays in the run's events: {text}"
    );
}

/// N1: a flagged pull request description and comment leave the engine's text out, and the pull request opens with the code.
#[tokio::test]
async fn b458_outgoing_a_flagged_message_is_left_out_of_the_pull_request_and_the_code_is_delivered()
{
    let w = world();
    let gw = w.gateway();
    let comment = format!(
        "Cline's last message, whole:\n\n{}",
        quoted(&leaking_message())
    );
    let out = gw
        .push_pr(&w.push(&description_with(&leaking_message()), vec![comment]))
        .await
        .expect("a flagged engine text never refuses the delivery");
    assert_eq!(out.head_sha, w.head);
    let bare = w.remotes.join(format!("{FIXTURE}.git"));
    assert!(
        refs(&bare).contains_key(&format!("refs/heads/harness/{RUN}")),
        "the code is pushed"
    );
    let prs = gw.codecommit.prs.lock().unwrap();
    assert_eq!(prs.len(), 1, "one pull request");
    let description = &prs[0].0.description;
    assert!(
        !description.contains("KEY_ID") && !description.contains("I removed the key"),
        "the whole message is left out: {description}"
    );
    assert!(
        description.starts_with("Cline reported done\n"),
        "the harness's own lines stay: {description}"
    );
    assert!(
        description.contains("The harness made no judgment of the work."),
        "{description}"
    );
    assert_message_sentence(description, "pull request description", 6);
    let comments = gw.codecommit.comments.lock().unwrap();
    let posted: Vec<&str> = comments.iter().map(|c| c.content.as_str()).collect();
    assert!(!posted.is_empty(), "the comment is posted");
    assert_message_sentence(posted[0], "pull request comment 1", 4);
    assert!(
        posted.iter().all(|c| !c.contains(&planted_key())),
        "{posted:?}"
    );
}

/// N1 and N2: a flagged message in the packager's request and in the evidence record leaves the zip's EVIDENCE.md and its copy of
/// `evidence/direct.json`; the zip is published with the code.
#[tokio::test]
async fn b458_outgoing_a_flagged_message_is_left_out_of_the_zip_and_the_zip_is_published() {
    let w = world();
    let p = w.packager();
    let record = serde_json::json!({
        "schemaVersion": 1, "runId": RUN,
        "summary": {"clineMessage": leaking_message(), "outcome": "reported_done"},
    });
    p.blobs.insert(
        &format!("runs/{RUN}/evidence/direct.json"),
        serde_json::to_vec_pretty(&record).unwrap(),
    );
    p.package(&w.package(direct_with(&leaking_message())))
        .await
        .expect("a flagged engine text never refuses the zip");
    let entries = w.zip_entries(&p);
    assert!(
        entries.iter().any(|(n, _)| n.starts_with("src/")),
        "the code is zipped"
    );
    for (name, bytes) in &entries {
        assert!(
            !text(bytes).contains(&planted_key()),
            "{name} leaks the value"
        );
    }
    let md = text(&entries.iter().find(|(n, _)| n == "EVIDENCE.md").unwrap().1);
    assert!(md.contains("## Cline's last message"), "{md}");
    assert!(
        !md.contains("I removed the key"),
        "the message is left out: {md}"
    );
    assert!(md.contains("aws-access-token"), "{md}");
    assert!(md.contains("EVIDENCE.md line"), "{md}");
    assert!(md.contains("run's events"), "{md}");
    let record = text(
        &entries
            .iter()
            .find(|(n, _)| n == "evidence/direct.json")
            .unwrap()
            .1,
    );
    let parsed: serde_json::Value = serde_json::from_str(&record).expect("the record stays JSON");
    assert_eq!(parsed["runId"], RUN, "the other members stay");
    assert_eq!(parsed["summary"]["outcome"], "reported_done");
    assert_message_sentence(
        parsed["summary"]["clineMessage"].as_str().unwrap(),
        "evidence/direct.json",
        5,
    );
    assert!(
        !p.artifacts.items.lock().unwrap().is_empty(),
        "the artifact item is written"
    );
}

/// N2: each step's output in `evidence/test-report.json`, the detail row of EVIDENCE.md and a record over 16 MiB are scanned as they
/// will be zipped; the flagged member, line or record is left out with the harness sentence, and the zip is published.
#[tokio::test]
async fn b458_outgoing_the_test_report_the_detail_row_and_a_large_record_are_scanned_before_they_are_zipped()
 {
    let w = world();
    let p = w.packager();
    let report = serde_json::json!({
        "schemaVersion": 1, "runId": RUN, "headSha": w.head, "status": "ran",
        "steps": [{"role": "test", "command": "pytest -q", "exitCode": 0,
            "outputTail": format!("collected 3 items\nexport KEY_ID={}\n3 passed\n", planted_key())}],
    });
    let stored = serde_json::to_vec_pretty(&report).unwrap();
    // The line of the stored record that holds the step's output: the line the sentence names.
    let output_line = text(&stored)
        .lines()
        .position(|l| l.contains("\"outputTail\""))
        .unwrap() as u64
        + 1;
    p.blobs
        .insert(&format!("runs/{RUN}/evidence/test-report.json"), stored);
    // A record over 16 MiB: the packager reads none of its members, so it is replaced whole.
    let padding = "x".repeat(17 * 1024 * 1024);
    let big = format!(
        "{{\"runId\": \"{RUN}\", \"pad\": \"{padding}\", \"stopReason\": \"KEY_ID {}\"}}",
        planted_key()
    );
    p.blobs
        .insert(&format!("runs/{RUN}/evidence/big.json"), big.into_bytes());
    let mut direct = direct_with("done");
    direct["detail"] = serde_json::json!(format!("It stopped at KEY_ID = {}.", planted_key()));
    p.package(&w.package(direct))
        .await
        .expect("a flagged evidence object never refuses the zip");
    let entries = w.zip_entries(&p);
    for (name, bytes) in &entries {
        assert!(
            !text(bytes).contains(&planted_key()),
            "{name} leaks the value"
        );
    }
    let report = text(
        &entries
            .iter()
            .find(|(n, _)| n == "evidence/test-report.json")
            .unwrap()
            .1,
    );
    let parsed: serde_json::Value = serde_json::from_str(&report).expect("the report stays JSON");
    assert_eq!(
        parsed["steps"][0]["command"], "pytest -q",
        "the other members stay"
    );
    assert_sentence(
        parsed["steps"][0]["outputTail"].as_str().unwrap(),
        "evidence/test-report.json",
        output_line,
    );
    // The step's output is no message of the engine and the run's events do not hold it: the sentence says where it does stay.
    let said = parsed["steps"][0]["outputTail"].as_str().unwrap();
    assert!(
        said.contains("The whole text stays in the run's record in the stage's bucket"),
        "says where the left-out text stays: {said}"
    );
    assert!(
        !said.contains("The message stays in the run's events"),
        "does not say that output the events never held stays in them: {said}"
    );
    let big = text(
        &entries
            .iter()
            .find(|(n, _)| n == "evidence/big.json")
            .unwrap()
            .1,
    );
    assert!(
        big.len() < 4096,
        "the large record is replaced whole: {} bytes",
        big.len()
    );
    assert!(big.contains("evidence/big.json line 1"), "{big}");
    let md = text(&entries.iter().find(|(n, _)| n == "EVIDENCE.md").unwrap().1);
    assert!(
        md.contains("| Left out | The harness left out text here"),
        "{md}"
    );
    assert!(md.contains("EVIDENCE.md line"), "{md}");
    assert!(
        !p.artifacts.items.lock().unwrap().is_empty(),
        "the artifact item is written"
    );
}

/// A scan of the outgoing text that cannot run or whose report cannot be read is never a clean scan: push-pr opens no pull request
/// and the packager writes no zip, so nothing unscanned leaves.
#[tokio::test]
async fn b458_outgoing_a_broken_scan_lets_no_unscanned_text_leave() {
    use std::os::unix::fs::PermissionsExt as _;
    let w = world();
    let tools = w.root.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let broken = tools.join("gitleaks-broken");
    std::fs::write(&broken, "#!/bin/sh\nprintf '%s' 'scan aborted'\nexit 0\n").unwrap();
    std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut gw = w.gateway();
    gw.gitleaks_bin = broken.clone();
    let got = gw.push_pr(&w.push(&description_with("done"), vec![])).await;
    assert!(got.is_err(), "a broken scan is never clean: {got:?}");
    assert!(
        gw.codecommit.prs.lock().unwrap().is_empty(),
        "no pull request"
    );
    let mut p = w.packager();
    p.gitleaks_bin = broken;
    let got = p.package(&w.package(direct_with("done"))).await;
    assert!(got.is_err(), "a broken scan is never clean: {got:?}");
    assert!(
        !p.blobs.keys().iter().any(|k| k.ends_with(".zip")),
        "no zip: {:?}",
        p.blobs.keys()
    );
}

/// N4: a flag in the pull request text alone never produces a text that says nothing was delivered: push-pr answers with the pull
/// request, and the packager publishes the zip as well.
#[tokio::test]
async fn b458_outgoing_no_text_says_nothing_was_delivered_when_the_delivery_goes_out() {
    let w = world();
    let gw = w.gateway();
    let got = gw
        .push_pr(&w.push(&description_with(&leaking_message()), vec![]))
        .await;
    let said = format!("{got:?}");
    assert!(
        !said.contains("nothing was delivered"),
        "push-pr says nothing was delivered: {said}"
    );
    assert!(got.is_ok(), "{said}");
    let posted = gw.codecommit.prs.lock().unwrap()[0].0.description.clone();
    assert!(!posted.contains("nothing was delivered"), "{posted}");
    let p = w.packager();
    p.package(&w.package(direct_with("done")))
        .await
        .expect("the zip goes out");
}
