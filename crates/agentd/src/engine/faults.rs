//! What the engines agentd knows by name say when their provider path fails,
//! for `crate::acp::AcpError::fault_hint`. Measured shapes of a JSON-RPC error's `data`: the first
//! engine (the Cline fork, 3.0.65) sends `{message}`, the second (OpenCode 1.18.32) `{service,
//! errorName}`, the fork's patch 0011 `{message, statusCode, errorName, isRetryable, retryAfterS}`.

use crate::acp::AcpError;
use serde_json::{Value, json};

/// The text an engine gives when its own idle timeout fires: the first engine (3.0.65) and the
/// second (1.18.32, `options.timeout`) `The operation timed out.`, the second's response-header
/// wait `Provider response headers timed out after <n>ms`, after the `Internal error: ` the ACP
/// layer adds. Anchored and case-sensitive: any other text is not read as a timeout.
pub fn is_idle_timeout(message: &str) -> bool {
    let m = message.strip_prefix("Internal error: ").unwrap_or(message);
    matches!(m, "The operation timed out." | "The operation timed out")
        || m.strip_prefix("Provider response headers timed out after ")
            .and_then(|rest| rest.strip_suffix("ms"))
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Issue 1142: the milliseconds the second engine's response-header wait names (`Provider response headers timed out after <n>ms`, after
/// the `Internal error: ` the ACP layer adds); `None` for any other text, the first engine's included (its text names no value).
pub fn header_wait_ms(message: &str) -> Option<u64> {
    let m = message.strip_prefix("Internal error: ").unwrap_or(message);
    m.strip_prefix("Provider response headers timed out after ")
        .and_then(|rest| rest.strip_suffix("ms"))
        .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|n| n.parse().ok())
}

/// Issue 1531: what a `session/update` says of the turn: `Some(true)` when Codex set its thread to `systemError`, as it does for every error that
/// ends a turn (0.172.0, `EventMsg::Error`), `Some(false)` when the thread works or rests again, `None` for any other update. The adapter
/// (codex-acp 2.13.0) then writes the error as a message and answers the prompt `end_turn`. No other engine sends this member.
pub fn turn_failed(update: &Value) -> Option<bool> {
    match update.pointer("/_meta/codex/threadStatus/type")?.as_str()? {
        "systemError" => Some(true),
        "active" | "idle" => Some(false),
        _ => None,
    }
}

/// Words of Codex's error texts (`codex-rs/protocol/src/error.rs` of 0.172.0; lower case) and the error name the other engines give the same
/// failure; the first that matches is taken. A full context is read from the text itself (`direct::retry`).
const TURN_ERROR_NAMES: [(&str, &str); 11] = [
    ("token included in the request is expired", "ExpiredToken"),
    (
        "token included in the request is invalid",
        "UnrecognizedClient",
    ),
    ("unexpected status 403", "AccessDenied"),
    ("does not exist or you do not have access", "ModelNotFound"),
    ("rate limit exceeded", "Throttling"),
    ("capacity", "ServiceUnavailable"),
    ("high demand", "InternalServer"),
    ("stream disconnected", "ModelStreamError"),
    ("request timed out", "TimeoutError"),
    ("connection failed", "ConnectionClosed"),
    (
        "error while reading the server response",
        "ConnectionClosed",
    ),
];

/// Codex's words for a response that ended early, and the sentence by which everything that reads an error knows the cause.
const TURN_ERROR_CAUSES: [(&str, &str); 2] = [
    (
        "reason: content_filter",
        " (the response was blocked by a content filter)",
    ),
    (
        "reason: max_output_tokens",
        " (the maximum output token limit was reached)",
    ),
];

/// Issue 1531: the error of a turn that [`turn_failed`], in the form of the other engines' failed model request: `text` is the message, and
/// `data` holds the HTTP status and the error name the text tells. A text that tells neither is a provider error without them.
pub fn turn_error(text: &str) -> AcpError {
    let lower = text.to_lowercase();
    let found = |table: &[(&str, &'static str)]| {
        let row = table.iter().find(|(words, _)| lower.contains(words));
        row.map(|(_, meaning)| *meaning)
    };
    let status = lower.split_once("status").and_then(|(_, rest)| {
        let rest = rest.trim_start_matches([':', ' ']);
        let digits = rest.split(|c: char| !c.is_ascii_digit()).next()?;
        digits.parse::<u16>().ok().filter(|_| digits.len() == 3)
    });
    AcpError::Rpc {
        code: -32603,
        message: format!(
            "{}{}",
            text.trim(),
            found(&TURN_ERROR_CAUSES).unwrap_or_default()
        ),
        data: Some(json!({ "statusCode": status, "errorName": found(&TURN_ERROR_NAMES) })),
    }
}

/// The profile name of the first engine, whose request-timeout text names no value.
const CLINE: &str = "cline";

/// Issue 1142: what Cline 3.0.71 did with a model request whose stream sent nothing after its headers: it ended the request after about
/// this many seconds (measured three times on the build with the fork's first 15 patches, before patch 0016: 360.3 s, 360.343 s and
/// 360.294 s). The engine's text names no value. Without `CLINE_MODEL_IDLE_TIMEOUT_MS` this is the limit; since issue 1195 every Cline
/// launch of a direct run sets that variable, and the detail of such a try names the value set (`direct::retry::idle_limit_set_words`)
/// in place of this. It is a measurement of the engine in that one case, never a setting, and says nothing about when its timer starts.
pub const CLINE_REQUEST_LIMIT_MEASURED_S: u64 = 360;

/// Issue 1142: the value of the limit the engine's text `message` names, or for the first engine (profile `cline`), whose text names
/// none, the measurement of another case ([`CLINE_REQUEST_LIMIT_MEASURED_S`]); any other engine's text with no value says so.
pub fn idle_limit_value(engine: &str, message: &str) -> String {
    match header_wait_ms(message) {
        Some(ms) => format!(
            "The text names the limit: {ms} ms of waiting for the provider's response headers."
        ),
        None if engine == CLINE => format!(
            "The text names no value. Measured on Cline 3.0.71 with a stream that sent nothing: that request ended after about \
             {CLINE_REQUEST_LIMIT_MEASURED_S} s; when its timer starts is not known."
        ),
        None => "The text names no value.".to_string(),
    }
}

/// True when the output of a command of the first engine says its shell tool cut the command (`Command timed out after 30000ms`; the fork's
/// patch 0015 sets the limit). Any digits count; nothing depends on the number.
pub fn cline_cut(text: &str) -> bool {
    text.find("Command timed out after ")
        .map(|k| &text[k + "Command timed out after ".len()..])
        .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
}

/// A shell call the second engine cut at a time limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineCut {
    /// The limit the engine's text names, in milliseconds; `None` when the text names none.
    pub ms: Option<u64>,
}

/// Reads a cut by the second engine from a call's final update. The sign is the engine's own flag, `rawOutput.metadata.timeout == true`,
/// which a command's output cannot set. The number is the last "Command exceeded timeout of <digits> ms" in the text of the update's `content`
/// blocks: the engine's sentence stands behind the command's output, and for a call it ran under another tool name another sentence follows it.
/// A command that only prints those words has no flag and is no cut.
pub fn opencode_cut(update: &serde_json::Value) -> Option<EngineCut> {
    if update
        .pointer("/rawOutput/metadata/timeout")
        .and_then(serde_json::Value::as_bool)
        != Some(true)
    {
        return None;
    }
    const BEFORE: &str = "Command exceeded timeout of ";
    let mut ms = None;
    for block in update
        .get("content")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(text) = block
            .pointer("/content/text")
            .or_else(|| block.get("text"))
            .and_then(serde_json::Value::as_str)
        else {
            continue;
        };
        let mut rest = text;
        while let Some(at) = rest.find(BEFORE) {
            rest = &rest[at + BEFORE.len()..];
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if !digits.is_empty() && rest[digits.len()..].starts_with(" ms") {
                ms = digits.parse::<u64>().ok().or(ms);
            }
        }
    }
    Some(EngineCut { ms })
}
