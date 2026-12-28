//! Issue 1212: `ham models --server` and `ham doctor` show the tokens-per-minute quota the stage read for each model in its own account
//! (`GET /v1/direct/models`, `tpmQuota` of a row, protocol 1.82.0).
//!
//! - `ham models --server` adds a note to a row whose quota is 0, "cannot run on this stage: tokens-per-minute quota <code> is 0 in account <account>
//!   (<Region>)", one block under the table that names each such model with its code and account, and one line for each model whose quota was not read,
//!   with the reason.
//! - `ham doctor` adds one check, `model-quotas`, after the allowlist line: a WARN that names each model whose quota is 0 with code, account and Region and
//!   says a run on it is refused; a WARN for rows that were not read, with the reason; PASS when every row was read and none is 0; NO line when no row
//!   carries the member (an older backend, and the stand-in's own list). It never fails and never changes the exit code.
//!
//! The stage here is the local `/v1` API; the list it serves is this build's, with the quota members a stage would add.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::{Output, Stdio};
use support::{AKID, Fake, REGION, SECRET, TOKEN};

const ACCOUNT: &str = "123456789012";
const GLM: &str = "us.zai.glm-5.3";
const GLM_CODE: &str = "L-4A544964";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const OPUS_CODE: &str = "L-A4430697";

/// A temp HOME with `~/.config/ham/config.toml` naming the fake, and a `credential_process` profile that prints the test stand-ins.
fn home(fake: &Fake, label: &str) -> support::Scratch {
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
    root
}

async fn ham(root: &PathBuf, args: &[&str]) -> Output {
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
        .stdin(Stdio::null());
    cmd.output().await.unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn quota(code: &str, state: &str, value: Option<u64>, reason: Option<&str>) -> Value {
    let mut q = json!({"code": code, "account": ACCOUNT, "region": "us-east-1", "state": state});
    if let Some(v) = value {
        q["value"] = json!(v);
    }
    if let Some(r) = reason {
        q["reason"] = json!(r);
    }
    q
}

/// This build's stage list with `edit` applied to the quota of each row (`None` leaves the row as it is).
fn served(edit: impl Fn(&str) -> Option<Value>) -> String {
    let mut v =
        serde_json::to_value(control_api::direct_models::stage_list_of(None, None, None)).unwrap();
    for row in v["models"].as_array_mut().unwrap() {
        let id = row["id"].as_str().unwrap().to_string();
        if let Some(q) = edit(&id) {
            row["tpmQuota"] = q;
        }
    }
    v.to_string()
}

/// GLM 5.3 at 0, Claude Opus 5.5 not read, every other row read and above 0.
fn mixed(id: &str) -> Option<Value> {
    Some(match id {
        GLM => quota(GLM_CODE, "zero", Some(0), None),
        OPUS => quota(
            OPUS_CODE,
            "unread",
            None,
            Some(
                "Service Quotas asked to slow down (too many requests at once); wait a minute, then try again",
            ),
        ),
        _ => quota("L-0123ABCD", "available", Some(30_000_000), None),
    })
}

async fn fake_serving(list: String) -> std::sync::Arc<Fake> {
    let fake = Fake::start_with(true).await;
    *fake.faults.models_answer.lock().unwrap() = Some(list);
    fake
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1212_models_server_marks_a_zero_model_and_names_an_unread_one_with_code_and_account() {
    let fake = fake_serving(served(mixed)).await;
    let root = home(&fake, "i1212-models-server");
    let o = ham(&root, &["models", "--server"]).await;
    let out = text(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}{}", text(&o.stderr));
    let note = format!(
        "cannot run on this stage: tokens-per-minute quota {GLM_CODE} is 0 in account {ACCOUNT} (us-east-1)"
    );
    // The rows of the table: the lines between the header and the first blank line.
    let rows: Vec<&str> = out
        .lines()
        .skip(1)
        .take_while(|l| !l.is_empty())
        .filter(|l| l.contains(GLM))
        .collect();
    assert!(!rows.is_empty(), "{out}");
    for r in &rows {
        assert!(
            r.contains(&note),
            "the row of GLM 5.3 carries the note: {r}\n{out}"
        );
    }
    assert!(
        !out.lines()
            .any(|l| l.contains(OPUS) && l.contains("cannot run")),
        "an unread quota is no zero: {out}"
    );
    // One block under the table names each such model with its code and account.
    let block: Vec<&str> = out
        .lines()
        .skip_while(|l| !l.starts_with("Tokens-per-minute quotas"))
        .take_while(|l| !l.is_empty())
        .collect();
    assert!(!block.is_empty(), "a block under the table: {out}");
    let zero: Vec<&&str> = block.iter().filter(|l| l.contains("GLM 5.3")).collect();
    assert_eq!(zero.len(), 1, "GLM 5.3 named once: {block:#?}");
    assert!(
        zero[0].contains(GLM_CODE) && zero[0].contains(ACCOUNT) && zero[0].contains("refused"),
        "{block:#?}"
    );
    let unread: Vec<&&str> = block
        .iter()
        .filter(|l| l.contains("Claude Opus 5.5"))
        .collect();
    assert_eq!(unread.len(), 1, "the unread model in one line: {block:#?}");
    assert!(
        unread[0].contains(OPUS_CODE)
            && unread[0].contains(ACCOUNT)
            && unread[0].contains("Service Quotas asked to slow down"),
        "{block:#?}"
    );
    assert!(
        !block.iter().any(|l| l.contains("L-0123ABCD")),
        "a model with a quota above 0 is not named: {block:#?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1212_models_server_of_a_list_without_quotas_prints_what_it_printed() {
    let fake = fake_serving(served(|_| None)).await;
    let root = home(&fake, "i1212-models-plain");
    let o = ham(&root, &["models", "--server"]).await;
    let out = text(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}");
    assert!(
        !out.contains("cannot run on this stage") && !out.contains("Tokens-per-minute"),
        "{out}"
    );
}

async fn doctor(fake: &Fake, label: &str, json_out: bool) -> Output {
    let root = home(fake, label);
    let args: &[&str] = if json_out {
        &["--json", "doctor"]
    } else {
        &["doctor"]
    };
    ham(&root, args).await
}

fn quota_lines(out: &str) -> Vec<&str> {
    out.lines()
        .filter(|l| l.contains(" model-quotas "))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1212_doctor_warns_for_a_zero_and_an_unread_model_with_code_and_account_and_exits_0() {
    let fake = fake_serving(served(mixed)).await;
    let o = doctor(&fake, "i1212-doctor-warn", false).await;
    let out = text(&o.stdout);
    assert_eq!(
        o.status.code(),
        Some(0),
        "a warning never changes the exit code: {out}{}",
        text(&o.stderr)
    );
    let lines = quota_lines(&out);
    assert_eq!(lines.len(), 1, "one model-quotas line: {out}");
    let l = lines[0];
    assert!(l.starts_with("WARN model-quotas "), "{l}");
    for word in [
        GLM,
        GLM_CODE,
        ACCOUNT,
        "us-east-1",
        "refused",
        OPUS,
        OPUS_CODE,
        "Service Quotas asked to slow down",
    ] {
        assert!(l.contains(word), "the line names {word}: {l}");
    }
    // The line comes after the allowlist line and its entries.
    let all: Vec<&str> = out.lines().collect();
    let at = all
        .iter()
        .position(|x| x.contains(" model-quotas "))
        .unwrap();
    let allow = all.iter().position(|x| x.contains(" allowlist ")).unwrap();
    assert!(at > allow, "{out}");
    let o = doctor(&fake, "i1212-doctor-warn-json", true).await;
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    let c: Vec<&Value> = v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["name"] == "model-quotas")
        .collect();
    assert_eq!(c.len(), 1, "{v}");
    assert_eq!(
        (c[0]["pass"].clone(), c[0]["level"].clone()),
        (json!(true), json!("warn")),
        "{v}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1212_doctor_warns_for_unread_rows_only_and_passes_when_every_row_is_above_zero() {
    let unread = |id: &str| {
        Some(if id == OPUS {
            quota(
                OPUS_CODE,
                "unread",
                None,
                Some("Service Quotas refused the read (AccessDeniedException)"),
            )
        } else {
            quota("L-0123ABCD", "available", Some(10_000_000), None)
        })
    };
    let fake = fake_serving(served(unread)).await;
    let o = doctor(&fake, "i1212-doctor-unread", false).await;
    let out = text(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}");
    let lines = quota_lines(&out);
    assert_eq!(lines.len(), 1, "{out}");
    assert!(lines[0].starts_with("WARN model-quotas "), "{out}");
    assert!(
        lines[0].contains(OPUS_CODE)
            && lines[0].contains(ACCOUNT)
            && lines[0].contains("AccessDeniedException"),
        "{out}"
    );
    assert!(
        !lines[0].contains("a run on it is refused"),
        "no model is refused: {out}"
    );

    let fine = |_: &str| Some(quota("L-0123ABCD", "available", Some(10_000_000), None));
    let fake = fake_serving(served(fine)).await;
    let o = doctor(&fake, "i1212-doctor-pass", false).await;
    let out = text(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}");
    let lines = quota_lines(&out);
    assert_eq!(lines.len(), 1, "{out}");
    assert!(lines[0].starts_with("PASS model-quotas "), "{out}");
    assert!(lines[0].contains(ACCOUNT), "{out}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1212_doctor_adds_no_line_for_a_list_without_quotas_and_warns_when_the_list_cannot_be_read()
 {
    let fake = fake_serving(served(|_| None)).await;
    let o = doctor(&fake, "i1212-doctor-none", false).await;
    let out = text(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}");
    assert!(
        quota_lines(&out).is_empty(),
        "an older backend: no line: {out}"
    );

    let fake = fake_serving("this is not a model list".into()).await;
    let o = doctor(&fake, "i1212-doctor-broken", false).await;
    let out = text(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}");
    let lines = quota_lines(&out);
    assert_eq!(lines.len(), 1, "{out}");
    assert!(
        lines[0].starts_with("WARN model-quotas ") && lines[0].contains("/v1/direct/models"),
        "{out}"
    );
}
