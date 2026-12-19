//! Issue 1437, through the real binary against the stand-in stage (the control-api handler over an in-memory store, which records every
//! call), as `review_research_run.rs` does. (a) A run started with `--base <branch>@<commit>` on a branch other than main, then delivered:
//! `ham continue <runId> --review` sends one start whose `continueFrom.headSha` is the delivered head and whose header names the base of
//! the delivery's change record, never the `--base` commit. (b) `ham pull <reviewRunId> --artifact findings` names the commit the review run
//! started on (`startedOnSha`, from the summary's `git.baseSha`) on its first stdout line: the proposed head, or the harness's commit on it
//! that took the reviewed run's records out; and says when it is not known.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::store::s3;
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::process::Output;
use support::{AKID, Fake, MODEL, REGION, SECRET, TOKEN};

/// The branch and the commit of `--base`: a branch other than main, a commit the stand-in takes as its tip.
const BRANCH: &str = "f91-head";
const PINNED: &str = "dabc9b0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f5a6b";
/// The base of the delivered run's change record (B) and the head it delivered (P).
const BASE: &str = "2222222222222222222222222222222222222222";
const HEAD: &str = "c20355ae3600aaaabbbbccccddddeeeeffff0000";
/// The harness's commit on P that took the reviewed run's records out; the head the review run delivered.
const HARNESS: &str = "9795a3ba2273bbbbccccddddeeeeffff00001111";
const REVIEW_HEAD: &str = "3f2a9c1d5b7e4a60918273645f0e1d2c3b4a5968";
const REPO: &str = "cc:hamh-e2e-skills";
const FINDINGS: &str = "# Review\n\n## Files and lines examined\n\nsrc/calc.py:1-40\n\n## Findings\n\nNone\n\n## Evidence\n\n`pytest -q` printed 3 passed.\n\n## Coverage gaps\n\nNone\n";

struct Home {
    root: support::Scratch,
}

impl Home {
    fn downloads(&self) -> PathBuf {
        self.root.join("downloads")
    }
}

fn home(fake: &Fake, label: &str) -> Home {
    let root = support::scratch(label);
    std::fs::create_dir_all(root.join(".config/ham")).unwrap();
    std::fs::write(
        root.join(".config/ham/config.toml"),
        format!(
            "apiEndpoint = \"{}\"\nregion = \"{}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint, REGION
        ),
    )
    .unwrap();
    let script = root.join("creds.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho '{{\"Version\": 1, \"AccessKeyId\": \"{AKID}\", \"SecretAccessKey\": \"{SECRET}\", \"SessionToken\": \"{TOKEN}\", \"Expiration\": \"2099-01-01T00:00:00Z\"}}'\n"
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("aws-config"),
        format!(
            "[profile ham-test]\ncredential_process = {}\nregion = {}\n",
            crate::support::script::shell_line(&script),
            REGION
        ),
    )
    .unwrap();
    std::fs::write(root.join("aws-credentials"), "").unwrap();
    std::fs::create_dir_all(root.join("downloads")).unwrap();
    Home { root }
}

async fn ham(h: &Home, args: &[&str]) -> Output {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_ham"));
    cmd.env_clear();
    for (k, v) in std::env::vars() {
        if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
            cmd.env(k, v);
        }
    }
    cmd.args(args)
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("TMPDIR", &h.root)
        .env("HOME", &h.root)
        .env("HAMH_DOWNLOAD_DIR", h.downloads())
        .env("AWS_CONFIG_FILE", h.root.join("aws-config"))
        .env(
            "AWS_SHARED_CREDENTIALS_FILE",
            h.root.join("aws-credentials"),
        )
        .env("AWS_EC2_METADATA_DISABLED", "true");
    cmd.stdin(std::process::Stdio::null())
        .output()
        .await
        .unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}
fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn api(fake: &Fake) -> ham::api::Api<ham::https::HttpsPlane> {
    ham::api::Api::new(std::sync::Arc::new(
        ham::https::HttpsPlane::new(
            &fake.endpoint,
            ham::sigv4::Signer::new(REGION, support::creds()),
        )
        .unwrap(),
    ))
}

async fn start(fake: &Fake, body: Value, key: &str) -> String {
    let req =
        serde_json::from_value::<harness_protocol::api::v1::StartDirectRunRequest>(body).unwrap();
    api(fake).start_direct_run(&req, key).await.unwrap().run_id
}

fn bundle(head: &str, run: &str) -> Vec<u8> {
    let mut b = format!("# v2 git bundle\n{head} refs/heads/harness/{run}\n\nPACK").into_bytes();
    b.extend(std::iter::repeat_n(7u8, 2000));
    b
}

fn changes(run: &str, head: &str, base: &str, files: &[(&str, &str)]) -> Vec<u8> {
    let files: Vec<Value> = files
        .iter()
        .map(|(p, s)| json!({"path": p, "status": s}))
        .collect();
    json!({"schemaVersion": 1, "runId": run, "headSha": head, "base": {"kind": "commit", "sha": base},
           "total": files.len(), "omitted": 0, "files": files})
    .to_string()
    .into_bytes()
}

/// Marks `run` delivered: finished, with a verified bundle of `HEAD` and a change record from `BASE`.
fn deliver(fake: &Fake, run: &str) {
    fake.mem.finish_run(run);
    fake.mem
        .put_object(&s3::verified_bundle_key(run), bundle(HEAD, run));
    fake.mem.put_object(
        &ham_core::head::changes_key(run),
        changes(
            run,
            HEAD,
            BASE,
            &[("src/calc.py", "M"), (".ham/lifecycle/GOAL.md", "A")],
        ),
    );
}

fn posts(fake: &Fake) -> Vec<Value> {
    fake.mem
        .posts("/v1/direct/runs")
        .iter()
        .map(|s| serde_json::from_slice(&s.body).unwrap())
        .collect()
}

// ---- (a) the start of a review of a run started with --base <branch>@<commit> ------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1437_a_review_of_a_run_started_on_another_branch_at_a_commit_continues_from_its_delivered_head()
 {
    let fake = Fake::start().await;
    fake.mem.allow_repo(REPO);
    let h = home(&fake, "i1437-base");
    assert_eq!(ham(&h, &["rules", "init"]).await.status.code(), Some(0));
    let base = format!("{BRANCH}@{PINNED}");
    let o = ham(
        &h,
        &[
            "Add a percent_change function",
            "--repo",
            REPO,
            "--base",
            &base,
            "--direct",
            "--model",
            MODEL,
            "--no-follow",
            "--json",
        ],
    )
    .await;
    let first: Value = serde_json::from_str(out(&o).lines().next().unwrap_or_default())
        .unwrap_or_else(|e| panic!("{e}: {}\n{}", out(&o), err(&o)));
    let reviewed = first["runId"].as_str().unwrap().to_string();
    // The trigger: the run under review was started on a branch other than main, at a pinned commit.
    let sent = &posts(&fake)[0];
    assert_eq!(sent["baseRef"], BRANCH, "{sent}");
    assert_eq!(sent["requiredBaseSha"], PINNED, "{sent}");
    // The change record names another commit than the `--base` one, so the header can only take its base from the record.
    deliver(&fake, &reviewed);
    let before = posts(&fake).len();
    let o = ham(
        &h,
        &[
            "continue",
            &reviewed,
            "--review",
            "--s3-only",
            "--model",
            MODEL,
            "--no-follow",
            "--json",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(10), "{}\n{}", out(&o), err(&o));
    let bodies = posts(&fake);
    assert_eq!(bodies.len(), before + 1, "one start");
    let b = &bodies[before];
    assert_eq!(
        b["continueFrom"],
        json!({"runId": reviewed, "headSha": HEAD}),
        "{b}"
    );
    assert_eq!(b["target"], json!({"mode": "s3-only"}), "{b}");
    assert!(b.get("baseRef").is_none(), "{b}");
    assert!(b.get("requiredBaseSha").is_none(), "{b}");
    let prompt = b["prompt"].as_str().unwrap();
    assert_eq!(
        prompt.lines().next(),
        Some(format!("Review of run {reviewed}: base {BASE}, proposed head {HEAD}.").as_str()),
        "{prompt}"
    );
    assert!(!prompt.contains(PINNED), "{prompt}");
    assert!(!prompt.contains(BRANCH), "{prompt}");
    // The contract the review run reads names both start commits and asks for the start on the report's first line.
    for words in [
        format!("Your checkout starts at {HEAD}, or, when run {reviewed} reported done,"),
        format!("git rev-parse HEAD^ then prints {HEAD}"),
        "The first line of review/FINDINGS.md names the commit git rev-parse HEAD printed"
            .to_string(),
    ] {
        assert!(prompt.contains(&words), "{words:?} is not in: {prompt}");
    }
}

// ---- (b) the findings pull names the commit the review run started on -----------------------------------------------------------

fn zip_of(run: &str, entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    for (name, body) in entries {
        w.start_file(format!("python-calc-{run}-abc1234/{name}"), opts)
            .unwrap();
        w.write_all(body).unwrap();
    }
    w.finish().unwrap().into_inner()
}

/// `evidence/direct.json` as run-session writes it, with the summary's `git.baseSha` when `started_on` names one.
fn evidence(run: &str, started_on: Option<&str>) -> Vec<u8> {
    let mut summary = json!({"schemaVersion": 1, "runId": run, "model": {"id": MODEL}, "engine": {"name": "cline"},
                             "git": {"headSha": REVIEW_HEAD}});
    if let Some(sha) = started_on {
        summary["git"]["baseSha"] = json!(sha);
        if sha != HEAD {
            summary["git"]["runBaseSha"] = json!(HEAD);
        }
    }
    json!({"schemaVersion": 1, "runId": run, "outcome": "reported_done", "label": "Cline reported done", "summary": summary})
        .to_string()
        .into_bytes()
}

/// A delivered run and a review run of it that started on `started_on` (none: the summary names no start commit). The review run's
/// change record compares from the proposed head in both cases, as the validator writes it from the staged base of a follow-up; a start
/// on the harness's commit shows there as the reviewed run's card taken out.
async fn reviewed_and_review(
    fake: &Fake,
    label: &str,
    started_on: Option<&str>,
    with_zip: bool,
) -> (String, String) {
    let reviewed = start(
        fake,
        json!({"prompt": "Add a percent_change function", "target": {"mode": "s3-only"}, "model": MODEL}),
        &format!("k-r-{label}"),
    )
    .await;
    deliver(fake, &reviewed);
    let prompt = ham_core::review::prompt(&reviewed, BASE, HEAD, "");
    let run = start(
        fake,
        json!({"prompt": prompt, "target": {"mode": "s3-only"}, "model": MODEL, "continueFrom": {"runId": reviewed}}),
        &format!("k-v-{label}"),
    )
    .await;
    fake.mem.finish_run(&run);
    fake.mem
        .put_object(&s3::verified_bundle_key(&run), bundle(REVIEW_HEAD, &run));
    let files: &[(&str, &str)] = if started_on == Some(HEAD) {
        &[("review/FINDINGS.md", "A")]
    } else {
        &[(".ham/lifecycle/GOAL.md", "D"), ("review/FINDINGS.md", "A")]
    };
    fake.mem.put_object(
        &ham_core::head::changes_key(&run),
        changes(&run, REVIEW_HEAD, HEAD, files),
    );
    let entries = vec![
        ("evidence/direct.json", evidence(&run, started_on)),
        ("src/review/FINDINGS.md", FINDINGS.as_bytes().to_vec()),
    ];
    if with_zip {
        fake.mem.deliverable(&run, zip_of(&run, &entries));
    }
    (reviewed, run)
}

/// The record `--json` prints, and the output of the same pull without `--json`.
async fn pulled(h: &Home, run: &str) -> (Output, Value, Output) {
    let j = ham(h, &["pull", run, "--artifact", "findings", "--json"]).await;
    let record: Value = serde_json::from_str(out(&j).trim())
        .unwrap_or_else(|e| panic!("{e}: {}\n{}", out(&j), err(&j)));
    let o = ham(h, &["pull", run, "--artifact", "findings"]).await;
    (j, record, o)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1437_pull_findings_names_a_start_on_the_proposed_head() {
    let fake = Fake::start().await;
    let h = home(&fake, "i1437-onhead");
    let (reviewed, v) = reviewed_and_review(&fake, "onhead", Some(HEAD), true).await;
    let (j, record, o) = pulled(&h, &v).await;
    assert_eq!(j.status.code(), Some(0), "{}\n{}", out(&j), err(&j));
    assert_eq!(record["startedOnSha"], HEAD, "{record}");
    assert_eq!(record["proposedHeadSha"], HEAD, "{record}");
    assert_eq!(record["baseSha"], BASE, "{record}");
    assert_eq!(o.status.code(), Some(0), "{}\n{}", out(&o), err(&o));
    let want = format!(
        "review run {v} started on {HEAD}, the proposed head of run {reviewed}; the review is bound to git diff {BASE} {HEAD}"
    );
    assert_eq!(out(&o).lines().next(), Some(want.as_str()), "{}", out(&o));
    assert!(
        out(&o)
            .lines()
            .nth(1)
            .is_some_and(|l| l.starts_with("findings record: ")),
        "{}",
        out(&o)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1437_pull_findings_names_a_start_on_the_harness_commit_and_why() {
    let fake = Fake::start().await;
    let h = home(&fake, "i1437-harness");
    let (reviewed, v) = reviewed_and_review(&fake, "harness", Some(HARNESS), true).await;
    let (j, record, o) = pulled(&h, &v).await;
    assert_eq!(j.status.code(), Some(0), "{}\n{}", out(&j), err(&j));
    assert_eq!(record["startedOnSha"], HARNESS, "{record}");
    assert_eq!(record["proposedHeadSha"], HEAD, "{record}");
    assert_eq!(record["changedOutsideFindings"], json!([]), "{record}");
    assert_eq!(o.status.code(), Some(0), "{}\n{}", out(&o), err(&o));
    let want = format!(
        "review run {v} started on {HARNESS}, not on the proposed head {HEAD}: it is the harness's commit on {HEAD} that took run {reviewed}'s records out of the work tree; the review is bound to git diff {BASE} {HEAD}"
    );
    assert_eq!(out(&o).lines().next(), Some(want.as_str()), "{}", out(&o));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1437_pull_findings_says_when_the_start_commit_is_not_known() {
    let fake = Fake::start().await;
    let h = home(&fake, "i1437-unknown");
    let (_, v) = reviewed_and_review(&fake, "unknown", None, true).await;
    let (j, record, o) = pulled(&h, &v).await;
    assert_eq!(j.status.code(), Some(1), "{}\n{}", out(&j), err(&j));
    assert!(record["startedOnSha"].is_null(), "{record}");
    assert_eq!(record["complete"], false, "{record}");
    let gap = format!(
        "the commit review run {v} started on is not known: its summary names no git.baseSha"
    );
    assert!(record["gaps"].to_string().contains(&gap), "{record}");
    assert!(err(&o).contains(&gap), "{}", err(&o));
    assert_eq!(o.status.code(), Some(1), "{}\n{}", out(&o), err(&o));
    let want = format!(
        "review run {v}: the commit it started on is not known; the review is bound to git diff {BASE} {HEAD}"
    );
    assert_eq!(out(&o).lines().next(), Some(want.as_str()), "{}", out(&o));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1437_pull_findings_takes_only_a_full_commit_id_as_the_start() {
    // A summary that names a short id, an upper-case id or a word is no start commit: the record says null and the gap, as for none.
    for (label, named) in [
        ("short", "c20355a"),
        ("upper", "C20355AE3600AAAABBBBCCCCDDDDEEEEFFFF0000"),
        ("word", "HEAD"),
    ] {
        let fake = Fake::start().await;
        let h = home(&fake, &format!("i1437-bad-{label}"));
        let (_, v) = reviewed_and_review(&fake, label, Some(named), true).await;
        let (j, record, o) = pulled(&h, &v).await;
        assert_eq!(
            j.status.code(),
            Some(1),
            "{label}: {}\n{}",
            out(&j),
            err(&j)
        );
        assert!(record["startedOnSha"].is_null(), "{label}: {record}");
        assert!(
            err(&o).contains("started on is not known"),
            "{label}: {}",
            err(&o)
        );
        assert!(
            out(&o)
                .lines()
                .next()
                .is_some_and(|l| l.contains("is not known")),
            "{label}: {}",
            out(&o)
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1437_a_review_run_with_no_zip_says_so_and_does_not_also_say_the_start_is_unknown() {
    // With no zip there is no summary to read: the gap is the missing zip, and the start commit is null without a second gap of its own.
    let fake = Fake::start().await;
    let h = home(&fake, "i1437-nozip");
    let (_, v) = reviewed_and_review(&fake, "nozip", Some(HEAD), false).await;
    let j = ham(&h, &["pull", &v, "--artifact", "findings", "--json"]).await;
    assert_eq!(j.status.code(), Some(1), "{}\n{}", out(&j), err(&j));
    let record: Value = serde_json::from_str(out(&j).trim()).unwrap();
    assert!(record["startedOnSha"].is_null(), "{record}");
    let gaps = record["gaps"].as_array().unwrap();
    assert!(
        gaps.iter()
            .any(|g| g.as_str().unwrap().contains("cannot be read")),
        "{record}"
    );
    assert!(
        !gaps
            .iter()
            .any(|g| g.as_str().unwrap().contains("started on is not known")),
        "{record}"
    );
}
