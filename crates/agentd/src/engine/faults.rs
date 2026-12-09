//! What the engines agentd knows by name say when their provider path fails,
//! for `crate::acp::AcpError::fault_hint`. Measured shapes of a JSON-RPC error's `data`: the first
//! engine (the Cline fork, 3.0.65) sends `{message}`, the second (OpenCode 1.18.32) `{service,
//! errorName}`, the fork's patch 0011 `{message, statusCode, errorName, isRetryable, retryAfterS}`.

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
