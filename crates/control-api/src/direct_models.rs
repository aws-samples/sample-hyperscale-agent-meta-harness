//! The static model list of a direct run: the owner's
//! supported models, each with the one route it runs on, its context window and its smoke-record id, and the one row marked
//! default (Claude Opus 5.5; Claude Opus 5.6 for a run that agrees to AWS data review, issue 1490). The new line does not read the DynamoDB `CATALOG` partition or use
//! `harness-catalog`: `POST /v1/direct/runs` accepts a model if and only if it is listed here with a passing smoke record
//! (invariant 6), says which models are, and `GET /v1/direct/models` lists them with the default marked.
//!
//! The parse, the checks and the choice of a model live in `ham_core::models`, one implementation for control-api, `ham` and
//! the TUI; this module keeps the names control-api's callers and tests use. The window is required because the Cline fork
//! compacts context only when the window is known (patch 0012).

use harness_protocol::api::v1::ModelsResponse;
use harness_protocol::catalog::{CatalogRow, Lifecycle};
use harness_protocol::common::Engine;

pub use ham_core::models::{
    Catalog, Model as DirectModel, ModelList, ModelRefusal, ModelRow, Models as DirectModels,
    ModelsError, builtin, builtin_catalog,
};

/// `GET /v1/models` on the direct stage: one row per selectable (engine, model) pair (a listed model without a smoke record is
/// not selectable and is not shown).
pub fn models_response() -> ModelsResponse {
    models_response_of_catalog(builtin_catalog())
}

/// [`models_response`] over any catalog: the rows of each engine's list, Cline first, each naming its engine.
pub fn models_response_of_catalog(catalog: &Catalog) -> ModelsResponse {
    let mut rows = Vec::new();
    for engine in catalog.engines() {
        if let Some(list) = catalog.for_engine(engine) {
            rows.extend(models_response_of(list).rows);
        }
    }
    ModelsResponse {
        rows,
        excluded: Vec::new(),
    }
}

/// [`models_response`] over any list (the built-in one is all smoked, so only another list can show the filter).
pub fn models_response_of(list: &DirectModels) -> ModelsResponse {
    let rows = list
        .models()
        .iter()
        .filter(|m| m.selectable())
        .map(|m| CatalogRow {
            profile_id: m.id.clone(),
            base_model_id: m.base_model_id.clone(),
            regions: m.regions().iter().map(ToString::to_string).collect(),
            lifecycle: Lifecycle::Active,
            protocol: m.protocol,
            region: m.region.clone(),
            engine: m.engine,
            route_family: None,
            tool_use: true,
            tool_streaming: false,
            parallel_tools: false,
            integer_args_ok: false,
            context_tokens: m.context_tokens,
            max_output_tokens: m.max_output_tokens,
            burndown_class: "unknown".into(),
            cache_support: false,
            lease_class: "standard".into(),
            iam_resource_arns: Vec::new(),
            retention_allowed_modes: Vec::new(),
            measured_tdd_pass_rate: None,
            gate_cheat_rate: None,
            usd_per_agent_hour: None,
            smoke_record_id: m.smoke_record_id.clone().unwrap_or_default(),
            smoked_at: m.smoked_at.clone().unwrap_or_default(),
            role_max_tokens: Default::default(),
            tdd_qualification: None,
        })
        .collect();
    ModelsResponse {
        rows,
        excluded: Vec::new(),
    }
}

/// The environment variable of the stage's own default model (issue 1065). The CDK app sets it from the `defaultModel` of the account-file entry; unset
/// or blank, the stage serves the list's own default (the row marked `"default": true` of `models.json`).
pub const DEFAULT_MODEL_ENV: &str = "HAMH_DEFAULT_MODEL";

/// The stage's default model, read once when control-api starts: `None` when [`DEFAULT_MODEL_ENV`] is unset or blank, the `id` when it names a
/// selectable model of the default engine's list, and an error that names the variable and the choices otherwise, so a stage with a wrong value
/// does not start. A short name is not taken: it is the client's, and setup writes the `id`.
pub fn stage_default_from_lookup(
    get: impl Fn(&str) -> Option<String>,
) -> Result<Option<String>, String> {
    let Some(value) = get(DEFAULT_MODEL_ENV).filter(|v| !v.trim().is_empty()) else {
        return Ok(None);
    };
    let list = builtin();
    if let Some(m) = list
        .models()
        .iter()
        .find(|m| m.id == value && m.selectable())
    {
        return Ok(Some(m.id.clone()));
    }
    let choices: Vec<&str> = list
        .models()
        .iter()
        .filter(|m| m.selectable())
        .map(|m| m.id.as_str())
        .collect();
    Err(format!(
        "{DEFAULT_MODEL_ENV}: {value:?} is not the id of a selectable model of this release; choose one of: {}",
        choices.join(", ")
    ))
}

/// The list `GET /v1/direct/models` serves: the compiled-in lists, with the stage's default model (issue 1065) when the stage has one. `default`
/// then names it and it is the one row of the default engine marked `default`, so the list and its rows agree on the model a run uses when the
/// user sets none. The rows of another engine keep their own mark.
pub fn stage_list(default: Option<&str>) -> ModelList {
    stage_list_with(default, None)
}

/// The environment variable of the stage's own default engine (issue 1065). The CDK app sets it from the `defaultEngine` of the account-file entry;
/// unset or blank, the stage names none, and a run whose user names no engine runs on the built-in default engine.
pub const DEFAULT_ENGINE_ENV: &str = "HAMH_DEFAULT_ENGINE";

/// The stage's default engine, read once when control-api starts: `None` when [`DEFAULT_ENGINE_ENV`] is unset or blank, the engine when the value is
/// the id of an engine a person can choose (`ham_core::engines::available`), and an error that names the variable and the choices otherwise, so a
/// stage with a wrong value does not start. The id is taken as setup writes it, in lowercase.
pub fn stage_default_engine_from_lookup(
    get: impl Fn(&str) -> Option<String>,
) -> Result<Option<Engine>, String> {
    let Some(value) = get(DEFAULT_ENGINE_ENV).filter(|v| !v.trim().is_empty()) else {
        return Ok(None);
    };
    let choices = ham_core::engines::available();
    if let Some(e) = choices.iter().find(|e| e.id == value) {
        return Engine::new(e.id).map(Some).map_err(|e| e.to_string());
    }
    let ids: Vec<&str> = choices.iter().map(|e| e.id).collect();
    Err(format!(
        "{DEFAULT_ENGINE_ENV}: {value:?} is not the id of an engine of this release; choose one of: {}",
        ids.join(", ")
    ))
}

/// [`stage_list`] with the stage's own default engine (issue 1065), which rides as `defaultEngine` when the stage has one. The rows and `default`
/// do not move with it: the stage's default model stays the default engine's.
pub fn stage_list_with(default: Option<&str>, engine: Option<Engine>) -> ModelList {
    stage_list_of(default, engine, None)
}

/// The environment variable of the stage's own default model for the second engine of [`ham_core::engines::OPENCODE_WIRE`].
/// The CDK app sets it from the account-file entry; unset or blank, the stage names none, and a run on that engine whose user sets no model uses
/// the engine's own default.
pub const OPENCODE_DEFAULT_MODEL_ENV: &str = ham_core::engines::OPENCODE_DEFAULT_MODEL_ENV;

/// The stage's default model for [`ham_core::engines::OPENCODE_WIRE`], read once when control-api starts: `None` when
/// [`OPENCODE_DEFAULT_MODEL_ENV`] is unset or blank, the `id` when it names a selectable model of that engine's list, and an error that names the
/// variable, the engine and the choices otherwise, so a stage with a wrong value does not start. A short name is not taken, and neither is a model
/// the default engine alone lists.
pub fn stage_opencode_default_from_lookup(
    get: impl Fn(&str) -> Option<String>,
) -> Result<Option<String>, String> {
    let Some(value) = get(OPENCODE_DEFAULT_MODEL_ENV).filter(|v| !v.trim().is_empty()) else {
        return Ok(None);
    };
    let engine = ham_core::engines::OPENCODE_WIRE;
    let rows = builtin_catalog()
        .for_engine(engine)
        .map(|l| l.models())
        .unwrap_or_default();
    if let Some(m) = rows.iter().find(|m| m.id == value && m.selectable()) {
        return Ok(Some(m.id.clone()));
    }
    let choices: Vec<&str> = rows
        .iter()
        .filter(|m| m.selectable())
        .map(|m| m.id.as_str())
        .collect();
    Err(format!(
        "{OPENCODE_DEFAULT_MODEL_ENV}: {value:?} is not the id of a selectable model of {} in this release; choose one of: {}",
        engine.display_name(),
        choices.join(", ")
    ))
}

/// [`stage_list_with`] with the stage's own default model for [`ham_core::engines::OPENCODE_WIRE`]: that row of the
/// engine is the one its rows mark `default`, which is how the list has always named the default model of an engine other than the default one.
/// `default`, the rows of the default engine and the rows of any other engine keep what they were, so the list keeps its schema and an older `ham`
/// reads it as before.
///
/// Issue 1490: a row marked `defaultWithReview` (the default of a run that agrees to AWS data review) is served only while the operator chose no
/// default model for its engine: a choice, also one that equals the list's own default, clears the mark of that engine and leaves the other's.
pub fn stage_list_of(
    default: Option<&str>,
    engine: Option<Engine>,
    second: Option<&str>,
) -> ModelList {
    let mut list = builtin_catalog().list();
    list.default_engine = engine;
    if let Some(id) = default {
        list.default = id.to_string();
        for row in list.models.iter_mut().filter(|r| r.engine.is_none()) {
            row.default = row.id == id;
            row.default_with_review = false;
        }
    }
    if let Some(id) = second {
        for row in list
            .models
            .iter_mut()
            .filter(|r| r.engine == Some(ham_core::engines::OPENCODE_WIRE))
        {
            row.default = row.id == id;
            row.default_with_review = false;
        }
    }
    list
}
