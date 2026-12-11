//! Issue 567: `ham "<prompt>" --tag kind:value`, as a script runs it, against the loopback stand-in stage (the real control-api handler over the
//! in-memory store of `tests/support`). The start body carries the tags in `tags`, in their normal form; a tag that breaks a rule is a usage
//! error (exit 2) with the rule's text and nothing is sent; `--check` checks the tags with the rest of the start and starts nothing; `ham
//! continue --tag` carries them into the follow-up; and `ham runs` shows them as the run's tags. A start without `--tag` sends the body it
//! sent before.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::store::s3;
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::Duration;
use support::{AKID, Fake, MODEL, REGION, SECRET, TOKEN};

const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
const PROMPT: &str = "Add a CSV export of the invoices";

/// A temp HOME with `~/.config/ham/config.toml` naming the fake, and a `credential_process` profile that prints the test stand-ins.
fn home(fake: &Fake, label: &str) -> PathBuf {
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
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(60), cmd.output())
        .await
        .expect("the command did not return within 60 s")
        .unwrap()
}

fn said(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

/// A start of `PROMPT` to a zip alone, followed to its end (the stand-in finishes it at once), with `extra` after the fixed options.
fn start_args<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    let mut a = vec![
        PROMPT,
        "--s3-only",
        "--direct",
        "--model",
        MODEL,
        "--no-rules",
        "--json",
    ];
    a.extend_from_slice(extra);
    a
}

/// The bodies of every `POST /v1/direct/runs` the stage received, as sent.
fn start_bodies(fake: &Fake) -> Vec<Vec<u8>> {
    fake.mem
        .posts("/v1/direct/runs")
        .into_iter()
        .map(|s| s.body)
        .collect()
}

/// The `/v1` calls that are not reads.
fn writes(fake: &Fake) -> Vec<String> {
    fake.mem
        .inner
        .lock()
        .unwrap()
        .seen
        .iter()
        .filter(|s| s.path.starts_with("/v1/") && s.method != "GET")
        .map(|s| format!("{} {}", s.method, s.path))
        .collect()
}

fn run_id_of(o: &Output) -> String {
    let first = String::from_utf8_lossy(&o.stdout)
        .lines()
        .next()
        .unwrap()
        .to_string();
    let v: Value = serde_json::from_str(&first).unwrap();
    v["runId"].as_str().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i567b_the_start_body_carries_the_tags_and_ham_runs_shows_them() {
    let fake = Fake::start_with(true).await;
    let root = home(&fake, "i567b-body");
    let o = ham(
        &root,
        &start_args(&["--tag", "topic:csv-export", "--tag", "Tech:Rust"]),
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let run = run_id_of(&o);
    let bodies = start_bodies(&fake);
    assert_eq!(bodies.len(), 1, "{}", said(&o));
    let b: Value = serde_json::from_slice(&bodies[0]).unwrap();
    assert_eq!(
        b["tags"],
        serde_json::json!(["topic:csv-export", "tech:rust"])
    );
    // The service stored them as the tags the person added, and the list shows them.
    let o = ham(&root, &["runs", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    let row = v
        .as_array()
        .or_else(|| v["runs"].as_array())
        .unwrap()
        .iter()
        .find(|r| r["runId"] == run.as_str())
        .cloned()
        .unwrap_or_else(|| panic!("no row for {run}: {v}"));
    assert_eq!(
        row["tags"],
        serde_json::json!(["topic:csv-export", "tech:rust"]),
        "{row}"
    );
    let o = ham(&root, &["runs"]).await;
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    let line = text
        .lines()
        .find(|l| l.starts_with(&run))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(line.contains("[topic:csv-export tech:rust]"), "{line}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i567b_a_refused_tag_is_exit_2_with_the_rule_s_text_and_sends_nothing() {
    let fake = Fake::start_with(true).await;
    let root = home(&fake, "i567b-refused");
    for args in [
        start_args(&["--tag", "label:billing"]),
        start_args(&["--tag", "topic:billing", "--check"]),
    ] {
        let mut args = args;
        if args.contains(&"--check") {
            args.push("--tag");
            args.push("topic:done");
        }
        let o = ham(&root, &args).await;
        assert_eq!(o.status.code(), Some(2), "{}", said(&o));
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        assert!(err.contains("--tag"), "{}", said(&o));
        assert!(
            err.contains("the kind of a tag is project, topic or tech")
                || err.contains("a status word such as done or blocked is not a tag"),
            "{}",
            said(&o)
        );
    }
    assert!(
        writes(&fake).is_empty(),
        "nothing was sent: {:?}",
        writes(&fake)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i567b_check_sends_the_tags_with_the_start_it_checks_and_starts_nothing() {
    let fake = Fake::start_with(false).await;
    let root = home(&fake, "i567b-check");
    let mut args = start_args(&["--tag", "topic:billing", "--check"]);
    args.retain(|a| *a != "--json");
    let o = ham(&root, &args).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    assert_eq!(
        writes(&fake),
        vec!["POST /v1/direct/runs/check".to_string()]
    );
    let checks = fake.mem.posts("/v1/direct/runs/check");
    assert_eq!(checks.len(), 1);
    let body: Value = serde_json::from_slice(&checks[0].body).unwrap();
    assert_eq!(
        body["tags"],
        serde_json::json!(["topic:billing"]),
        "the check carries the tags: {body}"
    );
    let g = fake.mem.inner.lock().unwrap();
    assert!(g.runs.is_empty(), "no run");
    assert!(g.index.is_empty(), "no tag was stored");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i567b_continue_with_tag_carries_the_tags_into_the_follow_up() {
    let fake = Fake::start_with(true).await;
    let root = home(&fake, "i567b-continue");
    let o = ham(&root, &start_args(&["--tag", "topic:parser"])).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let first = run_id_of(&o);
    fake.mem.finish_run(&first);
    let mut bundle =
        format!("# v2 git bundle\n{HEAD} refs/heads/harness/{first}\n\nPACK").into_bytes();
    bundle.extend(std::iter::repeat_n(7u8, 2000));
    fake.mem
        .put_object(&s3::verified_bundle_key(&first), bundle);
    let o = ham(
        &root,
        &[
            "continue",
            &first,
            "add the totals",
            "--model",
            MODEL,
            "--no-rules",
            "--tag",
            "topic:csv-export",
            "--json",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let second = run_id_of(&o);
    let bodies = start_bodies(&fake);
    let b: Value = serde_json::from_slice(&bodies[1]).unwrap();
    assert_eq!(b["tags"], serde_json::json!(["topic:csv-export"]));
    assert_eq!(b["continueFrom"]["runId"], first.as_str());
    let o = ham(&root, &["runs", "--json"]).await;
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    let rows = v
        .as_array()
        .or_else(|| v["runs"].as_array())
        .unwrap()
        .clone();
    let row = rows.iter().find(|r| r["runId"] == second.as_str()).unwrap();
    assert_eq!(
        row["tags"],
        serde_json::json!(["topic:parser", "topic:csv-export"]),
        "{row}"
    );
}

/// Guard (green on the base too): a start without `--tag` sends the body of before, byte for byte.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i567b_a_start_without_tag_sends_the_body_of_before_byte_for_byte() {
    let fake = Fake::start_with(true).await;
    let root = home(&fake, "i567b-plain");
    let o = ham(&root, &start_args(&[])).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let bodies = start_bodies(&fake);
    assert_eq!(
        String::from_utf8(bodies[0].clone()).unwrap(),
        format!(
            "{{\"prompt\":\"{PROMPT}\",\"target\":{{\"mode\":\"s3-only\"}},\"model\":\"{MODEL}\",\"rules\":[]}}"
        )
    );
}
