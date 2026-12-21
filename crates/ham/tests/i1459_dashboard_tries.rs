//! Issue 1459, review: the dashboard that `ham watch <run>` opens on a terminal is the terminal app, so it keeps the five tries of
//! `Retry::default()` and says nothing on standard error while the stage address does not resolve, whatever
//! `api_endpoint_lookup_wait_seconds` says. `script` (util-linux) gives the compiled `ham` a terminal on a name under `.invalid`, which
//! never resolves; the window of 60 s would say its line at the first failed lookup.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use std::time::Duration;

const GONE: &str = "https://ham-stage-gone.invalid/direct";
const RUN: &str = "01K6A0000000000000000000L9";

fn script_program() -> String {
    std::env::var("HAMH_SCRIPT_BIN").unwrap_or_else(|_| "/usr/bin/script".to_string())
}

#[tokio::test]
async fn i1459_the_dashboard_of_ham_watch_keeps_todays_tries_and_says_no_waiting_line() {
    let script = script_program();
    if !std::path::Path::new(&script).exists() {
        // Where `CI` is set no case skips: the machine must have `script`.
        assert!(
            std::env::var_os("CI").is_none(),
            "script (util-linux) is not installed at {script}, and CI is set: this case must run"
        );
        eprintln!("NOT RUN: script (util-linux) is not installed");
        return;
    }
    let h = home::home_with(GONE, "i1459-dashboard", "ham-test");
    let set = home::ham(
        &h,
        &["config", "set", "api_endpoint_lookup_wait_seconds", "60"],
    )
    .await;
    assert_eq!(set.status.code(), Some(0), "{}", home::text(&set.stderr));
    let typescript = h.root.join("typescript");
    let line = format!(
        "stty cols 120 rows 40; '{}' watch {RUN}",
        env!("CARGO_BIN_EXE_ham")
    );
    let mut cmd = home::command_of(&script, &h, &[], &[("TERM", "xterm")]);
    cmd.args(["-q", "-f", "-e", "-c", &line])
        .arg(&typescript)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut child = cmd.spawn().unwrap();
    // The five tries of before end after 7.5 s and the screen then shows the counted words, cut at its width, so they are matched by
    // their start, `5 lookups fail`. A window of 60 s would hold the read for a minute. The dashboard stays open until it is ended.
    let started = std::time::Instant::now();
    let mut seen = String::new();
    while started.elapsed() < Duration::from_secs(30) {
        tokio::time::sleep(Duration::from_millis(500)).await;
        seen =
            String::from_utf8_lossy(&std::fs::read(&typescript).unwrap_or_default()).into_owned();
        if seen.contains("5 lookups fail") || seen.contains("trying again for up to") {
            break;
        }
    }
    let took = started.elapsed();
    child.kill().await.ok();
    assert!(
        !seen.contains("trying again for up to"),
        "the dashboard said the waiting line of a line command: {seen}"
    );
    assert!(
        seen.contains("5 lookups fail"),
        "the dashboard ends its read after the five tries of before ({took:?}): {seen}"
    );
}
