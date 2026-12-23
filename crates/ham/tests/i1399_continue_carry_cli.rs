//! Issue 1399 on the command line: the compiled `ham` against the stand-in stage (the control-api handler over an in-memory store).
//! A run started with `--read`, `--attach` and `--compute instances` is continued with `ham continue <runId> --json` and none of them: the
//! one start request `ham` sends holds the source's `readRepos` and `compute`, standard error names what was carried and the source's file,
//! and standard output is the one JSON start line. With `--no-carry` the request holds neither and standard error none of the sentences.
//! A source whose summary has no `startInputs` (stored before 1.90.0) is named on standard error and nothing is carried. The AWS identity
//! is a test-only stand-in in a `credential_process` profile; nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::store::s3;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Output;
use std::time::Duration;
use support::{AKID, Fake, MODEL, REGION, SECRET, TOKEN};

const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
const HARNESS: &str = "cc:hamh-e2e-harness";

/// A temp HOME with `config.toml` naming the fake, a `credential_process` profile that prints the stand-ins and a file to attach.
fn home(fake: &Fake, label: &str) -> support::Scratch {
    let root = support::scratch(label);
    std::fs::create_dir_all(root.join(".config/ham")).unwrap();
    std::fs::write(
        root.join(".config/ham/config.toml"),
        format!(
            "apiEndpoint = \"{}\"\nregion = \"{REGION}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint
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
            "[profile ham-test]\ncredential_process = {}\nregion = {REGION}\n",
            // A `credential_process` line `sh '<path>'`: the shell reads the script, which is never executed.
            crate::support::script::shell_line(&script)
        ),
    )
    .unwrap();
    std::fs::write(root.join("aws-credentials"), "").unwrap();
    std::fs::create_dir_all(root.join("downloads")).unwrap();
    std::fs::write(root.join("notes.md"), "Score each case.\n").unwrap();
    root
}

/// The program with `args` in `root`, as a script runs it (no terminal), ended after 60 s.
async fn ham(root: &Path, args: &[&str]) -> Output {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_ham"));
    cmd.env_clear();
    for (k, v) in std::env::vars() {
        if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
            cmd.env(k, v);
        }
    }
    cmd.args(args)
        .current_dir(root)
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("TMPDIR", root)
        .env("HOME", root)
        .env("HAMH_DOWNLOAD_DIR", root.join("downloads"))
        .env("AWS_CONFIG_FILE", root.join("aws-config"))
        .env("AWS_SHARED_CREDENTIALS_FILE", root.join("aws-credentials"))
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .env("HAMH_NO_DEPRECATION_NOTICES", "1")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(60), cmd.output())
        .await
        .expect("the command did not return within 60 s")
        .unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}
fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}
fn said(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        out(o),
        err(o)
    )
}

/// The stand-in stage with an Instances worker runtime and the read repository allowed.
async fn stage() -> std::sync::Arc<Fake> {
    let fake = Fake::start_with(false).await;
    fake.mem.inner.lock().unwrap().instances_runtime = true;
    fake.mem.allow_repo(HARNESS);
    fake
}

/// The id of the run one line of `ham ... --json` started.
fn run_of(o: &Output) -> String {
    let line: Value = serde_json::from_str(out(o).trim()).unwrap_or_else(|_| panic!("{}", said(o)));
    line["runId"]
        .as_str()
        .unwrap_or_else(|| panic!("{}", said(o)))
        .to_string()
}

/// Starts the source run through the program, with a read repository, a file and the Instances machine, and delivers `HEAD` for it.
async fn delivered_source(fake: &Fake, root: &Path) -> String {
    let o = ham(
        root,
        &[
            "Run the evaluation",
            "--s3-only",
            "--direct",
            "--model",
            MODEL,
            "--no-rules",
            "--no-skills",
            "--read",
            HARNESS,
            "--attach",
            "notes.md",
            "--compute",
            "instances",
            "--no-follow",
            "--json",
        ],
    )
    .await;
    let run = run_of(&o);
    fake.mem.finish_run(&run);
    let mut b = format!("# v2 git bundle\n{HEAD} refs/heads/harness/{run}\n\nPACK").into_bytes();
    b.extend(std::iter::repeat_n(7u8, 2000));
    fake.mem.put_object(&s3::verified_bundle_key(&run), b);
    run
}

/// `ham continue <source> --json` with `extra`, and the id of the run it started.
async fn continued(root: &Path, source: &str, extra: &[&str]) -> (Output, String) {
    let mut args = vec![
        "continue",
        source,
        "Fix the failing cases",
        "--model",
        MODEL,
        "--no-rules",
        "--no-skills",
        "--no-follow",
        "--json",
    ];
    args.extend_from_slice(extra);
    let o = ham(root, &args).await;
    let run = run_of(&o);
    (o, run)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1399_continue_carries_the_reads_and_the_compute_and_names_the_file_on_stderr() {
    let fake = stage().await;
    let root = home(&fake, "i1399-carry");
    let source = delivered_source(&fake, &root).await;
    let (o, run) = continued(&root, &source, &[]).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    assert_eq!(
        out(&o).trim().lines().count(),
        1,
        "one JSON line on stdout\n{}",
        said(&o)
    );
    let request = fake.mem.stored_request_of(&run);
    assert_eq!(
        request["readRepos"],
        json!([{"repo": HARNESS}]),
        "{request}"
    );
    assert_eq!(
        request["compute"],
        json!({"mode": "instances"}),
        "{request}"
    );
    assert_eq!(
        request["continueFrom"]["runId"],
        source.as_str(),
        "{request}"
    );
    assert!(
        request.get("attachments").is_none(),
        "no file is sent again: {request}"
    );
    let stderr = err(&o);
    assert!(
        stderr.contains(&format!(
            "ham: the new run keeps what run {source} was started with: --read {HARNESS} --compute instances (add --no-carry to keep none of it)"
        )),
        "{}",
        said(&o)
    );
    assert!(
        stderr.contains(&format!(
            "ham: run {source} was started with the file notes.md; ham continue does not send a file again"
        )),
        "{}",
        said(&o)
    );
    // The new run's summary names its own inputs.
    let stored = &fake.mem.inner.lock().unwrap().runs[&run];
    let inputs = serde_json::to_value(stored.start_inputs.as_ref().unwrap()).unwrap();
    assert_eq!(
        inputs,
        json!({"readRepos": [{"repo": HARNESS}], "compute": {"mode": "instances"}})
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1399_no_carry_sends_neither_and_writes_none_of_the_sentences() {
    let fake = stage().await;
    let root = home(&fake, "i1399-no-carry");
    let source = delivered_source(&fake, &root).await;
    let (o, run) = continued(&root, &source, &["--no-carry"]).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let request = fake.mem.stored_request_of(&run);
    assert!(request.get("readRepos").is_none(), "{request}");
    assert!(request.get("compute").is_none(), "{request}");
    let stderr = err(&o);
    for words in [
        "keeps what run",
        "does not send a file again",
        "cannot read",
    ] {
        assert!(!stderr.contains(words), "{words:?}\n{}", said(&o));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1399_a_source_stored_before_the_member_is_named_and_nothing_is_carried() {
    let fake = stage().await;
    let root = home(&fake, "i1399-old");
    let source = delivered_source(&fake, &root).await;
    // The source as a stage of 1.89.0 stored it.
    fake.mem
        .inner
        .lock()
        .unwrap()
        .runs
        .get_mut(&source)
        .unwrap()
        .start_inputs = None;
    let (o, run) = continued(&root, &source, &[]).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let request = fake.mem.stored_request_of(&run);
    assert!(request.get("readRepos").is_none(), "{request}");
    assert!(request.get("compute").is_none(), "{request}");
    assert!(
        err(&o).contains(&format!(
            "ham: ham cannot read the --read, --attach and --compute of run {source}"
        )),
        "{}",
        said(&o)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1399_a_target_on_the_line_still_reads_the_source_once_for_its_inputs() {
    let fake = stage().await;
    let root = home(&fake, "i1399-target");
    let source = delivered_source(&fake, &root).await;
    let reads = || {
        fake.mem
            .seen()
            .iter()
            .filter(|s| s.method == "GET" && s.path == format!("/v1/runs/{source}"))
            .count()
    };
    let before = reads();
    let (o, run) = continued(&root, &source, &["--s3-only"]).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    assert_eq!(reads() - before, 1, "one read of the source\n{}", said(&o));
    let request = fake.mem.stored_request_of(&run);
    assert_eq!(
        request["readRepos"],
        json!([{"repo": HARNESS}]),
        "{request}"
    );
    // With the switch the source is read for its engine alone (issue 1490); a line that names the engine too needs nothing of it.
    let before = reads();
    let (o, _) = continued(&root, &source, &["--s3-only", "--no-carry"]).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    assert_eq!(reads() - before, 1, "{}", said(&o));
    let before = reads();
    let all = ["--s3-only", "--no-carry", "--engine", "cline"];
    let (o, _) = continued(&root, &source, &all).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    assert_eq!(reads() - before, 0, "{}", said(&o));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1399_a_failed_read_of_the_source_stops_the_command_and_names_the_way_on() {
    let fake = stage().await;
    let root = home(&fake, "i1399-missing");
    let missing = "01M9ZA0000000000000000Q3MS";
    let base = [
        "continue",
        missing,
        "Fix it",
        "--model",
        MODEL,
        "--no-rules",
        "--no-skills",
        "--no-follow",
        "--json",
    ];
    // A target on the line: the read is for the inputs, and the sentence names the switch.
    let mut args = base.to_vec();
    args.push("--s3-only");
    let o = ham(&root, &args).await;
    assert_ne!(o.status.code(), Some(10), "{}", said(&o));
    assert!(
        err(&o).contains(&format!("GET /v1/runs/{missing}: ")),
        "{}",
        said(&o)
    );
    assert!(err(&o).contains("add --no-carry"), "{}", said(&o));
    // No target on the line: the refusal of before, which names the targets.
    let o = ham(&root, &base).await;
    assert_ne!(o.status.code(), Some(10), "{}", said(&o));
    assert!(
        err(&o).contains("to choose the target yourself add --s3-only or --repo cc:<name>"),
        "{}",
        said(&o)
    );
    let starts = fake.mem.posts("/v1/direct/runs").len();
    assert_eq!(starts, 0, "nothing was started");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1399_a_line_its_own_checks_refuse_writes_no_carry_sentence() {
    let fake = stage().await;
    let root = home(&fake, "i1399-usage");
    let source = delivered_source(&fake, &root).await;
    // The source went to a zip alone, so a branch to fetch is refused before anything is sent.
    let o = ham(
        &root,
        &[
            "continue",
            &source,
            "Fix it",
            "--fetch-branch",
            "feature/x",
            "--no-follow",
            "--json",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(2), "{}", said(&o));
    assert!(err(&o).contains("--fetch-branch"), "{}", said(&o));
    for words in [
        "keeps what run",
        "does not send a file again",
        "cannot read",
    ] {
        assert!(!err(&o).contains(words), "{words:?}\n{}", said(&o));
    }
    assert_eq!(
        fake.mem.posts("/v1/direct/runs").len(),
        1,
        "only the source started"
    );
}
