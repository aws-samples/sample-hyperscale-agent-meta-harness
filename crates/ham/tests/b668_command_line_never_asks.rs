//! Test 19: the command line never asks the helper. Prompt help belongs to the New run form of the terminal app. `ham "<prompt>"`
//! and `ham continue` start their runs with the prompt as it was given, with prompt help on by default in the config, against a stage whose
//! helper has a suggestion ready: the route `POST /v1/prompt-help` is never called, and the stored request holds the prompt as given.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Output;
use support::{AKID, Fake, HelpScript, REGION, SECRET, TOKEN};

/// A model this client lists as selectable, by its full id.
const MODEL: &str = "us.openai.gpt-6.1-sol";
const PROMPT: &str = "fix the flaky login test";
const FOLLOW_UP: &str = "now make the test faster";
const ROUTE: &str = "/v1/prompt-help";
const START: &str = "/v1/direct/runs";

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
        .output()
        .await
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

/// The prompts of the starts the stage got, in order.
fn started(fake: &Fake) -> Vec<String> {
    fake.mem
        .posts(START)
        .iter()
        .map(|seen| {
            let body: serde_json::Value = serde_json::from_slice(&seen.body).unwrap();
            body["prompt"].as_str().unwrap().to_string()
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b668_the_command_line_never_asks_the_helper() {
    // The stage's helper has a suggestion ready, and the config keeps the default of `run.prompt_help`, which is on.
    let fake = Fake::start_with(true).await;
    fake.mem.inner.lock().unwrap().help =
        HelpScript::Suggest("A clearer wording that no command may ever send.".into());
    let root = home(&fake, "b668-command-line");

    let o = ham(
        &root,
        &[
            PROMPT,
            "--s3-only",
            "--direct",
            "--model",
            MODEL,
            "--no-rules",
            "--json",
        ],
    )
    .await;
    assert_eq!(
        started(&fake),
        [PROMPT],
        "TRIGGER PRESENT: the command started its run with the prompt as given\n{}",
        said(&o)
    );

    let first = fake.mem.run_ids().first().cloned().unwrap();
    let o = ham(
        &root,
        &[
            "continue",
            &first,
            FOLLOW_UP,
            "--s3-only",
            "--model",
            MODEL,
            "--no-rules",
            "--json",
        ],
    )
    .await;
    let prompts = started(&fake);
    assert_eq!(
        prompts.len(),
        2,
        "TRIGGER PRESENT: the follow-up started its run\n{}",
        said(&o)
    );
    assert!(
        prompts[1].contains(FOLLOW_UP),
        "the follow-up's prompt holds the words as given: {}",
        prompts[1]
    );
    assert!(
        prompts.iter().all(|p| !p.contains("clearer wording")),
        "{prompts:?}"
    );

    assert!(
        fake.mem.posts(ROUTE).is_empty(),
        "no command called the route of prompt help"
    );
    assert!(
        fake.mem.inner.lock().unwrap().help_asked.is_empty(),
        "the helper was never asked"
    );
}
