//! Issue 277 (protocol 1.85.0): the chain of vendors reaches the worker with the routes. `start-session` puts the routes of the chain, in
//! order, into the invocation's `contentFilterChain` when the run's worker image reads the member, and leaves it out for an image that does
//! not (the session starts as it did); the session credentials cover every route of the chain; a stored request that names
//! `contentFilterOtherVendor` waits for a worker that reads it, or is refused on a pinned image (the rule of issue 1247).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use dispatcher::policy::MAX_SESSION_POLICY_CHARS;
use ham_core::models::builtin_catalog;
use harness_protocol::common::Engine;
use harness_protocol::direct::DirectInvocationRequest;
use harness_protocol::target::RunTarget;
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const OPUS: &str = "us.anthropic.claude-opus-5-5";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const SOL_US: &str = "us.openai.gpt-6.2-sol";
const SOL_GL: &str = "global.openai.gpt-6.2-sol";
const GLM: &str = "us.zai.glm-5.3";

async fn start(mem: &Mem) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .unwrap();
    handle(&mem.deps(), &op).await
}

fn invocation(mem: &Mem) -> DirectInvocationRequest {
    serde_json::from_slice(&mem.invocation_bytes(0)).unwrap()
}

fn seeded(model: &str, extra: Value) -> Mem {
    let mem = Mem::default();
    let mut members = json!({});
    for (k, v) in extra.as_object().unwrap() {
        members[k] = v.clone();
    }
    mem.seed_with_members(
        RunTarget::S3Only,
        "Add percent_change with tests",
        model,
        members,
    );
    mem
}

fn ids(r: &DirectInvocationRequest) -> Vec<String> {
    r.content_filter_chain
        .iter()
        .map(|c| c.route.id.clone())
        .collect()
}

#[test]
fn i277v_the_chain_of_a_run_is_the_catalogs() {
    for engine in [Engine::CLINE, Engine::OPENCODE] {
        let steps = builtin_catalog().content_filter_chain_for(engine, OPUS, false);
        assert_eq!(steps.len(), 1, "{engine}");
        assert_eq!(steps[0].model_id, SOL_US);
    }
}

/// A run on an image that reads the member gets the chain: GPT-6.2 Sol's two routes, each naming GLM 5.3 as the route to leave out.
#[tokio::test]
async fn i277v_the_invocation_carries_the_chain_for_an_image_that_reads_it() {
    for model in [OPUS, SONNET] {
        let mem = seeded(model, json!({}));
        mem.image_protocol("7", "1.85.0");
        start(&mem).await.unwrap();
        let body = invocation(&mem);
        assert_eq!(ids(&body), [SOL_US, SOL_GL], "{model}");
        for c in &body.content_filter_chain {
            assert_eq!(c.leaves_out, [GLM], "{model}: {}", c.route.id);
        }
        // The failover list is the list it was: no chain route is in it.
        assert!(
            body.failover
                .iter()
                .all(|r| r.id != SOL_US && r.id != SOL_GL)
        );
        harness_protocol::direct::validate_direct_invocation(&body).unwrap();
    }
}

#[tokio::test]
async fn i277v_an_opencode_run_carries_its_chain_with_nothing_to_leave_out() {
    let mem = seeded(OPUS, json!({"engine": "opencode"}));
    mem.image_protocol("7", "1.85.0");
    start(&mem).await.unwrap();
    let body = invocation(&mem);
    assert_eq!(ids(&body), [SOL_US]);
    assert!(body.content_filter_chain[0].leaves_out.is_empty());
}

/// An older image refuses a member it does not know: the body is the body of 1.84.0 and the session starts.
#[tokio::test]
async fn i277v_an_older_image_gets_no_new_member_and_the_session_starts() {
    let mem = seeded(OPUS, json!({}));
    mem.image_protocol("7", "1.84.0");
    start(&mem).await.unwrap();
    assert!(mem.invocations()[0].get("contentFilterChain").is_none());
    assert!(invocation(&mem).content_filter_chain.is_empty());
    assert_eq!(mem.invoke_targets().len(), 1, "the session was invoked");
}

/// A model with no chain (GPT and Fable runs end as today) leaves the member out of the body.
#[tokio::test]
async fn i277v_a_run_with_no_chain_leaves_the_member_out() {
    let mem = seeded(SOL_US, json!({}));
    mem.image_protocol("7", "1.85.0");
    start(&mem).await.unwrap();
    assert!(mem.invocations()[0].get("contentFilterChain").is_none());
}

/// The credentials of the session cover every route of the chain, and the policy fits the STS limit.
#[tokio::test]
async fn i277v_the_session_policy_covers_every_chain_route_and_fits_sts() {
    for model in [OPUS, SONNET] {
        let mem = seeded(model, json!({}));
        mem.image_protocol("7", "1.85.0");
        start(&mem).await.unwrap();
        let policy = mem.agent().unwrap().creds.unwrap().session_policy;
        assert!(
            policy.contains("inference-profile/us.openai.gpt-6.2-sol"),
            "{model}"
        );
        assert!(
            policy.contains("inference-profile/global.openai.gpt-6.2-sol"),
            "{model}"
        );
        assert!(
            policy.contains("foundation-model/openai.gpt-6.2-sol"),
            "{model}"
        );
        let n = policy.chars().count();
        assert!(n <= MAX_SESSION_POLICY_CHARS, "{model}: {n} characters");
        eprintln!(
            "i277v: the policy of {model} with its chain is {n} characters of {MAX_SESSION_POLICY_CHARS}"
        );
    }
}

/// The policy is minted once, at the first session, while a run on `live` may meet a newer image at a later slice. So the credentials cover the chain
/// whatever the image of the first session reads (the routes are catalog routes the run may use), and the first session's body is still the body
/// that image reads. A run whose request switched the step off gets neither.
#[tokio::test]
async fn i277v_the_credentials_cover_the_chain_also_when_the_first_image_does_not_read_it() {
    let mem = seeded(OPUS, json!({}));
    mem.image_protocol("7", "1.84.0");
    start(&mem).await.unwrap();
    assert!(mem.invocations()[0].get("contentFilterChain").is_none());
    let policy = mem.agent().unwrap().creds.unwrap().session_policy;
    assert!(
        policy.contains("inference-profile/us.openai.gpt-6.2-sol"),
        "{policy}"
    );
    assert!(policy.chars().count() <= MAX_SESSION_POLICY_CHARS);
}

/// A stored setting off on a run whose worker image cannot read the member: the run waits for a worker that reads it (a `live` start), and
/// is refused on a pinned image (issue 1247), instead of starting a session that would ignore the setting.
#[tokio::test]
async fn i277v_a_stored_switch_off_waits_for_a_worker_that_reads_it() {
    let mem = seeded(OPUS, json!({"contentFilterOtherVendor": false}));
    mem.image_protocol("7", "1.84.0");
    let e = start(&mem).await.unwrap_err();
    assert!(matches!(e, RunSessionError::Unavailable(_)), "{e:?}");
    assert!(e.to_string().contains("contentFilterOtherVendor"), "{e}");
    assert!(mem.invocations().is_empty(), "never invoked");
    // An image that reads it starts the run.
    mem.image_protocol("7", "1.85.0");
    start(&mem).await.unwrap();
    assert_eq!(mem.invocations().len(), 1);
}

#[tokio::test]
async fn i277v_a_stored_switch_off_on_a_pinned_older_image_is_refused() {
    let mem = seeded(OPUS, json!({"contentFilterOtherVendor": false}));
    mem.image_protocol("6", "1.84.0");
    mem.pin_run("v6", "6");
    let e = start(&mem).await.unwrap_err();
    assert!(matches!(e, RunSessionError::Invalid(_)), "{e:?}");
    assert!(e.to_string().contains("contentFilterOtherVendor"), "{e}");
    assert!(mem.invocations().is_empty());
}

/// The switch off leaves the chain out of the body: the worker would not use it, and the credentials need not cover it.
#[tokio::test]
async fn i277v_a_switch_off_sends_no_chain() {
    let mem = seeded(OPUS, json!({"contentFilterOtherVendor": false}));
    mem.image_protocol("7", "1.85.0");
    start(&mem).await.unwrap();
    assert!(mem.invocations()[0].get("contentFilterChain").is_none());
    assert!(
        !mem.agent()
            .unwrap()
            .creds
            .unwrap()
            .session_policy
            .contains("gpt-6.2-sol")
    );
}
