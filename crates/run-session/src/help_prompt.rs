//! The `help-prompt` op: prompt help. The New run form of `ham` sends the prompt a person typed, control-api invokes this op and
//! waits, and the op asks the utility model once for a clearer wording of that prompt. The pure core is `ham_core::prompthelp`: whether a
//! prompt is asked about, whether the helper can read it whole, the user turn, the helper's fixed text and the judge of the reply.
//!
//! The op has a prompt and no run. It answers `{"suggestion": <text or null>, "state": "ok" | "off" | "failed"}`:
//!
//! - `off`, with no call: the helper is off, the function's purposes do not list `prompt-help`, the model's row holds no smoke record for
//!   the purpose (a purpose is served only with its own record), or the function has no client.
//! - `ok` and null, with no call: a prompt that is blank or holds a credential shape, or a prompt the helper cannot read whole (a helper
//!   that read a part must not suggest a rewrite of the whole).
//! - otherwise one call: a suggestion, or null when the helper has nothing to add, is `ok`; a timeout, a throttle, a service error and a
//!   reply the judge refuses are `failed`. There is one attempt: a person waits for the answer.
//!
//! The functions here name no port in their bounds, so the op cannot read or write an item or an object. A suggestion is never applied
//! here: it goes back to the caller, and a person chooses which text is sent. The op's one JSON line carries fixed words, times and
//! counts; it never carries a word of the prompt or of the reply, or a hash of them.

use crate::ops::Deps;
use crate::ports::Res;
use crate::utility::UtilityCall;
use ham_core::prompthelp;
use ham_core::utility::{UtilityFault, UtilityPurpose, request_body};
use serde_json::{Map, Value, json};
use std::time::{Duration, Instant};

/// The state words of the answer.
pub mod state {
    /// The helper answered, or the prompt is one it is not asked about: `suggestion` holds the text or null.
    pub const OK: &str = "ok";
    /// Prompt help is not served by this function. The caller need not ask again.
    pub const OFF: &str = "off";
    /// The call or its reply failed. The prompt goes as typed.
    pub const FAILED: &str = "failed";
}

/// The `reason` of a suggestion that was given.
const GIVEN: &str = "-";

/// The time the op may spend: the whole operation and its one attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HelpBudget {
    pub op: Duration,
    pub attempt: Duration,
}

impl HelpBudget {
    /// The limits of the purpose (`UtilityPurpose::PromptHelp`): 8 s for the operation and 6 s for its one attempt.
    pub fn production() -> HelpBudget {
        let purpose = UtilityPurpose::PromptHelp;
        HelpBudget {
            op: purpose.op_deadline(),
            attempt: purpose.attempt_timeout(),
        }
    }
}

impl Default for HelpBudget {
    fn default() -> Self {
        Self::production()
    }
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// What happened, for the answer and for the log line.
#[derive(Debug)]
struct Report {
    state: &'static str,
    reason: &'static str,
    route: Option<String>,
    attempts: u32,
    call_ms: Option<u64>,
    tokens: Option<(u64, u64)>,
    prompt_chars: usize,
    suggestion_chars: Option<usize>,
}

impl Report {
    fn new(prompt: &str) -> Report {
        Report {
            state: state::FAILED,
            reason: GIVEN,
            route: None,
            attempts: 0,
            call_ms: None,
            tokens: None,
            prompt_chars: prompt.chars().count(),
            suggestion_chars: None,
        }
    }

    fn end(&mut self, state: &'static str, reason: &'static str) {
        self.state = state;
        self.reason = reason;
    }

    /// The op's one line. Fixed words, times and counts only: never the prompt, the user turn, the reply, the suggestion, or a hash of
    /// them.
    fn line(&self) -> String {
        let mut m = Map::new();
        m.insert("function".into(), json!("run-session"));
        m.insert("op".into(), json!("help-prompt"));
        m.insert("purpose".into(), json!(UtilityPurpose::PromptHelp.as_str()));
        m.insert("state".into(), json!(self.state));
        m.insert("reason".into(), json!(self.reason));
        if let Some(route) = &self.route {
            m.insert("route".into(), json!(route));
        }
        if self.attempts > 0 {
            m.insert("attempts".into(), json!(self.attempts));
        }
        if let Some(ms) = self.call_ms {
            m.insert("callMs".into(), json!(ms));
        }
        if let Some((input, output)) = self.tokens {
            m.insert("inputTokens".into(), json!(input));
            m.insert("outputTokens".into(), json!(output));
        }
        m.insert("promptChars".into(), json!(self.prompt_chars));
        if let Some(chars) = self.suggestion_chars {
            m.insert("suggestionChars".into(), json!(chars));
        }
        Value::Object(m).to_string()
    }
}

/// Runs the op for `prompt` with the purpose's limits.
pub async fn help_prompt<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    prompt: &str,
) -> Res<Value> {
    help_prompt_with(deps, prompt, HelpBudget::production()).await
}

/// Runs the op for `prompt` within `budget`, answers `{"suggestion": <text or null>, "state": <word>}` and writes one log line through
/// the namer's sink. It never fails: every failure of the model side is the answer `failed`.
pub async fn help_prompt_with<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    prompt: &str,
    budget: HelpBudget,
) -> Res<Value> {
    let mut report = Report::new(prompt);
    let suggestion = flow(deps, prompt, budget, &mut report).await;
    (deps.namer.log)(&report.line());
    Ok(json!({"suggestion": suggestion, "state": report.state}))
}

async fn flow<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    prompt: &str,
    budget: HelpBudget,
    report: &mut Report,
) -> Option<String> {
    let purpose = UtilityPurpose::PromptHelp;
    let Some(model) = deps.cfg.utility.as_ref() else {
        report.end(state::OFF, "helper_off");
        return None;
    };
    if !deps.cfg.serves(purpose) {
        report.end(state::OFF, "purpose_off");
        return None;
    }
    if !model.selectable_for(purpose) {
        report.end(state::OFF, "no_smoke_record");
        return None;
    }
    let Some(client) = deps.namer.client.as_deref() else {
        report.end(state::OFF, "no_client");
        return None;
    };
    if !prompthelp::worth_asking(prompt) {
        report.end(state::OK, "not_asked");
        return None;
    }
    if !prompthelp::helper_can_read(prompt) {
        report.end(state::OK, "too_long_to_read");
        return None;
    }

    let body = request_body(
        model,
        prompthelp::system_text(),
        &prompthelp::user_turn(prompt),
        purpose.max_output_tokens(),
        &[],
    );
    report.route = Some(model.id.clone());
    report.attempts = 1;
    let call = UtilityCall {
        route: &model.id,
        region: &model.region,
        body: &body,
        timeout: budget.attempt,
    };
    // One attempt, cut at the shorter of its own time and the operation's.
    let limit = budget.attempt.min(budget.op);
    let started = Instant::now();
    let result = match tokio::time::timeout(limit, client.converse(&call)).await {
        Ok(r) => r,
        Err(_) => Err(UtilityFault::Timeout),
    };
    report.call_ms = Some(millis(started.elapsed()));
    let reply = match result {
        Ok(reply) => reply,
        Err(fault) => {
            report.end(state::FAILED, fault.code());
            return None;
        }
    };
    report.tokens = Some((reply.input_tokens, reply.output_tokens));
    match prompthelp::judge(&reply, prompt) {
        Ok(Some(text)) => {
            report.suggestion_chars = Some(text.chars().count());
            report.end(state::OK, GIVEN);
            Some(text)
        }
        Ok(None) => {
            report.end(state::OK, "nothing_to_add");
            None
        }
        Err(why) => {
            report.end(state::FAILED, why.as_str());
            None
        }
    }
}
