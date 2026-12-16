//! Each case asserts the exit code, the standard-error line and the object on standard output, and, where the line is the same, that it
//! prints nothing on standard output without `--json`. Nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::stages;
#[allow(unused_imports)]
use crate::support;

use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use support::Fake;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A model this client lists as selectable, by its full id (as `i1201_check_start.rs`).
const MODEL: &str = "us.openai.gpt-6.1-sol";

/// What one call of the compiled `ham` printed.
struct Said {
    code: Option<i32>,
    out: String,
    err: String,
}

impl std::fmt::Display for Said {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "exit {:?}\n--- stdout\n{}--- stderr\n{}",
            self.code, self.out, self.err
        )
    }
}

async fn shell(h: &home::Home, args: &[&str]) -> Said {
    let o = home::ham(h, args).await;
    Said {
        code: o.status.code(),
        out: home::text(&o.stdout),
        err: home::text(&o.stderr),
    }
}

async fn bare(h: &std::path::Path, args: &[&str]) -> Said {
    let r = stages::ham(h, args).await;
    Said {
        code: Some(r.code),
        out: r.out,
        err: r.err,
    }
}

/// The `error` member of the last line of standard output, which must be an object with that one member.
fn last_error_object(s: &Said) -> Value {
    let last = s
        .out
        .lines()
        .last()
        .unwrap_or_else(|| panic!("no stdout\n{s}"));
    let v: Value = serde_json::from_str(last).unwrap_or_else(|e| panic!("{e}\n{s}"));
    let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["error"], "one member, error\n{s}");
    v["error"].clone()
}

/// A usage error: exit 2, the stderr line `<prefix><message>` (`prefix` is `usage: ` or `ham: `), code `usage`, no `httpStatus`.
fn assert_usage(s: &Said, prefix: &str, words: &str) {
    assert_eq!(s.code, Some(2), "{s}");
    assert_eq!(s.out.lines().count(), 1, "one line on stdout\n{s}");
    let e = last_error_object(s);
    assert_eq!(e["code"], "usage", "{s}");
    assert!(e.get("httpStatus").is_none(), "no stage answered\n{s}");
    let message = e["message"].as_str().unwrap();
    assert_eq!(s.err, format!("{prefix}{message}\n"), "{s}");
    assert!(message.contains(words), "{words:?} in {message:?}");
}

/// The same line without `--json`: the same exit code and stderr, nothing on stdout.
fn same_without_json(with: &Said, without: &Said) {
    assert_eq!(without.code, with.code, "{without}");
    assert_eq!(without.err, with.err, "stderr as before\n{without}");
    assert_eq!(without.out, "", "{without}");
}

/// The arguments of a check of a start, with `--json` when `json`.
fn check_line(json: bool) -> Vec<&'static str> {
    let mut a = vec![
        "Build the backlog item",
        "--s3-only",
        "--direct",
        "--model",
        MODEL,
        "--no-rules",
        "--check",
    ];
    if json {
        a.push("--json");
    }
    a
}

/// A loopback stage that answers every call with `status` and `body` (a stage that is being updated answers the check of a start so).
async fn answering(status: &'static str, body: Value) -> String {
    // Issues 1295 and 1322: a port this process may connect to (a ham session closes a few), never a bare bind to port 0.
    let listener = support::reachable::reachable_tokio_listener();
    let port = listener.local_addr().unwrap().port();
    let text = Arc::new(body.to_string());
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = crate::support::accept::accept_retrying(|| listener.accept()).await;
            let text = Arc::clone(&text);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                // The head, then the body its content-length names.
                let (head_end, want) = loop {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..at]).to_ascii_lowercase();
                        let want = head
                            .lines()
                            .find_map(|l| {
                                l.strip_prefix("content-length:")
                                    .map(|v| v.trim().parse().unwrap_or(0))
                            })
                            .unwrap_or(0usize);
                        break (at + 4, want);
                    }
                };
                while buf.len() < head_end + want {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let out = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
                    text.len()
                );
                let _ = sock.write_all(out.as_bytes()).await;
            });
        }
    });
    format!("http://127.0.0.1:{port}/direct")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1367fixfix_the_check_of_a_start_with_an_engine_file_it_refuses_is_a_usage_error() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "d1367fixfix-check-engine-file");
    std::fs::create_dir_all(h.config.join("ham/engines")).unwrap();
    std::fs::write(
        h.config.join("ham/engines/cline.toml"),
        "# my settings\nschema = 1\n[aws]\nprofile = \"x\"\n",
    )
    .unwrap();
    let with = shell(&h, &check_line(true)).await;
    assert_usage(&with, "ham: ", "key \"aws.profile\" is not allowed");
    assert!(with.err.contains("Nothing was sent."), "{with}");
    assert!(fake.mem.posts("/v1/direct/runs/check").is_empty(), "{with}");
    same_without_json(&with, &shell(&h, &check_line(false)).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1367fixfix_the_check_of_a_start_on_a_stage_being_updated_carries_its_code() {
    let message =
        "This stage is being updated, so it starts no new runs. Try again in a few minutes.";
    let endpoint = answering(
        "409 Conflict",
        serde_json::json!({"code": "stage-updating", "message": message}),
    )
    .await;
    let h = stages::home("d1367fixfix-check-updating", &stages::one(&endpoint));
    let with = bare(&h, &check_line(true)).await;
    assert_eq!(with.code, Some(1), "{with}");
    let e = last_error_object(&with);
    assert_eq!(e["code"], "stage-updating", "{with}");
    assert_eq!(e["httpStatus"], 409, "{with}");
    assert_eq!(e["message"], message, "{with}");
    assert!(with.err.ends_with(&format!("ham: {message}\n")), "{with}");
    same_without_json(&with, &bare(&h, &check_line(false)).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1367fixfix_a_follow_up_whose_fetch_branch_its_source_target_refuses_is_a_usage_error() {
    const RUN: &str = "01K6A0000000000000000000F1";
    let stage = stages::serve(stages::Spec {
        runs: vec![RUN],
        repos: vec![],
        started: "01K6A0000000000000000000F2",
    })
    .await;
    let h = stages::home("d1367fixfix-continue-fetch", &stages::one(&stage.endpoint));
    let line = [
        "continue",
        RUN,
        "Add the tests",
        "--fetch-branch",
        "feature/x",
    ];
    let mut with_json = line.to_vec();
    with_json.push("--json");
    let with = bare(&h, &with_json).await;
    assert_usage(&with, "usage: ", "an --s3-only run has none");
    assert_eq!(stage.starts(), 0, "nothing was started\n{with}");
    same_without_json(&with, &bare(&h, &line).await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1367fixfix_a_followed_watch_whose_download_fails_ends_with_the_object() {
    // The run delivered a zip whose object the store refuses every time: the watch's download fails with `WatchError::Pull`.
    let fake = Fake::start().await;
    let run = home::new_run(&fake, "d1367fixfix-watch-pull").await;
    fake.mem.complete_run(&run, true);
    fake.faults.object_403.store(u32::MAX, Ordering::SeqCst);
    let h = home::home(&fake, "d1367fixfix-watch-pull");
    let with = shell(&h, &["watch", &run, "--json"]).await;
    assert_eq!(with.code, Some(1), "{with}");
    let e = last_error_object(&with);
    assert_eq!(e["code"], "error", "a download no stage refused\n{with}");
    assert!(e.get("httpStatus").is_none(), "{with}");
    let message = e["message"].as_str().unwrap();
    assert!(message.starts_with("download: "), "{message}");
    assert!(
        with.err.ends_with(&format!("ham: {message}\n")),
        "the last stderr line is the error\n{with}"
    );
    // The lines of the watch come first; the object is the last line.
    assert!(with.out.lines().count() >= 2, "{with}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1367fixfix_a_watch_that_cannot_write_its_output_is_code_error() {
    // Standard output is a device that takes no byte: the watch's own line fails with `WatchError::Io` and so does the object, so the
    // stderr line and the exit code are what is left to see.
    let fake = Fake::start().await;
    let run = home::new_run(&fake, "d1367fixfix-watch-io").await;
    let h = home::home(&fake, "d1367fixfix-watch-io");
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    // `spawn`, not `output`: `output` would capture standard output through a pipe of its own.
    let child = home::command(&h, &["watch", &run, "--once", "--json"], &[])
        .stdin(std::process::Stdio::null())
        .stdout(full)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let o = child.wait_with_output().await.unwrap();
    let err = home::text(&o.stderr);
    assert!(o.stdout.is_empty(), "standard output went to the device");
    assert_eq!(o.status.code(), Some(1), "{err}");
    assert!(err.starts_with("ham: output: "), "{err}");
}

/// The `script` program of util-linux that gives `ham continue` a terminal: `/usr/bin/script`, or the path in `HAMH_SCRIPT_BIN`, which
/// hides it for a run of the case by hand (`HAMH_SCRIPT_BIN=/nonexistent CI=true cargo nextest run ...` fails it).
fn script_program() -> String {
    std::env::var("HAMH_SCRIPT_BIN").unwrap_or_else(|_| "/usr/bin/script".to_string())
}

/// Issue 1367: what the editor case does when `script` is missing at `script`: `Ok(())` to say NOT RUN and pass on a contributor's machine
/// without `ci`, an error that fails the case where `ci` is set, so the arm of `cli.rs` it
/// covers never goes uncovered unseen. With `script` present the case runs.
fn without_script(script: &str, ci: bool) -> Result<(), String> {
    if ci {
        Err(format!(
            "script (util-linux) is not installed at {script}, and CI is set: this case covers the editor arm of `ham continue` and must run"
        ))
    } else {
        Ok(())
    }
}

/// Issue 1367: with `script` hidden (a path where no file is) the editor case fails where `CI` is set and says NOT RUN without it.
#[test]
fn i1367_the_editor_case_fails_without_script_where_ci_is_set() {
    let missing = std::env::temp_dir()
        .join("i1367-no-script-here")
        .join("script");
    assert!(!missing.exists());
    let missing = missing.display().to_string();
    let with_ci = without_script(&missing, true);
    assert!(
        with_ci.as_ref().is_err_and(|m| m.contains("CI is set")),
        "TRIGGER PRESENT: with CI=true and no script the case passed: {with_ci:?}"
    );
    assert_eq!(
        without_script(&missing, false),
        Ok(()),
        "without CI the case passes"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1367fixfix_a_follow_up_whose_editor_gives_no_prompt_is_a_usage_error() {
    // `ham continue <runId>` with no prompt opens the editor on a terminal; `script` gives it one, and an editor that fails gives no
    // prompt. The run exists, so the target of the follow-up is read first.
    let script = script_program();
    if !std::path::Path::new(&script).exists() {
        // Where `CI` is set the whole suite runs and no case skips: the machine must have `script`.
        if let Err(why) = without_script(&script, std::env::var_os("CI").is_some()) {
            panic!("{why}");
        }
        eprintln!("NOT RUN: script (util-linux) is not installed");
        return;
    }
    const RUN: &str = "01K6A0000000000000000000E1";
    let stage = stages::serve(stages::Spec {
        runs: vec![RUN],
        repos: vec![],
        started: "01K6A0000000000000000000E2",
    })
    .await;
    let h = stages::home("d1367fixfix-continue-editor", &stages::one(&stage.endpoint));
    let mut said = Vec::new();
    for json in [true, false] {
        let out = h.join(format!("stdout-{json}"));
        let err = h.join(format!("stderr-{json}"));
        let line = format!(
            "'{}' continue {RUN}{} >'{}' 2>'{}'",
            env!("CARGO_BIN_EXE_ham"),
            if json { " --json" } else { "" },
            out.display(),
            err.display()
        );
        let mut cmd = tokio::process::Command::new(&script);
        cmd.args(["-q", "-e", "-c", &line, "/dev/null"]).env_clear();
        for (k, v) in std::env::vars() {
            if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
                cmd.env(k, v);
            }
        }
        let st = cmd
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &h)
            .env("TERM", "dumb")
            .env("VISUAL", "/bin/false")
            .env("AWS_ACCESS_KEY_ID", "ASIA-test-stages")
            .env("AWS_SECRET_ACCESS_KEY", "test-secret-not-a-key")
            .env("AWS_SESSION_TOKEN", "test-session-token")
            .env("AWS_EC2_METADATA_DISABLED", "true")
            .env("AWS_CONFIG_FILE", h.join("aws-config"))
            .env("AWS_SHARED_CREDENTIALS_FILE", h.join("aws-credentials"))
            .env("HAMH_NO_DEPRECATION_NOTICES", "1")
            .stdin(std::process::Stdio::null())
            .status()
            .await
            .unwrap();
        said.push(Said {
            code: st.code(),
            out: std::fs::read_to_string(&out).unwrap(),
            err: std::fs::read_to_string(&err).unwrap(),
        });
    }
    let (with, without) = (&said[0], &said[1]);
    assert_eq!(with.code, Some(2), "{with}");
    let e = last_error_object(with);
    assert_eq!(e["code"], "usage", "{with}");
    assert!(e.get("httpStatus").is_none(), "{with}");
    let message = e["message"].as_str().unwrap();
    assert!(
        message.starts_with("ham continue needs the prompt"),
        "{message}"
    );
    assert!(with.err.ends_with(&format!("usage: {message}\n")), "{with}");
    assert_eq!(without.code, Some(2), "{without}");
    assert_eq!(without.out, "", "{without}");
    assert!(
        without.err.ends_with(&format!("usage: {message}\n")),
        "{without}"
    );
    assert_eq!(stage.starts(), 0, "nothing was started");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1367fixfix_a_pull_whose_events_cannot_be_read_after_the_download_carries_the_stages_code()
{
    // The zip downloads; the read of the events after it is answered 503 every time (the client asks again, then gives up).
    use ham::api::{Api, Retry};
    use ham::cli::{ExecContext, run_captured};
    use ham::https::HttpsPlane;
    use ham::sigv4::Signer;
    let fake = Fake::start().await;
    let run = home::new_run(&fake, "d1367fixfix-pull-events").await;
    fake.mem.complete_run(&run, true);
    let h = home::home(&fake, "d1367fixfix-pull-events");
    let api = Api::new(Arc::new(
        HttpsPlane::new(
            &fake.endpoint,
            Signer::new(support::REGION, support::creds()),
        )
        .unwrap(),
    ))
    .with_retry(Retry {
        attempts: 2,
        base: std::time::Duration::from_millis(5),
    });
    let cfg = ham_core::config::Config::default();
    let env = |_: &str| None;
    let mut said = Vec::new();
    for json in [true, false] {
        let mut line = vec!["pull", run.as_str()];
        if json {
            line.push("--json");
        }
        let downloads = h.downloads.join(format!("json-{json}"));
        std::fs::create_dir_all(&downloads).unwrap();
        fake.faults.events_503.store(u32::MAX, Ordering::SeqCst);
        let inv = ham_core::command::parse(&line).unwrap();
        let o = run_captured(
            &inv,
            &ExecContext {
                api: &api,
                cfg: &cfg,
                downloads: &downloads,
                chunk: 16 << 20,
                env: &env,
                stdin: None,
            },
        )
        .await;
        fake.faults.events_503.store(0, Ordering::SeqCst);
        assert!(
            std::fs::read_dir(&downloads).unwrap().count() > 0,
            "the zip was downloaded first: {o:?}"
        );
        said.push(o);
    }
    let (with, without) = (&said[0], &said[1]);
    assert_eq!(with.code, 1, "{with:?}");
    let out = with.stdout_text();
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), 1, "{with:?}");
    let v: Value = serde_json::from_str(lines[0]).unwrap();
    let e = &v["error"];
    assert_eq!(e["code"], "unavailable", "{with:?}");
    assert_eq!(e["httpStatus"], 503, "{with:?}");
    assert_eq!(
        e["message"], "the harness is unavailable; retry",
        "{with:?}"
    );
    assert_eq!(
        with.stderr_text(),
        "ham: reading events: HTTP 503: the harness is unavailable; retry (unavailable)\n",
        "{with:?}"
    );
    assert_eq!(without.code, 1, "{without:?}");
    assert_eq!(without.stdout_text(), "", "{without:?}");
    assert_eq!(without.stderr_text(), with.stderr_text(), "{without:?}");
}
