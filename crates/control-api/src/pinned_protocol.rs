//! Issue 1391: the protocol of the worker image a run pinned to `v<N>` runs on, when the Run item does not record it.
//!
//! run-session records `imageProtocol` on the Run item when it pins a run, and again at a later `start-session` of a run pinned before the
//! member existed (`session_image` in crates/run-session/src/start_session.rs). Until that next start such a run has its pin and no
//! `imageProtocol`, and issue 1281's check read that as this build, so a message that named a model was taken while the run's older worker
//! would set the switch aside. The deploy records the protocol of each worker runtime version it makes in the SSM parameter
//! `<stage prefix>/<runtime>-protocol/v<N>`: this module reads it in that one case.

use crate::handler::{Execution, Store, StoreError};
use harness_protocol::direct::DIRECT_AGENT_ID;
use harness_protocol::store::{AgentItem, RunItem};

/// The SSM name of the microVM worker runtime (`RUNTIME_SLUGS` of scripts/lib/deploy.py, `WorkerPython`).
pub const MICROVM_RUNTIME: &str = "worker-python";
/// The SSM name of the Instances worker runtime (`RUNTIME_SLUGS` of scripts/lib/deploy.py, `WorkerPythonInstances`).
pub const INSTANCES_RUNTIME: &str = "worker-python-instances";

/// The parameter that names the protocol of the image of worker runtime version `version` below the stage prefix:
/// `<runtime>-protocol/v<version>`, `<runtime>` [`INSTANCES_RUNTIME`] for `instances` and [`MICROVM_RUNTIME`] otherwise.
pub fn parameter_suffix(instances: bool, version: &str) -> String {
    let runtime = if instances {
        INSTANCES_RUNTIME
    } else {
        MICROVM_RUNTIME
    };
    format!("{runtime}-protocol/v{version}")
}

/// The full name of that parameter on the stage whose parameters start with `prefix` (`DEPLOYMENT_PARAMETER_PREFIX`, `/hamh/<stage>`): the
/// name `PROTOCOL_PARAM` of scripts/lib/deploy.py writes and run-session's `protocol_parameter` reads.
pub fn parameter_name(prefix: &str, instances: bool, version: &str) -> String {
    format!("{prefix}/{}", parameter_suffix(instances, version))
}

/// The runtime version a run is pinned to, when its pin is a `v<N>` endpoint: `runtimeVersion`, as run-session's `session_image` names the
/// parameter from it once `runtimeEndpoint` is `v<N>`. `None` for any other pin (`live`, `DEFAULT`, none, any other word) and for a
/// `runtimeVersion` that is no version number (run-session reads no parameter for one either: `protocol_parameter` gives none).
pub fn pinned_version(run: &RunItem) -> Option<&str> {
    let endpoint = run.runtime_endpoint.as_deref()?;
    let version = run.runtime_version.as_deref()?;
    (is_version(endpoint.strip_prefix('v')?) && is_version(version)).then_some(version)
}

/// A version number as the endpoints module of the dispatcher crate reads one: digits, at most 19, no leading zero.
fn is_version(v: &str) -> bool {
    !v.is_empty() && v.len() <= 19 && !v.starts_with('0') && v.bytes().all(|b| b.is_ascii_digit())
}

/// Whether the run's sessions run on the Instances runtime, from the direct Agent item's `compute` as run-session reads it
/// (`compute::recorded`): no word is the microVM, `microvm` and `instances` are themselves. `None` for a word this build does not know and
/// for a run without a direct Agent item.
pub fn on_instances(agents: &[AgentItem]) -> Option<bool> {
    let agent = agents.iter().find(|a| a.agent_id == DIRECT_AGENT_ID)?;
    match agent.compute.as_deref() {
        None | Some("microvm") => Some(false),
        Some("instances") => Some(true),
        Some(_) => None,
    }
}

/// What [`switch_protocol`] found.
#[derive(Debug, Default)]
pub(crate) struct Judged {
    /// The protocol the switch is judged by; `None` reads as this build (`model_choice::takes_model_switch`).
    pub image: Option<String>,
    /// The run's Agent items, when the fallback listed them, so the route does not list them again.
    pub agents: Option<Vec<AgentItem>>,
    /// The lines for the log.
    pub logs: Vec<String>,
}

/// The protocol a model switch of `run` is judged by. `recorded` is the Run item's `imageProtocol`, which decides when it is there. Only
/// for a run pinned to `v<N>` without it is the run's direct Agent item read for the machine, and then the protocol the deploy recorded for
/// version N ([`Execution::version_image_protocol`]). A read that may pass on a retry is `Err(Unavailable)`; a read the stage's own setup
/// refuses (a role without the grant) judges by none, as before, with one log line that names the parameter and the class, never SSM's text.
pub(crate) async fn switch_protocol<S: Store, E: Execution>(
    store: &S,
    execution: &E,
    run_id: &str,
    run: &RunItem,
    recorded: Option<String>,
) -> Result<Judged, StoreError> {
    let version = match (&recorded, pinned_version(run)) {
        (None, Some(v)) => v,
        _ => {
            return Ok(Judged {
                image: recorded,
                ..Judged::default()
            });
        }
    };
    let agents = store.list_agents(run_id).await?;
    let Some(instances) = on_instances(&agents) else {
        return Ok(Judged {
            agents: Some(agents),
            ..Judged::default()
        });
    };
    let (image, logs) = match execution.version_image_protocol(instances, version).await {
        Ok(p) => (p, Vec::new()),
        Err(e @ StoreError::Unavailable(_)) => return Err(e),
        Err(e) => (
            None,
            vec![format!(
                "model switch of run {run_id}: the protocol parameter {} could not be read ({}), so the message is judged as before",
                parameter_suffix(instances, version),
                reason(&e)
            )],
        ),
    };
    Ok(Judged {
        image,
        agents: Some(agents),
        logs,
    })
}

/// The class word of a refused read: a fixed set, so the line never holds the call's own text (the form of `prompt_help::reason`).
fn reason(e: &StoreError) -> &'static str {
    match e {
        StoreError::NotSetUp(_) => "not_set_up",
        StoreError::Unavailable(_) => "unavailable",
        StoreError::Conflict | StoreError::BadCursor | StoreError::Refused(_) => "error",
    }
}
