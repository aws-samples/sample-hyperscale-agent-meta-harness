//! Issue 1396: the owner of a run sees in `ham watch` which role acted on it when a controller of the stage did, in one plain line where
//! each record is shown: `message <id> sent by the role <arn>` beside the message lines, `cancelled by the role <arn>` after the cancel's
//! notice, and `started by the role <arn>` for a run a controller started from the owner's run. The run owner's records show nothing new.
//!
//! The binary runs against the local `/v1` API, which runs the real control-api handler and the real message ledger.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use harness_protocol::envelope::EventType;
use harness_protocol::messages::SendMessageRequest;
use home::{ham, home, new_run, text};
use message_ledger::Ledger;
use serde_json::json;
use support::Fake;

const M_CONTROLLER: &str = "01M9ZQ0000000000000000M396";
const M_OWNER: &str = "01M9ZQ0000000000000000M397";

/// A controller role's session of the stage's account: `support::ME`'s account, another role.
fn controller() -> String {
    let (account, _) = support::ME.split_once(":assumed-role/").unwrap();
    format!("{account}:assumed-role/neutral-controller/runner")
}

async fn admit(fake: &Fake, run: &str, id: &str, principal: &str) {
    let req: SendMessageRequest =
        serde_json::from_value(json!({"messageId": id, "text": "look again", "mode": "next"}))
            .unwrap();
    Ledger::new(fake.mem.msgs.clone())
        .admit(run, principal, &req)
        .await
        .unwrap();
}

/// The stage names the controller's role (without a path) in its controllers.
fn name_the_controller(fake: &Fake) {
    let (account, _) = support::ME.split_once(":assumed-role/").unwrap();
    let account = account.trim_start_matches("arn:aws:sts::");
    fake.mem.inner.lock().unwrap().controllers =
        vec![format!("arn:aws:iam::{account}:role/neutral-controller")];
}

async fn working(fake: &Fake, label: &str) -> String {
    name_the_controller(fake);
    let run = new_run(fake, label).await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    fake.mem.enable_messages(&run);
    run
}

fn acting_lines(out: &str) -> Vec<&str> {
    out.lines().filter(|l| l.contains("by the role ")).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1396_ham_watch_names_the_role_that_sent_a_message_and_nothing_for_the_owners_own() {
    let fake = Fake::start().await;
    let run = working(&fake, "i1396-say").await;
    admit(&fake, &run, M_CONTROLLER, &controller()).await;
    admit(&fake, &run, M_OWNER, support::ME).await;
    let h = home(&fake, "i1396-say");
    let o = ham(&h, &["watch", &run, "--once"]).await;
    let out = text(&o.stdout);
    assert_eq!(
        acting_lines(&out),
        [format!(
            "message {M_CONTROLLER} sent by the role {}",
            controller()
        )],
        "TRIGGER: stdout: {out}\nstderr: {}",
        text(&o.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1396_ham_watch_names_the_role_whose_cancel_was_recorded() {
    let fake = Fake::start().await;
    let run = working(&fake, "i1396-cancel").await;
    fake.mem.harness(
        &run,
        EventType::RunWaiting,
        json!({"kind": "cancel-recorded", "requestedAt": "2026-12-16T09:05:00Z", "session": 1, "sessionLive": true,
               "actingPrincipalArn": controller()}),
    );
    let h = home(&fake, "i1396-cancel");
    let o = ham(&h, &["watch", &run, "--once"]).await;
    let out = text(&o.stdout);
    assert_eq!(
        acting_lines(&out),
        [format!("cancelled by the role {}", controller())],
        "TRIGGER: stdout: {out}\nstderr: {}",
        text(&o.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1396_ham_watch_names_the_role_that_started_the_run_and_nothing_for_the_owners_run() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "i1396-started").await;
    let plain = new_run(&fake, "i1396-plain").await;
    fake.mem
        .inner
        .lock()
        .unwrap()
        .runs
        .get_mut(&run)
        .unwrap()
        .acting_principal_arn = Some(controller());
    let h = home(&fake, "i1396-started");
    let o = ham(&h, &["watch", &run, "--once"]).await;
    let out = text(&o.stdout);
    assert_eq!(
        acting_lines(&out),
        [format!("started by the role {}", controller())],
        "TRIGGER: stdout: {out}\nstderr: {}",
        text(&o.stderr)
    );
    let o = ham(&h, &["watch", &plain, "--once"]).await;
    let out = text(&o.stdout);
    assert!(acting_lines(&out).is_empty(), "{out}");
}

/// The followed `ham watch` (no `--once`) of a run a controller started, messaged and cancelled, which has ended: each record's line once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1396_a_followed_ham_watch_names_the_role_once_for_each_record() {
    let fake = Fake::start().await;
    let run = working(&fake, "i1396-follow").await;
    admit(&fake, &run, M_CONTROLLER, &controller()).await;
    admit(&fake, &run, M_OWNER, support::ME).await;
    fake.mem.harness(
        &run,
        EventType::RunWaiting,
        json!({"kind": "cancel-recorded", "requestedAt": "2026-12-16T09:05:00Z", "session": 1, "sessionLive": true,
               "actingPrincipalArn": controller()}),
    );
    fake.mem
        .inner
        .lock()
        .unwrap()
        .runs
        .get_mut(&run)
        .unwrap()
        .acting_principal_arn = Some(controller());
    fake.mem.complete_run(&run, true);
    let h = home(&fake, "i1396-follow");
    let o = ham(&h, &["watch", &run]).await;
    let out = text(&o.stdout);
    let mut got = acting_lines(&out);
    got.sort_unstable();
    let mut want = vec![
        format!("cancelled by the role {}", controller()),
        format!("message {M_CONTROLLER} sent by the role {}", controller()),
        format!("started by the role {}", controller()),
    ];
    want.sort_unstable();
    assert_eq!(
        got,
        want,
        "TRIGGER: stdout: {out}\nstderr: {}",
        text(&o.stderr)
    );
}
