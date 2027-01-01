//! Protocol 1.86.0 (issue 1281): the user's choice of model while a run works, and the run's approved model list.
//!
//! A run may carry the models its user approved (`StartDirectRunRequest.allowedModels`). Empty, the default, approves every model the run
//! may use, so a request without the list is byte for byte one of 1.85.0. A model is approved when the list names it or another route of
//! the same model (`us.` and `global.` profiles of one model are one model). [`allows`] is that one test; control-api refuses a start whose
//! model it fails and a message that asks for such a model, and agentd leaves such a route out of the run's ladder and refuses a requested
//! or answered model it fails. Every refusal says [`not_allowed_sentence`]: one plain sentence that names the model and the list.
//!
//! A message may ask for another model (`SendMessageRequest.model`): control-api checks it and hands agentd a
//! [`crate::api::internal::PendingControl::SwitchModel`] control, and the next turn of the run runs on that model.

/// The most models a list may name.
pub const MAX_ALLOWED_MODELS: usize = 32;
/// The longest model id a list or a message may name, in bytes.
pub const MAX_MODEL_ID_BYTES: usize = 128;
/// The code of the refusal of a model outside the run's approved list (HTTP 422).
pub const MODEL_NOT_ALLOWED: &str = "model-not-allowed";
/// The code of the refusal of a model the run cannot switch to: it is not one of the run's routes (HTTP 422).
pub const MODEL_NOT_A_ROUTE: &str = "model-not-a-route";
/// The class of the switch record (`DirectSwitch.class`) of a model the user asked for with a message.
pub const REQUESTED_CLASS: &str = "requested";
/// The first protocol whose worker image switches a session to a model a message asks for (`PendingControl::SwitchModel`); an image built
/// before it sets the control aside.
pub const MODEL_SWITCH_SINCE: &str = "1.86.0";
/// The code of the refusal of a message that names a model, to a run whose worker image cannot switch models (HTTP 409).
pub const NO_MODEL_SWITCH: &str = "no-model-switch";

/// Whether a run's worker image of protocol `image` (the `imageProtocol` run-session records on the Run item) switches models on request:
/// one of [`MODEL_SWITCH_SINCE`] or later does; an unrecorded one (`None`) is taken as this build, as the services read it
/// (`image_rows::row_for`); a value that is no protocol version does not.
pub fn takes_model_switch(image: Option<&str>) -> bool {
    let parts = |v: &str| -> Option<(u32, u32, u32)> {
        if !crate::image_rows::is_protocol(v) {
            return None;
        }
        let mut it = v.split('.').map(|p| p.parse::<u32>().ok());
        Some((it.next()??, it.next()??, it.next()??))
    };
    match image {
        None => true,
        Some(v) => matches!((parts(v), parts(MODEL_SWITCH_SINCE)), (Some(a), Some(s)) if a >= s),
    }
}

/// The one sentence of the refusal of a message that names a model, to a run whose worker image cannot switch models; `engine` is the name
/// of the run's engine (`Cline`).
pub fn older_worker_switch_sentence(engine: &str) -> String {
    format!(
        "This run's {engine} started on an older worker that cannot switch models, so the message was not sent; send it again without --model, or start a new run on the model you want."
    )
}

/// Prefixes of cross-Region inference profile ids.
const GEO_PREFIXES: [&str; 8] = ["us", "us-gov", "eu", "apac", "jp", "au", "ca", "global"];

/// The model an id names without its profile type (`us.`, `global.`, ...) or Mantle prefix.
pub fn base_model(id: &str) -> &str {
    let id = id.strip_prefix("aws-mantle/").unwrap_or(id);
    match id.split_once('.') {
        Some((p, rest)) if GEO_PREFIXES.contains(&p) => rest,
        _ => id,
    }
}

/// Whether two ids are routes of one model.
pub fn same_model(a: &str, b: &str) -> bool {
    base_model(a) == base_model(b)
}

/// Whether the approved list `list` lets the run use `model`: an empty list approves every model; otherwise the list names the model or
/// another route of it.
pub fn allows(list: &[String], model: &str) -> bool {
    list.is_empty() || list.iter().any(|m| same_model(m, model))
}

/// The one sentence of a refusal of `model`, which `list` does not approve.
pub fn not_allowed_sentence(model: &str, list: &[String]) -> String {
    format!(
        "Model {model} is not on this run's approved model list ({}), so the run does not use it.",
        list.join(", ")
    )
}

/// The one sentence of a refusal of `model`, which is not one of the run's routes (`routes`).
pub fn not_a_route_sentence(model: &str, routes: &[String]) -> String {
    format!(
        "Model {model} is not one of the models this run can switch to ({}), so the run stays on its model.",
        routes.join(", ")
    )
}

/// Issue 1502: [`not_a_route_sentence`] of a run in the Region `region`, where it stays: the sentence of control-api (HTTP 422) and `ham`.
pub fn not_a_route_in_sentence(model: &str, region: &str, routes: &[String]) -> String {
    format!(
        "Model {model} is not one of the models this run can switch to in {region} ({}), so the run stays on its model.",
        routes.join(", ")
    )
}

/// Why an approved list is refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AllowedModelsProblem {
    #[error("allowedModels names {count} models; the limit is {MAX_ALLOWED_MODELS}")]
    TooMany { count: usize },
    #[error("allowedModels holds an empty model id")]
    Empty,
    #[error(
        "allowedModels holds a model id longer than {MAX_MODEL_ID_BYTES} bytes or one with a character no model id has"
    )]
    BadId,
    #[error("allowedModels names {model} twice")]
    Repeated { model: String },
}

/// Whether `id` has the shape of a model id: 1 to [`MAX_MODEL_ID_BYTES`] of letters, digits and `. - _ / :`.
pub fn is_model_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_MODEL_ID_BYTES
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'/' | b':'))
}

/// The one check of an approved list, for `ham`, control-api (400 `invalid-allowed-models`) and agentd.
pub fn check_allowed_models(list: &[String]) -> Result<(), AllowedModelsProblem> {
    if list.len() > MAX_ALLOWED_MODELS {
        return Err(AllowedModelsProblem::TooMany { count: list.len() });
    }
    for (i, m) in list.iter().enumerate() {
        if m.is_empty() {
            return Err(AllowedModelsProblem::Empty);
        }
        if !is_model_id(m) {
            return Err(AllowedModelsProblem::BadId);
        }
        if list[..i].iter().any(|o| o == m) {
            return Err(AllowedModelsProblem::Repeated { model: m.clone() });
        }
    }
    Ok(())
}
