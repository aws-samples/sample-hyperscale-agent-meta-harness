//! Issue 883: `ham cancel` of an older client against this backend. The cancel route's answer gained the member `cancel` (protocol
//! 1.63.0); a client that predates it must still print the status line and exit 0, and the cancel must be recorded and keep the work.
//! The test runs the client binary named by `HAMH_OLD_CLIENT` (for example `ham` built from the commit that set VERSION to 5.22)
//! against the local `/v1` API (the real control-api handler), and this build's own `ham` when the variable is unset:
//!
//! `HAMH_OLD_CLIENT=<path to the older ham> cargo nextest run -p ham --test all -E 'test(/^i883_old_client_cancel::/)'`
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use harness_protocol::goal::GoalStatus;
use home::{command_of, home, new_run, text};
use std::process::Stdio;
use support::Fake;

#[tokio::test]
async fn i883_an_older_client_cancels_a_run_and_the_work_is_kept() {
    let old = std::env::var("HAMH_OLD_CLIENT")
        .ok()
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_ham").to_string());
    assert!(
        std::path::Path::new(&old).is_file(),
        "the client to run is a file: {old}"
    );
    let fake = Fake::start().await;
    let run = new_run(&fake, "i883-old-client").await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    let h = home(&fake, "i883-old-client");
    let o = command_of(&old, &h, &["cancel", &run], &[])
        .stdin(Stdio::null())
        .output()
        .await
        .unwrap();
    let out = text(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}{}", text(&o.stderr));
    assert_eq!(
        out.lines().next(),
        Some(format!("run {run} active").as_str()),
        "the older client prints the status line: {out}"
    );
    let inner = fake.mem.inner.lock().unwrap();
    let item = &inner.runs[&run];
    assert_eq!(item.status, GoalStatus::Active, "the cancel keeps the work");
    assert!(
        item.cancel_requested_at.is_some(),
        "the service recorded the cancel of the older client"
    );
}
