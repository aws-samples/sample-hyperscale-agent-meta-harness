//! Issue 54 (protocol 1.90.0): `ham link --json` prints the expiry of the credentials the link was signed with (`credentialExpiresAt`)
//! beside the link's own `expiresAt`, when the stage names it, and leaves the member out when it does not (a stage without the signer role
//! or of protocol 1.89.0). The shell line and the panel are unchanged.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use home::{ham, home, json_lines, new_run, text};
use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};
use support::Fake;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn one_json(o: &std::process::Output) -> Value {
    let lines = json_lines(o);
    assert_eq!(lines.len(), 1, "one JSON line: {}", text(&o.stdout));
    lines[0].clone()
}

#[tokio::test]
async fn i54_link_json_names_the_expiry_of_the_signing_credentials() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "i54-link").await;
    fake.mem.deliverable(&run, support::zip_bytes(2048));
    let lapse = now_secs() + 3_000;
    fake.mem.inner.lock().unwrap().signer_expiry = Some(lapse);
    let h = home(&fake, "i54-link");
    let o = ham(&h, &["link", &run, "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let j = one_json(&o);
    assert_eq!(
        j["credentialExpiresAt"],
        control_api::ids::rfc3339(lapse),
        "TRIGGER: ham link --json prints credentialExpiresAt: {j}"
    );
    assert!(j["expiresAt"].is_string(), "{j}");
    // The shell line is the one it was.
    let o = ham(&h, &["link", &run]).await;
    let out = text(&o.stdout);
    assert!(out.contains(" (expires 20"), "{out}");
    assert!(!out.contains("credential"), "{out}");
}

#[tokio::test]
async fn i54_link_json_leaves_the_member_out_when_the_stage_names_none() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "i54-none").await;
    fake.mem.deliverable(&run, support::zip_bytes(2048));
    let h = home(&fake, "i54-none");
    let o = ham(&h, &["link", &run, "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let j = one_json(&o);
    assert!(j.get("credentialExpiresAt").is_none(), "{j}");
}
