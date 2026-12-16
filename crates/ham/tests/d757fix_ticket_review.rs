//! Issue 757, the review of its first run, on the command line: the compiled `ham` against the stand-in stage (the control-api handler over an
//! in-memory store), and the terminal app's follow-up job against the same stage.
//!
//! - A follow-up started by run id (`ham continue <runId>`, the terminal app's follow-up) carries the ticket of the run it continues, so a later
//!   `ham continue --ref <key>` continues the follow-up, the newest delivered run of the ticket.
//! - With several backends, a backend that did not answer the run list makes the list unread for the ticket: `run.same_ticket = refuse` starts
//!   nothing and names the backend, `warn` says the check was incomplete and names it, and `ham continue --ref` picks no run.
//! - `ham continue --ref` reads the run list once.
//! - A file of `--attach` named `earlier-runs.md` does not clash with the file of earlier runs, and a request with no room for that file starts
//!   without it and says so.
//! - A stage that predates ticket keys refuses `--ref` with a sentence that names `ham update`.
//! - A review run is listed under its ticket and never continued by `ham continue --ref`, which keeps the change run's target; under
//!   `warn` an active run of the ticket and a backend that did not answer give both lines.
//!
//! The AWS identity is a test-only stand-in in a `credential_process` profile; nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, ApiError};
use ham::http::{ControlPlane, Response, TransportError};
use ham::start::start_direct;
use ham::tui::ext::{Done, Job, perform_with_env};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::store::s3;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::{AKID, Fake, MODEL, REGION, SECRET, TOKEN};

const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
const TICKET: &str = "jira:PROJ-123";

/// The `credential_process` profile `ham-test` under `root`, which prints the stand-ins.
fn profile(root: &Path) {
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
}

/// A temp HOME whose `config.toml` is `config`, with the stand-in profile.
fn home_with(label: &str, config: &str) -> PathBuf {
    let root = support::scratch(label);
    std::fs::create_dir_all(root.join(".config/ham")).unwrap();
    std::fs::write(root.join(".config/ham/config.toml"), config).unwrap();
    profile(&root);
    root
}

/// A temp HOME with one backend, the fake.
fn home(fake: &Fake, label: &str) -> PathBuf {
    home_with(
        label,
        &format!(
            "apiEndpoint = \"{}\"\nregion = \"{REGION}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint
        ),
    )
}

/// An address that refuses every connection for as long as the test process lives: the port is bound, never listens and is never given
/// back, so no listener of another test can take it.
async fn closed_port() -> String {
    let held = tokio::net::TcpSocket::new_v4().unwrap();
    held.bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        .unwrap();
    let port = held.local_addr().unwrap().port();
    std::mem::forget(held);
    format!("http://127.0.0.1:{port}/direct")
}

/// A temp HOME with two backends: `default`, the fake, which takes a start that names none, and `spare`, an address that refuses every
/// connection. `run` goes into the `[run]` table.
async fn two_backends(fake: &Fake, label: &str, run: &str) -> PathBuf {
    let down = closed_port().await;
    home_with(
        label,
        &format!(
            "apiEndpoint = \"{}\"\nregion = \"{REGION}\"\nawsProfile = \"ham-test\"\nconfigVersion = 1\ndefaultBackend = \"default\"\n\n[run]\n{run}\n\n[[backend]]\nalias = \"spare\"\napiEndpoint = \"{down}\"\nregion = \"{REGION}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint
        ),
    )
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

/// The options of a run that returns after its start line.
const QUIET: [&str; 6] = [
    "--model",
    MODEL,
    "--no-rules",
    "--no-skills",
    "--no-follow",
    "--json",
];

/// A start of `prompt` on a zip alone: `--ref` when `ticket` is set, then `more`.
fn start_args<'a>(prompt: &'a str, ticket: Option<&'a str>, more: &[&'a str]) -> Vec<&'a str> {
    let mut a = vec![prompt, "--s3-only", "--direct"];
    a.extend(QUIET);
    if let Some(t) = ticket {
        a.extend(["--ref", t]);
    }
    a.extend(more);
    a
}

/// The run id of a start line of `--json`.
fn run_of(o: &Output) -> String {
    let line: Value = serde_json::from_str(out(o).trim()).unwrap_or_else(|_| panic!("{}", said(o)));
    line["runId"]
        .as_str()
        .unwrap_or_else(|| panic!("{}", said(o)))
        .to_string()
}

/// Starts one run through the program and returns its id.
async fn started(root: &Path, prompt: &str, ticket: Option<&str>) -> String {
    run_of(&ham(root, &start_args(prompt, ticket, &[])).await)
}

fn stored(fake: &Fake, run: &str) -> Value {
    fake.mem.stored_request_of(run)
}

fn starts(fake: &Fake) -> usize {
    fake.mem
        .seen()
        .iter()
        .filter(|s| s.method == "POST" && s.path == "/v1/direct/runs")
        .count()
}

fn list_reads(fake: &Fake) -> usize {
    fake.mem
        .seen()
        .iter()
        .filter(|s| s.method == "GET" && s.path == "/v1/runs")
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

fn the_ticket() -> Value {
    json!({"kind": "jira", "key": "PROJ-123"})
}

/// `ham continue --ref <key> <text>` with the quiet options.
fn continue_ref<'a>(key: &'a str, text: &'a str) -> Vec<&'a str> {
    let mut a = vec!["continue", "--ref", key, text];
    a.extend(QUIET);
    a
}

// ---- the review of the fix, finding 1: a review run is listed under the ticket and never continued by --ref -----------------------

/// The base the change record of a delivered run names.
const BASE: &str = "1111111111111111111111111111111111111111";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d757fixfix_continue_ref_passes_over_a_review_run_and_keeps_the_change_runs_target() {
    let fake = Fake::start_with(false).await;
    fake.mem.allow_repo("cc:hamh-e2e-app");
    let root = home(&fake, "d757fixfix-review");
    // Run A: a change run on a CodeCommit target for the ticket, delivered with a change record.
    let mut args = vec![
        "Fix the login form",
        "--repo",
        "cc:hamh-e2e-app",
        "--direct",
    ];
    args.extend(QUIET);
    args.extend(["--ref", TICKET]);
    let o = ham(&root, &args).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let change = run_of(&o);
    deliver(&fake, &change, "First pass.");
    fake.mem.put_object(
        &ham_core::head::changes_key(&change),
        json!({"schemaVersion": 1, "runId": change, "headSha": HEAD, "base": {"kind": "commit", "sha": BASE},
               "total": 1, "omitted": 0, "files": [{"path": "src/login.py", "status": "M"}]})
        .to_string()
        .into_bytes(),
    );
    // A review run of A delivers a zip.
    let mut args = vec![
        "continue",
        change.as_str(),
        "--review",
        "Look at the error paths.",
    ];
    args.extend(QUIET);
    let o = ham(&root, &args).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let review = run_of(&o);
    assert_eq!(
        stored(&fake, &review)["target"],
        json!({"mode": "s3-only"}),
        "{}",
        said(&o)
    );
    deliver(&fake, &review, "Two findings.");
    // The review run is listed under the ticket.
    let runs = ham(&root, &["runs", "--ref", "PROJ-123"]).await;
    assert!(out(&runs).contains(&review), "{}", said(&runs));
    // `ham continue --ref` continues A, not the newer review run, and keeps A's target.
    let o = ham(&root, &continue_ref("PROJ-123", "fix the findings")).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let next = stored(&fake, &run_of(&o));
    assert_eq!(
        next["continueFrom"]["runId"],
        change.as_str(),
        "the newest delivered change run of the ticket, never a review run\n{}",
        said(&o)
    );
    assert_eq!(
        next["target"],
        json!({"mode": "repo", "repo": "cc:hamh-e2e-app"}),
        "the change run's target\n{next}"
    );
}

// ---- the review of the fix, finding 2: the warn line names a backend that did not answer, also beside an active run ---------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d757fixfix_warn_names_the_backend_that_did_not_answer_beside_an_active_run() {
    let fake = Fake::start_with(false).await;
    let warn = two_backends(&fake, "d757fixfix-two-active", "").await;
    // A run of the ticket on the backend that answers, still active.
    let o = ham(&warn, &start_args("Fix the login form", Some(TICKET), &[])).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let active = run_of(&o);
    let o = ham(
        &warn,
        &start_args("Fix the login form too", Some(TICKET), &[]),
    )
    .await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let stderr = err(&o);
    assert!(
        stderr
            .lines()
            .any(|l| l.contains(&active) && l.contains("active")),
        "the line that names the active run\n{}",
        said(&o)
    );
    let incomplete: Vec<&str> = stderr
        .lines()
        .filter(|l| l.contains("incomplete"))
        .collect();
    assert_eq!(
        incomplete.len(),
        1,
        "the line that says the check was incomplete\n{}",
        said(&o)
    );
    assert!(
        incomplete[0].contains("spare") && incomplete[0].contains("jira:PROJ-123"),
        "{}",
        incomplete[0]
    );
    // The user guide's order: the line of the active run first, then the line of the incomplete check.
    let at_active = stderr
        .lines()
        .position(|l| l.contains(&active) && l.contains("active"))
        .unwrap();
    let at_incomplete = stderr
        .lines()
        .position(|l| l.contains("incomplete"))
        .unwrap();
    assert!(at_active < at_incomplete, "{}", said(&o));
}

/// Run A on `cc:hamh-e2e-app` for the ticket, delivered with a change record, then a review run of A, delivered: their ids.
async fn change_and_review(fake: &Fake, root: &Path) -> (String, String) {
    fake.mem.allow_repo("cc:hamh-e2e-app");
    let mut args = vec![
        "Fix the login form",
        "--repo",
        "cc:hamh-e2e-app",
        "--direct",
    ];
    args.extend(QUIET);
    args.extend(["--ref", TICKET]);
    let o = ham(root, &args).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let change = run_of(&o);
    deliver(fake, &change, "First pass.");
    fake.mem.put_object(
        &ham_core::head::changes_key(&change),
        json!({"schemaVersion": 1, "runId": change, "headSha": HEAD, "base": {"kind": "commit", "sha": BASE},
               "total": 1, "omitted": 0, "files": [{"path": "src/login.py", "status": "M"}]})
        .to_string()
        .into_bytes(),
    );
    let mut args = vec!["continue", change.as_str(), "--review", "Look again."];
    args.extend(QUIET);
    let o = ham(root, &args).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let review = run_of(&o);
    deliver(fake, &review, "Two findings.");
    (change, review)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d757fixfix_continue_ref_starts_nothing_when_only_review_runs_delivered() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "d757fixfix-only-reviews");
    let (change, review) = change_and_review(&fake, &root).await;
    // The change run no longer counts as delivered: the review run is the only delivered run of the ticket.
    fake.mem
        .set_status(&change, "blocked", Some("blocked: the tests did not pass"));
    let before = starts(&fake);
    let o = ham(&root, &continue_ref("PROJ-123", "fix the findings")).await;
    assert_eq!(o.status.code(), Some(2), "the usage exit\n{}", said(&o));
    for words in [review.as_str(), "review run", "nothing was started"] {
        assert!(err(&o).contains(words), "{words:?}\n{}", said(&o));
    }
    assert_eq!(starts(&fake), before, "nothing was sent\n{}", said(&o));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d757fixfix_continue_ref_starts_nothing_when_a_follow_ups_record_cannot_be_read() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "d757fixfix-record-unread");
    let first = started(&root, "Fix the login form", Some(TICKET)).await;
    deliver(&fake, &first, "First pass.");
    let mut args = vec!["continue", first.as_str(), "Second pass", "--s3-only"];
    args.extend(QUIET);
    let o = ham(&root, &args).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let follow = run_of(&o);
    deliver(&fake, &follow, "Second pass.");
    // The record of the newest delivered run, a follow-up, cannot be read: whether it is a review run is not known.
    fake.faults
        .run_get_500
        .store(u32::MAX, std::sync::atomic::Ordering::SeqCst);
    let before = starts(&fake);
    let o = ham(&root, &continue_ref("PROJ-123", "Third pass")).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    for words in [
        format!("GET /v1/runs/{follow}"),
        "nothing was started".to_string(),
    ] {
        assert!(err(&o).contains(&words), "{words:?}\n{}", said(&o));
    }
    assert_eq!(starts(&fake), before, "nothing was sent\n{}", said(&o));
}

// ---- finding 2: a follow-up by run id keeps the ticket ------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d757fix_after_a_follow_up_by_run_id_continue_ref_continues_the_follow_up() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "d757fix-follow-cli");
    let first = started(&root, "Fix the login form", Some(TICKET)).await;
    deliver(&fake, &first, "First pass.");
    // The follow-up names the run, not the ticket.
    let mut args = vec!["continue", first.as_str(), "Second pass", "--s3-only"];
    args.extend(QUIET);
    let o = ham(&root, &args).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let follow = run_of(&o);
    assert_eq!(
        stored(&fake, &follow)["externalRef"],
        the_ticket(),
        "the follow-up carries the ticket of the run it continues\n{}",
        stored(&fake, &follow)
    );
    deliver(&fake, &follow, "Second pass.");
    // The ticket's history holds it, and the next follow-up of the ticket starts from it.
    let runs = ham(&root, &["runs", "--ref", "PROJ-123"]).await;
    assert!(out(&runs).contains(&follow), "{}", said(&runs));
    let o = ham(&root, &continue_ref("PROJ-123", "Third pass")).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let third = run_of(&o);
    assert_eq!(
        stored(&fake, &third)["continueFrom"]["runId"],
        follow.as_str(),
        "the newest delivered run of the ticket is the follow-up\n{}",
        said(&o)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d757fix_the_terminal_app_follow_up_carries_the_ticket() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "d757fix-follow-app");
    // The follow-up of the terminal app reads the user's rules, as `ham rules init` leaves them.
    std::fs::create_dir_all(root.join(".config/ham/rules")).unwrap();
    std::fs::write(
        root.join(".config/ham/rules/10-tests.md"),
        "Write the test first.\n",
    )
    .unwrap();
    let first = started(&root, "Fix the login form", Some(TICKET)).await;
    deliver(&fake, &first, "First pass.");
    let api = Api::new(Arc::new(
        ham::https::HttpsPlane::new(
            &fake.endpoint,
            ham::sigv4::Signer::new(REGION, support::creds()),
        )
        .unwrap(),
    ));
    let (config, home_dir) = (
        root.join(".config").display().to_string(),
        root.display().to_string(),
    );
    let env = move |k: &str| match k {
        "XDG_CONFIG_HOME" => Some(config.clone()),
        "HOME" => Some(home_dir.clone()),
        _ => None,
    };
    let done = perform_with_env(
        &api,
        Job::StartFollowUp {
            run_id: first.clone(),
            text: "Second pass".into(),
            head: None,
            engine: None,
            stage_models: Default::default(),
        },
        &env,
    )
    .await;
    let follow = match done {
        Done::FollowUpStarted { result, .. } | Done::FollowUpNoted { result, .. } => {
            result.unwrap()
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(
        stored(&fake, &follow)["externalRef"],
        the_ticket(),
        "{}",
        stored(&fake, &follow)
    );
}

// ---- finding 3: a backend that did not answer ---------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d757fix_a_backend_that_did_not_answer_stops_refuse_warns_under_warn_and_stops_continue_ref()
 {
    let fake = Fake::start_with(false).await;
    // Under warn the start goes on, and its one line says the check was incomplete and names the backend.
    let warn = two_backends(&fake, "d757fix-two-warn", "").await;
    let o = ham(&warn, &start_args("Fix the login form", Some(TICKET), &[])).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let first = run_of(&o);
    let stderr = err(&o);
    let lines: Vec<&str> = stderr
        .lines()
        .filter(|l| l.contains("incomplete"))
        .collect();
    assert_eq!(lines.len(), 1, "one line\n{}", said(&o));
    assert!(
        lines[0].contains("spare") && lines[0].contains("jira:PROJ-123"),
        "{}",
        lines[0]
    );
    // Under refuse nothing starts, and the one sentence names the backend that did not answer.
    let refuse = two_backends(&fake, "d757fix-two-refuse", "same_ticket = \"refuse\"").await;
    let before = starts(&fake);
    let o = ham(
        &refuse,
        &start_args("Fix the signup form", Some("jira:PROJ-9"), &[]),
    )
    .await;
    assert_eq!(
        o.status.code(),
        Some(1),
        "the exit of a list that was not read\n{}",
        said(&o)
    );
    assert!(
        err(&o).contains("spare") && err(&o).contains("nothing was started"),
        "{}",
        said(&o)
    );
    assert_eq!(starts(&fake), before, "nothing was sent\n{}", said(&o));
    // `ham continue --ref` picks no run while a backend did not answer: the newest delivered run may be there.
    deliver(&fake, &first, "First pass.");
    let o = ham(&warn, &continue_ref("PROJ-123", "Next step")).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    assert!(
        err(&o).contains("spare") && err(&o).contains("nothing was started"),
        "{}",
        said(&o)
    );
    assert_eq!(starts(&fake), before, "nothing was sent\n{}", said(&o));
}

// ---- finding 7: one list read -------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d757fix_continue_ref_reads_the_run_list_once() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "d757fix-one-read");
    let first = started(&root, "Fix the login form", Some(TICKET)).await;
    deliver(&fake, &first, "First pass.");
    let reads = list_reads(&fake);
    let o = ham(&root, &continue_ref("PROJ-123", "Next step")).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    assert_eq!(
        list_reads(&fake) - reads,
        1,
        "one read of the run list\n{}",
        said(&o)
    );
    // The one read still gives the file of earlier runs.
    let request = stored(&fake, &run_of(&o));
    assert!(
        request["attachments"].as_array().is_some_and(|a| a
            .iter()
            .any(|f| f["content"].as_str().unwrap_or("").contains(&first))),
        "{request}"
    );
}

// ---- finding 6: the file of earlier runs beside the user's files --------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d757fix_an_attached_file_named_earlier_runs_does_not_clash_with_the_generated_one() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "d757fix-name");
    let first = started(&root, "Fix the login form", Some(TICKET)).await;
    let mine = root.join("EARLIER-RUNS.md");
    std::fs::write(&mine, "My own notes.\n").unwrap();
    let path = mine.display().to_string();
    let o = ham(
        &root,
        &start_args(
            "Fix the login form again",
            Some(TICKET),
            &["--attach", &path],
        ),
    )
    .await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let request = stored(&fake, &run_of(&o));
    let files = request["attachments"].as_array().unwrap();
    assert_eq!(files.len(), 2, "{request}");
    let names: Vec<&str> = files.iter().map(|f| f["name"].as_str().unwrap()).collect();
    assert_eq!(
        names[0], "EARLIER-RUNS.md",
        "the user's file keeps its name: {names:?}"
    );
    assert_eq!(files[0]["content"], "My own notes.\n");
    assert!(
        !names[1].eq_ignore_ascii_case("earlier-runs.md"),
        "{names:?}"
    );
    assert!(
        files[1]["content"].as_str().unwrap().contains(&first),
        "{request}"
    );
    assert!(
        err(&o).contains(names[1]),
        "the line names the file the run gets\n{}",
        said(&o)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d757fix_a_request_with_no_room_for_the_earlier_runs_starts_without_it_and_says_so() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "d757fix-room");
    let first = started(&root, "Fix the login form", Some(TICKET)).await;
    // A long final message makes the file of earlier runs a few KiB.
    deliver(
        &fake,
        &first,
        &"The login form checks its fields. ".repeat(50),
    );
    // A file that fits beside the rest of the request with about 1 KiB to spare.
    let big = root.join("big.txt");
    std::fs::write(
        &big,
        "a".repeat(harness_protocol::direct::MAX_REQUEST_BYTES - 1_024),
    )
    .unwrap();
    let path = big.display().to_string();
    // The trigger: the same start without a ticket fits.
    let o = ham(&root, &start_args("Fix it", None, &["--attach", &path])).await;
    assert_eq!(
        o.status.code(),
        Some(10),
        "TRIGGER: the request fits without the file\n{}",
        said(&o)
    );
    let o = ham(
        &root,
        &start_args("Fix it", Some(TICKET), &["--attach", &path]),
    )
    .await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let request = stored(&fake, &run_of(&o));
    let names: Vec<&str> = request["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["big.txt"],
        "the user's file is sent; the earlier runs are left out"
    );
    assert!(
        err(&o).contains("earlier-runs.md") && err(&o).contains("does not fit"),
        "{}",
        said(&o)
    );
}

// ---- finding 4: a stage that predates ticket keys -----------------------------------------------------------------------------------

/// A stage that answers every call with `answer`.
struct Older {
    answer: (u16, Value),
    calls: Mutex<usize>,
}

impl ControlPlane for Older {
    async fn call(
        &self,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        *self.calls.lock().unwrap() += 1;
        Ok(Response {
            status: self.answer.0,
            headers: BTreeMap::new(),
            body: serde_json::to_vec(&self.answer.1).unwrap(),
        })
    }
    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        Err(TransportError::Refused("not used".into()))
    }
}

fn ticket_request() -> StartDirectRunRequest {
    serde_json::from_value(json!({
        "prompt": "Fix the login form", "target": {"mode": "s3-only"}, "model": MODEL,
        "externalRef": {"kind": "jira", "key": "PROJ-123"}
    }))
    .unwrap()
}

/// The message of the error a start of [`ticket_request`] ends with when the stage answers `answer`; the start is sent once.
async fn refused_with(answer: (u16, Value)) -> String {
    let stage = Arc::new(Older {
        answer,
        calls: Mutex::new(0),
    });
    let api = Api::new(stage.clone()).with_retry(ham::api::Retry {
        attempts: 1,
        base: Duration::from_millis(1),
    });
    let e = start_direct(&api, &ticket_request(), "n1")
        .await
        .unwrap_err();
    assert_eq!(
        *stage.calls.lock().unwrap(),
        1,
        "sent once, never again without the member"
    );
    match e {
        ApiError::Http { error, .. } => error.message,
        other => other.to_string(),
    }
}

#[tokio::test]
async fn d757fix_a_stage_that_does_not_serve_ticket_keys_is_named_with_ham_update() {
    // The stage of the protocol raise declares the member and refuses it.
    let shown = refused_with((
        422,
        json!({"code": "external-ref-not-served",
               "message": "This stage does not serve the start member externalRef yet; start the run without it."}),
    ))
    .await;
    for words in ["--ref", "ham update"] {
        assert!(shown.contains(words), "{words:?} is not in: {shown}");
    }
    // A stage before the raise does not know the member: its strict request type names the place where the body holds it.
    let text = serde_json::to_string(&ticket_request()).unwrap();
    let column = text.find("\"externalRef\"").unwrap() + "\"externalRef\"".len();
    let shown = refused_with((
        400,
        json!({"code": "bad-request",
               "message": format!("StartDirectRunRequest: the body has a member this API does not know (line 1, column {column})")}),
    ))
    .await;
    for words in ["--ref", "ham update"] {
        assert!(shown.contains(words), "{words:?} is not in: {shown}");
    }
}

/// A stage that answers every call with 404 and the service's version header: the gateway is reached and the service answers, so the
/// backend's health stays up, but its run list cannot be read.
async fn no_list_stage() -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = crate::support::reachable::reachable_tokio_listener();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = crate::support::accept::accept_retrying(|| listener.accept()).await;
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                let _ = sock.read(&mut buf).await;
                let body = json!({"code": "not-found", "message": "no such route"}).to_string();
                let answer = format!(
                    "HTTP/1.1 404 Not Found\r\ncontent-type: application/json\r\nx-hamh-backend-version: {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    ham::version::CLIENT,
                    body.len()
                );
                let _ = sock.write_all(answer.as_bytes()).await;
            });
        }
    });
    format!("http://127.0.0.1:{port}/direct")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d757fix_a_backend_whose_list_answer_fails_with_its_health_up_is_still_unread() {
    let fake = Fake::start_with(false).await;
    let other = no_list_stage().await;
    let refuse = home_with(
        "d757fix-two-404",
        &format!(
            "apiEndpoint = \"{}\"\nregion = \"{REGION}\"\nawsProfile = \"ham-test\"\nconfigVersion = 1\ndefaultBackend = \"default\"\n\n[run]\nsame_ticket = \"refuse\"\n\n[[backend]]\nalias = \"spare\"\napiEndpoint = \"{other}\"\nregion = \"{REGION}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint
        ),
    );
    let before = starts(&fake);
    let o = ham(
        &refuse,
        &start_args("Fix the login form", Some(TICKET), &[]),
    )
    .await;
    assert_eq!(
        o.status.code(),
        Some(1),
        "nothing starts on a list that was not read whole\n{}",
        said(&o)
    );
    assert!(
        err(&o).contains("spare") && err(&o).contains("nothing was started"),
        "{}",
        said(&o)
    );
    assert_eq!(starts(&fake), before, "nothing was sent\n{}", said(&o));
    // `ham runs --ref` names the backend whose list it could not read.
    let o = ham(&refuse, &["runs", "--ref", "PROJ-123"]).await;
    assert!(err(&o).contains("spare"), "{}", said(&o));
}

#[test]
fn d757fixfix_the_help_of_continue_ref_says_it_passes_over_review_runs() {
    let text = ham_core::help::command_text("continue").unwrap();
    let row = text
        .lines()
        .skip_while(|l| !l.trim_start().starts_with("--ref <key>"))
        .take_while(|l| {
            !l.trim_start().starts_with("--") || l.trim_start().starts_with("--ref <key>")
        })
        .collect::<Vec<_>>()
        .join(" ");
    assert!(row.contains("review run"), "{row}");
}

/// A temp HOME with two backends that both answer: `default`, `first`, which takes a start that names none, and `spare`, `second`.
fn int_d_564fix_two_stages(first: &Fake, second: &Fake, label: &str) -> PathBuf {
    home_with(
        label,
        &format!(
            "apiEndpoint = \"{}\"\nregion = \"{REGION}\"\nawsProfile = \"ham-test\"\nconfigVersion = 1\ndefaultBackend = \"default\"\n\n[[backend]]\nalias = \"spare\"\napiEndpoint = \"{}\"\nregion = \"{REGION}\"\nawsProfile = \"ham-test\"\n",
            first.endpoint, second.endpoint
        ),
    )
}

/// [`change_and_review`] on the backend `spare` of `root`: the change run and its review run, both delivered, on `fake`.
async fn int_d_564fix_change_and_review_on_spare(fake: &Fake, root: &Path) -> (String, String) {
    fake.mem.allow_repo("cc:hamh-e2e-app");
    let mut args = vec![
        "--backend",
        "spare",
        "Fix the login form",
        "--repo",
        "cc:hamh-e2e-app",
        "--direct",
    ];
    args.extend(QUIET);
    args.extend(["--ref", TICKET]);
    let o = ham(root, &args).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let change = run_of(&o);
    deliver(fake, &change, "First pass.");
    fake.mem.put_object(
        &ham_core::head::changes_key(&change),
        json!({"schemaVersion": 1, "runId": change, "headSha": HEAD, "base": {"kind": "commit", "sha": BASE},
               "total": 1, "omitted": 0, "files": [{"path": "src/login.py", "status": "M"}]})
        .to_string()
        .into_bytes(),
    );
    let mut args = vec!["continue", change.as_str(), "--review", "Look again."];
    args.extend(QUIET);
    let o = ham(root, &args).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let review = run_of(&o);
    assert_eq!(
        starts(fake),
        2,
        "the change run and the review run both started on the backend that holds the change run"
    );
    deliver(fake, &review, "Two findings.");
    (change, review)
}

/// Issue 757: with the change run and its review run on the second backend,
/// `ham continue --ref` reads both backends, passes over the review run, and starts the follow-up of the change run on the backend that holds
/// it, with the change run's target.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn int_d_564fix_continue_ref_continues_the_change_run_of_a_second_backend() {
    let first = Fake::start_with(false).await;
    let second = Fake::start_with(false).await;
    let root = int_d_564fix_two_stages(&first, &second, "second-backend-continue");
    let (change, review) = int_d_564fix_change_and_review_on_spare(&second, &root).await;
    let before = starts(&second);
    let o = ham(&root, &continue_ref("PROJ-123", "fix the findings")).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    let next = run_of(&o);
    assert_ne!(next, review);
    assert_eq!(
        starts(&first),
        0,
        "nothing starts on the first backend\n{}",
        said(&o)
    );
    assert_eq!(starts(&second), before + 1, "{}", said(&o));
    let stored = stored(&second, &next);
    assert_eq!(
        stored["continueFrom"]["runId"],
        change.as_str(),
        "the change run, never the review run\n{}",
        said(&o)
    );
    assert_eq!(
        stored["target"],
        json!({"mode": "repo", "repo": "cc:hamh-e2e-app"}),
        "{stored}"
    );
    assert_eq!(stored["externalRef"], the_ticket(), "{stored}");
}

/// H11: when the only delivered runs of the ticket are review runs on the second backend, nothing starts, and the usage error is
/// the sentence of `ham_core::ticket::only_reviews_delivered`, which names the review run and the way to continue a run by its id.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn int_d_564fix_only_review_runs_on_a_second_backend_start_nothing_and_say_how_to_continue() {
    let first = Fake::start_with(false).await;
    let second = Fake::start_with(false).await;
    let root = int_d_564fix_two_stages(&first, &second, "second-backend-reviews");
    let (change, review) = int_d_564fix_change_and_review_on_spare(&second, &root).await;
    second
        .mem
        .set_status(&change, "blocked", Some("blocked: the tests did not pass"));
    let before = (starts(&first), starts(&second));
    let o = ham(&root, &continue_ref("PROJ-123", "fix the findings")).await;
    assert_eq!(o.status.code(), Some(2), "the usage exit\n{}", said(&o));
    let want = format!(
        "ticket PROJ-123: the only delivered runs are review runs ({review}), and ham continue --ref never continues a review run; nothing was started. Continue a run by its id: ham continue <runId>"
    );
    assert!(
        err(&o).lines().any(|l| l.ends_with(&want)),
        "{want}\n{}",
        said(&o)
    );
    assert_eq!(
        (starts(&first), starts(&second)),
        before,
        "nothing was sent\n{}",
        said(&o)
    );
}
