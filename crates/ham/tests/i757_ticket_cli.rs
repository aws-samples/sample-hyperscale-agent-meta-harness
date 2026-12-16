//! Issue 757 on the command line: the compiled `ham` against the stand-in stage (the control-api handler over an in-memory store). A run's
//! ticket key (`--ref <tracker>:<key>`) rides in its start; `ham runs --ref <key>` lists the runs of that key only, oldest first; a second
//! start of a key while a run of it is active warns by default, starts nothing under `run.same_ticket = refuse` and says nothing under
//! `allow`; a start of a key with earlier runs carries `earlier-runs.md` and says how many it found; `ham continue --ref <key>` continues the
//! newest delivered run of the key and starts nothing when none delivered. Guards: a start without `--ref` and `ham runs` without it are the
//! ones of before. The AWS identity is a test-only stand-in in a `credential_process` profile; nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::store::s3;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;
use support::{AKID, Fake, MODEL, REGION, SECRET, TOKEN};

const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";

/// A temp HOME with `config.toml` naming the fake (and `extra` after it), and a `credential_process` profile that prints the stand-ins.
fn home(fake: &Fake, label: &str, extra: &str) -> PathBuf {
    let root = support::scratch(label);
    std::fs::create_dir_all(root.join(".config/ham")).unwrap();
    std::fs::write(
        root.join(".config/ham/config.toml"),
        format!(
            "apiEndpoint = \"{}\"\nregion = \"{}\"\nawsProfile = \"ham-test\"\n{extra}",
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
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        root.join("aws-config"),
        format!(
            "[profile ham-test]\ncredential_process = {}\nregion = {}\n",
            script.display(),
            REGION
        ),
    )
    .unwrap();
    std::fs::write(root.join("aws-credentials"), "").unwrap();
    std::fs::create_dir_all(root.join("downloads")).unwrap();
    root
}

/// The program with `args`, as a script runs it (no terminal), ended after 60 s.
async fn ham(root: &Path, args: &[&str]) -> Output {
    let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_ham"));
    cmd.env_clear();
    for (k, v) in std::env::vars() {
        if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
            cmd.env(k, v);
        }
    }
    cmd.args(args)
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

/// A start of `prompt` on a zip alone that returns after its line: `--ref` and `--ref-url` when `ticket` is set.
fn start_args<'a>(prompt: &'a str, ticket: Option<&'a str>) -> Vec<&'a str> {
    let mut a = vec![
        prompt,
        "--s3-only",
        "--direct",
        "--model",
        MODEL,
        "--no-rules",
        "--no-skills",
        "--no-follow",
        "--json",
    ];
    if let Some(t) = ticket {
        a.extend(["--ref", t]);
    }
    a
}

/// Starts one run through the program and returns its id.
async fn started(root: &Path, prompt: &str, ticket: Option<&str>) -> String {
    let o = ham(root, &start_args(prompt, ticket)).await;
    let line: Value =
        serde_json::from_str(out(&o).trim()).unwrap_or_else(|_| panic!("{}", said(&o)));
    line["runId"]
        .as_str()
        .unwrap_or_else(|| panic!("{}", said(&o)))
        .to_string()
}

/// The start requests the stage stored, in the order of their runs' creation.
fn stored(fake: &Fake, run: &str) -> Value {
    fake.mem.stored_request_of(run)
}

fn starts(fake: &Fake) -> usize {
    fake.mem
        .inner
        .lock()
        .unwrap()
        .seen
        .iter()
        .filter(|s| s.method == "POST" && s.path == "/v1/direct/runs")
        .count()
}

/// The run delivered `HEAD` with a final message, as a finished delivery leaves it.
fn deliver(fake: &Fake, run: &str, message: &str) {
    fake.mem.finish_run(run);
    let mut b = format!("# v2 git bundle\n{HEAD} refs/heads/harness/{run}\n\nPACK").into_bytes();
    b.extend(std::iter::repeat_n(7u8, 2000));
    fake.mem.put_object(&s3::verified_bundle_key(run), b);
    fake.mem.put_object(
        &harness_protocol::direct::s3::evidence_key(run),
        json!({"schemaVersion": 1, "runId": run, "outcome": "reported_done", "label": "done",
               "summary": {"schemaVersion": 1, "runId": run, "clineMessage": message}})
        .to_string()
        .into_bytes(),
    );
}

/// `GET /v1/runs` calls the stage has seen so far.
fn list_reads(fake: &Fake) -> usize {
    fake.mem
        .inner
        .lock()
        .unwrap()
        .seen
        .iter()
        .filter(|s| s.method == "GET" && s.path == "/v1/runs")
        .count()
}

const TICKET: &str = "jira:PROJ-123";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i757_runs_ref_lists_only_the_exact_key_oldest_first() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i757-runs-ref", "");
    let first = started(&root, "Fix the login form", Some(TICKET)).await;
    let longer = started(&root, "Fix the signup form", Some("jira:PROJ-1234")).await;
    let plain = started(&root, "Mention PROJ-123 in the readme", None).await;
    let second = started(&root, "Fix the login form again", Some(TICKET)).await;
    // The first run failed; the second is still active.
    fake.mem
        .set_status(&first, "blocked", Some("blocked: the tests did not pass"));
    let o = ham(&root, &["runs", "--ref", "PROJ-123"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let lines: Vec<String> = out(&o).lines().map(str::to_string).collect();
    let ids: Vec<&str> = lines
        .iter()
        .map(|l| l.split("  ").next().unwrap())
        .collect();
    assert_eq!(
        ids,
        [first.as_str(), second.as_str()],
        "oldest first, the exact key only\n{}",
        said(&o)
    );
    for l in &lines {
        assert!(l.contains("ticket jira:PROJ-123"), "{l}");
    }
    assert!(
        lines[0].contains("blocked"),
        "the failed run is listed with its status: {}",
        lines[0]
    );
    assert!(
        !out(&o).contains(&longer) && !out(&o).contains(&plain),
        "{}",
        said(&o)
    );
    // The tracker narrows the same way, and --json carries the member.
    let j = ham(&root, &["runs", "--ref", TICKET, "--json"]).await;
    let v: Value = serde_json::from_str(out(&j).trim()).unwrap_or_else(|_| panic!("{}", said(&j)));
    let runs = v["runs"].as_array().unwrap();
    let got: Vec<&str> = runs.iter().map(|r| r["runId"].as_str().unwrap()).collect();
    assert_eq!(got, [first.as_str(), second.as_str()], "{v}");
    assert_eq!(
        runs[0]["externalRef"],
        json!({"kind": "jira", "key": "PROJ-123"}),
        "{v}"
    );
    // Another tracker's key finds nothing.
    let none = ham(&root, &["runs", "--ref", "linear:PROJ-123"]).await;
    assert_eq!(none.status.code(), Some(0), "{}", said(&none));
    assert!(out(&none).trim().is_empty(), "{}", said(&none));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i757_a_second_active_run_of_a_key_warns_under_the_default() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i757-warn", "");
    let first = started(&root, "Fix the login form", Some(TICKET)).await;
    let o = ham(&root, &start_args("Fix the login form again", Some(TICKET))).await;
    assert_eq!(o.status.code(), Some(10), "the run started\n{}", said(&o));
    let stderr = err(&o);
    let warned: Vec<&str> = stderr
        .lines()
        .filter(|l| l.contains("has an active run"))
        .collect();
    assert_eq!(warned.len(), 1, "one line\n{}", said(&o));
    assert!(
        warned[0].contains(&first) && warned[0].contains("jira:PROJ-123"),
        "{}",
        warned[0]
    );
    assert!(
        warned[0].contains("run.same_ticket"),
        "the line names the setting: {}",
        warned[0]
    );
    assert_eq!(starts(&fake), 2, "{}", said(&o));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i757_refuse_starts_nothing_and_allow_says_nothing() {
    let fake = Fake::start_with(false).await;
    let refuse = home(
        &fake,
        "i757-refuse",
        "configVersion = 1\n[run]\nsame_ticket = \"refuse\"\n",
    );
    let first = started(&refuse, "Fix the login form", Some(TICKET)).await;
    let o = ham(
        &refuse,
        &start_args("Fix the login form again", Some(TICKET)),
    )
    .await;
    assert_eq!(o.status.code(), Some(2), "the usage exit\n{}", said(&o));
    assert!(
        err(&o).contains(&first) && err(&o).contains("nothing was started"),
        "{}",
        said(&o)
    );
    assert_eq!(starts(&fake), 1, "nothing was sent\n{}", said(&o));
    // Issue 1367: the usage error is one JSON object on standard output under --json, with the code usage.
    let v: Value = serde_json::from_str(out(&o).trim()).unwrap_or_else(|_| panic!("{}", said(&o)));
    assert_eq!(out(&o).lines().count(), 1, "{}", said(&o));
    assert_eq!(v["error"]["code"], "usage", "{}", said(&o));
    // Another key starts.
    let other = ham(&refuse, &start_args("Tidy the readme", Some("jira:PROJ-9"))).await;
    assert_eq!(other.status.code(), Some(10), "{}", said(&other));
    let allow = home(
        &fake,
        "i757-allow",
        "configVersion = 1\n[run]\nsame_ticket = \"allow\"\n",
    );
    let o = ham(
        &allow,
        &start_args("Fix the login form once more", Some(TICKET)),
    )
    .await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    assert!(
        !err(&o).contains("has an active"),
        "allow says nothing about the active run\n{}",
        said(&o)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i757_a_start_of_a_key_with_earlier_runs_carries_their_file() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i757-earlier", "");
    let first = started(&root, "Fix the login form", Some(TICKET)).await;
    assert!(
        stored(&fake, &first).get("attachments").is_none(),
        "the first run of a key has no earlier runs: {}",
        stored(&fake, &first)
    );
    deliver(&fake, &first, "Added the login form check; the tests pass.");
    let reads = list_reads(&fake);
    let o = ham(&root, &start_args("Fix the login form again", Some(TICKET))).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    assert_eq!(
        list_reads(&fake) - reads,
        1,
        "one list call before the start\n{}",
        said(&o)
    );
    let line: Value = serde_json::from_str(out(&o).trim()).unwrap();
    let second = line["runId"].as_str().unwrap();
    let request = stored(&fake, second);
    let files = request["attachments"]
        .as_array()
        .unwrap_or_else(|| panic!("{request}"));
    assert_eq!(files.len(), 1, "{request}");
    assert_eq!(files[0]["name"], "earlier-runs.md");
    let text = files[0]["content"].as_str().unwrap();
    for words in [
        first.as_str(),
        HEAD,
        "Added the login form check; the tests pass.",
        "jira:PROJ-123",
        "complete",
    ] {
        assert!(text.contains(words), "{words:?} is not in:\n{text}");
    }
    assert!(err(&o).contains("1 earlier run found"), "{}", said(&o));
    // The file changes no other member: the ticket rides as before.
    assert_eq!(
        request["externalRef"],
        json!({"kind": "jira", "key": "PROJ-123"})
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i757_continue_ref_continues_the_newest_delivered_run_and_refuses_when_none_delivered() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i757-continue", "");
    let older = started(&root, "Fix the login form", Some(TICKET)).await;
    let newer = started(&root, "Fix the login form again", Some(TICKET)).await;
    let failed = started(&root, "Fix the login form once more", Some(TICKET)).await;
    deliver(&fake, &older, "First pass.");
    deliver(&fake, &newer, "Second pass.");
    fake.mem
        .set_status(&failed, "blocked", Some("blocked: the tests did not pass"));
    let o = ham(
        &root,
        &[
            "continue",
            "--ref",
            "PROJ-123",
            "Next step",
            "--model",
            MODEL,
            "--no-rules",
            "--no-skills",
            "--no-follow",
            "--json",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let line: Value =
        serde_json::from_str(out(&o).trim()).unwrap_or_else(|_| panic!("{}", said(&o)));
    let follow = line["runId"].as_str().unwrap();
    let request = stored(&fake, follow);
    assert_eq!(
        request["continueFrom"]["runId"],
        newer.as_str(),
        "the newest delivered run\n{request}"
    );
    assert_eq!(
        request["externalRef"],
        json!({"kind": "jira", "key": "PROJ-123"}),
        "{request}"
    );

    // A key whose runs did not deliver starts nothing and says so.
    let lost = started(&root, "Fix the export", Some("jira:PROJ-77")).await;
    fake.mem
        .set_status(&lost, "blocked", Some("blocked: the build failed"));
    let busy = started(&root, "Fix the export again", Some("jira:PROJ-77")).await;
    let before = starts(&fake);
    let o = ham(
        &root,
        &["continue", "--ref", "PROJ-77", "Next step", "--no-follow"],
    )
    .await;
    assert_eq!(o.status.code(), Some(2), "{}", said(&o));
    for words in [
        "PROJ-77",
        lost.as_str(),
        busy.as_str(),
        "nothing was started",
    ] {
        assert!(err(&o).contains(words), "{words:?}\n{}", said(&o));
    }
    assert_eq!(starts(&fake), before, "{}", said(&o));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i757_guard_a_start_without_a_key_sends_the_request_of_before() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i757-guard-start", "");
    let run = started(&root, "Tidy the readme", None).await;
    let request = stored(&fake, &run);
    assert!(request.get("externalRef").is_none(), "{request}");
    assert!(request.get("attachments").is_none(), "{request}");
    assert_eq!(list_reads(&fake), 0, "a start without a key reads no list");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i757_guard_runs_without_ref_prints_the_lines_of_before() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i757-guard-runs", "");
    let a = started(&root, "Tidy the readme", None).await;
    let b = started(&root, "Tidy the changelog", None).await;
    let o = ham(&root, &["runs", "--no-runway"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let stdout = out(&o);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 2, "{}", said(&o));
    // The line of before: `<runId>  <status> (<phase>)  <target>  <createdAt>  <name>  [tags]`, newest first; a run without a ticket gets no
    // ticket words. This guard holds on the base too, so it starts its runs without --ref.
    for (line, run) in [(lines[0], &b), (lines[1], &a)] {
        let fields: Vec<&str> = line.split("  ").collect();
        assert_eq!(fields[0], run.as_str(), "{line}");
        assert!(fields[1].starts_with("active ("), "{line}");
        assert_eq!(fields[2], "s3-only", "{line}");
        assert!(
            !line.contains("ticket"),
            "no ticket words without --ref: {line}"
        );
    }
    assert_eq!(err(&o), "", "{}", said(&o));
}
