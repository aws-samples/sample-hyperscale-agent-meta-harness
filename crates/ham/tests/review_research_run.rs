//! Review runs (issue 1209), through the real binary against the stand-in stage (the control-api handler over an in-memory store, which
//! records every call): `ham continue <runId> --review` reads the run's head route first and sends one start that is bound to the run's base
//! and delivered head, on the zip-only target with the review round off; `ham pull <reviewRunId> --artifact findings` reads the review run,
//! its change record and its zip, and writes a record bound to the reviewed commits beside the findings file. A report that is missing, short
//! of a heading, beside a change outside the findings, or of a run that is no review run ends non-zero and says why.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::store::s3;
use serde_json::{Value, json};
use std::io::Write;
use std::path::PathBuf;
use std::process::Output;
use support::{AKID, Fake, MODEL, REGION, SECRET, TOKEN, sha256_hex};

/// The base the reviewed run started from (B) and the head it delivered (P); the head the review run delivered.
const BASE: &str = "1111111111111111111111111111111111111111";
const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
const REVIEW_HEAD: &str = "3f2a9c1d5b7e4a60918273645f0e1d2c3b4a5968";
/// The commit the review run started on (the summary's `git.baseSha`): the harness's commit on `HEAD` that took the reviewed run's records
/// out, as `REVIEW_FILES` shows (issue 1437).
const STARTED_ON: &str = "5e6f7a8b9c0d1e2f3a4b5c6d7e8f9a0b1c2d3e4f";
/// A stand-in digest of the stored request, as the summary records it.
const REQUEST_SHA: &str = "aaaabbbbccccddddeeeeffff0000111122223333444455556666777788889999";
const TESTS: &str =
    "setup: uv sync --frozen\nuv run --frozen --no-sync python -m pytest -q tests/test_a.py\n";
const FINDINGS: &str = "# Review\n\n## Files and lines examined\n\nsrc/calc.py:1-40\n\n## Findings\n\n- medium, src/calc.py:12: a zero divisor raises.\n\n## Evidence\n\n`pytest -q` printed 3 passed.\n\n## Coverage gaps\n\nThe command line was not run.\n";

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

/// A run that finished and delivered `HEAD` from `BASE`; with `recorded` false the validator left no change record.
async fn delivered(fake: &Fake, key: &str, recorded: bool) -> String {
    let run = start(
        fake,
        json!({"prompt": "Add a percent_change function", "target": {"mode": "s3-only"}, "model": MODEL}),
        key,
    )
    .await;
    fake.mem.finish_run(&run);
    fake.mem
        .put_object(&s3::verified_bundle_key(&run), bundle(HEAD, &run));
    if recorded {
        fake.mem.put_object(
            &ham_core::head::changes_key(&run),
            changes(
                &run,
                HEAD,
                BASE,
                &[("src/calc.py", "M"), ("tests/test_calc.py", "A")],
            ),
        );
    }
    run
}

/// The first line of a review run's prompt, in the client's fixed words.
fn header(reviewed: &str) -> String {
    format!("Review of run {reviewed}: base {BASE}, proposed head {HEAD}.")
}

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

/// `evidence/direct.json` as run-session writes it: the envelope and agentd's summary under `summary`.
fn evidence(run: &str) -> Vec<u8> {
    json!({"schemaVersion": 1, "runId": run, "outcome": "reported_done", "label": "Cline reported done",
           "summary": {"schemaVersion": 1, "runId": run, "model": {"id": MODEL}, "engine": {"name": "cline"},
                       "request": {"sha256": REQUEST_SHA}, "git": {"baseSha": STARTED_ON, "runBaseSha": HEAD}}})
    .to_string()
    .into_bytes()
}

/// A review run of `reviewed`: started with `prompt` as a follow-up, delivered `REVIEW_HEAD` with the change record `files` and a zip that
/// holds `findings` (none: no findings file) and the evidence record.
async fn review_run(
    fake: &Fake,
    reviewed: &str,
    prompt: &str,
    key: &str,
    files: &[(&str, &str)],
    findings: Option<&str>,
) -> String {
    let run = start(
        fake,
        json!({"prompt": prompt, "target": {"mode": "s3-only"}, "model": MODEL, "continueFrom": {"runId": reviewed}}),
        key,
    )
    .await;
    fake.mem.finish_run(&run);
    fake.mem
        .put_object(&s3::verified_bundle_key(&run), bundle(REVIEW_HEAD, &run));
    fake.mem.put_object(
        &ham_core::head::changes_key(&run),
        changes(&run, REVIEW_HEAD, HEAD, files),
    );
    let mut entries = vec![
        ("src/src/calc.py", b"def f(): pass\n".to_vec()),
        ("evidence/direct.json", evidence(&run)),
    ];
    if let Some(text) = findings {
        entries.push(("src/review/FINDINGS.md", text.as_bytes().to_vec()));
    }
    fake.mem.deliverable(&run, zip_of(&run, &entries));
    run
}

/// What a review run's delivery changed: its findings, and its own records (the earlier run's card went in the harness's commit).
const REVIEW_FILES: &[(&str, &str)] = &[
    (".ham/lifecycle/GOAL.md", "D"),
    (".ham/lifecycle/LOG.md", "A"),
    ("review/FINDINGS.md", "A"),
];

fn posts(fake: &Fake) -> Vec<Value> {
    fake.mem
        .posts("/v1/direct/runs")
        .iter()
        .map(|s| serde_json::from_slice(&s.body).unwrap())
        .collect()
}

// ---- the start ------------------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1209_a_review_start_reads_the_head_and_sends_one_start_bound_to_base_and_head() {
    let fake = Fake::start().await;
    let h = home(&fake, "i1209-start");
    assert_eq!(ham(&h, &["rules", "init"]).await.status.code(), Some(0));
    let reviewed = delivered(&fake, "k-reviewed", true).await;
    let tests = h.root.join("tests.txt");
    std::fs::write(&tests, TESTS).unwrap();
    let before = posts(&fake).len();
    let o = ham(
        &h,
        &[
            "continue",
            &reviewed,
            "--review",
            "Look at the error paths.",
            "--test-command",
            tests.to_str().unwrap(),
            "--model",
            MODEL,
            "--no-follow",
            "--json",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(10), "{}\n{}", out(&o), err(&o));
    let seen = fake.mem.seen();
    let head_at = seen
        .iter()
        .position(|s| s.method == "GET" && s.path.ends_with(&format!("/v1/runs/{reviewed}/head")))
        .unwrap_or_else(|| {
            panic!(
                "no read of the head route: {:?}",
                seen.iter()
                    .map(|s| (&s.method, &s.path))
                    .collect::<Vec<_>>()
            )
        });
    let post_at = seen
        .iter()
        .rposition(|s| s.method == "POST" && s.path.ends_with("/v1/direct/runs"))
        .unwrap();
    assert!(head_at < post_at, "the head is read before the start");
    let bodies = posts(&fake);
    assert_eq!(bodies.len(), before + 1, "one start");
    let b = &bodies[before];
    assert_eq!(b["target"], json!({"mode": "s3-only"}), "{b}");
    assert_eq!(
        b["continueFrom"],
        json!({"runId": reviewed, "headSha": HEAD}),
        "{b}"
    );
    assert_eq!(b["review"], json!({"mode": "off"}), "{b}");
    assert_eq!(b["testCommand"], TESTS, "{b}");
    let prompt = b["prompt"].as_str().unwrap();
    assert_eq!(
        prompt.lines().next(),
        Some(header(&reviewed).as_str()),
        "{prompt}"
    );
    for words in [
        "review/FINDINGS.md",
        "Files and lines examined",
        "Findings",
        "Evidence",
        "Coverage gaps",
        &format!("git diff {BASE} {HEAD}"),
    ] {
        assert!(prompt.contains(words), "{words:?} is not in: {prompt}");
    }
    assert!(
        prompt.ends_with("\n\nLook at the error paths."),
        "the coordinator's text follows a blank line: {prompt}"
    );
    let start: Value = serde_json::from_str(out(&o).lines().next().unwrap()).unwrap();
    assert_eq!(start["target"], json!({"mode": "s3-only"}), "{start}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1209_a_run_without_a_change_record_starts_no_review() {
    let fake = Fake::start().await;
    let h = home(&fake, "i1209-nochanges");
    assert_eq!(ham(&h, &["rules", "init"]).await.status.code(), Some(0));
    let reviewed = delivered(&fake, "k-unrecorded", false).await;
    let before = posts(&fake).len();
    let o = ham(
        &h,
        &[
            "continue",
            &reviewed,
            "--review",
            "--model",
            MODEL,
            "--no-follow",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(1), "{}\n{}", out(&o), err(&o));
    assert!(err(&o).contains("change record"), "{}", err(&o));
    assert!(
        fake.mem
            .seen()
            .iter()
            .any(|s| s.method == "GET" && s.path.ends_with(&format!("/v1/runs/{reviewed}/head"))),
        "the head route was read"
    );
    assert_eq!(posts(&fake).len(), before, "nothing was started");
}

// ---- the pull -------------------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1209_pull_findings_writes_a_record_bound_to_the_reviewed_commits() {
    let fake = Fake::start().await;
    let h = home(&fake, "i1209-pull");
    let reviewed = delivered(&fake, "k-r", true).await;
    let prompt = format!(
        "{}\nThe contract.\n\nLook at the error paths.",
        header(&reviewed)
    );
    let v = review_run(
        &fake,
        &reviewed,
        &prompt,
        "k-v",
        REVIEW_FILES,
        Some(FINDINGS),
    )
    .await;
    let o = ham(&h, &["pull", &v, "--artifact", "findings", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}\n{}", out(&o), err(&o));
    let record: Value = serde_json::from_str(out(&o).trim()).unwrap();
    assert_eq!(record["reviewer"]["runId"], v.as_str(), "{record}");
    assert_eq!(record["reviewer"]["engine"], "cline", "{record}");
    assert_eq!(record["reviewer"]["model"], MODEL, "{record}");
    assert_eq!(record["reviewedRunId"], reviewed.as_str(), "{record}");
    assert_eq!(record["baseSha"], BASE, "{record}");
    assert_eq!(record["proposedHeadSha"], HEAD, "{record}");
    assert_eq!(record["reviewHeadSha"], REVIEW_HEAD, "{record}");
    assert_eq!(record["startedOnSha"], STARTED_ON, "{record}");
    assert_eq!(record["digests"]["requestSha256"], REQUEST_SHA, "{record}");
    assert_eq!(
        record["digests"]["findingsSha256"],
        sha256_hex(FINDINGS.as_bytes()),
        "{record}"
    );
    assert_eq!(record["changedOutsideFindings"], json!([]), "{record}");
    assert!(
        record["note"].as_str().unwrap().contains("no approval"),
        "{record}"
    );
    // The record and the findings file are downloads beside the zip; neither carries the download link.
    let names: Vec<String> = std::fs::read_dir(h.downloads())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    let rec = names
        .iter()
        .find(|n| n.ends_with("findings.json"))
        .unwrap_or_else(|| panic!("{names:?}"));
    let md = names
        .iter()
        .find(|n| n.ends_with("FINDINGS.md"))
        .unwrap_or_else(|| panic!("{names:?}"));
    assert_eq!(
        std::fs::read_to_string(h.downloads().join(md)).unwrap(),
        FINDINGS
    );
    let written: Value =
        serde_json::from_str(&std::fs::read_to_string(h.downloads().join(rec)).unwrap()).unwrap();
    assert_eq!(written, record, "the file is the record --json printed");
    assert!(!out(&o).contains("X-Amz-"), "{}", out(&o));
}

/// A pull of a review run whose delivery is `files` and `findings`, with or without the header in its prompt: it must end non-zero.
async fn refused(
    label: &str,
    files: &[(&str, &str)],
    findings: Option<&str>,
    with_header: bool,
) -> (Output, String) {
    let fake = Fake::start().await;
    let h = home(&fake, label);
    let reviewed = delivered(&fake, &format!("k-r-{label}"), true).await;
    let prompt = if with_header {
        format!("{}\nThe contract.", header(&reviewed))
    } else {
        "Now add the docs".to_string()
    };
    let v = review_run(
        &fake,
        &reviewed,
        &prompt,
        &format!("k-v-{label}"),
        files,
        findings,
    )
    .await;
    let o = ham(&h, &["pull", &v, "--artifact", "findings"]).await;
    assert_ne!(
        o.status.code(),
        Some(0),
        "{label}: {}\n{}",
        out(&o),
        err(&o)
    );
    (o, v)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1209_pull_findings_says_why_a_report_is_missing_short_or_beside_other_changes() {
    let (o, v) = refused("i1209-nofile", REVIEW_FILES, None, true).await;
    assert!(
        err(&o).contains("review/FINDINGS.md")
            && err(&o).contains(&format!("ham pull {v} --snapshot")),
        "{}",
        err(&o)
    );
    let short = FINDINGS.replace("## Coverage gaps", "## Gaps");
    let (o, _) = refused("i1209-heading", REVIEW_FILES, Some(&short), true).await;
    assert!(err(&o).contains("Coverage gaps"), "{}", err(&o));
    let mut files = REVIEW_FILES.to_vec();
    files.push(("src/calc.py", "M"));
    let (o, _) = refused("i1209-outside", &files, Some(FINDINGS), true).await;
    assert!(err(&o).contains("src/calc.py"), "{}", err(&o));
    let (o, _) = refused("i1209-noheader", REVIEW_FILES, Some(FINDINGS), false).await;
    assert!(err(&o).contains("not a review run"), "{}", err(&o));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1209_pull_findings_takes_a_run_id_and_writes_nowhere_else() {
    // The id names the two local files, so a word that is not a run id is a usage error before any read, and nothing is written.
    let fake = Fake::start().await;
    let h = home(&fake, "i1209-badid");
    let o = ham(&h, &["pull", "..", "--artifact", "findings"]).await;
    assert_eq!(o.status.code(), Some(2), "{}\n{}", out(&o), err(&o));
    assert!(err(&o).contains("the id of a run"), "{}", err(&o));
    assert!(
        !fake.mem.seen().iter().any(|s| s.path.contains("/v1/runs/")),
        "nothing was read"
    );
    assert_eq!(std::fs::read_dir(h.downloads()).unwrap().count(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1209_a_changed_path_is_named_without_its_control_characters() {
    // The change record's paths are a worker's text: the sentence on the terminal shows them without escape sequences.
    let mut files = REVIEW_FILES.to_vec();
    files.push(("src/\u{1b}]0;owned\u{7}x.py", "A"));
    let (o, _) = refused("i1209-escape", &files, Some(FINDINGS), true).await;
    let e = err(&o);
    assert!(e.contains("changed paths outside"), "{e}");
    assert!(!e.contains('\u{1b}') && !e.contains('\u{7}'), "{e:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1209_the_start_line_of_a_review_says_review_as_its_target_source() {
    let fake = Fake::start().await;
    let h = home(&fake, "i1209-source");
    assert_eq!(ham(&h, &["rules", "init"]).await.status.code(), Some(0));
    let reviewed = delivered(&fake, "k-source", true).await;
    for (extra, want) in [(None, "review"), (Some("--s3-only"), "flag")] {
        let mut args = vec![
            "continue",
            reviewed.as_str(),
            "--review",
            "--model",
            MODEL,
            "--no-follow",
            "--json",
        ];
        args.extend(extra);
        let o = ham(&h, &args).await;
        assert_eq!(o.status.code(), Some(10), "{}\n{}", out(&o), err(&o));
        let start: Value = serde_json::from_str(out(&o).lines().next().unwrap()).unwrap();
        assert_eq!(start["targetSource"], want, "{start}");
    }
}
