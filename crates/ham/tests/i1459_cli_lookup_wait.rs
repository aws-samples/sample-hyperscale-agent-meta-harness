//! Issue 1459 through the compiled `ham`: a line command on a stage whose host never resolves (a name under `.invalid`) says once on standard
//! error that it keeps trying and for how long, writes nothing on standard output, and ends with the words that count the lookups; Ctrl-C in
//! the wait ends the command by the signal, as before, and it prints nothing more.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use std::os::unix::process::ExitStatusExt;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

const GONE: &str = "https://ham-stage-gone.invalid/direct";

fn waiting_line(n: u32) -> String {
    format!(
        "ham: the stage address does not resolve yet (ham-stage-gone.invalid); trying again for up to {n} s (api_endpoint_lookup_wait_seconds). Ctrl-C to stop."
    )
}

#[tokio::test]
async fn i1459_a_command_says_once_on_stderr_that_it_waits_and_keeps_stdout_clean() {
    let h = home::home_with(GONE, "lookup-wait-9", "ham-test");
    let set = home::ham(
        &h,
        &["config", "set", "api_endpoint_lookup_wait_seconds", "9"],
    )
    .await;
    assert_eq!(set.status.code(), Some(0), "{}", home::text(&set.stderr));
    let o = home::ham(&h, &["runs"]).await;
    let err = home::text(&o.stderr);
    assert_eq!(o.status.code(), Some(1), "{err}");
    assert!(
        home::text(&o.stdout).is_empty(),
        "{}",
        home::text(&o.stdout)
    );
    let line = waiting_line(9);
    assert_eq!(err.matches(&line).count(), 1, "{err}");
    assert!(err.starts_with(&line), "{err}");
    let last = err.trim_end().lines().last().unwrap_or_default();
    assert!(last.contains("lookups failed over"), "{err}");
    assert!(
        last.ends_with(
            "The stage may have been removed or replaced. Run `./setup.sh --status` to see the current endpoint, or `ham config set api_endpoint <url>` to set it."
        ),
        "{err}"
    );
    home::assert_no_secrets(&o);
}

#[tokio::test]
async fn i1459_ctrl_c_in_the_wait_ends_the_command_as_before() {
    let h = home::home_with(GONE, "lookup-wait-60", "ham-test");
    let set = home::ham(
        &h,
        &["config", "set", "api_endpoint_lookup_wait_seconds", "60"],
    )
    .await;
    assert_eq!(set.status.code(), Some(0), "{}", home::text(&set.stderr));
    let mut child = home::command(&h, &["runs"], &[])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id().unwrap();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    let mut first = String::new();
    tokio::time::timeout(Duration::from_secs(30), stderr.read_line(&mut first))
        .await
        .expect("the waiting line within 30 s")
        .unwrap();
    assert_eq!(first.trim_end(), waiting_line(60));
    let kill = std::process::Command::new("kill")
        .args(["-INT", &pid.to_string()])
        .status()
        .unwrap();
    assert!(kill.success());
    let status = tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .expect("the command ends within 5 s of Ctrl-C")
        .unwrap();
    assert_eq!(status.signal(), Some(2), "{status:?}");
    let mut rest = String::new();
    stderr.read_to_string(&mut rest).await.unwrap();
    assert!(rest.is_empty(), "nothing after the waiting line: {rest}");
}
