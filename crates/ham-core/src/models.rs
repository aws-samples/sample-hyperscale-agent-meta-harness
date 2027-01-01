//! The model list of a direct run and the choice of the model a run uses.
//!
//! The file lists the supported models, each with the one route it runs on, its context window, its smoke-record
//! id, a short `alias` (`opus`, `sonnet`, `glm`; [`ALIAS_RULE`]) and, on exactly one row of an engine, `"default": true`. A model is
//! selectable only with a passing smoke record (invariant 6). `ham`, the TUI and control-api all read this one parse:
//! control-api refuses a request whose `model` is not a selectable `id`; `ham` resolves what the user typed.
//!
//! The model a direct run uses, strongest first:
//!
//! 1. the `--model <id|alias>` flag,
//! 2. the `HAMH_MODEL` environment variable,
//! 3. `default_model` in `config.toml` (`ham config set default_model <id|alias>`, or the TUI's "save as default"),
//! 4. the stage's own default model, when its operator chose one:
//!    `ham` asks the stage only when none of the layers above is set or the strongest
//!    one that is set names [`LATEST`] ([`wants_stage_default`], [`resolve_with_stage`], [`StageModels`], [`resolve_on_engine`]),
//! 5. the built-in default, Claude Opus 5.5 ([`DEFAULT_MODEL_ID`]).
//!
//! Issue 1490: where the default path decides (layers 4 and 5: [`wants_stage_default`]) and the run agrees to AWS data review, the model is the row the
//! stage's list marks `defaultWithReview` (Claude Opus 5.6), when this build lists it. A stage whose operator chose a default model, and an older
//! stage, mark no row, and a list that was not read marks none: the model is then the one of layer 4 or 5. [`choose`] is the one function that
//! decides, for the start, its check, the New run form, `ham models`, `ham config` and `ham doctor`; [`review_hint`] is the line that names the
//! setting when the agreement would have given the marked model.
//!
//! An empty or blank environment or config value is unset. A value that is set and wrong is an error that names its source: it
//! never falls through to a weaker layer, so a typo in `HAMH_MODEL` cannot silently run another model.
//!
//! Issue 518: the reserved name [`LATEST`] (any case, white space around it) names the model a run on the engine gets when nothing is set: the
//! stage's default model of that engine (layer 4), else the row of the list marked `"default": true`. A layer that names it stops the weaker
//! layers as any set value does; the chosen model keeps the source of that layer (`Stage` when the stage's default answered). The word is no
//! id, alias or route id of any list ([`Models::parse`] refuses it), [`Models::find`] and [`Models::check`] do not know it (a run record never
//! replays it as today's model), and a start request carries the concrete id.

use harness_protocol::api::v1::StartDirectRunRequest;
pub use harness_protocol::api::v1::{ModelList, ModelQuota, ModelRegion, ModelRow, QuotaState};
use harness_protocol::common::{Engine, Protocol};
use harness_protocol::direct::{DirectModelSpec, MAX_DIRECT_ROUTES, REASONING_LEVELS};
use harness_protocol::model_choice::{allows, not_a_route_in_sentence};
use serde::Deserialize;
use std::sync::OnceLock;

const MODELS_JSON: &str = include_str!("../../../engine/catalog/models.json");

/// The model a run uses when the user sets nothing: Claude Opus 5.5. The row with `"default": true` in `models.json` must be
/// this one (pinned by `tests/models.rs`). A run that agrees to AWS data review uses the row marked `"defaultWithReview": true` where the stage
/// offers it ([`choose`], issue 1490).
pub const DEFAULT_MODEL_ID: &str = "us.anthropic.claude-opus-5-5";

/// Issue 518: the reserved model name that names the default model of the run's engine (the stage's, else the list's default row). It is never a
/// row's id, alias or route id ([`Models::parse`] refuses it with [`LATEST_RESERVED`]), and a request never carries it.
pub const LATEST: &str = "latest";

/// The refusal of a model list that names [`LATEST`] as an id, an alias or an alternate route id.
pub const LATEST_RESERVED: &str =
    "the name latest is reserved: it names the default model of the list";

/// Whether `input` is [`LATEST`]: any letter case, white space around it ignored.
pub fn is_latest(input: &str) -> bool {
    input.trim().eq_ignore_ascii_case(LATEST)
}

/// The other inference profile of a listed model (`us.` <-> `global.`), with its own passing smoke record. A run never names it
/// (`Models::check` accepts the model's own `id` only); it is a route agentd may switch to when the model's own route fails.
/// The window and the output limit are the model's.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AlternateRoute {
    pub id: String,
    pub region: String,
    pub smoke_record_id: String,
    #[serde(default)]
    pub smoked_at: Option<String>,
}

/// Another inference Region of a row's own route (issue 1502), with a smoke record of its own. Without one a run cannot choose it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MoreRegion {
    pub region: String,
    #[serde(default)]
    pub smoke_record_id: Option<String>,
    #[serde(default)]
    pub smoked_at: Option<String>,
}

/// The reasoning row of a listed model: the level the model reasons at when the user keeps `reasoning.effort = default`, the
/// launch levels its live table shows as accepted, and the record of that table. A model is never offered at a level `accepted` does not list.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelReasoning {
    /// One of the launch levels (`harness_protocol::direct::REASONING_LEVELS`); it is one of `accepted`.
    pub default: String,
    /// The launch levels whose live turn through the pinned engine passed (`engine/catalog/reasoning-levels.json`).
    pub accepted: Vec<String>,
    /// The live table the row stands on; required.
    pub smoke_record_id: String,
    #[serde(default)]
    pub smoked_at: Option<String>,
}

/// The most routes of the home model's own vendor that a failover list holds before the routes of other vendors, not counting the home model's
/// other profile. A list holds at most [`MAX_DIRECT_ROUTES`] routes. Without this bound a vendor with four models filled the list and left
/// one route of another vendor, which is thin cover when the vendor itself fails. Four is the most any list held before the bound existed (the
/// model that needs AWS data review has two other models of its vendor, each with two profiles), so the bound changed no earlier list.
pub const SAME_VENDOR_ROUTES_MAX: usize = 4;

/// Pairs of models between which no conversation was moved, so a failover list never holds a route of one model of a pair for a run
/// on the other, in every engine's list. A pair names the two rows by their ids and covers their other profiles; it leaves this list when its
/// switch has been measured in both directions and passed. GLM 5.3 answered no call when its switches with GPT-6.2 Sol, GPT-6.2 Astra and
/// Claude Opus 5.6 (issue 1490) were recorded: every call was throttled. The two rows on the Mantle Responses route (issue 1332) were not tried,
/// so a run on one of them gets no failover route.
const UNMEASURED_SWITCH_PAIRS: [(&str, &str); 4] = [
    ("us.zai.glm-5.3", "us.openai.gpt-6.2-sol"),
    ("us.zai.glm-5.3", "us.openai.gpt-6.2-astra"),
    (
        "aws-mantle/openai.gpt-6.2-sol",
        "aws-mantle/openai.gpt-6.2-astra",
    ),
    ("us.zai.glm-5.3", "us.anthropic.claude-opus-5-6"),
];

/// Whether the switch between the rows `a` and `b` is one of [`UNMEASURED_SWITCH_PAIRS`], in either direction.
pub fn switch_unmeasured(a: &str, b: &str) -> bool {
    UNMEASURED_SWITCH_PAIRS
        .iter()
        .any(|&(x, y)| (x == a && y == b) || (x == b && y == a))
}

/// Prefixes of cross-Region inference profile ids (`dispatcher::policy`, `agentd::direct::failover`).
pub(crate) const GEO_PREFIXES: [&str; 8] =
    ["us", "us-gov", "eu", "apac", "jp", "au", "ca", "global"];

/// Words of an alias that name a model family of a vendor: an alias of a row of an engine that serves only some families
/// ([`crate::engines::models_only_of`]) may not hold the word of another vendor's family, so `claude-opus` is no alias of a GPT row.
const ALIAS_FAMILIES: &[(&str, &str)] = &[
    ("claude", "anthropic"),
    ("opus", "anthropic"),
    ("sonnet", "anthropic"),
    ("haiku", "anthropic"),
    ("fable", "anthropic"),
    ("glm", "zai"),
    ("llama", "meta"),
    ("nova", "amazon"),
    ("mistral", "mistral"),
    ("deepseek", "deepseek"),
    ("gemini", "google"),
    ("gpt", "openai"),
];

/// The prefix of a model's Mantle route (`aws-mantle/<base id>`), the one form for which the session policy grants Mantle (`crates/dispatcher/src/policy.rs`).
pub const MANTLE_ROUTE_PREFIX: &str = "aws-mantle/";

/// Whether `id` is a Mantle route: [`MANTLE_ROUTE_PREFIX`] and a bare model id `<vendor>.<model>` with no inference-profile prefix, no `/` and no
/// `:`, the form agentd maps to the bare id and back to this id.
pub fn names_mantle_route(id: &str) -> bool {
    id.strip_prefix(MANTLE_ROUTE_PREFIX).is_some_and(|rest| {
        rest.split_once('.').is_some_and(|(vendor, model)| {
            !vendor.is_empty() && !model.is_empty() && !GEO_PREFIXES.contains(&vendor)
        }) && !rest.contains('/')
            && !rest.contains(':')
    })
}

/// The model an id names without its profile type.
pub fn base_model(id: &str) -> &str {
    match id.split_once('.') {
        Some((p, rest)) if GEO_PREFIXES.contains(&p) => rest,
        _ => id,
    }
}

/// The engine of a row that names none: the default engine, the one every row was smoked with before the list had an engine dimension.
fn default_engine() -> Engine {
    Engine::DEFAULT
}

/// One listed model and its route.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Model {
    /// The engine this row was smoked with: the name of an engine profile, the default engine when the row names none. The same `id` may be listed once for
    /// each engine, each row with its own route, window and smoke record; the aliases and the `default` flag are per engine.
    #[serde(default = "default_engine")]
    pub engine: Engine,
    /// The Bedrock inference profile or model id: what a request's `model` names.
    pub id: String,
    pub name: String,
    pub vendor: String,
    /// The short name the flag, `HAMH_MODEL` and the config file accept: lower-case letters, digits, `-` and `.` ([`ALIAS_RULE`]).
    #[serde(default)]
    pub alias: Option<String>,
    /// The built-in default of the list (exactly one row of `models.json`).
    #[serde(default)]
    pub default: bool,
    /// Issue 1490: the default of a run that agrees to AWS data review, where the stage offers it: at most one row of an engine, selectable, with
    /// [`Model::requires_provider_sharing`], beside a default row that needs no agreement ([`Catalog::parse`] refuses any other).
    #[serde(default)]
    pub default_with_review: bool,
    pub base_model_id: String,
    pub protocol: Protocol,
    /// The first inference Region of the row: the one of a run that names none.
    pub region: String,
    /// The other Regions a run can name (issue 1502).
    #[serde(default)]
    pub more_regions: Vec<MoreRegion>,
    pub context_tokens: u32,
    pub max_output_tokens: u32,
    #[serde(default)]
    pub smoke_record_id: Option<String>,
    #[serde(default)]
    pub smoked_at: Option<String>,
    /// One line `ham models` prints under the table: what to know before choosing the model (absent for most rows).
    #[serde(default)]
    pub note: Option<String>,
    /// The model's other inference profiles, each with its own smoke record (see [`AlternateRoute`]).
    #[serde(default)]
    pub alternate_routes: Vec<AlternateRoute>,
    /// The reasoning level of the model and the levels it accepts. A row without it launches the engine with no reasoning argument.
    #[serde(default)]
    pub reasoning: Option<ModelReasoning>,
    /// The model needs AWS data review: it runs only in an account whose Bedrock data retention mode is `aws_review` or the legacy mode above it,
    /// and AWS keeps and may review the prompts and answers of a run on it inside AWS; nothing goes to the provider.
    /// `ham` refuses it while `run.provider_sharing` is off, and control-api refuses a request without `providerSharing: true`.
    #[serde(default)]
    pub requires_provider_sharing: bool,
    /// Issue 1212: the Service Quotas code (service code `bedrock`) of the tokens-per-minute quota of the row's own route in the row's Region,
    /// Converse for a Converse row and the Mantle input quota for a row on the Mantle Responses route (issue 1332): `L-` and 8 characters 0-9 and
    /// A-F ([`valid_quota_code`]). control-api reads that quota in the stage's own account before it creates a
    /// run; absent means the stage reads nothing for the row.
    #[serde(default)]
    pub tpm_quota_code: Option<String>,
    /// Issue 277: the id of the row of the next vendor's similar-class model that a run moves to when the provider's content filter blocked
    /// this model and every other model of its vendor the run may use. A row of the same engine and of another vendor ([`Catalog::parse`]
    /// refuses any other); absent: the row starts no step to another vendor. The chain of a run follows these names ([`Models::content_filter_chain_for`]).
    #[serde(default)]
    pub content_filter_next: Option<String>,
}

/// Issue 1212: a Service Quotas code as Service Quotas writes it: `L-` and 8 characters 0-9 and A-F.
pub fn valid_quota_code(code: &str) -> bool {
    code.strip_prefix("L-").is_some_and(|rest| {
        rest.len() == 8
            && rest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
    })
}

impl Model {
    /// The level this model reasons at when the user keeps `reasoning.effort = default`: the `default` of its reasoning row, for a selectable model.
    pub fn reasoning_default(&self) -> Option<&str> {
        self.reasoning
            .as_ref()
            .filter(|_| self.selectable())
            .map(|r| r.default.as_str())
    }

    /// A passing smoke record exists, so the model may be chosen.
    pub fn selectable(&self) -> bool {
        recorded(self.smoke_record_id.as_deref())
    }

    /// The Regions a run can use this model in, the first one first: each has a passing smoke record.
    pub fn regions(&self) -> Vec<&str> {
        let more = self.more_regions.iter();
        std::iter::once((&self.region, &self.smoke_record_id))
            .chain(more.map(|r| (&r.region, &r.smoke_record_id)))
            .filter(|(_, record)| recorded(record.as_deref()))
            .map(|(region, _)| region.as_str())
            .collect()
    }

    /// The Region of a run that names `named`: that one when the row offers it, the first of the row for a run that names none.
    pub fn region_for<'a>(&'a self, named: Option<&'a str>) -> Result<&'a str, RegionRefusal> {
        let Some(region) = named else {
            return Ok(&self.region);
        };
        let offered = self.regions();
        if offered.contains(&region) {
            return Ok(region);
        }
        Err(RegionRefusal {
            name: self.name.clone(),
            id: self.id.clone(),
            region: region.to_string(),
            offered: offered.join(", "),
        })
    }

    /// Whether a run whose AWS data review is `on` may use this model: a model that needs the review is refused while it is off, and a model
    /// that needs nothing passes either way.
    pub fn check_sharing(&self, on: bool) -> Result<(), SharingRefusal> {
        if self.requires_provider_sharing && !on {
            return Err(SharingRefusal {
                id: self.id.clone(),
                name: self.name.clone(),
            });
        }
        Ok(())
    }
}

fn recorded(record: Option<&str>) -> bool {
    record.is_some_and(|s| !s.trim().is_empty())
}

/// A run that names a Region its model has no passing smoke record in (issue 1502). `ham` says it before anything is sent, control-api with
/// 422 [`REGION_NOT_OFFERED`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "{name} ({id}) has no passing smoke record in Region {region:?}; its Regions are: {offered} (--model-region or run.model_region names one)"
)]
pub struct RegionRefusal {
    pub name: String,
    pub id: String,
    pub region: String,
    pub offered: String,
}

/// The `error.code` of control-api's refusal of a Region.
pub const REGION_NOT_OFFERED: &str = "model-region-not-offered";

/// A run on a model that needs AWS data review while the run does not agree to it. `ham` makes this refusal before anything is sent
/// (its [`Display`](std::fmt::Display) text); control-api makes it again for a request that lacks `providerSharing: true` (400
/// `provider-sharing-required`, [`SharingRefusal::server_message`]), so both sides fail closed in the same words.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "{name} ({id}) needs AWS data review, and the setting is off. With it on, {}, and before the run ham switches the account's Bedrock data retention mode from default or inherit to aws_review. Turn it on with `ham config set run.provider_sharing on`, in the Settings screen, or with `--provider-sharing on` for one run. Nothing was sent.",
    crate::sharing::MEANING
)]
pub struct SharingRefusal {
    /// The catalog id of the model.
    pub id: String,
    /// The model's display name.
    pub name: String,
}

impl SharingRefusal {
    /// The `error.code` of control-api's 400.
    pub fn code(&self) -> &'static str {
        "provider-sharing-required"
    }

    /// The same reason in the words of the control plane, which names the request member and not the client's three ways to set it.
    pub fn server_message(&self) -> String {
        format!(
            "model {:?} ({}) needs AWS data review, and this request does not ask for it. With it on, {}. The model runs only where the account's Bedrock data retention mode is aws_review or above. Send \"providerSharing\": true to agree (ham: set run.provider_sharing to on).",
            self.id,
            self.name,
            crate::sharing::MEANING
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ModelsDoc {
    schema_version: u32,
    #[serde(default)]
    #[allow(dead_code)]
    about: Option<String>,
    models: Vec<Model>,
}

/// The file could not be used.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ModelsError {
    #[error("models.json: {0}")]
    Parse(String),
    #[error("models.json: {0}")]
    Invalid(String),
}

/// Why an explicit reasoning level is refused for a model.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReasoningRefusal {
    #[error(
        "model {model:?} has no passing smoke record at reasoning level {level:?}; its accepted levels are: {}. Set reasoning.effort to one of them, or to default or off",
        accepted.join(", ")
    )]
    NotAccepted {
        model: String,
        level: String,
        accepted: Vec<String>,
    },
    #[error(
        "model {model:?} has no reasoning record, so reasoning.effort can only be default or off for it"
    )]
    NoRecord { model: String },
}

impl ReasoningRefusal {
    /// The `error.code` of the 422.
    pub fn code(&self) -> &'static str {
        "reasoning-level-not-accepted"
    }
}

/// Why a request's `model` is refused (control-api's 422).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ModelRefusal {
    #[error("model {id:?} is not one of the supported models: {}", known.join(", "))]
    Unknown { id: String, known: Vec<String> },
    #[error("model {id:?} has no passing smoke record, so it is not selectable")]
    NotSmoked { id: String },
    /// The model is listed, but not for this engine, or not smoked with it. The message names the pair.
    #[error(
        "engine {engine} has no passing smoke record for model {id:?}, so that pair is not selectable"
    )]
    NotSmokedForEngine { engine: String, id: String },
    /// No engine lists the model; `known` are the models with a passing smoke record for this engine (never empty).
    #[error("model {id:?} is not one of the models supported with engine {engine}: {}", known.join(", "))]
    UnknownForEngine {
        engine: String,
        id: String,
        known: Vec<String>,
    },
}

impl ModelRefusal {
    /// The `error.code` of the 422.
    pub fn code(&self) -> &'static str {
        match self {
            ModelRefusal::Unknown { .. } | ModelRefusal::UnknownForEngine { .. } => "unknown-model",
            ModelRefusal::NotSmoked { .. } | ModelRefusal::NotSmokedForEngine { .. } => {
                "model-not-smoked"
            }
        }
    }
}

/// What a short name of a model looks like, in the words of the refusal. A dot lets a name carry a version (`sol-6.1`).
pub const ALIAS_RULE: &str = "1 to 24 characters of lower-case letters, digits, '-' and '.', starting and ending with a letter or a digit, with no two dots in a row";

fn valid_alias(a: &str) -> bool {
    let edge = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    let bytes = a.as_bytes();
    (1..=24).contains(&bytes.len())
        && bytes.iter().all(|b| edge(b) || matches!(b, b'-' | b'.'))
        && bytes.first().is_some_and(edge)
        && bytes.last().is_some_and(edge)
        && !a.contains("..")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Models {
    models: Vec<Model>,
}

fn read_doc(text: &str) -> Result<ModelsDoc, ModelsError> {
    let doc: ModelsDoc =
        serde_json::from_str(text).map_err(|e| ModelsError::Parse(e.to_string()))?;
    if doc.schema_version != 1 {
        return Err(ModelsError::Invalid(format!(
            "schemaVersion is {}; this build reads 1",
            doc.schema_version
        )));
    }
    Ok(doc)
}

/// The other Regions of the rows (issue 1502): named once each, and none on a model that needs AWS data review.
fn check_more_regions(models: &[Model]) -> Result<(), ModelsError> {
    let invalid = |why: String| Err(ModelsError::Invalid(why));
    for m in models.iter().filter(|m| !m.more_regions.is_empty()) {
        // ham reads and switches the account's data retention mode in the stage's Region only.
        if m.requires_provider_sharing {
            return invalid(format!(
                "model {} needs AWS data review, so it has one Region and no moreRegions",
                m.id
            ));
        }
        let mut regions = vec![m.region.as_str()];
        for r in &m.more_regions {
            if r.region.trim().is_empty() || regions.contains(&r.region.as_str()) {
                return invalid(format!(
                    "model {}: moreRegions holds {:?}, a blank or repeated Region",
                    m.id, r.region
                ));
            }
            regions.push(&r.region);
        }
    }
    Ok(())
}

/// The other profiles of the rows, each a route of its own model with a smoke record: `seen`, the ids of the rows, with theirs.
fn check_alternate_routes<'a>(
    models: &'a [Model],
    seen: &[&'a str],
) -> Result<Vec<&'a str>, ModelsError> {
    let invalid = |why: String| Err(ModelsError::Invalid(why));
    let mut route_ids: Vec<&str> = seen.to_vec();
    for m in models {
        for a in &m.alternate_routes {
            if a.id.trim().is_empty() || a.id.chars().any(char::is_whitespace) {
                return invalid(format!(
                    "model {}: alternate route id {:?} must be non-empty with no whitespace",
                    m.id, a.id
                ));
            }
            if route_ids.contains(&a.id.as_str()) {
                return invalid(format!(
                    "model {}: alternate route {} repeats a model or another route",
                    m.id, a.id
                ));
            }
            route_ids.push(&a.id);
            if base_model(&a.id) != base_model(&m.id) {
                return invalid(format!(
                    "model {}: alternate route {} is another model, not another profile of this one",
                    m.id, a.id
                ));
            }
            if a.smoke_record_id.trim().is_empty() {
                return invalid(format!(
                    "model {}: alternate route {} has no passing smoke record, so it is never offered",
                    m.id, a.id
                ));
            }
            if a.region.trim().is_empty() {
                return invalid(format!(
                    "model {}: alternate route {} needs a Region",
                    m.id, a.id
                ));
            }
        }
    }
    Ok(route_ids)
}

impl Models {
    /// Parses and checks a `models.json` document and returns the default engine's list: the rows that name no engine or name the default one. The rows of another
    /// engine are the business of [`Catalog::parse`], which checks them; every caller that predates the engine dimension keeps the list it had.
    pub fn parse(text: &str) -> Result<Models, ModelsError> {
        let doc = read_doc(text)?;
        let rows = doc
            .models
            .into_iter()
            .filter(|m| m.engine == Engine::DEFAULT)
            .collect();
        Models::from_rows(rows)
    }

    /// The engine this list is for (that of its first row; the default engine for a list with none).
    pub fn engine(&self) -> Engine {
        self.models.first().map_or(Engine::DEFAULT, |m| m.engine)
    }

    /// Checks the rows of ONE engine: ids, windows, alternate routes, aliases, reasoning rows and the default.
    fn from_rows(rows: Vec<Model>) -> Result<Models, ModelsError> {
        let doc = ModelsDoc {
            schema_version: 1,
            about: None,
            models: rows,
        };
        if doc.models.is_empty() {
            return Err(ModelsError::Invalid("the file lists no models".into()));
        }
        let invalid = |m: String| Err(ModelsError::Invalid(m));
        // Issue 518: the reserved name is no id, alias or alternate route id of any list, in any case.
        for m in &doc.models {
            let names = std::iter::once(m.id.as_str())
                .chain(m.alias.as_deref())
                .chain(m.alternate_routes.iter().map(|a| a.id.as_str()));
            for name in names {
                if is_latest(name) {
                    return invalid(format!("model {}: {LATEST_RESERVED}", m.id));
                }
            }
        }
        let mut seen: Vec<&str> = Vec::new();
        for m in &doc.models {
            if m.id.trim().is_empty() || m.id.chars().any(char::is_whitespace) {
                return invalid(format!(
                    "model id {:?} must be non-empty with no whitespace",
                    m.id
                ));
            }
            if seen.contains(&m.id.as_str()) {
                return invalid(format!("model {} is listed twice", m.id));
            }
            seen.push(&m.id);
            if m.context_tokens == 0 {
                return invalid(format!(
                    "model {}: contextTokens must be the route's known window, not 0",
                    m.id
                ));
            }
            if m.max_output_tokens == 0 {
                return invalid(format!(
                    "model {}: maxOutputTokens must be at least 1",
                    m.id
                ));
            }
            if let Some(code) = m.tpm_quota_code.as_deref()
                && !valid_quota_code(code)
            {
                return invalid(format!(
                    "model {}: tpmQuotaCode {code:?} must be L- and 8 characters 0-9 and A-F (a Service Quotas code of service bedrock)",
                    m.id
                ));
            }
        }
        check_more_regions(&doc.models)?;
        let route_ids = check_alternate_routes(&doc.models, &seen)?;
        // Issue 277: the next vendor's model that a content filter step names is a row of this list and of another vendor.
        for m in &doc.models {
            let Some(next) = m.content_filter_next.as_deref() else {
                continue;
            };
            let Some(row) = doc.models.iter().find(|r| r.id == next) else {
                return invalid(format!(
                    "model {}: contentFilterNext {next:?} is no row of the same engine's list",
                    m.id
                ));
            };
            if row.vendor == m.vendor {
                return invalid(format!(
                    "model {}: contentFilterNext {next:?} is a row of the same vendor ({}); the step is to the next vendor's model",
                    m.id, m.vendor
                ));
            }
        }
        let mut aliases: Vec<&str> = Vec::new();
        for m in &doc.models {
            if let Some(a) = m.alias.as_deref() {
                if !valid_alias(a) {
                    return invalid(format!("model {}: alias {a:?} must be {ALIAS_RULE}", m.id));
                }
                if aliases.contains(&a) {
                    return invalid(format!("alias {a:?} is used by two models"));
                }
                // `find` reads an id before a name, so a name that is an id could never be typed; and an alternate route is no model a
                // run may name, so a name must not look like one.
                if route_ids.contains(&a) {
                    return invalid(format!(
                        "alias {a:?} of model {} is also a model id or an alternate route id",
                        m.id
                    ));
                }
                aliases.push(a);
            }
        }
        for m in &doc.models {
            let Some(r) = &m.reasoning else { continue };
            let bad = |why: &str| invalid(format!("model {}: reasoning {why}", m.id));
            if r.smoke_record_id.trim().is_empty() {
                return bad("needs the smokeRecordId of the live table it stands on");
            }
            if r.accepted.is_empty() {
                return bad("accepts no level");
            }
            for (i, level) in r.accepted.iter().enumerate() {
                if !REASONING_LEVELS.contains(&level.as_str()) {
                    return bad(&format!(
                        "lists {level:?}, which is not a launch level ({})",
                        REASONING_LEVELS.join(", ")
                    ));
                }
                if r.accepted[..i].contains(level) {
                    return bad(&format!("lists {level:?} twice"));
                }
            }
            if !r.accepted.contains(&r.default) {
                return bad(&format!(
                    "default {:?} is not one of the accepted levels ({})",
                    r.default,
                    r.accepted.join(", ")
                ));
            }
        }
        let defaults: Vec<&Model> = doc.models.iter().filter(|m| m.default).collect();
        // An engine that serves only some model families: every row, and every alias, of its list names one of them.
        if let Some(engine) = doc.models.first().map(|m| m.engine)
            && let Some(families) = crate::engines::models_only_of(engine.as_str())
        {
            let words = crate::engines::families_words(engine.as_str());
            let of_family = |vendor: &str, base: &str| {
                families
                    .iter()
                    .any(|(v, prefix)| vendor == *v && base.starts_with(prefix))
            };
            for m in &doc.models {
                let route_free = |id: &'_ str| -> String {
                    base_model(id.rsplit_once('/').map_or(id, |(_, rest)| rest)).to_string()
                };
                if !of_family(&m.vendor, &route_free(&m.id))
                    || !of_family(&m.vendor, &m.base_model_id)
                {
                    return invalid(format!(
                        "model {} of vendor {}: this engine serves {words}",
                        m.id, m.vendor
                    ));
                }
                if let Some(alias) = m.alias.as_deref()
                    && let Some(other) =
                        ALIAS_FAMILIES.iter().find(|(word, _)| alias.contains(word))
                    && !families.iter().any(|(v, _)| *v == other.1)
                {
                    return invalid(format!(
                        "model {}: the alias {alias:?} names a model of vendor {}; this engine serves {words}",
                        m.id, other.1
                    ));
                }
            }
        }
        // Issue 524: a row on the Mantle Responses route, and every row of an engine that runs only there,
        // names the Mantle route, so the session policy grants Mantle and agentd reads back the row's own id. After the family rule, whose
        // words name the models the engine serves.
        for m in &doc.models {
            if (m.protocol == Protocol::MantleResponses
                || crate::engines::mantle_only(m.engine.as_str()))
                && !names_mantle_route(&m.id)
            {
                return invalid(format!(
                    "model {} of engine {}: a row on the Mantle Responses route names it as {MANTLE_ROUTE_PREFIX}<base id> (such as {MANTLE_ROUTE_PREFIX}openai.gpt-6.2-sol), the form the session policy grants Mantle for",
                    m.id, m.engine
                ));
            }
        }
        if defaults.len() > 1 {
            return invalid("more than one model is marked default".into());
        }
        if let Some(d) = defaults.first() {
            if !d.selectable() {
                return invalid(format!(
                    "the default model {} has no passing smoke record",
                    d.id
                ));
            }
            if d.alias.is_none() {
                return invalid(format!("the default model {} needs an alias", d.id));
            }
            // Issue 1490: a run that names no model and did not agree to AWS data review starts on this row.
            if d.requires_provider_sharing {
                return invalid(format!(
                    "the default model {} has requiresProviderSharing, so a run that did not agree to AWS data review could not start on it",
                    d.id
                ));
            }
        }
        let with_review: Vec<&Model> = doc
            .models
            .iter()
            .filter(|m| m.default_with_review)
            .collect();
        if with_review.len() > 1 {
            return invalid("more than one model is marked defaultWithReview".into());
        }
        if let Some(m) = with_review.first() {
            let bad = |why: &str| {
                invalid(format!(
                    "model {} is marked defaultWithReview and {why}",
                    m.id
                ))
            };
            if !m.selectable() {
                return bad("has no passing smoke record");
            }
            if !m.requires_provider_sharing {
                return bad("does not have requiresProviderSharing");
            }
            if defaults.is_empty() {
                return bad("its engine has no default model");
            }
        }
        Ok(Models { models: doc.models })
    }

    /// Every listed model, in file order.
    pub fn models(&self) -> &[Model] {
        &self.models
    }

    /// The row marked `"default": true`.
    pub fn default_model(&self) -> Option<&Model> {
        self.models.iter().find(|m| m.default)
    }

    /// The row a typed `id` (exact) or `alias` (any case) names, selectable or not, after trimming white space.
    pub fn find(&self, input: &str) -> Option<&Model> {
        let t = input.trim();
        self.models.iter().find(|m| m.id == t).or_else(|| {
            self.models
                .iter()
                .find(|m| m.alias.as_deref() == Some(t.to_ascii_lowercase().as_str()))
        })
    }

    /// Issue 524: the row of the model whose id on the other route is `input`, the Converse id for a Mantle row and the Mantle id for a Converse one,
    /// so a saved `default_model` means the same model on every engine.
    pub fn find_other_route(&self, input: &str) -> Option<&Model> {
        let t = input.trim();
        self.models.iter().find(|m| {
            names_mantle_route(&m.id) != names_mantle_route(t)
                && harness_protocol::model_choice::same_model(&m.id, t)
        })
    }

    /// The row whose own route or one of whose alternate routes has exactly this id (a run that switched route ends on an alternate
    /// route, and the card names the model by its row).
    pub fn find_route(&self, id: &str) -> Option<&Model> {
        self.models
            .iter()
            .find(|m| m.id == id || m.alternate_routes.iter().any(|a| a.id == id))
    }

    /// The selectable model `id` names (an exact id: what a request carries).
    pub fn check(&self, id: &str) -> Result<&Model, ModelRefusal> {
        match self.models.iter().find(|m| m.id == id) {
            Some(m) if m.selectable() => Ok(m),
            Some(_) => Err(ModelRefusal::NotSmoked { id: id.to_string() }),
            None => Err(ModelRefusal::Unknown {
                id: id.to_string(),
                known: self
                    .models
                    .iter()
                    .filter(|m| m.selectable())
                    .map(|m| m.id.clone())
                    .collect(),
            }),
        }
    }

    /// Whether `level` (a launch level the user named in `reasoning.effort`) may be asked of the model `model_id` (an exact id). A model this list does
    /// not know is the business of [`Models::check`], so it passes here.
    pub fn check_reasoning(&self, model_id: &str, level: &str) -> Result<(), ReasoningRefusal> {
        let Some(m) = self.models.iter().find(|m| m.id == model_id) else {
            return Ok(());
        };
        match &m.reasoning {
            None => Err(ReasoningRefusal::NoRecord {
                model: m.id.clone(),
            }),
            Some(r) if r.accepted.iter().any(|a| a == level) => Ok(()),
            Some(r) => Err(ReasoningRefusal::NotAccepted {
                model: m.id.clone(),
                level: level.to_string(),
                accepted: r.accepted.clone(),
            }),
        }
    }

    /// The list as the server and `ham models --json` show it.
    pub fn list(&self) -> ModelList {
        ModelList {
            // The stage's own default engine (issue 1065) is the server's to add; a compiled-in list names none.
            default_engine: None,
            default: self
                .default_model()
                .map(|m| m.id.clone())
                .unwrap_or_default(),
            models: self
                .models
                .iter()
                .map(|m| ModelRow {
                    id: m.id.clone(),
                    name: m.name.clone(),
                    vendor: m.vendor.clone(),
                    alias: m.alias.clone(),
                    protocol: m.protocol,
                    region: m.region.clone(),
                    context_tokens: m.context_tokens,
                    max_output_tokens: m.max_output_tokens,
                    selectable: m.selectable(),
                    default: m.default,
                    default_with_review: m.default_with_review,
                    note: m.note.clone(),
                    // A row of the default engine names no engine, so the list of a build with only those rows is the list it always was.
                    engine: (m.engine != Engine::DEFAULT).then_some(m.engine),
                    requires_provider_sharing: m.requires_provider_sharing,
                    // Issue 1212: the stage adds the quota it read; the compiled list carries none, so `ham models --json` prints what it always printed.
                    tpm_quota: None,
                    more_regions: m
                        .more_regions
                        .iter()
                        .map(|r| ModelRegion {
                            region: r.region.clone(),
                            selectable: recorded(r.smoke_record_id.as_deref()),
                            tpm_quota: None,
                        })
                        .collect(),
                })
                .collect(),
        }
    }

    /// The routes agentd may switch to when the run's own route fails, in the order it tries them. Each model
    /// gives its own route followed by its other profiles:
    ///
    /// 1. the other profiles of the chosen model;
    /// 2. the other selectable models of the chosen model's vendor in file order, at most [`SAME_VENDOR_ROUTES_MAX`] routes;
    /// 3. the models of the other vendors in file order;
    /// 4. the routes of the chosen model's vendor that step 2 left out, while places are left.
    ///
    /// Never the chosen route, never a route twice, at most [`MAX_DIRECT_ROUTES`], and only routes with a passing smoke record. A model whose
    /// switch with the chosen model was not measured is left out with all its routes (`UNMEASURED_SWITCH_PAIRS`). File order is
    /// failover order, so a new model is appended to the list and never inserted: the lists of the models before it stay what they were.
    /// `chosen` is a model id or the id of one of its alternate routes; an unknown id has none. A model that needs
    /// AWS data review is left out; [`Models::failover_routes_for`] with sharing on includes it.
    pub fn failover_routes(&self, chosen: &str) -> Vec<DirectModelSpec> {
        self.failover_routes_for(chosen, false)
    }

    /// [`Models::failover_routes`] for a run whose request carries AWS data review `sharing`: a model whose row has
    /// `requires_provider_sharing` is a route only for a run that is on such a model itself and has sharing on. A run on a model that needs nothing never
    /// switches to one, whatever its setting says: it did not agree to AWS data review for that model. The chosen model's own other profiles need no agreement.
    pub fn failover_routes_for(&self, chosen: &str, sharing: bool) -> Vec<DirectModelSpec> {
        self.failover_routes_in(chosen, sharing, None)
    }

    /// [`Models::failover_routes_for`] of a run in the Region `named`, else the first of the chosen model's row: a run stays in its Region (issue 1502), so
    /// every route is one there.
    fn failover_routes_in(
        &self,
        chosen: &str,
        sharing: bool,
        named: Option<&str>,
    ) -> Vec<DirectModelSpec> {
        let Some(home) = self
            .models
            .iter()
            .find(|m| m.id == chosen || m.alternate_routes.iter().any(|a| a.id == chosen))
        else {
            return Vec::new();
        };
        let region = named.unwrap_or(&home.region);
        let allow_sharing = sharing && home.requires_provider_sharing;
        let others: Vec<&Model> = self
            .models
            .iter()
            .filter(|m| {
                m.id != home.id
                    && m.selectable()
                    && (allow_sharing || !m.requires_provider_sharing)
                    && !switch_unmeasured(&home.id, &m.id)
            })
            .collect();
        // The home's vendor in file order. What goes past the bound waits until the other vendors have had their places.
        let mut own_vendor: Vec<DirectModelSpec> = others
            .iter()
            .filter(|m| m.vendor == home.vendor)
            .flat_map(|m| routes_in(m, region))
            .collect();
        let left_out = own_vendor.split_off(own_vendor.len().min(SAME_VENDOR_ROUTES_MAX));
        let other_vendors = others
            .iter()
            .filter(|m| m.vendor != home.vendor)
            .flat_map(|m| routes_in(m, region));
        let mut out: Vec<DirectModelSpec> = Vec::new();
        for spec in routes_in(home, region)
            .into_iter()
            .chain(own_vendor)
            .chain(other_vendors)
            .chain(left_out)
        {
            if spec.id != chosen && !out.iter().any(|r| r.id == spec.id) {
                out.push(spec);
            }
        }
        out.truncate(MAX_DIRECT_ROUTES);
        out
    }

    /// Issue 277: the chain of a run on `chosen`: the models it moves to, in this order, when the provider's content filter blocked its model and
    /// every other model of that vendor the run may use. It follows `content_filter_next` from the chosen model's row. A name is skipped, and the
    /// walk goes on from it, when its row is not selectable, needs AWS data review the run may not use (the rule of
    /// [`Models::failover_routes_for`]), or forms an unmeasured pair with the chosen model or an earlier member ([`UNMEASURED_SWITCH_PAIRS`]).
    /// The walk ends at a vendor the chain already holds (the chosen model's own included), at a row with no name, and at a name that is no
    /// row. Each step also names the routes of the run's failover list that the session leaves out once it is on the member (they are the
    /// routes of a model whose switch with the member was not measured). `chosen` is a model id or the id of one of its alternate routes; an
    /// unknown id has no chain.
    pub fn content_filter_chain_for(&self, chosen: &str, sharing: bool) -> Vec<ChainStep> {
        self.content_filter_chain_in(chosen, sharing, None)
    }

    /// [`Models::content_filter_chain_for`] of a run in the Region `named`, else the first of the chosen model's row (issue 1502): a row with no route there
    /// is skipped as one that is not selectable.
    fn content_filter_chain_in(
        &self,
        chosen: &str,
        sharing: bool,
        named: Option<&str>,
    ) -> Vec<ChainStep> {
        let Some(home) = self
            .models
            .iter()
            .find(|m| m.id == chosen || m.alternate_routes.iter().any(|a| a.id == chosen))
        else {
            return Vec::new();
        };
        let allow_sharing = sharing && home.requires_provider_sharing;
        let region = named.unwrap_or(&home.region);
        let failover = self.failover_routes_in(chosen, sharing, named);
        let mut vendors: Vec<&str> = vec![home.vendor.as_str()];
        let mut held: Vec<&Model> = vec![home];
        let mut out: Vec<ChainStep> = Vec::new();
        let mut at = home;
        // At most one step for each row: the vendor rule ends a walk sooner, and this bound ends one that a catalog of a test makes cycle.
        for _ in 0..self.models.len() {
            let Some(next) = at
                .content_filter_next
                .as_deref()
                .and_then(|id| self.models.iter().find(|m| m.id == id))
            else {
                break;
            };
            if vendors.contains(&next.vendor.as_str()) {
                break;
            }
            at = next;
            let routes = routes_in(next, region);
            let usable = !routes.is_empty()
                && (allow_sharing || !next.requires_provider_sharing)
                && !held.iter().any(|h| switch_unmeasured(&h.id, &next.id));
            if !usable {
                continue;
            }
            vendors.push(next.vendor.as_str());
            held.push(next);
            let leaves_out = failover
                .iter()
                .filter(|r| {
                    self.find_route(&r.id)
                        .is_some_and(|m| switch_unmeasured(&m.id, &next.id))
                })
                .map(|r| r.id.clone())
                .collect();
            out.push(ChainStep {
                model_id: next.id.clone(),
                routes,
                leaves_out,
            });
        }
        out
    }

    /// The selectable models as `alias = id` words, for an error message.
    pub fn choices(&self) -> Vec<String> {
        self.models
            .iter()
            .filter(|m| m.selectable())
            .map(|m| match &m.alias {
                Some(a) => format!("{a} = {}", m.id),
                None => m.id.clone(),
            })
            .collect()
    }
}

/// Issue 277: one model of the chain of a run ([`Models::content_filter_chain_for`]): its routes, in the order the session may take them
/// (its own route, then its other profiles), and the ids of the routes of the run's failover list that the session leaves out once it
/// is on this model, because the switch between their model and this one was not measured ([`UNMEASURED_SWITCH_PAIRS`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainStep {
    pub model_id: String,
    pub routes: Vec<DirectModelSpec>,
    pub leaves_out: Vec<String>,
}

/// The model list of every engine: one [`Models`] list for each engine that has rows in `models.json`, the default engine first. An (engine, model) pair is
/// selectable only when the engine's own list has a row for the model with a passing smoke record ([`Catalog::check`]). The lists are independent:
/// ids, aliases, the default and the failover routes of one engine never mix with another's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Catalog {
    /// The default engine's list first, then the other engines in the order their first row appears in the file.
    lists: Vec<Models>,
}

impl Catalog {
    /// Parses and checks a `models.json` document: the rows are grouped by `engine` (the default engine when absent) and each group is checked as a list.
    pub fn parse(text: &str) -> Result<Catalog, ModelsError> {
        let doc = read_doc(text)?;
        let mut order: Vec<Engine> = vec![Engine::DEFAULT];
        for m in &doc.models {
            if !order.contains(&m.engine) {
                order.push(m.engine);
            }
        }
        let mut lists = Vec::new();
        for engine in order {
            let rows: Vec<Model> = doc
                .models
                .iter()
                .filter(|m| m.engine == engine)
                .cloned()
                .collect();
            let list =
                Models::from_rows(rows).map_err(|e| match (engine == Engine::DEFAULT, e) {
                    (true, e) => e,
                    (false, ModelsError::Invalid(m) | ModelsError::Parse(m)) => {
                        ModelsError::Invalid(format!("engine {engine}: {m}"))
                    }
                })?;
            lists.push(list);
        }
        // A model that needs AWS data review needs it on every engine that lists it: the agreement is about the model and not about the
        // engine, so a row that leaves the mark off would let a request for the same model on another engine skip it. The list is refused when two rows of one
        // model disagree.
        for (i, a) in lists.iter().enumerate() {
            for m in a.models() {
                for b in lists.iter().skip(i + 1) {
                    if let Some(twin) = b.models().iter().find(|t| t.id == m.id)
                        && twin.requires_provider_sharing != m.requires_provider_sharing
                    {
                        return Err(ModelsError::Invalid(format!(
                            "model {}: requiresProviderSharing is {} on engine {} and {} on engine {}; a model that needs AWS data review needs it on every engine",
                            m.id,
                            m.requires_provider_sharing,
                            a.engine(),
                            twin.requires_provider_sharing,
                            b.engine()
                        )));
                    }
                    // Issue 1212: the quota code is the route's, and both rows name the same route, so the stage reads one quota for the model whatever
                    // the engine.
                    if let Some(twin) = b.models().iter().find(|t| t.id == m.id)
                        && twin.tpm_quota_code != m.tpm_quota_code
                    {
                        let show =
                            |c: &Option<String>| c.clone().unwrap_or_else(|| "absent".into());
                        return Err(ModelsError::Invalid(format!(
                            "model {}: tpmQuotaCode is {} on engine {} and {} on engine {}; both rows name one route, so they name one quota",
                            m.id,
                            show(&m.tpm_quota_code),
                            a.engine(),
                            show(&twin.tpm_quota_code),
                            b.engine()
                        )));
                    }
                }
            }
        }
        Ok(Catalog { lists })
    }

    /// Every engine that has rows, the default engine first.
    pub fn engines(&self) -> Vec<Engine> {
        self.lists.iter().map(Models::engine).collect()
    }

    /// The list of one engine; `None` for an engine with no rows.
    pub fn for_engine(&self, engine: Engine) -> Option<&Models> {
        self.lists.iter().find(|l| l.engine() == engine)
    }

    /// The row of the model `id` in any engine's list when it needs AWS data review. A resume or a retry starts a stored request,
    /// of which the client knows the model id alone.
    pub fn sharing_row(&self, id: &str) -> Option<&Model> {
        self.lists
            .iter()
            .flat_map(|l| l.models().iter())
            .find(|m| m.id == id && m.requires_provider_sharing)
    }

    /// The default engine's list: what every caller that predates the engine dimension reads.
    pub fn default_list(&self) -> &Models {
        &self.lists[0]
    }

    /// The selectable model `id` names for `engine` (an exact id: what a request carries). A pair is accepted only with a row of that engine that has a
    /// passing smoke record. For the default engine the answer and the words are those of [`Models::check`].
    pub fn check(&self, engine: Engine, id: &str) -> Result<&Model, ModelRefusal> {
        if engine == Engine::DEFAULT {
            return self.default_list().check(id);
        }
        let own = self.for_engine(engine);
        if let Some(m) = own.and_then(|l| l.models().iter().find(|m| m.id == id)) {
            if m.selectable() {
                return Ok(m);
            }
            return Err(ModelRefusal::NotSmokedForEngine {
                engine: engine.to_string(),
                id: id.to_string(),
            });
        }
        let listed_elsewhere = self
            .lists
            .iter()
            .any(|l| l.models().iter().any(|m| m.id == id));
        let known: Vec<String> = own
            .map(|l| {
                l.models()
                    .iter()
                    .filter(|m| m.selectable())
                    .map(|m| m.id.clone())
                    .collect()
            })
            .unwrap_or_default();
        if listed_elsewhere || known.is_empty() {
            Err(ModelRefusal::NotSmokedForEngine {
                engine: engine.to_string(),
                id: id.to_string(),
            })
        } else {
            Err(ModelRefusal::UnknownForEngine {
                engine: engine.to_string(),
                id: id.to_string(),
                known,
            })
        }
    }

    /// The list as the server and `ham models --json` show it: the rows of the default engine as ever, then the rows of the other engines, each naming its engine.
    /// `default` is the default engine's default model; the default model of another engine is the row of that engine marked `default`.
    pub fn list(&self) -> ModelList {
        let mut out = self.default_list().list();
        for l in self.lists.iter().skip(1) {
            out.models.extend(l.list().models);
        }
        out
    }

    /// The routes agentd may switch to when the run's own route fails, for a run of `engine` whose request carries AWS data review `sharing`:
    /// [`Models::failover_routes_for`] of that engine's list, so a switch never goes to a pair that engine has no smoke record for, and a model that
    /// needs sharing is a route only for a run that is on such a model itself and has sharing on. Empty for an engine with no rows.
    pub fn failover_routes_for(
        &self,
        engine: Engine,
        chosen: &str,
        sharing: bool,
    ) -> Vec<DirectModelSpec> {
        self.for_engine(engine)
            .map(|l| l.failover_routes_for(chosen, sharing))
            .unwrap_or_default()
    }
}

impl Catalog {
    /// The failover routes of the run `r` starts ([`Catalog::failover_routes_for`]), all in the Region of the run (issue 1502).
    pub fn failover_of(&self, r: &StartDirectRunRequest) -> Vec<DirectModelSpec> {
        let sharing = r.provider_sharing == Some(true);
        self.for_engine(Engine::or_default(r.engine))
            .map(|l| l.failover_routes_in(&r.model, sharing, r.model_region.as_deref()))
            .unwrap_or_default()
    }

    /// The chain of vendors of the run `r` starts ([`Catalog::content_filter_chain_for`]), all in the Region of the run (issue 1502).
    pub fn content_filter_chain_of(&self, r: &StartDirectRunRequest) -> Vec<ChainStep> {
        let sharing = r.provider_sharing == Some(true);
        self.for_engine(Engine::or_default(r.engine))
            .map(|l| l.content_filter_chain_in(&r.model, sharing, r.model_region.as_deref()))
            .unwrap_or_default()
    }

    /// Whether `id` is a route of `engine` in `region` (issue 1502); `None` for a model that engine does not list.
    pub fn has_route_in(&self, engine: Engine, id: &str, region: &str) -> Option<bool> {
        let row = self.for_engine(engine)?.find_route(id)?;
        Some(routes_in(row, region).iter().any(|r| r.id == id))
    }

    /// Issue 1502: the sentence that refuses `asked` to a run of `engine` on `own` in the Region `region` (`None`: the first of its row), whose approved
    /// list is `allowed`: it is no route of the run. `None`: the run can switch to it. The stage and `ham` both say it.
    pub fn switch_refusal(
        &self,
        engine: Engine,
        (own, region): (&str, Option<&str>),
        sharing: bool,
        allowed: &[String],
        asked: &str,
    ) -> Option<String> {
        let list = self.for_engine(engine);
        let others = list.map(|l| l.failover_routes_in(own, sharing, region));
        let routes: Vec<String> = std::iter::once(own.to_string())
            .chain(others.unwrap_or_default().into_iter().map(|m| m.id))
            .filter(|m| allows(allowed, m))
            .collect();
        if routes.iter().any(|id| id == asked) {
            return None;
        }
        let first = || Some(list?.find_route(own)?.region.as_str());
        let region = region.or_else(first).unwrap_or("its Region");
        Some(not_a_route_in_sentence(asked, region, &routes))
    }

    /// Issue 277: the chain of a run of `engine` on `chosen` ([`Models::content_filter_chain_for`] of that engine's list): the chain never mixes the
    /// rows of two engines. Empty for an engine with no rows.
    pub fn content_filter_chain_for(
        &self,
        engine: Engine,
        chosen: &str,
        sharing: bool,
    ) -> Vec<ChainStep> {
        self.for_engine(engine)
            .map(|l| l.content_filter_chain_for(chosen, sharing))
            .unwrap_or_default()
    }
}

/// The lists this build ships (`engine/catalog/models.json`, compiled in).
pub fn builtin_catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        // The file is committed and `tests/models.rs` parses it, so a failure here is a build defect.
        Catalog::parse(MODELS_JSON)
            .unwrap_or_else(|e| panic!("the committed engine/catalog/models.json is unusable: {e}"))
    })
}

/// The default engine's list this build ships (`engine/catalog/models.json`, compiled in).
pub fn builtin() -> &'static Models {
    builtin_catalog().default_list()
}

/// The list of its own in which a run on the engine `id` finds its model: that of an engine that serves only some
/// models. `None` for the others, whose models are found in [`builtin`].
pub fn own_list(id: &str) -> Option<&'static Models> {
    crate::engines::models_only_of(id)?;
    builtin_catalog().for_engine(Engine::new(id).ok()?)
}

/// The row of `model` on `engine`: each engine has smoke records of its own, so its row may offer other Regions (issue 1502). `model` itself when the
/// engine lists no such model, and for the default engine, whose list it comes from.
pub fn row_on(engine: Engine, model: &Model) -> &Model {
    Some(engine)
        .filter(|e| *e != Engine::DEFAULT)
        .and_then(|e| builtin_catalog().for_engine(e))
        .and_then(|l| l.models().iter().find(|m| m.id == model.id))
        .unwrap_or(model)
}

/// Which layer a chosen model came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelSource {
    Flag,
    Env,
    Config,
    BuiltIn,
    /// A value typed to `ham config set default_model`, which is checked before it is stored.
    Given,
    /// The stage's own default model (`GET /v1/direct/models`, issue 1065), when it is not this build's own default.
    Stage,
    /// Issue 1490: the stage's default for a run that agrees to AWS data review (`defaultWithReview`).
    Review,
    /// Issue 1490: the model of the run a follow-up continues.
    Continued,
}

impl ModelSource {
    /// Whether nobody named the model: this build's default, the stage's, or the one of a run that agrees to AWS data review (issue 1490).
    pub fn is_default(self) -> bool {
        matches!(
            self,
            ModelSource::BuiltIn | ModelSource::Stage | ModelSource::Review
        )
    }

    /// What the user set (shown in `ham models`, in errors and in the composer).
    pub fn label(self) -> &'static str {
        match self {
            ModelSource::Flag => "--model",
            ModelSource::Env => "HAMH_MODEL",
            ModelSource::Config => "config default_model",
            ModelSource::BuiltIn => "built-in default",
            ModelSource::Given => "the value given",
            ModelSource::Stage => "stage default",
            ModelSource::Review => "default with AWS data review",
            ModelSource::Continued => "the run it continues",
        }
    }

    /// ` (from <label>)` for an error text; nothing for a value just typed to `ham config set`.
    fn origin_text(self) -> String {
        match self {
            ModelSource::Given => String::new(),
            other => format!(" (from {})", other.label()),
        }
    }

    /// How to fix a wrong value from this source (empty for the built-in default, which cannot be wrong).
    pub fn fix_hint(self) -> &'static str {
        match self {
            ModelSource::Flag => "",
            ModelSource::Env => "; unset HAMH_MODEL, or set it to one of these",
            ModelSource::Config => {
                "; fix it with ham config set default_model <alias>, or remove it with ham config unset default_model"
            }
            ModelSource::Stage => {
                "; this ham does not list the stage's default model: run ham update, or choose a model with --model or ham config set default_model <alias>"
            }
            ModelSource::Continued => "; name the model of the new run with --model",
            ModelSource::BuiltIn | ModelSource::Given | ModelSource::Review => "",
        }
    }
}

/// The two weaker layers, read by the caller (`ham` reads `HAMH_MODEL` and `config.toml`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelPrefs {
    /// `HAMH_MODEL`.
    pub env: Option<String>,
    /// `default_model` of `config.toml`.
    pub config: Option<String>,
}

/// The model a run uses and where the choice came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resolved<'a> {
    pub model: &'a Model,
    pub source: ModelSource,
}

/// Why no model could be chosen.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ModelError {
    #[error("{} needs a model id or alias (ham models lists them)", from.label())]
    Empty { from: ModelSource },
    #[error("unknown model {input:?}{}; choose one of: {}{}", from.origin_text(), known.join(", "), from.fix_hint())]
    Unknown {
        input: String,
        from: ModelSource,
        known: Vec<String>,
    },
    #[error("model {input:?}{} is listed as {id} but has no passing smoke record, so it is not selectable yet{}", from.origin_text(), from.fix_hint())]
    NotSmoked {
        input: String,
        from: ModelSource,
        id: String,
    },
    #[error("the model list names no default model")]
    NoDefault,
    /// The chosen model needs AWS data review and the run has it off.
    #[error(transparent)]
    NeedsSharing(#[from] SharingRefusal),
    /// Issue 1281: the chosen model is not on the run's approved list (`run.allowed_models`): the sentence the stage refuses it with.
    #[error("{sentence}")]
    NotAllowed { sentence: String },
    /// Issue 1502: the chosen model has no passing smoke record in the Region the run names.
    #[error(transparent)]
    Region(RegionRefusal),
}

/// The model for a run: `flag` (an explicit `--model` value, even an empty one), else `prefs.env`, else `prefs.config`, else the
/// list's default. See the module text for the order.
pub fn resolve<'a>(
    models: &'a Models,
    flag: Option<&str>,
    prefs: &ModelPrefs,
) -> Result<Resolved<'a>, ModelError> {
    let blank = |s: &&String| !s.trim().is_empty();
    let (input, source) = if let Some(f) = flag {
        (f.to_string(), ModelSource::Flag)
    } else if let Some(e) = prefs.env.as_ref().filter(blank) {
        (e.clone(), ModelSource::Env)
    } else if let Some(c) = prefs.config.as_ref().filter(blank) {
        (c.clone(), ModelSource::Config)
    } else {
        let model = models.default_model().ok_or(ModelError::NoDefault)?;
        return Ok(Resolved {
            model,
            source: ModelSource::BuiltIn,
        });
    };
    lookup(models, input, source)
}

/// Whether nothing the user set chooses the model: no `--model`, and `HAMH_MODEL` and `default_model` unset or blank; or the strongest set value is
/// [`LATEST`], which names the default path. Only then does the stage's own default model decide (issue 1065), and only then does `ham`
/// ask the stage for it before a start.
pub fn wants_stage_default(flag: Option<&str>, prefs: &ModelPrefs) -> bool {
    strongest_set(flag, prefs).is_none_or(|s| is_latest(&s))
}

/// Issue 518: whether the strongest set layer (`--model`, else a non-blank `HAMH_MODEL`, else a non-blank `default_model`) names [`LATEST`].
pub fn names_latest(flag: Option<&str>, prefs: &ModelPrefs) -> bool {
    strongest_set(flag, prefs).is_some_and(|s| is_latest(&s))
}

/// The value of the strongest layer that is set: `--model` (even an empty one), else a non-blank `HAMH_MODEL`, else a non-blank `default_model`.
fn strongest_set(flag: Option<&str>, prefs: &ModelPrefs) -> Option<String> {
    let set = |v: &Option<String>| v.as_ref().filter(|s| !s.trim().is_empty()).cloned();
    flag.map(str::to_string)
        .or_else(|| set(&prefs.env))
        .or_else(|| set(&prefs.config))
}

/// [`resolve`] with the stage's own default model (`stage`, the `default` of `GET /v1/direct/models`; issue 1065) as the layer after `default_model`
/// and before the built-in default. A stage default that is this build's own default is the built-in default. One this build does not list, or lists
/// without a passing smoke record, is an error that names the stage and `ham update`: a run never starts on a model the stage did not choose.
pub fn resolve_with_stage<'a>(
    models: &'a Models,
    flag: Option<&str>,
    prefs: &ModelPrefs,
    stage: Option<&str>,
) -> Result<Resolved<'a>, ModelError> {
    let own = models.default_model().map(|m| m.id.as_str());
    match stage
        .map(str::trim)
        .filter(|s| !s.is_empty() && Some(*s) != own)
    {
        Some(s) if wants_stage_default(flag, prefs) => {
            lookup(models, s.to_string(), ModelSource::Stage)
        }
        _ => resolve(models, flag, prefs),
    }
}

/// `value` as typed to `ham config set default_model`: the same lookup, with no layer to blame.
pub fn resolve_given<'a>(models: &'a Models, value: &str) -> Result<Resolved<'a>, ModelError> {
    lookup(models, value.to_string(), ModelSource::Given)
}

/// The stage's own default model of each engine, as `GET /v1/direct/models`
/// serves them: the default engine's is the list's `default`; another engine's is the row of that engine the list marks `default`. A stage
/// that chose nothing for an engine marks that engine's own default, which [`resolve_with_stage`] counts as the built-in default.
///
/// Issue 1490: it also holds the row of each engine the list marks `defaultWithReview`, which [`choose`] takes for a run that agrees to AWS data
/// review. A list without the mark (an older stage, an engine whose default the operator chose) gives none.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StageModels {
    models: Vec<(Engine, String)>,
    with_review: Vec<(Engine, String)>,
}

impl StageModels {
    /// The default model of each engine in a list a stage served.
    pub fn of_list(list: &ModelList) -> Self {
        let mut out = Self::of_default_engine(Some(&list.default));
        for row in list.models.iter().filter(|r| r.default) {
            if let Some(engine) = row.engine.filter(|e| *e != Engine::DEFAULT)
                && out.for_engine(engine).is_none()
            {
                out.models.push((engine, row.id.clone()));
            }
        }
        for row in list.models.iter().filter(|r| r.default_with_review) {
            let engine = Engine::or_default(row.engine);
            if out.with_review.iter().all(|(e, _)| *e != engine) {
                out.with_review.push((engine, row.id.clone()));
            }
        }
        out
    }

    /// Issue 1490: the row of this build that a run on `engine` uses when it names no model and agrees to AWS data review: the one the stage's list
    /// marks, when this build lists it for the engine as a selectable model that needs the review. `None` for every other list.
    pub fn with_review(&self, engine: Engine) -> Option<&'static Model> {
        let (_, id) = self.with_review.iter().find(|(e, _)| *e == engine)?;
        builtin_catalog()
            .for_engine(engine)?
            .models()
            .iter()
            .find(|m| m.id == *id && m.selectable() && m.requires_provider_sharing)
    }

    /// The stage's default model of the default engine alone (`None` or blank: none), as a caller that read only `default` holds it.
    pub fn of_default_engine(id: Option<&str>) -> Self {
        let mut out = Self::default();
        out.set(Engine::DEFAULT, id);
        out
    }

    /// The stage's default model of `engine`, when the stage served one.
    pub fn for_engine(&self, engine: Engine) -> Option<&str> {
        self.models
            .iter()
            .find(|(e, _)| *e == engine)
            .map(|(_, id)| id.as_str())
    }

    /// Sets (a blank or `None` id removes) the stage's default model of `engine`.
    pub fn set(&mut self, engine: Engine, id: Option<&str>) {
        self.models.retain(|(e, _)| *e != engine);
        if let Some(id) = id.map(str::trim).filter(|s| !s.is_empty()) {
            self.models.push((engine, id.to_string()));
        }
    }
}

/// [`resolve_with_stage`] for a run on `engine`: the stage's default model of that engine (`stage`) is the layer after
/// `default_model`. For the default engine the lookup is in `models`, as ever; for another engine it is in that engine's list of this build, so a
/// stage default this ham does not list for the engine is an error that names the stage and `ham update`. With no stage default for the engine,
/// or a layer above it set, the choice is [`resolve`] over `models`, as it was before the setting existed.
pub fn resolve_on_engine<'a>(
    models: &'a Models,
    engine: Engine,
    flag: Option<&str>,
    prefs: &ModelPrefs,
    stage: &StageModels,
) -> Result<Resolved<'a>, ModelError> {
    if engine == Engine::DEFAULT {
        return resolve_with_stage(models, flag, prefs, stage.for_engine(engine));
    }
    match (
        stage.for_engine(engine),
        builtin_catalog().for_engine(engine),
    ) {
        (Some(id), Some(list)) if wants_stage_default(flag, prefs) => {
            resolve_with_stage(list, flag, prefs, Some(id))
        }
        _ => resolve(models, flag, prefs),
    }
}

/// Issue 1490: the model of a run on `engine`, for every place that starts one or names the model it would use (the start and its check, the New run
/// form, `ham models`, `ham config`, `ham doctor`). Where the default path decides ([`wants_stage_default`]) and the run `agrees` to AWS data
/// review, it is the row the stage's list marks for such a run ([`StageModels::with_review`]); else it is [`resolve_on_engine`]. A list that was
/// not read marks no row, so the choice is then this build's own default.
pub fn choose<'a>(
    models: &'a Models,
    engine: Engine,
    flag: Option<&str>,
    prefs: &ModelPrefs,
    stage: &StageModels,
    agrees: bool,
) -> Result<Resolved<'a>, ModelError> {
    if agrees
        && wants_stage_default(flag, prefs)
        && let Some(model) = stage.with_review(engine)
    {
        return Ok(Resolved {
            model,
            source: ModelSource::Review,
        });
    }
    resolve_on_engine(models, engine, flag, prefs, stage)
}

/// [`choose`] for a run on `engine`, in that engine's own list when it has one ([`own_list`]) and else in `models`. Issue 524: a model that `HAMH_MODEL`
/// or `default_model` names, another engine lists and the own list does not hold gives way to that list's default row; the second value is then the layer and the model it
/// named. A model of `flag` never gives way.
pub fn choose_for_run<'a>(
    models: &'a Models,
    engine: Engine,
    flag: Option<&str>,
    prefs: &ModelPrefs,
    stage: &StageModels,
    agrees: bool,
) -> Result<(Resolved<'a>, Option<(ModelSource, String)>), ModelError> {
    let own = own_list(engine.as_str());
    let chosen = choose(own.unwrap_or(models), engine, flag, prefs, stage, agrees);
    match (own, chosen) {
        (Some(own), Err(ModelError::Unknown { input, from, .. }))
            if matches!(from, ModelSource::Env | ModelSource::Config)
                && (lookup(models, input.clone(), from).is_ok()
                    || lookup(builtin(), input.clone(), from).is_ok()) =>
        {
            let model = own.default_model().ok_or(ModelError::NoDefault)?;
            let source = ModelSource::BuiltIn;
            Ok((Resolved { model, source }, Some((from, input))))
        }
        (_, chosen) => chosen.map(|r| (r, None)),
    }
}

/// Issue 1490: the line of a run on the default model `chosen` that did not agree to AWS data review, when the agreement would have given the row
/// the stage marks for such a run: it names both models and the setting. `None` when the stage marks no row this build lists, or when the user's
/// approved list (`allowed`) leaves that row out. The caller asks only where the default path decided and the run left the agreement to the file.
pub fn review_hint(
    engine: Engine,
    chosen: &Model,
    stage: &StageModels,
    allowed: &[String],
) -> Option<String> {
    let other = stage.with_review(engine)?;
    (other.id != chosen.id && harness_protocol::model_choice::allows(allowed, &other.id)).then(|| {
        format!(
            "This run uses {}. With AWS data review on, runs without a model use {}: ham config set run.provider_sharing on",
            chosen.name, other.name
        )
    })
}

/// Issue 1490: the row `id` names in the list of `engine`, for a follow-up that keeps the model of the run it continues. An id this build does not
/// list is an error that names that run and `--model`: the model is never changed in silence.
pub fn resolve_continued(engine: Engine, id: &str) -> Result<Resolved<'static>, ModelError> {
    let models = builtin_catalog().for_engine(engine).unwrap_or_else(builtin);
    // A run that switched to another profile of its model names that route: the model is the row's.
    let id = models.find_route(id.trim()).map_or(id, |m| m.id.as_str());
    lookup(models, id.to_string(), ModelSource::Continued)
}

/// The selection behind [`resolve`], [`resolve_with_stage`], [`resolve_on_engine`] and [`resolve_given`]: an id or an alias of `models`, or [`LATEST`],
/// which is the list's default row.
fn lookup<'a>(
    models: &'a Models,
    input: String,
    source: ModelSource,
) -> Result<Resolved<'a>, ModelError> {
    if input.trim().is_empty() {
        return Err(ModelError::Empty { from: source });
    }
    let found = if is_latest(&input) {
        Some(models.default_model().ok_or(ModelError::NoDefault)?)
    } else {
        models
            .find(&input)
            .or_else(|| models.find_other_route(&input))
    };
    match found {
        Some(model) if model.selectable() => Ok(Resolved { model, source }),
        Some(model) => Err(ModelError::NotSmoked {
            input,
            from: source,
            id: model.id.clone(),
        }),
        None => Err(ModelError::Unknown {
            input,
            from: source,
            known: models.choices(),
        }),
    }
}

/// The narrowest the name column of `ham models` is: the width it has always had. A name may be longer than that since a name can carry a
/// version ([`ALIAS_RULE`] allows 24 characters).
pub const ALIAS_COLUMN_MIN: usize = 7;

/// The width of the name column for `list`: its longest name, never less than [`ALIAS_COLUMN_MIN`]. A list of short names prints as it always
/// did, and a longer name keeps every column of the table in line.
fn alias_column(list: &ModelList) -> usize {
    list.models
        .iter()
        .filter_map(|m| m.alias.as_deref())
        .map(|a| a.chars().count())
        .max()
        .unwrap_or(0)
        .max(ALIAS_COLUMN_MIN)
}

/// The engine column of a list whose rows belong to more than one engine: its width, never less than the
/// header word. `None` for a list of one engine, which prints without the column as it always did.
fn engine_column(list: &ModelList) -> Option<usize> {
    let engines: Vec<Engine> = list
        .models
        .iter()
        .map(|m| Engine::or_default(m.engine))
        .collect();
    let first = *engines.first()?;
    engines.iter().any(|e| *e != first).then(|| {
        engines
            .iter()
            .map(|e| e.display_name().chars().count())
            .max()
            .unwrap_or(0)
            .max("engine".len())
    })
}

/// The text of `ham models`: one line per model with its alias, id, name, window and notes, the default marked, the model the
/// next run uses marked with `*` (`selected` is its id and where the choice came from), and the ways to change the choice. A list whose rows
/// belong to more than one engine (the list a stage serves) gets an engine column first and names the engine on each line under `Notes:`.
/// The next run is one of `engine`: the same model id can have one row for each engine, so the mark stands only on that engine's.
pub fn render_models_with(
    list: &ModelList,
    selected: Option<(&str, ModelSource)>,
    engine: Engine,
) -> String {
    let width = alias_column(list);
    let engines = engine_column(list);
    let lead = |row: &ModelRow| match engines {
        Some(w) => format!("{:<w$} ", Engine::or_default(row.engine).display_name()),
        None => String::new(),
    };
    let head = engines.map_or(String::new(), |w| format!("{:<w$} ", "engine"));
    let mut out = format!(
        "  {head}{:<width$} {:<35} {:<19} context  notes\n",
        "alias", "model id", "name"
    );
    let chosen = |m: &ModelRow| {
        matches!(selected, Some((id, _)) if id == m.id) && Engine::or_default(m.engine) == engine
    };
    // Issue 1332: a row of an engine a person cannot choose is listed with its engine and says only that it is not available:
    // no `default`, no `next run`, no `*`, no pending words, so the table offers it as no row to pick.
    let offered =
        |m: &ModelRow| crate::engines::is_available(Engine::or_default(m.engine).as_str());
    for m in &list.models {
        let mut notes: Vec<String> = Vec::new();
        if !offered(m) {
            out.push_str(&format!(
                "  {}{:<width$} {:<35} {:<19} {:>8}  {}\n",
                lead(m),
                m.alias.as_deref().unwrap_or("-"),
                m.id,
                m.name,
                m.context_tokens,
                crate::engines::NOT_AVAILABLE
            ));
            continue;
        }
        if m.default {
            notes.push("default".into());
        }
        if m.default_with_review {
            notes.push(ModelSource::Review.label().into());
        }
        if let Some((_, source)) = selected
            && chosen(m)
        {
            notes.push(format!("next run ({})", source.label()));
        }
        if m.requires_provider_sharing {
            notes.push("needs AWS data review".into());
        }
        if !m.selectable {
            notes.push("pending: no passing smoke record, not selectable".into());
        }
        // Issue 1212: the stage read the model's tokens-per-minute quota in its own account and it is 0, so a run on it is refused.
        if let Some(q) = m.zero_everywhere() {
            notes.push(format!(
                "cannot run on this stage: tokens-per-minute quota {} is 0 in account {} ({})",
                q.code, q.account, q.region
            ));
        }
        let mark = if chosen(m) { '*' } else { ' ' };
        out.push_str(&format!(
            "{mark} {}{:<width$} {:<35} {:<19} {:>8}  {}\n",
            lead(m),
            m.alias.as_deref().unwrap_or("-"),
            m.id,
            m.name,
            m.context_tokens,
            notes.join("; ")
        ));
    }
    let noted: Vec<&ModelRow> = list.models.iter().filter(|m| m.note.is_some()).collect();
    if !noted.is_empty() {
        out.push_str("\nNotes:\n");
        for m in noted {
            out.push_str(&format!(
                "  {}{:<width$} {}\n",
                lead(m),
                m.alias.as_deref().unwrap_or(m.id.as_str()),
                m.note.as_deref().unwrap_or_default()
            ));
        }
    }
    out.push_str(&regions_block(list, lead));
    out.push_str(&review_block(list));
    out.push_str(&quota_block(list));
    let own = own_list(engine.as_str()).unwrap_or_else(builtin).models();
    let named = |f: fn(&Model) -> bool| own.iter().find(|m| f(m)).map(|m| m.name.as_str());
    out.push_str(&format!(
        "\nPick one run's model with --model <alias|id>, or set HAMH_MODEL; save a default with `ham config set default_model <alias|id>`\n(or in the TUI composer). Order: --model, HAMH_MODEL, config default_model, the stage's default, built-in default ({}).\n",
        named(|m| m.default).unwrap_or_default()
    ));
    if let Some(name) = named(|m| m.default_with_review) {
        out.push_str(&format!(
            "A run that names no model and agrees to AWS data review uses {name} where the stage offers it.\n"
        ));
    }
    out
}

/// The models by their Regions (issue 1502), one line for the models that share a list; `lead` names the engine of a row where the list has two.
fn regions_block(list: &ModelList, lead: impl Fn(&ModelRow) -> String) -> String {
    let mut regions: Vec<(String, Vec<&str>)> = Vec::new();
    for m in &list.models {
        let of = m.regions().map(|(region, smoked)| {
            let pending = if smoked { "" } else { " (pending)" };
            format!("{region}{pending}")
        });
        let of = lead(m) + &of.collect::<Vec<_>>().join(", ");
        let name = m.alias.as_deref().unwrap_or(&m.id);
        match regions.iter_mut().find(|(r, _)| *r == of) {
            Some((_, names)) => names.push(name),
            None => regions.push((of, vec![name])),
        }
    }
    let mut out = String::from("\nRegions (a run uses the first; --model-region names another):\n");
    for (of, names) in regions {
        out.push_str(&format!("  {of}: {}\n", names.join(", ")));
    }
    out
}

/// What the note "needs AWS data review" asks for, when a row has it.
fn review_block(list: &ModelList) -> String {
    if !list.models.iter().any(|m| m.requires_provider_sharing) {
        return String::new();
    }
    format!(
        "\nAWS data review:\n  A model marked \"needs AWS data review\" can be chosen only with run.provider_sharing on (`ham config set run.provider_sharing on`, or --provider-sharing on for one run).\n  With it on, {}.\n  The AWS account must also be in a mode that lets the model run (aws_review, or the legacy mode provider_data_share, which needs no change); before such a run ham switches default or inherit to aws_review with your credentials, and `ham doctor` shows the mode.\n",
        crate::sharing::MEANING
    )
}

/// Issue 1212: the block under the table of `ham models --server` that names each model whose tokens-per-minute quota the stage read as 0 (a run on it is refused)
/// and each model whose quota it could not read, with the reason; each model once, whatever the engines that list it. Empty for a list whose rows carry no
/// quota (the compiled list, and a stage before protocol 1.82.0) or whose quotas are all above 0.
pub fn quota_block(list: &ModelList) -> String {
    let mut lines: Vec<String> = Vec::new();
    let quotas = list
        .models
        .iter()
        .flat_map(|m| m.quotas().map(move |q| (m, q)));
    for (m, q) in quotas.filter(|(_, q)| q.state != QuotaState::Available) {
        let line = match q.state {
            QuotaState::Zero => format!(
                "  {} ({}): quota {} is 0 in account {} ({}); a run on it is refused. The account owner can raise it in Service Quotas.",
                m.name, m.id, q.code, q.account, q.region
            ),
            _ => format!(
                "  {} ({}): quota {} in account {} ({}) was not read: {}",
                m.name,
                m.id,
                q.code,
                q.account,
                q.region,
                q.reason.as_deref().unwrap_or("no reason given")
            ),
        };
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    if lines.is_empty() {
        return String::new();
    }
    format!(
        "\nTokens-per-minute quotas in the stage's account:\n{}\n",
        lines.join("\n")
    )
}

/// A model's own route followed by its alternate routes, as the session needs them. A model without a smoke record has none.
pub fn routes_of(m: &Model) -> Vec<DirectModelSpec> {
    if !m.selectable() {
        return Vec::new();
    }
    let spec = |id: &str, region: &str| DirectModelSpec {
        id: id.to_string(),
        region: region.to_string(),
        protocol: m.protocol,
        context_tokens: m.context_tokens,
        max_output_tokens: m.max_output_tokens,
        default_reasoning_effort: m.reasoning_default().map(str::to_string),
    };
    let mut v = vec![spec(&m.id, &m.region)];
    v.extend(m.alternate_routes.iter().map(|a| spec(&a.id, &a.region)));
    v
}

/// The routes of `m` in `region` (issue 1502): its own route when it has a smoke record there, and its other profiles of that Region.
fn routes_in(m: &Model, region: &str) -> Vec<DirectModelSpec> {
    let mut v = routes_of(m);
    let own = v.first_mut().filter(|_| m.regions().contains(&region));
    if let Some(own) = own {
        own.region = region.to_string();
    }
    v.retain(|r| r.region == region);
    v
}

/// The words of the refusal of a start on the model `name` (`id`) whose quota `q` is 0.
pub fn zero_message(name: &str, id: &str, q: &ModelQuota) -> String {
    format!(
        "{name} ({id}) cannot run on this stage: its tokens-per-minute quota {} is 0 in account {} ({}), so every call of the model would be throttled. \
         The run was not started. The account owner can raise the quota in Service Quotas (service Amazon Bedrock, quota code {}), or you can pick another model.",
        q.code, q.account, q.region, q.code
    )
}
