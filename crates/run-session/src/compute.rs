//! Which machine a run's session starts on.
//!
//! The user's request may carry `compute` (`microvm`, `instances` or `auto`; `ham` sends only the first two). `auto` and an absent member mean the
//! stage's own policy ([`ComputePolicy`], from `COMPUTE_POLICY`), which is [`DEFAULT_COMPUTE_POLICY`] when the stage sets nothing. The choice is made
//! once, when `start-session` runs for the first time, and is written on the Agent item before the first invoke: a retry reads it back
//! ([`recorded`]) and never decides again, so a deploy that changes the policy between two attempts cannot move a run.
//!
//! An `instances` session needs three facts of the stage: the Instances worker runtime (its ARN in the SSM parameter named by
//! `INSTANCES_RUNTIME_ARN_PARAMETER`), the capacity provider (its id in the SSM parameter named by `CAPACITY_PROVIDER_ID_PARAMETER`; the id exists only
//! after the stack that creates the provider is deployed, so the function holds the parameter's name, never the id, and `DeleteCapacityProviderSession`
//! at the end of the run uses the id that was read when the session started and is recorded on the Agent item) and, when the stage sets one, the most
//! sessions that may be active at once (`COMPUTE_MAX_ACTIVE`).
//!
//! Rust work of an `auto` run is decided as if the policy were `instances`, because its build output does not fit on the
//! microVM; what keeps it off an Instances machine leaves it on the microVM with a warning, never refused. Its machine is recorded by the first
//! write of the start (`start_session`), and only an answer of no EC2 capacity at that start changes it.

use ham_core::container_signals::{self, Check, DEFAULT_WORD, RUST_WORD};
use ham_core::rust_machine;
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{ComputeMode, ComputeOptions};
use harness_protocol::store::AgentItem;

/// The stage's policy for a run whose request says `auto` or nothing, when the stage sets no `COMPUTE_POLICY`. The ONE place the default is written:
/// sets it from the first-call time the live gate measures (about 93 s, inside "about one to two minutes", so `Instances`), by editing
/// this line and the assertion in `tests/compute_choice.rs`.
pub const DEFAULT_COMPUTE_POLICY: ComputePolicy = ComputePolicy::Microvm;

/// The endpoint an Instances runtime is invoked at when it has no `live` endpoint to pin.
pub const QUALIFIER_DEFAULT: &str = "DEFAULT";

/// The kind of machine a session runs on, as decided for one run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Compute {
    Microvm,
    Instances,
}

impl Compute {
    /// The word on the Agent item (`AgentItem.compute`).
    pub fn word(self) -> &'static str {
        match self {
            Compute::Microvm => "microvm",
            Compute::Instances => "instances",
        }
    }

    /// The kind a recorded word names; `None` for anything else (including `auto`, which is never recorded).
    pub fn from_word(word: &str) -> Option<Compute> {
        match word {
            "microvm" => Some(Compute::Microvm),
            "instances" => Some(Compute::Instances),
            _ => None,
        }
    }
}

/// What the stage does for a request that leaves the machine to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComputePolicy {
    Microvm,
    Instances,
}

impl ComputePolicy {
    pub fn word(self) -> &'static str {
        match self {
            ComputePolicy::Microvm => "microvm",
            ComputePolicy::Instances => "instances",
        }
    }

    /// The policy a `COMPUTE_POLICY` word names; `None` for anything else (`auto` is a user's word, not a stage policy).
    pub fn parse(word: &str) -> Option<ComputePolicy> {
        match word {
            "microvm" => Some(ComputePolicy::Microvm),
            "instances" => Some(ComputePolicy::Instances),
            _ => None,
        }
    }
}

impl From<ComputePolicy> for Compute {
    fn from(p: ComputePolicy) -> Compute {
        match p {
            ComputePolicy::Microvm => Compute::Microvm,
            ComputePolicy::Instances => Compute::Instances,
        }
    }
}

/// The compute settings of the function (`Config.compute`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputeStage {
    /// `COMPUTE_POLICY`; [`DEFAULT_COMPUTE_POLICY`] when unset.
    pub policy: ComputePolicy,
    /// `COMPUTE_MAX_ACTIVE`: the most Instances sessions active at once; `None` sets no cap (the account's EC2 quota still applies).
    pub max_active: Option<u32>,
}

impl Default for ComputeStage {
    fn default() -> Self {
        ComputeStage {
            policy: DEFAULT_COMPUTE_POLICY,
            max_active: None,
        }
    }
}

/// The machine for a run that has none recorded yet: the user's explicit word, else the stage's policy.
pub fn choose_compute(asked: Option<ComputeOptions>, policy: ComputePolicy) -> Compute {
    match asked.map(|c| c.mode) {
        Some(ComputeMode::Microvm) => Compute::Microvm,
        Some(ComputeMode::Instances) => Compute::Instances,
        Some(ComputeMode::Auto) | None => policy.into(),
    }
}

/// True when the machine of a run could end up as Instances, so the repository must be checked for container use: an explicit `instances`
/// request, or `auto` (or no member) under a stage whose policy is `instances`. [`signals_asked`] builds the list `prepare` sends on this test and
/// `start-session` decides by it, so the two cannot disagree; Rust work is asked for and decided beside it ([`rust_work`]).
pub fn needs_container_check(asked: Option<&ComputeOptions>, policy: ComputePolicy) -> bool {
    match asked.map(|c| c.mode) {
        Some(ComputeMode::Microvm) => false,
        Some(ComputeMode::Instances) => true,
        Some(ComputeMode::Auto) | None => policy == ComputePolicy::Instances,
    }
}

/// The list `prepare` sends the repo-gateway, `None` when nothing is to be looked for: the user's container signals, else the word `default`,
/// where the run could end up on Instances. Issue 637: a run whose machine follows its work asks for Rust work too ([`RUST_WORD`]), unless its
/// test command says it already.
pub fn signals_asked(
    request: &StartDirectRunRequest,
    policy: ComputePolicy,
) -> Option<Vec<String>> {
    let asked = request.compute.as_ref();
    let entries = asked
        .and_then(|c| c.container_signals.clone())
        .unwrap_or_else(|| vec![DEFAULT_WORD.to_string()]);
    let everywhere = needs_container_check(asked, policy);
    if !rust_machine::applies(asked) {
        return everywhere.then_some(entries);
    }
    if rust_machine::runs_cargo(request.test_command.as_deref()) {
        return Some(entries);
    }
    let word = [RUST_WORD.to_string()];
    let mut list = [&word[..], &entries, &word].concat();
    if everywhere {
        list.extend(entries);
    }
    Some(list)
}

/// Issue 637: why the run is Rust work whose machine the rule picks, from its request and the gateway's check; `None` for every other run.
pub fn rust_work(request: &StartDirectRunRequest, check: Option<&Check>) -> Option<&'static str> {
    let found = check.and_then(|c| c.found.as_ref());
    if !rust_machine::applies(request.compute.as_ref()) {
        None
    } else if rust_machine::runs_cargo(request.test_command.as_deref()) {
        Some("the test command runs cargo")
    } else {
        found
            .is_some_and(|f| f.in_rust().is_some())
            .then_some("the repository holds a Cargo.toml")
    }
}

/// The machine of a run and, when the repository's signals changed what the policy would have chosen, the note for the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chosen {
    pub compute: Compute,
    pub note: Option<String>,
}

/// The machine for a run that has none recorded yet, with the repo-gateway's check of the staged repository. The Instances machine cannot
/// run containers (no Linux capabilities for the container helper), so:
///
/// - a signal found keeps an `auto` run on the microVM, and refuses an explicit `instances` request with the signal and the path named;
/// - nothing found, or no check needed, keeps the choice [`choose_compute`] makes;
/// - a check that was needed and not reported (a repo-gateway that predates it) never puts a run on Instances: `auto` takes the microVM, an
///   explicit `instances` request is refused.
pub fn choose_compute_checked(
    asked: Option<&ComputeOptions>,
    policy: ComputePolicy,
    check: Option<&Check>,
) -> Result<Chosen, String> {
    let plain = || choose_compute(asked.cloned(), policy);
    if !needs_container_check(asked, policy) {
        return Ok(Chosen {
            compute: plain(),
            note: None,
        });
    }
    let explicit = asked.is_some_and(|c| c.mode == ComputeMode::Instances);
    // A Cargo.toml alone is no container signal.
    let container = check.map(|c| c.found.as_ref().filter(|f| f.signal != RUST_WORD));
    match container {
        None if explicit => Err(container_signals::not_checked_refusal()),
        None => Ok(Chosen {
            compute: Compute::Microvm,
            note: Some(
                "The session runs on the microVM: the repository was not checked for container use"
                    .to_string(),
            ),
        }),
        Some(Some(found)) if explicit => Err(container_signals::instances_refusal(found)),
        Some(Some(found)) => Ok(Chosen {
            compute: Compute::Microvm,
            note: Some(container_signals::auto_note(found)),
        }),
        Some(None) => Ok(Chosen {
            compute: plain(),
            note: None,
        }),
    }
}

/// The repo-gateway's check of the staged repository. A value that does not parse is no check.
pub fn staged_check(staged: &serde_json::Value) -> Option<Check> {
    staged
        .get("containerCheck")
        .and_then(|v| serde_json::from_value::<Check>(v.clone()).ok())
}

/// Issue 1206: the words of the refusal when the first start of a run was refused for its machine. `start-session` refuses an explicit
/// `instances` request that the check of the staged repository rules out before it writes the Agent item, as `RunSessionInvalid`. The
/// decision is pure, so `next-slice` and `plan-delivery` make it again from the same inputs: a slice whose start failed with that error
/// name and those words while the run has no Agent item was refused at its start. Such a start is no lost session. Any other failure
/// (another refusal, a start that got further) answers `None` and keeps the path of a lost session.
pub fn refused_start(
    failure_error: Option<&str>,
    failure_message: &str,
    has_agent: bool,
    asked: Option<&ComputeOptions>,
    policy: ComputePolicy,
    staged: &serde_json::Value,
) -> Option<String> {
    if failure_error != Some("RunSessionInvalid") || has_agent {
        return None;
    }
    choose_compute_checked(asked, policy, staged_check(staged).as_ref())
        .err()
        .filter(|words| words == failure_message)
}

/// The machine a run's Agent item records: `Some(Microvm)` for an item written before the member existed, `None` for a word this build does not
/// know (the caller treats it as an invalid record, not as the microVM).
pub fn recorded(agent: &AgentItem) -> Option<Compute> {
    match agent.compute.as_deref() {
        None => Some(Compute::Microvm),
        Some(w) => Compute::from_word(w),
    }
}

/// The names of the two SSM parameters an Instances session reads when it starts (the stack publishes the values and names the parameters on the
/// function). `None` is a stage that does not name that parameter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InstancesParameters {
    /// `INSTANCES_RUNTIME_ARN_PARAMETER`: holds the Instances worker runtime's ARN.
    pub runtime_arn: Option<String>,
    /// `CAPACITY_PROVIDER_ID_PARAMETER`: holds the AgentCore capacity provider's id.
    pub capacity_provider: Option<String>,
}

/// The compute settings from the function environment, and the names of the SSM parameters that hold the Instances runtime's ARN and the capacity
/// provider's id. Every variable is optional; a value that is set and wrong is an error that names the variable. A stage whose policy is `instances`
/// must name both parameters (nothing could start otherwise); a stage that keeps the microVM as its policy may name them or leave them out.
pub fn from_lookup(
    get: impl Fn(&str) -> Option<String>,
) -> Result<(ComputeStage, InstancesParameters), String> {
    let text = |k: &str| get(k).filter(|v| !v.is_empty());
    let policy = match text("COMPUTE_POLICY") {
        None => DEFAULT_COMPUTE_POLICY,
        Some(w) => ComputePolicy::parse(&w)
            .ok_or_else(|| format!("COMPUTE_POLICY must be microvm or instances, got {w:?}"))?,
    };
    let max_active = match text("COMPUTE_MAX_ACTIVE") {
        None => None,
        Some(v) => match v.parse::<u32>() {
            Ok(n) if n >= 1 => Some(n),
            _ => {
                return Err(format!(
                    "COMPUTE_MAX_ACTIVE must be a whole number from 1, got {v:?}"
                ));
            }
        },
    };
    let parameters = InstancesParameters {
        runtime_arn: text("INSTANCES_RUNTIME_ARN_PARAMETER"),
        capacity_provider: text("CAPACITY_PROVIDER_ID_PARAMETER"),
    };
    if policy == ComputePolicy::Instances {
        if parameters.runtime_arn.is_none() {
            return Err("missing environment variable INSTANCES_RUNTIME_ARN_PARAMETER (COMPUTE_POLICY is instances)".into());
        }
        if parameters.capacity_provider.is_none() {
            return Err("missing environment variable CAPACITY_PROVIDER_ID_PARAMETER (COMPUTE_POLICY is instances)".into());
        }
    }
    Ok((ComputeStage { policy, max_active }, parameters))
}
