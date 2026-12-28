//! The Agent item one dispatch writes, and the mint plan it implies: the same plan `/internal/creds` reproduces on every
//! refresh.

#![allow(clippy::unwrap_used)] // test assertions unwrap by design

use dispatcher::ids::runtime_session_id;
use dispatcher::items::{Dispatch, agent_item, mint_plan, rfc3339, sha256_hex};
use dispatcher::policy::session_policy;
use harness_protocol::api::internal::CredsRequest;
use harness_protocol::common::{Engine, Transport};
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::{AgentStatus, Keyed};
use worker_api::caller::Caller;
use worker_api::creds::{Denial, SESSION_DURATION_S, decide};

const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";
const MODEL: &str = "us.anthropic.claude-sonnet-4-5-20250929-v1:0";

fn dispatch() -> Dispatch {
    Dispatch {
        run_id: RUN.into(),
        agent_id: "a1".into(),
        task_id: "root".into(),
        engine: Engine::CLINE,
        engine_version: "3.0.65".into(),
        model_id: MODEL.into(),
        runtime_arn: "arn:aws:bedrock-agentcore:us-west-2:111122223333:runtime/w-abc".into(),
        runtime_session_id: runtime_session_id(RUN, "a1", 1),
        tenant: "exampleuser".into(),
        mode: "repo".into(),
    }
}

#[test]
fn hashes_and_timestamps_have_the_store_formats() {
    assert_eq!(
        sha256_hex(b"add percent_change"),
        "e84d609829b3f702c357e166ff37cd3cba20f9a6bb25714c03c666f1b26660ea"
    );
    assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
    assert_eq!(rfc3339(951_782_400), "2000-02-29T00:00:00Z");
    assert_eq!(rfc3339(1_790_298_589), "2026-09-25T01:09:49Z");
    assert_eq!(rfc3339(4_102_444_799), "2099-12-31T23:59:59Z");
}

#[test]
fn the_agent_item_binds_the_nonce_hash_the_tags_and_the_session_policy() {
    let d = dispatch();
    let nonce = "n".repeat(43);
    let policy = session_policy(MODEL).unwrap();
    let agent = agent_item(&d, &nonce, &policy);
    assert_eq!(agent.key().sk, "AGENT#a1");
    assert_eq!(agent.engine, Engine::CLINE);
    assert_eq!(agent.engine_version, "3.0.65");
    assert_eq!(agent.transport, Transport::Acp);
    assert_eq!(agent.model_id, MODEL);
    assert_eq!(agent.status, AgentStatus::Running);
    assert_eq!(agent.runtime_session_id, d.runtime_session_id);
    assert_eq!(agent.runtime_arn, d.runtime_arn);
    assert_eq!(agent.task_id, "root");
    assert_eq!((agent.attempt, agent.generation, agent.version), (1, 1, 1));
    let c = agent.creds.as_ref().unwrap();
    assert!(c.nonce_matches(&nonce));
    assert!(!c.revoked);
    assert_eq!(
        (c.tenant.as_str(), c.mode.as_str()),
        ("exampleuser", "repo")
    );
    assert_eq!(c.session_policy, policy);

    assert_eq!(agent.key().pk, format!("RUN#{RUN}"));
    let stored = serde_json::to_value(&agent).unwrap();
    assert_eq!(stored["creds"]["nonceSha256"], sha256_hex(nonce.as_bytes()));
    assert_eq!(stored["creds"]["revoked"], false);
    // The nonce itself is never stored.
    assert!(!stored.to_string().contains(&nonce));
}

#[test]
fn the_mint_plan_is_exactly_what_a_refresh_reproduces() {
    let d = dispatch();
    let nonce = "n".repeat(43);
    let policy = session_policy(MODEL).unwrap();
    let agent = agent_item(&d, &nonce, &policy);
    let plan = mint_plan(&agent, &nonce).unwrap();
    assert_eq!(plan.role_session_name, format!("{RUN}.a1"));
    assert_eq!(plan.source_identity, "a1");
    let tags: Vec<(&str, &str)> = plan
        .tags
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    assert_eq!(
        tags,
        [
            ("run", RUN),
            ("agent", "a1"),
            ("tenant", "exampleuser"),
            ("mode", "repo"),
            ("engine", "cline"),
        ]
    );
    assert_eq!(plan.session_policy, policy);
    assert_eq!(plan.duration_seconds, SESSION_DURATION_S);

    let caller = Caller {
        run_id: RUN.into(),
        agent_id: "a1".into(),
    };
    let refresh = CredsRequest {
        run_id: RUN.into(),
        agent_id: "a1".into(),
        runtime_session_id: d.runtime_session_id.clone(),
        nonce: nonce.clone(),
    };
    assert_eq!(
        decide(&caller, &refresh, Some(&agent), Some(GoalStatus::Active)).unwrap(),
        plan
    );
}

#[test]
fn a_mint_plan_for_a_stale_nonce_or_a_revoked_binding_is_refused() {
    let nonce = "n".repeat(43);
    let mut agent = agent_item(&dispatch(), &nonce, "{}");
    assert_eq!(mint_plan(&agent, "other"), Err(Denial::BadNonce));
    agent.creds.as_mut().unwrap().revoked = true;
    assert_eq!(mint_plan(&agent, &nonce), Err(Denial::Revoked));
}

#[test]
fn the_agent_item_registers_the_features_of_this_build() {
    let policy = "{}";
    let nonce = "nonce".to_string();
    let agent = agent_item(&dispatch(), &nonce, policy);
    assert_eq!(agent.features, vec!["transcript.v1".to_string()]);
    // Issue 1393: this build's row also takes a message that brings in a branch; issue 1354 (protocol 1.90.0): its agentd takes a message
    // that carries a check result.
    assert_eq!(
        agent.harness_controls,
        vec![
            "message.next".to_string(),
            "message.now".to_string(),
            "message.fetch-branch".to_string(),
            "message.check".to_string()
        ],
        "the controls of the message path are a separate list and stay"
    );
}

/// The Agent item of a new run says the service reads the version records of the run's end-of-run objects, from the same code that stores
/// the completion key. The flag cannot be left out while the key is there, because worker-api trusts the records only from a call that proved the key.
#[test]
fn b759_the_agent_item_of_a_new_run_requires_the_version_records_beside_the_completion_key() {
    let creds = agent_item(&dispatch(), "first-nonce", "{}").creds.unwrap();
    assert!(creds.completion_key_sha256.is_some());
    assert_eq!(creds.output_pins_required, Some(true));
    assert!(creds.output_pins_required());
    // It rides the item as a plain member, so a rotation that clones the binding keeps it.
    let rotated = harness_protocol::store::CredsBinding {
        nonce_sha256: harness_protocol::store::CredsBinding::hash_nonce("second"),
        ..creds.clone()
    };
    assert!(rotated.output_pins_required());
}

// ---- Issue 1247 part B: the Agent item follows the image (design (a) and (b) of the design of issue 1247) -------------------------

/// An image of protocol 1.37.0, before the message controls, the transcript and the output pins: its row, as the table of
/// `harness_protocol::image_rows` would write it (the table starts at 1.76.0, so the row is made here).
const ROW_1_37: harness_protocol::image_rows::Row = harness_protocol::image_rows::Row {
    protocol: "1.37.0",
    invocation: &[],
    slice: &[],
    request: &[],
    controls: &[],
    features: &[],
    output_pins: false,
};

#[test]
fn i1247_the_agent_item_takes_its_controls_features_and_output_pins_from_the_image_row() {
    use dispatcher::items::agent_item_for;
    use harness_protocol::image_rows::{row_of, this_build};
    let d = dispatch();
    let nonce = "n".repeat(43);
    let policy = session_policy(MODEL).unwrap();
    let old = agent_item_for(&d, &nonce, &policy, &ROW_1_37);
    assert!(
        old.harness_controls.is_empty(),
        "an image of 1.37.0 lists no message control"
    );
    assert!(old.features.is_empty(), "nor the transcript");
    assert_eq!(
        old.creds.as_ref().unwrap().output_pins_required,
        None,
        "nor the output pins"
    );
    let row = row_of("1.80.0").unwrap();
    let a = agent_item_for(&d, &nonce, &policy, row);
    assert_eq!(a.harness_controls, ["message.next", "message.now"]);
    assert_eq!(a.features, ["transcript.v1"]);
    assert_eq!(a.creds.as_ref().unwrap().output_pins_required, Some(true));
    // The item of this build's own image is the one agent_item writes.
    assert_eq!(
        agent_item_for(&d, &nonce, &policy, this_build()),
        agent_item(&d, &nonce, &policy)
    );
    // Everything but the three members is the same item.
    let mut same = old.clone();
    same.harness_controls = a.harness_controls.clone();
    same.features = a.features.clone();
    same.creds = a.creds.clone();
    assert_eq!(same, a);
}
