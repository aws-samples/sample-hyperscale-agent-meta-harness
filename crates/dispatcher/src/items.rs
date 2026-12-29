//! The Agent item one dispatch writes, with its credential binding, and the mint plan the binding
//! implies.

use harness_protocol::api::internal::CredsRequest;
use harness_protocol::common::{Engine, Transport};
pub use harness_protocol::direct::sha256_hex;
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::{AgentItem, AgentStatus, CredsBinding};
use worker_api::caller::Caller;
use worker_api::creds::{Denial, MintPlan, decide};

/// Everything one dispatch binds: the agent, its runtime session and its session tags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dispatch {
    pub run_id: String,
    pub agent_id: String,
    pub task_id: String,
    pub engine: Engine,
    pub engine_version: String,
    pub model_id: String,
    pub runtime_arn: String,
    pub runtime_session_id: String,
    pub tenant: String,
    pub mode: String,
}

/// `YYYY-MM-DDTHH:MM:SSZ` for Unix seconds.
pub fn rfc3339(secs: u64) -> String {
    harness_protocol::common::rfc3339_of_unix(i64::try_from(secs).unwrap_or(i64::MAX))
}

/// The agent bound to `nonce` (stored only as its SHA-256) and `session_policy`, for an image of this build's own protocol.
pub fn agent_item(d: &Dispatch, nonce: &str, session_policy: &str) -> AgentItem {
    agent_item_for(
        d,
        nonce,
        session_policy,
        harness_protocol::image_rows::this_build(),
    )
}

/// Issue 1247 part B (design (a)): the agent of a run whose image is `row`. The Agent item's `harnessControls`, `features` and
/// `creds.outputPinsRequired` are what that image's agentd takes, so control-api and worker-api answer an older image by what it reads.
pub fn agent_item_for(
    d: &Dispatch,
    nonce: &str,
    session_policy: &str,
    row: &harness_protocol::image_rows::Row,
) -> AgentItem {
    AgentItem {
        run_id: d.run_id.clone(),
        agent_id: d.agent_id.clone(),
        task_id: d.task_id.clone(),
        attempt: 1,
        runtime_arn: d.runtime_arn.clone(),
        runtime_session_id: d.runtime_session_id.clone(),
        generation: 1,
        engine: d.engine,
        engine_version: d.engine_version.clone(),
        transport: Transport::Acp,
        model_id: d.model_id.clone(),
        pool: "hamh-dispatch".into(),
        status: AgentStatus::Running,
        heartbeat_at: None,
        creds: Some(CredsBinding {
            nonce_sha256: CredsBinding::hash_nonce(nonce),
            revoked: false,
            tenant: d.tenant.clone(),
            mode: d.mode.clone(),
            session_policy: session_policy.to_string(),
            // The hash of the key derived from the run's first nonce; the key itself is never stored.
            completion_key_sha256: Some(CredsBinding::hash_completion_key(
                &CredsBinding::completion_key(nonce),
            )),
            // This run's agentd sends the version records of its end-of-run objects, and the service reads those versions (an
            // image of 1.57.0 or later; issue 1247: the image's row says so).
            output_pins_required: row.output_pins.then_some(true),
        }),
        version: 1,
        session_generation: None,
        generation_started_at: None,
        runtime_version: None,
        runtime_endpoint: None,
        engine_policy_version: None,
        // The harness's own controls this agent takes; control-api refuses a message to an Agent that lists none.
        // Issue 1247: the controls of the image's row.
        harness_controls: row.controls.iter().map(|c| (*c).to_string()).collect(),
        // The features of this worker image; the transcript route answers `unsupported` for an Agent that lists none.
        // Issue 1247: the features of the image's row.
        features: row.features.iter().map(|f| (*f).to_string()).collect(),
        capacity_provider_id: None,
        nonce_ciphertext: None,
        compute: None,
        fenced_generation: None,
        recover_after_stop: None,
        report_open: false,
    }
}

/// The first mint, derived through worker-api's own refresh decision, so a refresh reproduces
/// the session name, source identity, tags, session policy and duration exactly.
pub fn mint_plan(agent: &AgentItem, nonce: &str) -> Result<MintPlan, Denial> {
    let caller = Caller {
        run_id: agent.run_id.clone(),
        agent_id: agent.agent_id.clone(),
    };
    let req = CredsRequest {
        run_id: agent.run_id.clone(),
        agent_id: agent.agent_id.clone(),
        runtime_session_id: agent.runtime_session_id.clone(),
        nonce: nonce.to_string(),
    };
    decide(&caller, &req, Some(agent), Some(GoalStatus::Active))
}
