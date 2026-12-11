//! The models of one backend of several for the New run form (issue 1271): pure, no `App` and no ratatui type. Each stage serves its own
//! `GET /v1/direct/models`, read in its own account: a stage of an older release may lack a model this client lists, and a model whose
//! tokens-per-minute quota is 0 in that account is refused there (issue 1212). [`mark`] is what the Model box adds to such a row and
//! [`refusal`] is the sentence the stage's start would answer, so the form refuses that start before any call. The sentences are the stage's
//! own: the words of a refused model (`ham_core::models::ModelRefusal`, as `Catalog::check` gives them) and the sentence of the 422
//! `model-quota-zero` (control-api `quota::zero_message`, pinned by `crates/ham/tests/i1271_tui_form_models.rs`).

use ham_core::models::{ModelList, ModelQuota, ModelRefusal, ModelRow, QuotaState};
use harness_protocol::common::Engine;

/// What the form holds of one backend's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackendList {
    /// The read is out.
    Reading,
    /// The list the backend served.
    Read(ModelList),
    /// The read failed; the words say why. The form offers the compiled-in list.
    Failed(String),
}

/// The line under the form while the read of `alias` is out.
pub fn reading_line(alias: &str) -> String {
    format!("reading the models of {alias} ...")
}

/// The line under the form after the read of `alias` failed.
pub fn failed_line(alias: &str, why: &str) -> String {
    format!(
        "{alias}: its models could not be read ({why}); the form offers the models this ham lists, and r on the Backend box reads them again"
    )
}

fn row<'a>(list: &'a ModelList, engine: Engine, id: &str) -> Option<&'a ModelRow> {
    list.models
        .iter()
        .find(|m| m.id == id && Engine::or_default(m.engine) == engine)
}

fn zero(m: &ModelRow) -> Option<&ModelQuota> {
    m.tpm_quota.as_ref().filter(|q| q.state == QuotaState::Zero)
}

/// What the Model box adds to the row of `id` on `engine`, when the backend's list refuses it: absent from the list, listed without a passing smoke
/// record, or with a tokens-per-minute quota of 0 in the backend's account (the words of `ham models --server`).
pub fn mark(list: &ModelList, engine: Engine, id: &str) -> Option<String> {
    let Some(m) = row(list, engine, id) else {
        return Some("not on the list of this stage".to_string());
    };
    if !m.selectable {
        return Some("not selectable on this stage".to_string());
    }
    zero(m).map(|q| {
        format!(
            "cannot run on this stage: tokens-per-minute quota {} is 0 in account {} ({})",
            q.code, q.account, q.region
        )
    })
}

/// The sentence the backend answers a start on `id` with `engine` when its list refuses the model, or `None` when it takes it.
pub fn refusal(list: &ModelList, engine: Engine, id: &str) -> Option<String> {
    let known = || -> Vec<String> {
        list.models
            .iter()
            .filter(|m| m.selectable && Engine::or_default(m.engine) == engine)
            .map(|m| m.id.clone())
            .collect()
    };
    let default = engine == Engine::DEFAULT;
    match row(list, engine, id) {
        Some(m) if !m.selectable => Some(
            if default {
                ModelRefusal::NotSmoked { id: id.to_string() }
            } else {
                ModelRefusal::NotSmokedForEngine {
                    engine: engine.to_string(),
                    id: id.to_string(),
                }
            }
            .to_string(),
        ),
        Some(m) => zero(m).map(|q| zero_message(&m.name, &m.id, q)),
        None if default => Some(
            ModelRefusal::Unknown {
                id: id.to_string(),
                known: known(),
            }
            .to_string(),
        ),
        None => {
            let elsewhere = list.models.iter().any(|m| m.id == id);
            let known = known();
            Some(
                if elsewhere || known.is_empty() {
                    ModelRefusal::NotSmokedForEngine {
                        engine: engine.to_string(),
                        id: id.to_string(),
                    }
                } else {
                    ModelRefusal::UnknownForEngine {
                        engine: engine.to_string(),
                        id: id.to_string(),
                        known,
                    }
                }
                .to_string(),
            )
        }
    }
}

/// The sentence of the stage's refusal of a start on the model `name` (`id`) whose quota `q` is 0 (422 `model-quota-zero`, issue 1212).
pub fn zero_message(name: &str, id: &str, q: &ModelQuota) -> String {
    format!(
        "{name} ({id}) cannot run on this stage: its tokens-per-minute quota {} is 0 in account {} ({}), so every call of the model would be throttled. \
         The run was not started. The account owner can raise the quota in Service Quotas (service Amazon Bedrock, quota code {}), or you can pick another model.",
        q.code, q.account, q.region, q.code
    )
}
