//! Issue 1283: the limits that can stop the work of a run, and the first sign that one does.
//!
//! - **The throttle rule.** [`is_throttle`] says whether one provider retry (the `provider-retry` progress event agentd writes for each
//!   retry, `crates/agentd/src/direct/collector.rs`) was a throttle: its class is `transient` (`retry::classify_failure` gives a throttle that
//!   class) and its detail names a throttle. [`throttle_of`] reads the events of a run's direct agent and gives the throttled retries of its
//!   current session, with the model that session is on. The first such retry is the signal: it comes before the ladder's retries are spent,
//!   and there is no other threshold. The retries are counted per model (review of issue 1283): a provider switch to another model in the
//!   same session names that model's own count, so a model that was never throttled is never named.

use harness_protocol::envelope::{Envelope, EventType, Payload};
use serde_json::Value;

/// The words of an engine's error that name a throttle (lower case): Bedrock's `ThrottlingException`, its "Too many requests" and "Too many
/// tokens" and a "Rate exceeded". The status 429 counts as a number of its own ([`names_429`]), not inside another number.
const THROTTLE_WORDS: [&str; 4] = [
    "throttl",
    "too many requests",
    "too many tokens",
    "rate exceeded",
];

/// Whether `text` holds 429 with no digit or letter right before or after it.
fn names_429(text: &str) -> bool {
    let b = text.as_bytes();
    text.match_indices("429").any(|(i, _)| {
        let before = i.checked_sub(1).and_then(|k| b.get(k));
        let after = b.get(i + 3);
        !before.is_some_and(u8::is_ascii_alphanumeric)
            && !after.is_some_and(u8::is_ascii_alphanumeric)
    })
}

/// What the current session of a run shows of throttling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Throttle {
    /// The model id the session is on: the `model` of its `turn.started`, or the `to` of a later `provider-switch`.
    pub model: Option<String>,
    /// The throttled retries of the session on that model.
    pub retries: u32,
    /// The number of the session (`session` of `turn.started` or `new-session`).
    pub session: Option<u32>,
    /// When the newest throttled retry was written (RFC 3339).
    pub last_at: String,
    /// The engine's error of the newest throttled retry, as agentd scrubbed it.
    pub detail: Option<String>,
}

/// Whether a provider retry of `class` with the engine's `detail` was a throttle.
pub fn is_throttle(class: &str, detail: &str) -> bool {
    let detail = detail.to_lowercase();
    class == "transient"
        && (THROTTLE_WORDS.iter().any(|w| detail.contains(w)) || names_429(&detail))
}

fn value(e: &Envelope) -> Option<&Value> {
    match &e.payload {
        Payload::Inline { value } => Some(value),
        _ => None,
    }
}

fn text<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
}

fn session_of(v: &Value) -> Option<u32> {
    v.get("session")
        .and_then(Value::as_u64)
        .and_then(|s| u32::try_from(s).ok())
}

/// The throttled retries of the current session in `events` (any order; read by event id) on the model the session is on now, or `None`
/// when it holds none on that model. Each retry is counted on the model the session was on when it came (review of issue 1283): after a
/// switch to another model the count is that model's own, and a switch back finds the first model's count again.
pub fn throttle_of(events: &[Envelope]) -> Option<Throttle> {
    let mut sorted: Vec<&Envelope> = events.iter().collect();
    sorted.sort_by(|a, b| a.event_id.cmp(&b.event_id));
    let mut model: Option<String> = None;
    let mut session: Option<u32> = None;
    // The throttled retries of the current session, by the model they were counted on.
    let mut counts: Vec<(Option<String>, Throttle)> = Vec::new();
    for e in sorted {
        let Some(v) = value(e) else {
            continue;
        };
        match e.event_type {
            // A session starts: its model and number, and no throttle yet.
            EventType::TurnStarted => {
                model = text(v, "model").map(str::to_string);
                session = session_of(v).or(session);
                counts.clear();
            }
            EventType::TurnProgress => match text(v, "kind") {
                // A fresh session starts on the model the user chose (agentd's `fresh.rs`); its `turn.started` may follow.
                Some(harness_protocol::direct_input::PROGRESS_NEW_SESSION) => {
                    session = session_of(v).or(session);
                    counts.clear();
                }
                Some("provider-switch") => {
                    if let Some(to) = text(v, "to") {
                        model = Some(to.to_string());
                    }
                }
                Some("provider-retry") => {
                    let class = text(v, "class").unwrap_or_default();
                    let detail = text(v, "detail");
                    if is_throttle(class, detail.unwrap_or_default()) {
                        let now = Throttle {
                            model: model.clone(),
                            retries: 1,
                            session,
                            last_at: e.ts.clone(),
                            detail: detail.map(str::to_string),
                        };
                        match counts.iter_mut().find(|(m, _)| *m == model) {
                            Some((_, t)) => {
                                *t = Throttle {
                                    retries: t.retries.saturating_add(1),
                                    ..now
                                };
                            }
                            None => counts.push((model.clone(), now)),
                        }
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    counts
        .into_iter()
        .find(|(m, _)| *m == model)
        .map(|(_, t)| t)
}

// ---- The words of the limits (issue 1283): what `ham doctor` prints and what the terminal app shows. ------------------------------------

use harness_protocol::api::v1::ModelList;
use harness_protocol::limits::{AccountLimit, LimitsResponse, ThrottledRun};

/// One line of `ham doctor`: its check name, whether it is advice (`WARN`), and its detail. Every line passes: none changes the exit code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DoctorLine {
    pub name: &'static str,
    pub warn: bool,
    pub detail: String,
}

/// The check of the measured use of each model's tokens-per-minute quota.
pub const QUOTA_USE_CHECK: &str = "quota-use";
/// The check of the account's session limits.
pub const SESSION_LIMITS_CHECK: &str = "session-limits";
/// The check of the caller's runs a throttled retry holds back.
pub const THROTTLED_RUNS_CHECK: &str = "throttled-runs";

use crate::meters::tokens_text;
use crate::render::model_name;
use crate::sanitize::sanitize_line;
use crate::update::{STAGE_UPDATING, UPDATING_WORDS};
use harness_protocol::api::v1::QuotaState;
use harness_protocol::limits::{LimitKind, UseState};

fn percent(used: u64, of: u64) -> Option<u64> {
    (of > 0).then(|| {
        u64::try_from((u128::from(used) * 100 + u128::from(of) / 2) / u128::from(of))
            .unwrap_or(u64::MAX)
    })
}

fn clean(text: &str) -> String {
    sanitize_line(text).trim().to_string()
}

/// The `quota-use` line from the stage's model list, or `None` when no quota carries a measured use (a stage before protocol 1.85.0, a stage
/// that reads no metric). Each model is named once, with its quota (Service Quotas, the code), the use the stage measured and the share of the
/// quota it is, and the source of the use; a use that was not read is named with its reason. The share is information: only an unread use
/// makes it a WARN (review of issue 1283: the first throttled retry is the one warning signal, [`throttle_of`]); it never fails.
pub fn quota_use_line(list: &ModelList) -> Option<DoctorLine> {
    let mut parts: Vec<String> = Vec::new();
    let mut warn = false;
    let mut seen: Vec<(&str, &str)> = Vec::new();
    let quotas = list
        .models
        .iter()
        .flat_map(|m| m.quotas().map(move |q| (m, q)));
    for (m, q) in quotas {
        let Some(u) = q.used.as_ref() else { continue };
        if seen.contains(&(m.id.as_str(), q.region.as_str())) {
            continue;
        }
        seen.push((m.id.as_str(), q.region.as_str()));
        let quota = match (q.state, q.value) {
            (QuotaState::Unread, _) | (_, None) => "quota not read".to_string(),
            (_, Some(v)) => format!("quota {} tok/min", tokens_text(v)),
        };
        let head = format!(
            "{} ({}): {quota} (Service Quotas {} in account {}, {})",
            clean(&m.name),
            clean(&m.id),
            q.code,
            q.account,
            q.region
        );
        let used = match (u.state, u.tokens_per_minute) {
            (UseState::Read, Some(t)) => {
                let share = q.value.and_then(|v| percent(t, v));
                match share {
                    Some(p) => format!(
                        "used {} tok/min at the busiest minute of the last {} min, {p}%",
                        tokens_text(t),
                        u.window_minutes
                    ),
                    None => format!(
                        "used {} tok/min at the busiest minute of the last {} min",
                        tokens_text(t),
                        u.window_minutes
                    ),
                }
            }
            _ => {
                warn = true;
                format!(
                    "use not read: {}",
                    clean(u.reason.as_deref().unwrap_or("no reason given"))
                )
            }
        };
        parts.push(format!("{head}; {used} (from {})", clean(&u.source)));
    }
    if parts.is_empty() {
        return None;
    }
    Some(DoctorLine {
        name: QUOTA_USE_CHECK,
        warn,
        detail: parts.join(" | "),
    })
}

/// The words of one account limit: what it caps, the value and the count in use, and where both come from.
pub fn limit_words(l: &AccountLimit) -> String {
    let what = match l.kind {
        LimitKind::Sessions => "sessions at once (one per run, so runs at once)",
        LimitKind::SessionStarts => "new runtime sessions (runs that can start)",
    };
    // The period and the unit the quota itself names (Service Quotas' answer), never one assumed for the kind.
    let what = match &l.period {
        Some(p) if p.value == 1 => format!("{what} per {}", clean(&p.unit)),
        Some(p) => format!("{what} per {} {}s", p.value, clean(&p.unit)),
        None => what.to_string(),
    };
    // `None` and `Count` name no unit of their own (a plain count: GetServiceQuota answers L-3E5722B2 with `Count`), so neither adds a word.
    let unit = l
        .unit
        .as_deref()
        .map(clean)
        .filter(|u| {
            !u.is_empty() && !u.eq_ignore_ascii_case("none") && !u.eq_ignore_ascii_case("count")
        })
        .map(|u| format!(" {u}"))
        .unwrap_or_default();
    let quota = format!(
        "Service Quotas {} {} in account {}, {}",
        clean(&l.service),
        clean(&l.code),
        clean(&l.account),
        clean(&l.region)
    );
    let value = match (l.state, l.value) {
        (UseState::Read, Some(v)) => format!("{v}{unit}"),
        _ => format!(
            "not read ({})",
            clean(l.reason.as_deref().unwrap_or("no reason given"))
        ),
    };
    let used = l.in_use.as_ref().map(|u| match (u.state, u.count) {
        (UseState::Read, Some(c)) => {
            let more = if u.at_least { "at least " } else { "" };
            format!("{more}{c} in use (from {})", clean(&u.source))
        }
        _ => format!(
            "in use not read: {} (from {})",
            clean(u.reason.as_deref().unwrap_or("no reason given")),
            clean(&u.source)
        ),
    });
    match (l.state, l.value, &l.in_use) {
        (UseState::Read, Some(v), Some(u)) if u.state == UseState::Read && u.count.is_some() => {
            format!(
                "{what}: {} of {v}{unit} ({}); limit from {quota}",
                u.count.unwrap_or_default(),
                used.unwrap_or_default()
            )
        }
        _ => {
            let mut t = format!("{what}: limit {value} ({quota})");
            if let Some(u) = used {
                t.push_str("; ");
                t.push_str(&u);
            }
            t
        }
    }
}

fn run_words(t: &ThrottledRun) -> String {
    let model = t.model.as_deref().map_or_else(
        || "its model".to_string(),
        |m| format!("{} ({})", model_name(m), clean(m)),
    );
    let session = t
        .session
        .map(|s| format!(" in session {s}"))
        .unwrap_or_default();
    let retries = if t.retries == 1 {
        "1 throttled retry".to_string()
    } else {
        format!("{} throttled retries", t.retries)
    };
    format!(
        "run {} on {model}: {retries}{session}, the newest at {}",
        clean(&t.run_id),
        clean(&t.last_at)
    )
}

/// The `session-limits` line (when the stage read a limit or a count) and the `throttled-runs` line (when the stage read a limit, holds a
/// throttled run or could not read every active run) from the answer of `GET /v1/limits`; none for an answer with none of these.
/// An unread limit, a run a throttled retry holds back and a look that did not read every active run make a WARN; neither line fails.
/// Issue 864: the WARN `stage-updating` comes first while a deploy holds the stage.
pub fn limits_lines(answer: &LimitsResponse) -> Vec<DoctorLine> {
    let mut out = Vec::new();
    if answer.updating {
        out.push(DoctorLine {
            name: STAGE_UPDATING,
            warn: true,
            detail: UPDATING_WORDS.to_string(),
        });
    }
    // A stage that read no limit, holds no throttled run and read every active run has nothing to say (a stage whose role reads nothing, the
    // stand-in stages of the tests): no line, as `model-quotas` adds none for a list without quotas.
    if answer.limits.is_empty() && answer.throttled.is_empty() && !answer.partial {
        return out;
    }
    if !answer.limits.is_empty() {
        let warn = answer.limits.iter().any(|l| {
            l.state != UseState::Read
                || l.in_use.as_ref().is_some_and(|u| u.state != UseState::Read)
        });
        out.push(DoctorLine {
            name: SESSION_LIMITS_CHECK,
            warn,
            detail: answer
                .limits
                .iter()
                .map(limit_words)
                .collect::<Vec<_>>()
                .join(" | "),
        });
    }
    let partial = " (not every active run was read; the list may lack some)";
    out.push(if answer.throttled.is_empty() {
        DoctorLine {
            name: THROTTLED_RUNS_CHECK,
            warn: answer.partial,
            detail: format!("no active run of yours holds a throttled retry in its session{}", if answer.partial { partial } else { "" }),
        }
    } else {
        DoctorLine {
            name: THROTTLED_RUNS_CHECK,
            warn: true,
            detail: format!(
                "the model provider throttles {}; the run retries and stops when its retries are spent: {}{}",
                if answer.throttled.len() == 1 { "1 active run".to_string() } else { format!("{} active runs", answer.throttled.len()) },
                answer.throttled.iter().map(run_words).collect::<Vec<_>>().join("; "),
                if answer.partial { partial } else { "" }
            ),
        }
    });
    out
}

/// The one line the terminal app shows for the caller's throttled runs, in at most `width` columns, or `None` with none: the run (its id cut to
/// eight characters), its model and the count, or the number of runs and their retries when several are throttled. The model's name loses its
/// vendor's word when the row is short, then goes; a line still longer than `width` is cut with an ellipsis, never wrapped.
pub fn throttle_banner(throttled: &[ThrottledRun], width: usize) -> Option<String> {
    let first = throttled.first()?;
    let id: String = clean(&first.run_id).chars().take(8).collect();
    let total: u32 = throttled.iter().map(|t| t.retries).sum();
    let retries = |n: u32| {
        if n == 1 {
            "1 retry".to_string()
        } else {
            format!("{n} retries")
        }
    };
    // The model's name, then the name without its vendor's word ("Opus 5.5" for "Claude Opus 5.5") when the row is short.
    let full = first
        .model
        .as_deref()
        .map_or_else(|| "its model".to_string(), model_name);
    let short = full
        .split_once(' ')
        .map_or(full.clone(), |(_, rest)| rest.to_string());
    let text = |model: &str| {
        if throttled.len() == 1 {
            format!("throttled: {id} on {model}, {}", retries(first.retries))
        } else {
            format!(
                "throttled: {} runs, {} ({id} on {model})",
                throttled.len(),
                retries(total)
            )
        }
    };
    for model in [full.as_str(), short.as_str()] {
        let t = text(model);
        if t.chars().count() <= width {
            return Some(t);
        }
    }
    // Shorter still: the run and the count, without the model.
    let bare = if throttled.len() == 1 {
        format!("throttled: {id}, {}", retries(first.retries))
    } else {
        format!("throttled: {} runs, {}", throttled.len(), retries(total))
    };
    if bare.chars().count() <= width {
        return Some(bare);
    }
    let mut cut: String = bare.chars().take(width.saturating_sub(1)).collect();
    cut.push('\u{2026}');
    Some(cut)
}
