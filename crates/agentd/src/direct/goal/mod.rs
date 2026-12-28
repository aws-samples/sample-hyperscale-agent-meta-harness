//! Module `goal`: the engine's own goal loop runs by default, and agentd
//! supervises it with brakes that are stalls, never a cap on rounds or tokens.
//!
//! How it works. The engine ships a goal plugin: it claims a goal for the session at the start of its first run, and when a run ends it
//! queues a follow-up prompt ("Are you sure you've completed the goal ...") until the model calls the tool that completes the goal.
//! Those follow-up runs have no `session/prompt` request, so the driver sees one answer and then silence. This module therefore:
//!
//! - places the plugin and the observer under the engine's read-only configuration directory (`on_startup`, after checking every file
//!   against the image's lock), fixes the plugin mode through the engine's environment, writes the pending goal to the state file and
//!   takes a fingerprint of the tree;
//! - listens to the wire (`on_wire`): the model's call of the completion tool is a done claim, the only claim the module believes;
//! - at the first turn end checks that the engine claimed the goal (an engine that did not runs on as a plain run), then votes
//!   [`TurnVote::Wait`] while the loop runs, which makes the driver hold the run open and read the pipe (`driver::hold`). While it
//!   waits for a sign of the claim (`claim_wait`) it votes [`TurnVote::WaitIdle`]: a wait of its own, which keeps the run
//!   open and does not say that the engine works;
//! - reads the observer's rounds log and the state file at every vote and feeds the pure rules of [`machine`]: a done claim counts when
//!   the round that made it ended with a message and a quiet moment passed; `BLOCKED:` twice, a text-only stall and rounds that change
//!   no file and bring nothing new ([`news`]) end the run; rounds that change no file and bring something new go on (issue 1439); a loop that stopped gets one "continue" ([`TurnVote::Prompt`], sent through the driver's one sender, so it
//!   never overlaps a user's message), and after the continues the stage allows changed nothing the numbered checks of the goal card
//!   ([`checks_prompt`]); a dead loop ends no run while the goal is open (issue 1439);
//! - ends a run by clearing the state file, letting the round in flight finish for a bounded time and voting [`TurnVote::Stop`]; for the
//!   brakes of [`asks_first`] the vote is [`TurnVote::StopUnlessAsked`], so a run with an answer window whose stage changed
//!   no file asks its question first (issue 1338: and a `blocked-twice` line that names options asks also after changed files), and the goal is set again after the person's answer (the pinned plugin's `beforeRun` claims the
//!   goal written again at the next run of the session). `session/cancel` is not used for this: the plugin's follow-up rounds ignore it.
//!
//! - watches the engine's tool calls and the tree for the brake inside a round ([`watch`]), also when it is told that a command of the
//!   engine's user is running ([`command`]: the polls of a long test run are waiting, not polling, up to a grace), and, when that brake
//!   fires, gives the engine one last turn to write its final message before the run ends.
//!
//! It never says that work is good: the harness records the engine's own stop, and a harness brake says so in words that begin "The harness
//! ended the run:" (root invariant 1). Settings are `AGENTD_GOAL_*` ([`settings`]); a start request's `goal` member replaces some of them
//! for one run.

pub mod busy;
pub mod command;
pub mod files;
pub mod harness;
pub mod heard;
pub mod machine;
pub mod news;
pub mod rounds;
pub mod settings;
pub mod state;
pub mod tree;
pub mod usage;
pub mod wait;
pub mod watch;

use crate::BoxFuture;
use crate::acp::{AcpError, Dir, Watched};
use crate::direct::classify::scrub_detail;
use crate::direct::hooks::{
    DirectHook, DriverCtl, EngineStop, Event, HookEnv, LadderEvent, Shutdown, StartupCtx,
    SummaryCtx, TurnEnd, TurnVote, Wire,
};
use crate::direct::retry::is_provider_resume;
use crate::engine::goal::{GoalEngine, LoopKind, goal_engine};
use crate::time::{format_rfc3339, now_unix};
use busy::{BusyProbe, ProcBusy};
use command::{CommandProbe, ProcProbe};
use files::place_plugins;
use harness_protocol::api::v1::{RuleFile, StartDirectRunRequest};
use harness_protocol::common::Usage;
use harness_protocol::direct::{DIRECT_TURN, DirectGoalStop, DirectOutcome, check_goal};
use harness_protocol::envelope::EventType;
use machine::{Brake, Cancel, Decision, Fp, Limits, Machine, Obs, Rule};
use rounds::{RoundLine, RoundsReader};
use serde_json::{Value, json};
use settings::GoalSettings;
use state::{GoalState, cleared_state, pending_state, read_state, write_state};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use tree::TreeFp;
use usage::{FINAL_READS, OutsideUsage, now_ms};
use watch::{
    Command, GRACE_CAP_FACTOR, GraceWords, HelperRule, HelperStall, HoldNote, StopKind, Watch,
    records_changed_words, span,
};

/// The sentence a dead loop is given (sent as a prompt in the same session through the driver, so it is never sent beside a user's message).
/// Like the default goal text it names the goal card of this task, and only if the task has one: a card that an earlier request left
/// in the repository is not the card whose checks are asked for.
pub const KICK_PROMPT: &str = "Continue working toward the goal. Run the checks of this task's goal card again, if it has one, and answer from their output. If you cannot make progress, end your final message with a line that starts with BLOCKED: and says what is missing. Work outside this checkout is not a blocker: report it as NOT DONE lines and finish the rest.";

/// [`KICK_PROMPT`] with the sentence about work outside the checkout when `outside_note` is true, without it when the user turned it
/// off.
pub fn kick_prompt(outside_note: bool) -> String {
    if outside_note {
        KICK_PROMPT.to_string()
    } else {
        settings::strip_outside_note(KICK_PROMPT)
    }
}

/// Issue 1439: the sentence of [`KICK_PROMPT`] that asks for a `BLOCKED:` line; the prompt of the checks ends with it too.
const BLOCKED_SENTENCE: &str = "If you cannot make progress, end your final message with a line that starts with BLOCKED: and says what is missing.";

/// Issue 1439: the first sentence of the prompt of [`machine::Decision::Checks`].
pub const CHECKS_FIRST: &str =
    "The goal is not met yet, and the goal loop stopped with no change to the files.";

/// Issue 1439: the prompt of [`machine::Decision::Checks`], sent in the same session when the loop stopped again after the continues the stage
/// allows (`AGENTD_GOAL_KICKS_MAX`) changed nothing. It names the goal card at `card` (relative to `repo`; `None` when the run's records are
/// off) and quotes its numbered check lines, whole and in order: a trimmed line that starts with digits and a `.`, as the clean-checkout
/// report finds them (`report::plan`, `goal_commands`). The quoted lines take at most [`settings::MAX_GOAL_TEXT`] bytes (the bound of a
/// goal text), cut at a line end. The card is the engine user's file: it is read only through `report::plan::read_source`, which follows
/// no link out of the tree. With no card, an unreadable one or no numbered line, the prompt says so and gives `goal` in their place. The
/// sentence about work outside the checkout ends it unless `outside_note` is false.
pub fn checks_prompt(
    repo: &std::path::Path,
    card: Option<&str>,
    goal: &str,
    outside_note: bool,
) -> String {
    let root = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let found = card_checks(&root, card);
    let body = match found {
        Some((rel, lines, cut)) => format!(
            "{CHECKS_FIRST} These are the numbered checks of this task's goal card ({rel}):\n{lines}{}Run each check now, work on every check that does not pass, and answer from their output.",
            if cut { CUT_NOTE } else { "" }
        ),
        None => format!(
            "{CHECKS_FIRST} The harness found no numbered checks of a goal card, so here is the goal in their place:\n{}\nWork on what is left of it, run the checks it names, and answer from their output.",
            goal.trim()
        ),
    };
    let whole = format!(
        "{body} {BLOCKED_SENTENCE} {}",
        settings::OUTSIDE_CHECKOUT_NOTE
    );
    if outside_note {
        whole
    } else {
        settings::strip_outside_note(&whole)
    }
}

/// Issue 1439: the first sentence of [`abort_checks_prompt`].
pub const ABORT_CHECKS_FIRST: &str = "The last round ended aborted (the engine's turn did not end on its own), and the goal is not met yet.";

/// Issue 1439: the prompt a continue after a round that ended aborted is sent as: the open checks of the goal
/// card at `card` (relative to `repo`; `None` when the run's records are off), the same numbered lines as the prompt of
/// [`machine::Decision::Checks`] quotes ([`checks_prompt`]: read only through `report::plan::read_source`, whole lines in order, at most
/// [`settings::MAX_GOAL_TEXT`] bytes cut at a line end), then the asks of that prompt. `None` when there is no card, it cannot be read or it
/// has no numbered line: there are no open checks to quote, and the module sends the plain continue ([`KICK_PROMPT`]).
pub fn abort_checks_prompt(
    repo: &std::path::Path,
    card: Option<&str>,
    outside_note: bool,
) -> Option<String> {
    let root = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let (rel, lines, cut) = card_checks(&root, card)?;
    let whole = format!(
        "{ABORT_CHECKS_FIRST} These are the open checks of this task's goal card ({rel}):\n{lines}{}Run each check now, work on every check that does not pass, and answer from their output. {BLOCKED_SENTENCE} {}",
        if cut { CUT_NOTE } else { "" },
        settings::OUTSIDE_CHECKOUT_NOTE
    );
    Some(if outside_note {
        whole
    } else {
        settings::strip_outside_note(&whole)
    })
}

/// The line a prompt of the checks adds when the card holds more numbered checks than the bound lets it quote.
const CUT_NOTE: &str =
    "The card holds more numbered checks than this prompt quotes: read the card for the rest.\n";

/// The numbered checks of the goal card at `card` under `root` ([`numbered_checks`]), read only through `report::plan::read_source`; `None`
/// with no card, an unreadable one or no numbered line.
fn card_checks<'a>(
    root: &std::path::Path,
    card: Option<&'a str>,
) -> Option<(&'a str, String, bool)> {
    let rel = card?;
    let text = crate::direct::report::plan::read_source(root, rel)?;
    let (lines, cut) = numbered_checks(&text);
    (!lines.is_empty()).then_some((rel, lines, cut))
}

/// The numbered check lines of a goal card, trimmed, each with its line end, in order, as many as fit in [`settings::MAX_GOAL_TEXT`] bytes;
/// `true` when a line was left out for the bound.
fn numbered_checks(card: &str) -> (String, bool) {
    let mut out = String::new();
    for line in card.lines() {
        let line = line.trim();
        let digits = line.chars().take_while(char::is_ascii_digit).count();
        if digits == 0 || !line[digits..].starts_with('.') {
            continue;
        }
        if out.len() + line.len() + 1 > settings::MAX_GOAL_TEXT {
            return (out, true);
        }
        out.push_str(line);
        out.push('\n');
    }
    (out, false)
}

/// Issue 1439: `goal` with the numbered checks of the goal card at `card` under it, for the prompts of a loop that goes on without a changed
/// file ([`machine::Decision::GoOn`]). The quoted lines are those of [`checks_prompt`], in a block of their own of at most
/// [`settings::MAX_GOAL_TEXT`] bytes, as the user's messages have one. `None` when there is no check to quote.
fn goal_with_checks(repo: &std::path::Path, card: Option<&str>, goal: &str) -> Option<String> {
    let root = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let (rel, lines, cut) = card_checks(&root, card)?;
    Some(format!(
        "{goal}\n\nThese are the open checks of this task's goal card ({rel}):\n{lines}{}Work on every check that does not pass.",
        if cut { CUT_NOTE } else { "" }
    ))
}

/// Issue 1439: what the goal can quote of the goal card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardQuote {
    /// Its numbered checks.
    Checks,
    /// Nothing: the card has no numbered line.
    NoChecks,
    /// Nothing: there is no card, or it cannot be read.
    NoCard,
}

/// Issue 1439: the text of a `go-on` event: which rounds changed no file, what they brought, and what the next prompt holds.
pub fn go_on_text(from: u64, to: u64, news: machine::News, card: CardQuote) -> String {
    format!(
        "Goal loop goes on: rounds {from} to {to} changed no file but had {}. {}",
        news.words(),
        match card {
            CardQuote::Checks => "The goal now quotes the card's checks.",
            CardQuote::NoChecks => "The card has no numbered checks to quote.",
            CardQuote::NoCard => "There is no goal card to quote.",
        }
    )
}

/// Issue 1439: the text of a `round` event: `ends` rounds ended, the last one `status`, then the number and cause of each round of `aborted`
/// (the rounds that ended aborted since the last round event, [`machine::Machine::take_new_causes`]). The client builds its line from the event's
/// `rounds` and `status`; the causes are in the text of the run's events.
pub fn round_event_text(ends: u64, status: &str, aborted: &[(u64, String)]) -> String {
    // Issue 885: one round in the singular, as the run screen says it.
    let noun = if ends == 1 { "round" } else { "rounds" };
    if aborted.is_empty() {
        return format!("Goal loop: {ends} {noun} ended, the last one {status}.");
    }
    let causes = aborted
        .iter()
        .map(|(n, cause)| format!("round {n}: {cause}"))
        .collect::<Vec<_>>()
        .join("; ");
    format!("Goal loop: {ends} {noun} ended, the last one {status} ({causes}).")
}

/// The one prompt of the last turn: sent in the same session, by the driver, after the brake inside a round fired and the engine is
/// idle. It asks for words and nothing else; whatever the engine answers is its final message, and the run still ends with the brake's words.
pub const FINAL_PROMPT: &str = "The harness is ending this run because no file has changed and no new text has appeared for too long. Do not start new work and do not run commands. Write your final message now: say what is finished, what is left, and what you could not check.";

/// The last-turn prompt for the rule of the watch that fired (issue 1234): [`FINAL_PROMPT`]'s asks after one sentence that names the rule
/// and its numbers. `calls` is the run's limit of calls in a row, `window` its stall window, `grace` the grace of a running command (never less
/// than the window). A stop that is not one of these three (a helper agent's repeats or its cancels) keeps [`FINAL_PROMPT`].
pub fn final_prompt_for(kind: StopKind, calls: u32, window: Duration, grace: Duration) -> String {
    let why = match kind {
        StopKind::Calls => format!(
            "The harness is ending this run because of the calls rule: {calls} tool calls in a row changed no file and brought no new text."
        ),
        StopKind::Window => format!(
            "The harness is ending this run because of the window rule: no file changed for {} while most tool calls brought nothing new.",
            span(window)
        ),
        StopKind::Grace { unfinished } => format!(
            "The harness is ending this run because of the grace rule: no file changed for {} of the grace of a running command, or for its cap of {} from the last changed file.{}",
            span(grace),
            span(grace.saturating_mul(GRACE_CAP_FACTOR)),
            if unfinished {
                " The command you waited for did not finish, so say that its check is unfinished."
            } else {
                ""
            }
        ),
    };
    format!(
        "{why} Do not start new work and do not run commands. Write your final message now: say what is finished, what is left, and what you could not check."
    )
}

/// The name of the rules file the goal module places for the run (issue 1234): the run's own limits, which the engine reads before its first
/// tool call.
pub const LIMITS_RULE: &str = "harness-run-limits.md";

/// "120 minutes", or "90 seconds" when the span is no whole number of minutes: the words of the limits file, in the unit of the setting.
fn minutes(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 60 && s.is_multiple_of(60) {
        let m = s / 60;
        format!("{m} minute{}", if m == 1 { "" } else { "s" })
    } else {
        format!("{s} second{}", if s == 1 { "" } else { "s" })
    }
}

/// The text of [`LIMITS_RULE`] for a run with these settings (issue 1234), or `None` when the run looks for no running command (a grace of 0, or
/// the stage's switch off): then no command holds the run and there is no grace to tell. It names the numbers and says what resets them; it
/// asks nothing of the engine that the user's rules do not, and it judges no work.
pub fn limits_rule(cfg: &GoalSettings) -> Option<String> {
    if !cfg.looks_for_commands() {
        return None;
    }
    let grace = minutes(cfg.command_grace.max(cfg.round_window));
    let cap = minutes(
        cfg.command_grace
            .max(cfg.round_window)
            .saturating_mul(GRACE_CAP_FACTOR),
    );
    let window = minutes(cfg.round_window);
    let (calls, min_calls) = (cfg.round_calls, cfg.round_min_calls);
    let lines = [
        "# The limits of this run (written by the harness)".to_string(),
        String::new(),
        format!(
            "- A command you wait for (a build or a test run you started earlier and poll) holds this run while no file changes for at most \
             {grace}, counted from the later of the last changed file and the start of the newest command you wait for. At {cap} from the last \
             changed file the harness ends the run whatever is running, and a command that is still running then does not finish."
        ),
        "- Changes of the lifecycle records (.ham/lifecycle, or the records folder of this run: the goal card, the run log, the red records) do \
         not reset either clock; only a change of another file of the checkout does."
            .to_string(),
        format!(
            "- Before you start a final check, compare how long it takes with the time left before the {cap} from the last changed file: a check \
             that cannot end before then is stopped unfinished."
        ),
        format!(
            "- With no command running, {calls} tool calls in a row with no changed file and no new text, or {window} with no changed file over \
             at least {min_calls} tool calls, end the run."
        ),
        "- The user sets the grace with run.command_grace_minutes in config.toml or, for one run, --command-grace-minutes <minutes>; the cap is \
         twice the grace."
            .to_string(),
    ];
    Some(lines.join("\n") + "\n")
}

/// The least time a run must have left for the last turn to be offered.
const FINAL_MIN_LEFT: Duration = Duration::from_secs(30);
/// What the last turn leaves of the run's deadline: it ends this long before.
const FINAL_MARGIN: Duration = Duration::from_secs(15);

/// The most times the module cancels a stalled wait for helper agents in one run and tells the engine to go on without them. The next
/// stall ends the run like the other stalls of the brake do: with the harness's words and the engine's last turn.
pub const HELPER_STALLS_MAX: u32 = 2;

/// The least time a run must have left for the notice to be sent after a cancelled wait; with less, the run is left to its deadline.
const HELPER_NOTICE_MIN_LEFT: Duration = Duration::from_secs(60);

/// What the engine is told after the harness cancelled its helper agents. `count` is the number of this cancel in the run. The words say
/// what the harness did and what is missing; they never say the work is good.
pub fn helper_notice(stall: &HelperStall, count: u32, delegate_tool: Option<&str>) -> String {
    let why = match stall.rule {
        HelperRule::Silence => format!(
            "No helper agent returned a result for {}.",
            span(stall.silent)
        ),
        HelperRule::Wait => format!(
            "Your oldest helper agent had been running for {} without a result.",
            span(stall.oldest)
        ),
    };
    let again = if count > 1 {
        " This is not the first time the helper agents did not return."
    } else {
        ""
    };
    let tool = delegate_tool.map_or(String::new(), |t| format!(" ({t})"));
    format!(
        "The harness cancelled your helper agents. {why}{again} Their findings are missing, and nothing they were still checking has been \
confirmed. This is not a failure of your own work. Do not wait for them, and do not start helper agents{tool} again in this run. Your \
changes are in the files. Finish what is left with your own tools, run the checks yourself, and end with a final message that says what was \
finished and what was not reviewed."
    )
}

/// The word of a rule in the run's events.
fn rule_word(r: HelperRule) -> &'static str {
    match r {
        HelperRule::Silence => "silence",
        HelperRule::Wait => "wait",
    }
}

/// The sentence of the run's events for a stalled wait, and its fields.
fn helper_stall_note(
    stall: &HelperStall,
    label: &str,
    cancelled: bool,
    told: bool,
    count: u32,
) -> (String, Value) {
    let what = match stall.rule {
        HelperRule::Silence => format!(
            "{} helper agent call{} open and none answered for {}",
            stall.open,
            if stall.open == 1 { " is" } else { "s are" },
            span(stall.silent)
        ),
        HelperRule::Wait => format!(
            "the oldest of {} open helper agent call{} had been open {}",
            stall.open,
            if stall.open == 1 { "" } else { "s" },
            span(stall.oldest)
        ),
    };
    let did = if cancelled && told {
        format!(
            "the harness cancelled the prompt, which ends them, and tells {label} to go on without them ({count} of {HELPER_STALLS_MAX})"
        )
    } else if cancelled {
        format!(
            "the harness cancelled the prompt, which ends them, but too little of the run is left to tell {label} ({count} of {HELPER_STALLS_MAX})"
        )
    } else {
        "no prompt is open, so nothing was cancelled and the two hour guard stays the last limit"
            .to_string()
    };
    (
        format!("Goal loop: {what} (limit {}); {did}.", span(stall.limit)),
        json!({
            "rule": rule_word(stall.rule),
            "open": stall.open,
            "silentS": stall.silent.as_secs(),
            "oldestS": stall.oldest.as_secs(),
            "limitS": stall.limit.as_secs(),
            "cancelled": cancelled,
            "told": told,
            "count": count,
            "max": HELPER_STALLS_MAX,
        }),
    )
}

/// What the module says when it has no rounds log to go on.
const FALLBACK_WORDS: &str = "Goal loop: the rounds log is missing or damaged; the harness relies on the engine's stream, the silence limit and the deadline.";

/// The longest summary of a done claim kept.
const SUMMARY_CHARS: usize = 300;
/// How long the rounds log may stay missing, with the loop claimed, before the module says it works without it.
const OBSERVER_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// The module, or `None` when it is off for this run: switched off, an engine without a goal plugin, or no plugin folder in the image.
/// `Hooks::standard` calls it once per run.
pub fn hook(env: &HookEnv) -> Option<Arc<dyn DirectHook>> {
    hook_with(env, GoalSettings::from_env())
}

/// As [`hook`] with these settings: a test names the plugin folder, the product reads them from the environment.
pub fn hook_with(env: &HookEnv, settings: GoalSettings) -> Option<Arc<dyn DirectHook>> {
    GoalHook::for_engine(&env.engine, settings).map(|h| h as Arc<dyn DirectHook>)
}

/// As [`hook_with`], listening to the user's messages `feed` reports (issue 1155): the standard set wires it to the message module.
pub fn hook_hearing(
    env: &HookEnv,
    settings: GoalSettings,
    feed: &crate::direct::hooks::UserMessages,
) -> Option<Arc<dyn DirectHook>> {
    GoalHook::for_engine(&env.engine, settings).map(|h| {
        h.hear(feed);
        h as Arc<dyn DirectHook>
    })
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Whether the module can run for `engine` here: a plugin loop needs the plugin folder of the image, a loop the harness drives needs nothing.
fn runs_here(engine: &GoalEngine, settings: &GoalSettings) -> bool {
    engine.kind == LoopKind::Harness || settings.plugin_dir.join("lock.json").is_file()
}

/// The worker's line that says the goal loop is armed: how the loop runs, the size of the goal text, the first 16 characters of
/// its SHA-256 in hex ([`settings::goal_checksum`]) and which of its three forms it is ([`GoalSettings::goal_form`]). It holds no word
/// of the prompt or of the goal text. The scripted goal row compares the checksum with the text it expects for the run; nothing in the
/// product reads the line.
pub fn armed_line(plugin: bool, cfg: &GoalSettings, prompt: &str) -> String {
    let how = if plugin {
        "plugins placed"
    } else {
        "the harness drives the loop"
    };
    format!(
        "direct turn goal loop armed: {how}, goal text {} bytes, sha256 {}, form {}",
        cfg.goal_text.len(),
        settings::goal_checksum(&cfg.goal_text),
        cfg.goal_form(prompt)
    )
}

/// The limits of the machine for this engine's loop.
fn limits_of(engine: &GoalEngine, settings: &GoalSettings) -> Limits {
    match engine.kind {
        LoopKind::Plugin => Limits {
            who: engine.label,
            ..settings.limits()
        },
        LoopKind::Harness => harness::harness_limits(settings, engine.label),
    }
}

/// The monotonic time of tokio's clock (it can be paused in tests) as a std instant.
fn now() -> Instant {
    tokio::time::Instant::now().into_std()
}

/// The wall-clock time of an instant of [`now`]'s clock, for a comparison with the modification time of a file.
fn wall_clock_of(at: Instant) -> Option<SystemTime> {
    SystemTime::now().checked_sub(now().saturating_duration_since(at))
}

/// The sentence every stop of the brake inside a round ends with: what the user can run next. The detail of a run is cut at 1,000
/// characters (`MAX_DIRECT_DETAIL_CHARS`), so the sentence is short. Issue 1423: the round watch stops only with the rule
/// `round-no-progress`, one of `GOAL_NO_PROGRESS_RULES`, which ends the run `stalled` (run-session's `run_stop`), so the sentence never meets a
/// rule whose run stays `complete`; `ham resume <runId>` continues a stalled run with the request it was started with. `uploaded` says the
/// run's request lists files `ham` uploaded: the service refuses the resume of such a run, and `ham continue` with the same `--attach`
/// uploads the files again.
pub fn next_step_words(run_id: &str, uploaded: bool) -> String {
    if uploaded {
        format!(
            "Next: ham continue {run_id} '<prompt>' with the same --attach continues it and uploads the files again."
        )
    } else {
        format!("Next: ham resume {run_id}.")
    }
}

/// Issue 1423: [`next_step_words`] for the run of `request`: a request that lists files `ham` uploaded (`uploads`) gets the words of a run
/// with uploads. The round watch of the module takes this sentence at startup.
pub fn next_step_of(run_id: &str, request: &StartDirectRunRequest) -> String {
    next_step_words(run_id, !request.uploads.is_empty())
}

#[derive(Clone, Debug)]
struct Paths {
    /// The plugin's state file; `None` in a loop the harness drives (no plugin, no file).
    state: Option<PathBuf>,
    /// Issue 1338: the repository of the run, where a `BLOCKED:` line's decision record is looked for.
    repo: PathBuf,
    /// Issue 1338: the folder the run chose for `.ham` when it started (`records::choose`); `None` when the repository holds both folders.
    records: Option<&'static str>,
}

#[derive(Debug)]
enum Phase {
    /// Not started, or off for this run.
    Off,
    /// The files are placed; the engine has not been seen to claim the goal.
    Armed,
    /// The loop runs.
    Running,
    /// The loop was told to stop and the round in flight may finish.
    Braking {
        brake: Brake,
        since: Instant,
        deadline: Instant,
    },
    /// The brake inside a round fired and the engine is idle: the last turn was voted. The next turn end ends the run with the brake's
    /// words, whatever the turn did.
    Final {
        brake: Brake,
    },
    /// A message of the user that begins with "stop" ended the loop (issue 1155): the plugin's state file is cleared, so the engine
    /// starts no more goal rounds; a round already under way finishes, then the module has no opinion and the run ends as the engine
    /// stopped. Not a brake: the run gets no words of the harness.
    Stopping {
        since: Instant,
    },
    Finished,
}

/// How the drain after a brake came out.
enum Drained {
    /// The module was not braking.
    NotBraking,
    /// The drain is over: the round in flight ended and the engine is quiet (`idle`), or the drain's time ran out.
    Over { brake: Brake, idle: bool },
}

#[derive(Debug)]
struct Core {
    phase: Phase,
    machine: Machine,
    paths: Option<Paths>,
    owner: Option<(u32, u32)>,
    armed_at: Option<Instant>,
    /// When the first turn end found the goal not (yet) claimed.
    unclaimed_since: Option<Instant>,
    last_round_event: Option<Instant>,
    noted_ends: u64,
    /// Issue 1439: the prompt of the checks of the goal card this module voted, until the driver reports it sent (`PromptSent`).
    checks_text: Option<String>,
    /// Issue 1439: the prompt of the open checks of the goal card this module voted for a continue after a round that ended
    /// aborted ([`abort_checks_prompt`]), until the driver reports it sent.
    abort_checks_text: Option<String>,
    /// Issue 1439: the loop went on without a changed file ([`Decision::GoOn`]): the goal quotes the checks of the goal card from then on.
    quote_checks: bool,
    fallback_noted: bool,
    /// The loop the harness drives: rounds counted so far.
    rounds: u64,
    /// The loop the harness drives: the round in progress was started by a follow-up prompt of this module, so it may end in a claim. Any other
    /// prompt (the user's, a notice, another module's) starts a round that cannot.
    verifying: bool,
    /// The loop the harness drives: the verification prompt has been sent in this session; the prompts after it are continue prompts.
    asked: bool,
    /// The loop the harness drives: every tree the work has been in during the run (fingerprints, the first one included). A round that ends in one
    /// of them made no progress, whatever the round before looked like; this is what stops a cycle of edits that undo each other.
    seen: BTreeSet<String>,
    /// The loop the harness drives: the tree at the end of the last round, the base of the machine of a fresh session.
    last_tree: Option<String>,
    /// The loop the harness drives: the follow-up the module voted and the driver has not yet reported as sent.
    followup: Option<String>,
    /// Issue 1163: the note of that follow-up (its words and fields), until the driver begins the prompt; a prompt that a message of the
    /// user took the place of is never begun and leaves no note.
    followup_note: Option<(String, Value)>,
    /// Issue 1163: the note of a prompt of this module that the driver began (`PromptSent` with this module as its origin), with the
    /// prompt's number: written at `PromptWritten` of that number, so a prompt whose write failed (the engine was gone) has none.
    note_on_write: Option<(u32, String, Value)>,
    /// Issue 1155: the messages of the user this module heard, counted from 1.
    messages: usize,
    /// Issue 1155: those messages that are part of the goal, oldest first (issue 1163: an earlier machine's in the server's order, each
    /// with the mark of a delivery that is not confirmed).
    heard: Vec<heard::Heard>,
    /// Issue 1410: the notes of the messages the engine's last message left unanswered were written (once per run).
    answers_noted: bool,
    /// Issue 1155, the loop the harness drives: the round in flight began with this message of the user.
    after_message: Option<usize>,
    /// Issue 1155, the loop the harness drives: the round in flight began with this message, which ends the loop.
    stop_message: Option<usize>,
    /// Issue 1163: the newest message of the user that went out is one that ended the loop. Once a message ended the loop, each later
    /// message sets it anew.
    last_was_stop: bool,
    /// Issue 1163: the number of the prompt that carried that message (the newest `PromptSent` when the message module told of the
    /// delivery), and whether its answer arrived without an error. Only then did the engine answer the Stop, and no prompt follows that
    /// answer, the review round's included ([`DirectHook::answered_stop`]).
    stop_prompt: Option<(u32, bool)>,
    /// The number of the newest `PromptSent`.
    prompt_no: u32,
    /// Issue 1163: a message of the user ended the loop in this run.
    stopped_by_message: bool,
    /// Issue 461: the brake whose stop this module handed to the driver's question rule ([`TurnVote::StopUnlessAsked`]), until the run ends
    /// (the seal votes the stop with its words) or a prompt after the question sets the goal again.
    asked_stop: Option<Brake>,
    /// Issue 1338: the brake of [`Self::asked_stop`] asks the person to choose: its `BLOCKED:` line names options
    /// ([`rounds::names_options`]), judged once when the stop was handed on.
    asks_to_choose: bool,
}

#[derive(Debug, Default)]
struct WireState {
    last_line: Option<Instant>,
    /// Ids of the calls of the completion tool.
    tool_ids: BTreeSet<String>,
    /// The model's accepted call of the completion tool, with its summary, until the supervisor takes it.
    candidate: Option<Option<String>>,
    /// The tool calls of the turn in progress (the loop the harness drives counts a round's model calls from them).
    turn_calls: u32,
}

/// What the brake inside a round shares between the wire, the looks at the tree and the turn end.
struct RoundWatch {
    watch: Mutex<Watch>,
    /// The brake the monitor raised, until the turn end takes it.
    brake: Mutex<Option<Brake>>,
    /// The rule of the watch that raised that brake (issue 1234), for the last-turn prompt; `None` for a brake of another rule.
    kind: Mutex<Option<StopKind>>,
    /// The wall-clock start of the stretch that brake is about (issue 1139): the turn end asks whether the records changed since.
    brake_since: Mutex<Option<SystemTime>>,
    /// The wait for helper agents that reached a limit and whose prompt the monitor cancelled, until the turn end takes it.
    helper: Mutex<Option<HelperStall>>,
    /// The monitor stops: it raised a brake, the loop is over or the engine is gone.
    stop: AtomicBool,
    /// Where the evidence that a command is running comes from; none when the engine has no user of its own or the setting is off.
    probe: Option<Arc<dyn CommandProbe>>,
    /// Where the CPU of the session outside agentd and the engine is read; none when the signal is off or the engine has no user of its own.
    busy: Option<Arc<dyn BusyProbe>>,
    /// The seconds of the window that were held back for a running command when the brake fired; the brake's event says so.
    held_s: AtomicU64,
}

/// Looks at the tree while tool calls come and raises the brake of [`watch`] when the calls make no progress. When a prompt is open (the
/// one long prompt that never ends) it is cancelled, once, through the driver; when the engine's own follow-up round is the
/// one that polls, no prompt is open and the next turn-end vote takes the brake. Every `every` while a call is pending or a command was
/// seen running it also samples the evidence that a command of the engine's user is running (a few files of `/proc`, on a thread that may
/// block) and tells the watch before the tree is looked at.
async fn monitor(
    rw: Arc<RoundWatch>,
    tree: Arc<TreeFp>,
    ctl: DriverCtl,
    env: HookEnv,
    poll: std::time::Duration,
    every: std::time::Duration,
) {
    let mut sampled: Option<Instant> = None;
    let mut cpu_read: Option<Instant> = None;
    loop {
        tokio::time::sleep(poll).await;
        if rw.stop.load(Ordering::Relaxed) {
            return;
        }
        // The CPU of the session outside agentd and the engine is read on the same beat, whether or not a call is waiting: the brake
        // judges a stretch from two readings, and the first has to be there when the stretch begins.
        if let Some(busy) = &rw.busy
            && cpu_read.is_none_or(|at| now().saturating_duration_since(at) >= every)
        {
            let busy = busy.clone();
            let at = now();
            let ticks = tokio::task::spawn_blocking(move || busy.read())
                .await
                .ok()
                .flatten();
            lock(&rw.watch).cpu(at, ticks);
            cpu_read = Some(at);
        }
        let exposed = lock(&rw.watch).exposed();
        if let Some(probe) = &rw.probe
            && exposed
            && sampled.is_none_or(|at| now().saturating_duration_since(at) >= every)
        {
            let probe = probe.clone();
            let at = now();
            let evidence = tokio::task::spawn_blocking(move || probe.sample(at))
                .await
                .unwrap_or(Command::Unknown);
            // The evidence is told at the instant it was asked for: the ages in it are those of that moment.
            let note = {
                let mut w = lock(&rw.watch);
                w.command(at, evidence);
                w.take_note()
            };
            if let Some(note) = note {
                note_hold(&env, note);
            }
            sampled = Some(at);
        }
        // The wait for helper agents is judged on every beat: a limit reached cancels the prompt, which ends the helper calls it holds.
        let stall = lock(&rw.watch).helper_stall(now());
        if let Some(stall) = stall {
            let can_cancel = ctl.prompt_open();
            if can_cancel {
                *lock(&rw.helper) = Some(stall);
                let _ = ctl.interrupt();
            } else {
                let (text, fields) = helper_stall_note(&stall, "the engine", false, false, 0);
                note_event(&env, "helper-stall", &text, fields);
            }
        }
        if !lock(&rw.watch).wants_look(now(), every) {
            continue;
        }
        let fp = tree.fingerprint().await;
        let (brake, held, note, since, kind) = {
            let mut w = lock(&rw.watch);
            let brake = w.look(now(), fp);
            (
                brake,
                w.protected(),
                w.take_note(),
                w.unchanged_since(),
                w.fired(),
            )
        };
        // A stretch of the unchanged tree that the session's CPU excused is told to the run's events.
        if let Some(note) = note {
            note_hold(&env, note);
        }
        if let Some(brake) = brake {
            rw.held_s.store(held.as_secs(), Ordering::Relaxed);
            *lock(&rw.brake_since) = wall_clock_of(since);
            *lock(&rw.kind) = kind;
            *lock(&rw.brake) = Some(brake);
            rw.stop.store(true, Ordering::Relaxed);
            if ctl.prompt_open() {
                let _ = ctl.interrupt();
            }
            return;
        }
    }
}

/// The run's event for a change of the hold on the brake: when it began (what holds it back and how old that command is) and when it
/// ended. The words say what the harness did, never that the command's work is good or will finish.
fn note_hold(env: &HookEnv, note: HoldNote) {
    match note {
        HoldNote::Held { age } => note_event(
            env,
            "hold",
            &format!(
                "Goal loop: the stall brake is held back: a command that began {} ago has used the CPU lately, so the calls that wait for it are not counted.",
                span(age)
            ),
            json!({"ageS": age.as_secs()}),
        ),
        HoldNote::Busy { pct, span: stretch } => note_event(
            env,
            "hold",
            &format!(
                "Goal loop: the stall brake is held back: the session CPU outside agentd and the engine was busy at {pct} percent over the last {}, so the calls that waited are not counted.",
                span(stretch)
            ),
            json!({"busyPct": pct, "spanS": stretch.as_secs()}),
        ),
        HoldNote::Released { held } => note_event(
            env,
            "release",
            &format!(
                "Goal loop: the stall brake counts calls again: the command has not used the CPU for a while. It was held back for {} in all.",
                span(held)
            ),
            json!({"heldS": held.as_secs()}),
        ),
    }
}

/// One line of the run's log and one `turn.progress` event of kind `goal-loop` for the terminal app.
fn note_event(env: &HookEnv, phase: &str, text: &str, fields: Value) {
    // The run's secret values first (what the engine printed in a goal summary may be one it was given), then the key ids and the line shape.
    let text = scrub_detail(&env.secrets.redact(text));
    let fields = env.secrets.redact_json(&fields);
    env.log
        .line(&format!("direct turn goal loop {phase}: {text}"));
    let mut payload =
        json!({"turn": DIRECT_TURN, "kind": "goal-loop", "phase": phase, "text": text});
    if let (Some(into), Some(from)) = (payload.as_object_mut(), fields.as_object()) {
        for (k, v) in from {
            into.insert(k.clone(), v.clone());
        }
    }
    env.rec.record(EventType::TurnProgress, payload);
}

/// Which processes the evidence of a running command and of the session's CPU looks at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Evidence {
    /// Every process of the engine's user (the microVM: the engine has a user of its own).
    User(u32),
    /// The processes below the engine's: in a Landlock sandbox the engine shares agentd's user, which cannot tell them apart.
    Below,
    /// No evidence: the engine shares agentd's user and nothing else marks its processes (a developer machine, a test).
    Off,
}

/// The evidence a run gets for its engine user and its confinement. The user wins when there is one.
pub fn evidence_choice(engine_uid: Option<(u32, u32)>, sandboxed: bool) -> Evidence {
    match (engine_uid, sandboxed) {
        (Some((uid, _)), _) => Evidence::User(uid),
        (None, true) => Evidence::Below,
        (None, false) => Evidence::Off,
    }
}

/// Where the evidence that a command is running comes from.
enum ProbeSource {
    /// The product: the processes of the run's engine user in the real `/proc`.
    Engine,
    /// A test names the probe (they run as one user, so there is no engine user to look at).
    Given(Arc<dyn CommandProbe>),
    /// A test names the engine user and a `/proc` tree of its own; the probe is chosen as the product chooses it.
    Proc {
        uid: Option<(u32, u32)>,
        root: PathBuf,
    },
    /// No evidence of a running command (a test that is about the session's CPU alone).
    Off,
}

/// Where the CPU of the session outside agentd and the engine is read.
enum BusySource {
    /// The product: `/proc` of the machine, when the engine has a user of its own.
    Engine,
    /// A test names the reading.
    Given(Arc<dyn BusyProbe>),
    /// A test names a `/proc` tree; read as the product reads it when the engine user is named (`for_engine_over_proc`).
    Proc(PathBuf),
    /// No reading (the tests that name a command probe: they run as one user and need a brake that does not move with the machine's load).
    None,
}

/// The goal module of one run.
pub struct GoalHook {
    settings: GoalSettings,
    engine: &'static GoalEngine,
    env: OnceLock<HookEnv>,
    core: Mutex<Core>,
    wire: Mutex<WireState>,
    reader: Mutex<Option<RoundsReader>>,
    tree: OnceLock<Arc<TreeFp>>,
    /// The brake inside a round; present when the tree could be read.
    round: OnceLock<Arc<RoundWatch>>,
    /// The settings of this run: the stage's, with the start request's `goal` member laid over them. Set by `arm`.
    effective: OnceLock<GoalSettings>,
    /// Where the evidence that a command is running comes from; the product builds it from the engine's user in `arm`.
    source: ProbeSource,
    /// Where the session's CPU is read.
    busy: BusySource,
    /// The last turn is open: the prompt of [`FINAL_PROMPT`] was sent and not yet answered.
    final_open: Arc<AtomicBool>,
    /// The number of that prompt.
    final_no: AtomicU32,
    /// How long the last turn may take, set when it is voted.
    final_budget: Mutex<Duration>,
    /// The text of the last-turn prompt that was voted (issue 1234: it names the rule that fired), to know it when it is sent.
    final_text: Mutex<Option<String>>,
    /// The files that differ from the base at the last turn end, as the driver measured them (`TurnEnd::files_changed`); the brake event carries the
    /// count, so the card of a run that changed no file says that nothing was delivered.
    last_files: Mutex<Option<u32>>,
    /// Stalled waits for helper agents that were cancelled in this run; kept across fresh sessions.
    helper_stalls: AtomicU32,
    /// The nonce of the claim line of the loop the harness drives (`harness`); made when the module arms.
    nonce: OnceLock<String>,
    /// The prompts and the runs of the engine, for what it spent outside the prompts that reported usage.
    outside: Mutex<OutsideUsage>,
    /// Which starts of the rounds log are noted as rounds of the engine's own.
    own_starts: Mutex<rounds::OwnStarts>,
    /// Issue 1045: the length of the rounds log when the engine process that runs now was started (0 for the first process): the
    /// lines of that process follow it.
    process_from: AtomicU64,
    /// Which ends of the rounds log are noted.
    ends_noted: Mutex<rounds::EndsNoted>,
    /// Issue 1110: every round the rounds log held, for the summary's `goalRounds`.
    seen: Mutex<rounds::RoundsSeen>,
    /// Issue 1110 (protocol 1.75.0): the tree when the worker last read a round's end (the tree as the session began, before the first), the
    /// base of the next round's count of changed files; `None` when it is not known.
    last_end: Mutex<Option<String>>,
    /// Issue 1439: what the rounds bring beside changed files.
    news: Mutex<news::Reader>,
    /// Issue 1174 (protocol 1.78.0): the rule of the brake whose stop this module voted, for the summary's `goalStop`.
    stopped_by: Mutex<Option<Rule>>,
}

impl std::fmt::Debug for GoalHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GoalHook")
            .field("core", &*lock(&self.core))
            .finish_non_exhaustive()
    }
}

impl GoalHook {
    /// Listens to the user's messages the message module delivers (issue 1155); see [`GoalHook::user_message`].
    pub fn hear(self: &Arc<Self>, feed: &crate::direct::hooks::UserMessages) {
        let me = Arc::downgrade(self);
        feed.listen(Arc::new(move |text: &str| {
            if let Some(h) = me.upgrade() {
                h.user_message(text);
            }
        }));
        let me = Arc::downgrade(self);
        feed.listen_before(Arc::new(
            move |messages: &[crate::direct::hooks::EarlierMessage]| {
                if let Some(h) = me.upgrade() {
                    h.earlier_messages(messages);
                }
            },
        ));
    }

    /// Issue 1163: the messages of the user from the machines of the run before this one, in the server's order, oldest first, told once at
    /// the start of a later machine (the message module reads them from the control plane, and this machine's first prompt carries them).
    /// They join the goal as the messages of this machine do and count before them, so the loop's prompts of this machine quote them and
    /// the plugin's state file gets them at once. A message the control plane holds as handed with no report of its delivery keeps that
    /// label in the goal ([`heard::UNCONFIRMED_LABEL`]). A message among them that orders a stop is not quoted and ends nothing: the loop of the machine that
    /// took it has answered it. Nothing happens with `AGENTD_GOAL_MESSAGES` off, with `run.prompt_as_goal = false`, or when the loop is not
    /// running.
    pub fn earlier_messages(&self, messages: &[crate::direct::hooks::EarlierMessage]) {
        let cfg = self.cfg().clone();
        if !cfg.follow_messages || !cfg.quote_messages {
            return;
        }
        let (n, state, owner) = {
            let mut c = lock(&self.core);
            if !matches!(c.phase, Phase::Armed | Phase::Running) || c.stop_message.is_some() {
                return;
            }
            let mut n = 0;
            for m in messages {
                c.messages += 1;
                if !(cfg.stop_messages && heard::is_stop_message(&m.text)) {
                    let told = c.messages;
                    c.heard.push(heard::Heard {
                        text: m.text.clone(),
                        unconfirmed: m.unconfirmed,
                        told,
                    });
                    n += 1;
                }
            }
            (n, c.paths.as_ref().and_then(|p| p.state.clone()), c.owner)
        };
        if n == 0 {
            return;
        }
        if !self.drives_itself()
            && let Some(state) = &state
        {
            self.write_goal(state, owner);
        }
        let label = self.engine.label;
        let words = if n == 1 {
            format!(
                "Goal loop: your message from the earlier sessions of this run is part of the goal; {label}'s goal prompts quote it."
            )
        } else {
            format!(
                "Goal loop: your {n} messages from the earlier sessions of this run are part of the goal; {label}'s goal prompts quote them."
            )
        };
        self.note_with("message", &words, json!({"earlier": n}));
    }

    /// A message of the user went out to the engine (issue 1155). While the loop runs, a message that orders a stop ends it
    /// (the loop the harness drives sends nothing after the engine's answer; the plugin's state file is cleared and the module waits for the round under way),
    /// and every other message is part of the goal from now on: the loop the harness drives quotes it in its prompts, and the goal of the
    /// plugin's state file gets it at once, so the plugin's next question quotes it. Called at the delivery, on the message module's
    /// thread, before the engine's run that answers the message can end. Nothing happens with `AGENTD_GOAL_MESSAGES` off or when the loop
    /// is not running (off, braking, ended). With the request's `goal.promptAsGoal: false` (`run.prompt_as_goal = false`) no message ends
    /// the loop and none is quoted: a message that orders a stop is an ordinary message.
    pub fn user_message(&self, text: &str) {
        let cfg = self.cfg().clone();
        if !cfg.follow_messages {
            return;
        }
        // The user's switch of the prompt as the goal (`run.prompt_as_goal = false`) turns the Stop rule off too.
        let stop = cfg.stop_messages && heard::is_stop_message(text);
        let harness = self.drives_itself();
        let (n, state, owner) = {
            let mut c = lock(&self.core);
            // Issue 1163: the engine answers this message last, so whether it orders a stop decides the review round, also after the
            // loop ended (an ordinary message after a stop gives the round back, a stop after that takes it away again).
            // A message to a loop that never ran, or that ended another way, leaves the round as it is.
            let running =
                matches!(c.phase, Phase::Armed | Phase::Running) && c.stop_message.is_none();
            if running || c.stopped_by_message {
                c.last_was_stop = stop;
                // The message module tells of a delivery inside the event of the prompt that carries it.
                c.stop_prompt = stop.then_some((c.prompt_no, false));
            }
            // A stop is final: in the loop the harness drives it waits for the end of its round, and a later message does not undo it.
            if !running {
                return;
            }
            // Issue 1528: the engine gets a round to act on the message before the same `BLOCKED:` line ends the run.
            c.machine.blocked = None;
            c.stopped_by_message |= stop;
            c.messages += 1;
            let n = c.messages;
            if !stop && cfg.quote_messages {
                c.heard.push(heard::Heard {
                    told: n,
                    ..heard::Heard::delivered(text)
                });
            }
            if harness {
                if stop {
                    c.stop_message = Some(n);
                } else {
                    c.after_message = Some(n);
                }
            }
            (n, c.paths.as_ref().and_then(|p| p.state.clone()), c.owner)
        };
        let label = self.engine.label;
        let fields = json!({"message": n});
        if stop {
            let words = match &state {
                Some(state) if !harness => {
                    if let Err(e) = write_state(state, &cleared_state(), owner)
                        && let Some(env) = self.env()
                    {
                        env.log.line(&format!(
                            "direct turn goal loop: the state file could not be cleared: {e}"
                        ));
                    }
                    lock(&self.core).phase = Phase::Stopping { since: now() };
                    format!(
                        "Goal loop: your message {n} orders a stop, so the goal is cleared and {label} starts no more goal rounds; a round already under way finishes first."
                    )
                }
                _ => format!(
                    "Goal loop: your message {n} orders a stop, so no goal prompt follows {label}'s answer to it."
                ),
            };
            self.note_with("stop", &words, fields);
            return;
        }
        let words = if !cfg.quote_messages {
            format!(
                "Goal loop: your message {n} is taken; the goal stays the fixed goal text, so the goal prompts do not quote it."
            )
        } else if heard::fits_with(text, self.asks_answers(&cfg)) {
            format!(
                "Goal loop: your message {n} is part of the goal now; {label}'s goal prompts after it quote it."
            )
        } else {
            format!(
                "Goal loop: your message {n} is part of the goal now; it is too long to quote, so {label}'s goal prompts name it."
            )
        };
        if cfg.quote_messages
            && !harness
            && let Some(state) = &state
        {
            self.write_goal(state, owner);
        }
        self.note_with("message", &words, fields);
    }

    /// The goal text the loop quotes now: the run's goal text and the user's later messages under it (issue 1155), ended with the answer
    /// rule while the stage asks for it (issue 1410).
    fn goal_now(&self) -> String {
        let heard = lock(&self.core).heard.clone();
        let cfg = self.cfg();
        let goal = heard::goal_with_heard(&cfg.goal_text, &heard, self.asks_answers(cfg));
        self.checks_quoted(&goal).unwrap_or(goal)
    }

    /// Issue 1439: `goal` with the checks of the goal card, once the loop went on without a changed file; `None` before, and with no card.
    fn checks_quoted(&self, goal: &str) -> Option<String> {
        let paths = {
            let c = lock(&self.core);
            c.paths.clone().filter(|_| c.quote_checks)?
        };
        goal_with_checks(&paths.repo, goal_card(&paths).as_deref(), goal)
    }

    /// Issue 1439: what the round that ended brought beside changed files ([`news`]). `changed`: a file of the work changed in it.
    async fn round_news(&self, changed: bool) -> machine::News {
        let lines = match self.tree.get().cloned() {
            Some(tree) => tokio::task::spawn_blocking(move || tree.record_lines())
                .await
                .unwrap_or_default(),
            None => Vec::new(),
        };
        let paths = lock(&self.core).paths.clone();
        let checks = paths.and_then(|p| {
            let root = p.repo.canonicalize().ok()?;
            card_checks(&root, goal_card(&p).as_deref())
                .map(|(_, lines, _)| news::commands_of(&lines))
        });
        let working = self.still_works(changed).await;
        let mut r = lock(&self.news);
        r.records_read(&lines);
        r.set_checks(checks.unwrap_or_default());
        // Issue 1508: a command the run started works, or did as the last round ended.
        r.held = working || lock(&self.core).machine.worked;
        // What a round with a changed file brought uses nothing of the bounds that start with it.
        let mut news = r.take();
        news.working = working;
        lock(&self.core).machine.look = r.look;
        if changed {
            r.file_changed();
        } else {
            r.files_same();
        }
        news
    }

    /// Issue 1508: the evidence of a running command, sampled as a round ends ([`Watch::works_on`]).
    async fn still_works(&self, changed: bool) -> bool {
        let Some(rw) = self.round.get() else {
            return false;
        };
        let (at, probe) = (now(), rw.probe.clone().filter(|_| !changed));
        let sample = move || probe.map_or(Command::Unknown, |p| p.sample(at));
        let evidence = tokio::task::spawn_blocking(sample).await;
        lock(&rw.watch).works_on(at, changed, evidence.unwrap_or(Command::Unknown))
    }

    /// Issue 1508: one `hold` event when the run has only waited for as many rounds as would have ended it.
    fn note_wait(&self, at: Instant) {
        let mut c = lock(&self.core);
        let Some((since, rounds)) = c.machine.take_wait() else {
            return;
        };
        let works = ["", "; a command still works"][usize::from(c.machine.worked)];
        let look = c.machine.look;
        drop(c);
        let look = look.map_or(String::new(), |l| format!("; the last look ran {l}"));
        let age = at.saturating_duration_since(since).as_secs();
        let began = format_rfc3339(now_unix().saturating_sub_unsigned(age));
        // A line of the client holds 160 characters.
        let text = format!(
            "Goal loop: {} has only waited since {began} ({rounds} rounds){works}{look}.",
            self.engine.label
        );
        self.note_with("hold", &text, json!({"ageS": age}));
    }

    /// Issue 1439: the loop goes on without a changed file: the goal quotes the checks of the card from now on, and a `go-on` note says why.
    fn go_on(&self, from: u64, to: u64, news: machine::News) {
        lock(&self.core).quote_checks = true;
        let paths = lock(&self.core).paths.clone();
        let card_there = paths.is_some_and(|p| {
            let root = p.repo.canonicalize().unwrap_or_else(|_| p.repo.clone());
            goal_card(&p)
                .and_then(|rel| crate::direct::report::plan::read_source(&root, &rel))
                .is_some()
        });
        let card = if self.checks_quoted("").is_some() {
            CardQuote::Checks
        } else if card_there {
            CardQuote::NoChecks
        } else {
            CardQuote::NoCard
        };
        self.note_with(
            "go-on",
            &go_on_text(from, to, news, card),
            json!({"from": from, "to": to}),
        );
    }

    /// Issue 1410: whether the goal asks the engine for one line per quoted message, and the run's end checks those lines: the stage's
    /// `AGENTD_GOAL_MESSAGE_ANSWERS` is on and the goal follows and quotes the user's messages.
    fn asks_answers(&self, cfg: &GoalSettings) -> bool {
        cfg.answer_messages && cfg.follow_messages && cfg.quote_messages
    }

    /// Issue 1410: at the run's end, one `goal-loop` note for each message of the goal that the engine's last message (`last`) and the
    /// message before the review round (`before`) give no line for (phase `unanswered`) or say it did not act on (phase `not-acted`). A
    /// note names the user's number ([`heard::Heard::told`]); the lines name the goal's. Nothing while the stage's switch or the user's
    /// switch keeps the rule out of the goal, when the loop never ran, after the user's cancel, or a second time. Nothing either when the
    /// session ended on its deadline (`outcome` `StoppedTimeout`, every slice that hands the run over among them): the engine had no
    /// chance to write its last message, and the next session of the run quotes the same messages and checks them at its end.
    fn note_answers(&self, outcome: DirectOutcome, last: Option<&str>, before: Option<&str>) {
        let cfg = self.cfg();
        if outcome == DirectOutcome::StoppedTimeout
            || !self.asks_answers(cfg)
            || self.user_cancelled()
        {
            return;
        }
        let heard = {
            let mut c = lock(&self.core);
            if matches!(c.phase, Phase::Off) || c.answers_noted {
                return;
            }
            c.answers_noted = true;
            c.heard.clone()
        };
        if heard.is_empty() {
            return;
        }
        let texts: Vec<&str> = [last, before].into_iter().flatten().collect();
        let label = self.engine.label;
        for (i, (m, d)) in heard
            .iter()
            .zip(heard::dispositions(heard.len(), &texts))
            .enumerate()
        {
            let n = if m.told > 0 { m.told } else { i + 1 };
            let fields = json!({ "message": n });
            match d {
                heard::Disposition::Acted => {}
                heard::Disposition::Missing => self.note_with(
                    "unanswered",
                    &format!(
                        "Goal loop: {label}'s last message has no line for your message {n}; the run does not say whether it acted on it."
                    ),
                    fields,
                ),
                heard::Disposition::NotActed(reason) => {
                    let reason = reason.trim_end_matches(['.', ' ']);
                    let words = if reason.trim().is_empty() {
                        format!(
                            "Goal loop: {label} says it did not act on your message {n} and gives no reason."
                        )
                    } else {
                        format!(
                            "Goal loop: {label} says it did not act on your message {n}: {reason}."
                        )
                    };
                    self.note_with("not-acted", &words, fields);
                }
            }
        }
    }

    /// Gives the open records of the plugin's state file the goal text of now ([`state::with_goal`]); writes nothing when they hold it
    /// already. The plugin writes the file without a lock, so a write of the plugin that began before this one can put the old text
    /// back: every look of a running loop calls this again ([`GoalHook::advance`]).
    fn write_goal(&self, state: &std::path::Path, owner: Option<(u32, u32)>) {
        let Some(bytes) = crate::direct::snapshot::read_regular_nofollow(state) else {
            return;
        };
        if let Some(text) = state::with_goal(&bytes, &self.goal_now())
            && let Err(e) = write_state(state, &text, owner)
            && let Some(env) = self.env()
        {
            env.log.line(&format!(
                "direct turn goal loop: the goal could not be written: {e}"
            ));
        }
    }

    /// The module for the engine profile `engine`, or `None` when it is off: switched off, an engine with no goal plugin, or no plugin
    /// folder (`lock.json`) in `settings.plugin_dir`.
    pub fn for_engine(engine: &str, settings: GoalSettings) -> Option<Arc<Self>> {
        if !settings.enabled {
            return None;
        }
        let engine = goal_engine(engine)?;
        runs_here(engine, &settings).then(|| Self::new(settings, engine))
    }

    /// The module with these settings for this engine (tests register it through `Deps.hooks`).
    pub fn new(settings: GoalSettings, engine: &'static GoalEngine) -> Arc<Self> {
        Self::new_with(settings, engine, ProbeSource::Engine, BusySource::Engine)
    }

    /// As [`for_engine`](Self::for_engine) with the evidence that a command is running taken from `probe` instead of the process table of
    /// the engine's user (tests: they run as one user, so there is no engine user to look at).
    pub fn for_engine_with_probe(
        engine: &str,
        settings: GoalSettings,
        probe: Arc<dyn CommandProbe>,
    ) -> Option<Arc<Self>> {
        Self::for_engine_from(
            engine,
            settings,
            ProbeSource::Given(probe),
            BusySource::None,
        )
    }

    /// As [`for_engine`](Self::for_engine) with the CPU of the session taken from `busy` (tests: they run as one user, so the real reading is off).
    pub fn for_engine_with_busy(
        engine: &str,
        settings: GoalSettings,
        busy: Arc<dyn BusyProbe>,
    ) -> Option<Arc<Self>> {
        Self::for_engine_from(engine, settings, ProbeSource::Off, BusySource::Given(busy))
    }

    /// As [`for_engine`](Self::for_engine) for a run whose engine user is `uid` (as `StartupCtx.engine_uid` names it) and whose process table
    /// is the `/proc` tree at `root`: the evidence is chosen, logged and read exactly as in the product, over files a test wrote. (A real
    /// engine user needs a root agentd; tests run as one user.)
    pub fn for_engine_over_proc(
        engine: &str,
        settings: GoalSettings,
        uid: Option<(u32, u32)>,
        root: PathBuf,
    ) -> Option<Arc<Self>> {
        Self::for_engine_from(
            engine,
            settings,
            ProbeSource::Proc {
                uid,
                root: root.clone(),
            },
            BusySource::Proc(root),
        )
    }

    fn for_engine_from(
        engine: &str,
        settings: GoalSettings,
        source: ProbeSource,
        busy: BusySource,
    ) -> Option<Arc<Self>> {
        if !settings.enabled {
            return None;
        }
        let engine = goal_engine(engine)?;
        runs_here(engine, &settings).then(|| Self::new_with(settings, engine, source, busy))
    }

    fn new_with(
        settings: GoalSettings,
        engine: &'static GoalEngine,
        source: ProbeSource,
        busy: BusySource,
    ) -> Arc<Self> {
        let machine = Machine::new(limits_of(engine, &settings));
        Arc::new(Self {
            settings,
            engine,
            env: OnceLock::new(),
            core: Mutex::new(Core {
                phase: Phase::Off,
                machine,
                paths: None,
                owner: None,
                armed_at: None,
                unclaimed_since: None,
                last_round_event: None,
                noted_ends: 0,
                checks_text: None,
                abort_checks_text: None,
                quote_checks: false,
                fallback_noted: false,
                rounds: 0,
                verifying: false,
                asked: false,
                seen: BTreeSet::new(),
                last_tree: None,
                followup: None,
                followup_note: None,
                note_on_write: None,
                messages: 0,
                heard: Vec::new(),
                answers_noted: false,
                after_message: None,
                stop_message: None,
                last_was_stop: false,
                stop_prompt: None,
                prompt_no: 0,
                stopped_by_message: false,
                asked_stop: None,
                asks_to_choose: false,
            }),
            wire: Mutex::new(WireState::default()),
            reader: Mutex::new(None),
            tree: OnceLock::new(),
            round: OnceLock::new(),
            effective: OnceLock::new(),
            source,
            busy,
            final_open: Arc::new(AtomicBool::new(false)),
            final_no: AtomicU32::new(0),
            final_budget: Mutex::new(Duration::ZERO),
            final_text: Mutex::new(None),
            last_files: Mutex::new(None),
            helper_stalls: AtomicU32::new(0),
            nonce: OnceLock::new(),
            outside: Mutex::new(OutsideUsage::default()),
            own_starts: Mutex::new(rounds::OwnStarts::default()),
            process_from: AtomicU64::new(0),
            ends_noted: Mutex::new(rounds::EndsNoted::default()),
            seen: Mutex::new(rounds::RoundsSeen::default()),
            last_end: Mutex::new(None),
            news: Mutex::new(news::Reader::default()),
            stopped_by: Mutex::new(None),
        })
    }

    /// The count of the prompts begun in the engine process that runs now and the highest start noted, as the module
    /// holds them (tests read it; nothing of the product does).
    pub fn own_starts(&self) -> rounds::OwnStarts {
        *lock(&self.own_starts)
    }

    /// Issue 1390: the continues the loop sent with no change of the tree since, as the module's goal machine counts them (tests read it;
    /// nothing of the product does).
    pub fn continues_without_change(&self) -> u32 {
        lock(&self.core).machine.kicks()
    }

    /// The settings of this run: the request's `goal` member over the stage's, once `arm` has read the request.
    fn cfg(&self) -> &GoalSettings {
        self.effective.get().unwrap_or(&self.settings)
    }

    /// Issue 616: the window of the evidence of a running command that the run's brake reads, as the probe the module built for the run
    /// holds it (the request's `commandWindowS`, else the stage's, else the default). `None` before the run armed the module, without a
    /// probe, or with a probe that keeps no window (a test's). Tests read it; nothing of the product does.
    pub fn command_window(&self) -> Option<Duration> {
        self.round.get()?.probe.as_ref()?.window()
    }

    fn limits(&self) -> Limits {
        limits_of(self.engine, &self.settings)
    }

    fn env(&self) -> Option<&HookEnv> {
        self.env.get()
    }

    /// One line of the run's log and one `turn.progress` event of kind `goal-loop` for the terminal app.
    fn note(&self, phase: &str, text: &str) {
        self.note_with(phase, text, json!({}));
    }

    /// A `goal-loop` progress event: the phase and the sentence, and the numbers and words a screen would otherwise read out of the
    /// sentence (`rounds` and `status` of a round, `rule` of a brake, `summary` of a done claim).
    fn note_with(&self, phase: &str, text: &str, mut fields: Value) {
        let Some(env) = self.env() else { return };
        // A brake names the changed files the driver measured at the last turn end; a tree that could not be measured adds nothing.
        if phase == "brake"
            && let (Some(n), Some(o)) = (*lock(&self.last_files), fields.as_object_mut())
        {
            o.insert("filesChanged".into(), json!(n));
        }
        note_event(env, phase, text, fields);
    }

    /// Switches the module off for the rest of the run (the run goes on as a plain run) and makes sure no goal is left to claim.
    fn go_off(&self, why: &str) {
        let (paths, owner) = {
            let mut c = lock(&self.core);
            c.phase = Phase::Off;
            (c.paths.clone(), c.owner)
        };
        if let Some(state) = paths.and_then(|p| p.state) {
            let _ = write_state(&state, &cleared_state(), owner);
        }
        self.note("off", &format!("Goal loop off: {why}"));
    }

    async fn arm(&self, ctx: &mut StartupCtx<'_>) -> Result<(), String> {
        let _ = self.env.set(ctx.env.clone());
        // The request's `goal` member (checked in `on_startup`) is laid over the stage's settings for this run.
        let eff = match &ctx.request.goal {
            Some(g) => self.settings.with_request(g),
            None => self.settings.clone(),
        };
        // Issue 616: the run's own command window, a top-level member of the request, over the stage's.
        let eff = eff.with_run_command_window(ctx.request.command_window_s);
        // The default goal text names the records folder of the run (COMPAT-CAH-DATA).
        let mut eff = eff;
        if let Ok(folder) = crate::direct::records::choose(ctx.repo) {
            eff.goal_text = settings::goal_text_in(folder, &eff.goal_text);
        }
        // The run's own first prompt is the goal, and the text above is its tail. A run that keeps the fixed text (the user's
        // switch, a blank prompt, a text the stage named) says so in `prompt_goal`.
        let eff = eff.with_prompt(&ctx.request.prompt);
        let _ = self.effective.set(eff);
        let cfg = self.cfg();
        let plugin = self.engine.kind == LoopKind::Plugin;
        if plugin {
            place_plugins(
                &self.settings.plugin_dir,
                ctx.config_dir,
                self.engine.plugins,
            )?;
        } else {
            self.nonce.get_or_init(harness::new_nonce);
        }
        let state = ctx.data_dir.join(self.engine.state_file);
        let rounds = ctx.data_dir.join(self.engine.rounds_file);
        for file in [&state, &rounds].into_iter().filter(|_| plugin) {
            let dir = file.parent().ok_or("a goal file has no directory")?;
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            // The engine user rewrites the state file and appends to the rounds log, so both directories are its own.
            if let Some((uid, gid)) = ctx.engine_uid {
                let mut d = Some(dir);
                while let Some(p) = d.filter(|p| *p != ctx.data_dir) {
                    std::os::unix::fs::chown(p, Some(uid), Some(gid))
                        .map_err(|e| format!("{}: {e}", p.display()))?;
                    d = p.parent();
                }
            }
        }
        for (k, v) in self.engine.env {
            ctx.engine_env.insert((*k).to_string(), (*v).to_string());
        }
        // The fingerprint of the tree as the run begins: the first round is compared with it.
        let hidden = crate::direct::goal::hidden_paths(&ctx.env.cfg.profiles_dir, &ctx.env.engine);
        let base = match TreeFp::open(&ctx.env.agent_data, ctx.repo, &hidden).await {
            Ok(t) => {
                let t = Arc::new(t);
                let base = t.fingerprint().await;
                let _ = self.tree.set(t.clone());
                // The brake inside a round: it watches the engine's tool calls and the tree from here on.
                let probe = self.command_probe(ctx);
                let busy = self.busy_probe(ctx);
                let rw = Arc::new(RoundWatch {
                    watch: Mutex::new(
                        Watch::new(cfg.watch_limits(self.engine.label), now(), base.clone())
                            .with_command_grace(cfg.command_grace)
                            .with_release_after(cfg.look_every * 6)
                            .with_busy_pct(if busy.is_some() { cfg.busy_pct } else { 0 })
                            .with_new_calls(cfg.new_calls)
                            .with_helper_limits(cfg.helper_limits())
                            .with_next_step(next_step_of(&ctx.env.run_id, ctx.request))
                            // issue 1234: the grace stop names its controls and the unfinished command
                            .with_grace_words(GraceWords::client())
                            // a window of 20 minutes is judged over 30 seconds at least; a short window (a test's) over a quarter of it
                            .with_busy_min_span(watch::BUSY_MIN_SPAN.min(cfg.round_window / 4)),
                    ),
                    brake: Mutex::new(None),
                    kind: Mutex::new(None),
                    brake_since: Mutex::new(None),
                    helper: Mutex::new(None),
                    stop: AtomicBool::new(false),
                    probe,
                    busy,
                    held_s: AtomicU64::new(0),
                });
                if self.round.set(rw.clone()).is_ok() {
                    tokio::spawn(monitor(
                        rw,
                        t,
                        ctx.env.ctl.clone(),
                        ctx.env.clone(),
                        cfg.poll,
                        cfg.look_every,
                    ));
                }
                base
            }
            Err(e) => {
                ctx.env.log.line(&format!(
                    "direct turn goal loop: no tree fingerprint, rounds count as progress: {e}"
                ));
                None
            }
        };
        if plugin {
            let created = format_rfc3339(now_unix());
            write_state(
                &state,
                &pending_state(&self.cfg().goal_text, &created),
                ctx.engine_uid,
            )
            .map_err(|e| format!("{}: {e}", state.display()))?;
            *lock(&self.reader) = Some(RoundsReader::new(rounds.clone()));
        }
        *lock(&self.last_end) = base.clone();
        self.begin(ctx, base, plugin.then_some(state));
        // Issue 1439: the records the run starts with are no news, and they use nothing of its bounds.
        let _ = self.round_news(true).await;
        ctx.env
            .log
            .line(&armed_line(plugin, self.cfg(), &ctx.request.prompt));
        if !plugin {
            self.note(
                "on",
                &if self.cfg().prompt_goal {
                    format!(
                        "Goal loop on: your prompt is the goal, and the harness asks {} whether it is met after each round.",
                        self.engine.label
                    )
                } else {
                    format!(
                        "Goal loop on: the harness asks {} whether the goal is met after each round.",
                        self.engine.label
                    )
                },
            );
        }
        Ok(())
    }

    /// The last step of [`Self::arm`]: the machine on the tree `base` as the run begins, and the paths of the run (`state`: the plugin's file).
    fn begin(&self, ctx: &StartupCtx<'_>, base: Option<String>, state: Option<PathBuf>) {
        let mut c = lock(&self.core);
        c.machine = Machine::new(self.limits()).with_base(base.clone());
        if let Some(tree) = base {
            c.seen.insert(tree.clone());
            c.last_tree = Some(tree);
        }
        c.quote_checks = false;
        c.paths = Some(Paths {
            state,
            repo: ctx.repo.to_path_buf(),
            records: crate::direct::records::choose(ctx.repo).ok(),
        });
        c.owner = ctx.engine_uid;
        c.armed_at = Some(now());
        // A loop the harness drives has no claim to wait for: the first turn end is the end of its first round.
        c.phase = if c.paths.as_ref().is_some_and(|p| p.state.is_some()) {
            Phase::Armed
        } else {
            Phase::Running
        };
    }

    /// Where the evidence that a command is running comes from: the probe a test named, else the process table of the engine's user, else
    /// none (switched off, no engine user of its own, or `/proc` of agentd's own user: no evidence, and the brake counts every call as it did).
    fn command_probe(&self, ctx: &StartupCtx<'_>) -> Option<Arc<dyn CommandProbe>> {
        let cfg = self.cfg();
        let log = |text: &str| {
            ctx.env
                .log
                .line(&format!("direct turn goal loop: command evidence {text}"));
        };
        if !cfg.looks_for_commands() {
            log("off: switched off");
            return None;
        }
        let (engine_uid, root) = match &self.source {
            ProbeSource::Given(p) => {
                log("on: a probe was given");
                return Some(p.clone());
            }
            ProbeSource::Engine => (ctx.engine_uid, PathBuf::from("/proc")),
            ProbeSource::Proc { uid, root } => (*uid, root.clone()),
            ProbeSource::Off => return None,
        };
        let uid = match evidence_choice(engine_uid, ctx.sandbox.is_some()) {
            Evidence::User(uid) => uid,
            Evidence::Below => {
                // Issue 1063: behind the identity helper (the nobody route) the process the worker started is the helper, and the engine is
                // its one child; the fact comes from the run's sandbox, as the busy look and the reap after a cancel take it.
                let probe = ProcProbe::for_engine_family_in(
                    &root,
                    ctx.env.ctl.engine_pid_cell(),
                    cfg.command_cpu_pct,
                )
                .with_window(cfg.command_window())
                .with_helper_in_front(crate::engine::sandbox_starts_behind_helper(
                    ctx.sandbox.as_ref(),
                ));
                // The line is read back from the probe the run gets, so it says what that probe was built with.
                log(if probe.helper_in_front() {
                    "on: the processes below the engine's (it runs in a sandbox, in agentd's own user; the engine is the identity helper's one child)"
                } else {
                    "on: the processes below the engine's (it runs in a sandbox, in agentd's own user)"
                });
                return Some(Arc::new(probe));
            }
            Evidence::Off => {
                log("off: the engine has no user of its own");
                return None;
            }
        };
        match ProcProbe::for_engine_user_in(&root, uid, cfg.command_cpu_pct) {
            Some(p) => {
                log(&format!("on: the processes of user {uid}"));
                Some(Arc::new(p.with_window(cfg.command_window())))
            }
            None => {
                log("off: the engine user cannot be told from agentd's");
                None
            }
        }
    }

    /// Where the CPU of the session outside agentd and the engine is read: the reading a test named, else `/proc` of the machine when the
    /// engine has a user of its own (on a machine with no such user the load is not the run's), else none. Off when `AGENTD_STALL_BUSY_PCT` is 0,
    /// the stage's `AGENTD_GOAL_COMMAND` is off or the run's grace of a running command is 0.
    fn busy_probe(&self, ctx: &StartupCtx<'_>) -> Option<Arc<dyn BusyProbe>> {
        let cfg = self.cfg();
        let log = |text: &str| {
            ctx.env
                .log
                .line(&format!("direct turn goal loop: cpu evidence {text}"));
        };
        let root = match &self.busy {
            BusySource::None => return None,
            _ if !cfg.busy_signal() => {
                log("off: switched off");
                return None;
            }
            BusySource::Given(p) => {
                log("on: a reading was given");
                return Some(p.clone());
            }
            BusySource::Proc(root) => root.clone(),
            BusySource::Engine => PathBuf::from("/proc"),
        };
        let engine_user = match &self.source {
            ProbeSource::Proc { uid, .. } => *uid,
            _ => ctx.engine_uid,
        };
        if evidence_choice(engine_user, ctx.sandbox.is_some()) == Evidence::Off {
            log("off: the engine has no user of its own");
            return None;
        }
        // The engine's own processes are named from the launch, as the reap after a cancel names them (the run's sandbox and engine).
        let probe = ProcBusy::for_run(
            root,
            std::process::id(),
            ctx.env.ctl.engine_pid_cell(),
            ctx.sandbox.as_ref(),
            &ctx.env.engine,
        );
        log(&format!(
            "on: the busy time of /proc/stat less agentd and the engine{}",
            probe.launch().words()
        ));
        Some(Arc::new(probe))
    }

    /// A fresh session replaced the one that held the goal: the engine claims goals per session, so the goal is written again. Issue 461:
    /// also the first prompt after a stop handed to the question rule (the person's answer), from the braked state. Issue 1439: the count of
    /// rounds with nothing new goes on in the new session, unless a person's answer (`person`) began it.
    fn rearm(&self, person: bool) {
        let (paths, owner, asked) = {
            let mut c = lock(&self.core);
            // Issue 461: a run whose brake was handed to the question rule is set again after the person's answer.
            let asked = c.asked_stop.take().is_some();
            c.asks_to_choose = false;
            if asked {
                // The claim wait starts again for the goal written now, and the brake is no longer the run's end.
                c.unclaimed_since = None;
                *lock(&self.stopped_by) = None;
            }
            if !asked
                && matches!(
                    c.phase,
                    Phase::Off | Phase::Finished | Phase::Final { .. } | Phase::Stopping { .. }
                )
            {
                return;
            }
            (c.paths.clone(), c.owner, asked)
        };
        let Some(p) = paths else { return };
        let Some(state) = &p.state else {
            self.rearm_harness(!asked && !person);
            return;
        };
        let created = format_rfc3339(now_unix());
        if write_state(state, &pending_state(&self.goal_now(), &created), owner).is_err() {
            self.go_off("the goal could not be written for the new session");
            return;
        }
        {
            let mut c = lock(&self.core);
            let mut machine = Machine::new(self.limits());
            if !asked && !person {
                machine = machine.carrying(&c.machine);
            }
            c.machine = machine;
            c.phase = Phase::Armed;
            c.noted_ends = 0;
        }
        *lock(&self.wire) = WireState::default();
        self.watch_again();
        self.note(
            "rearm",
            if asked {
                "Goal loop: the goal is set again after your answer."
            } else {
                "Goal loop: the goal is set again for the new session."
            },
        );
    }

    /// The counts of the brake inside a round start again, and the monitor watches again when a brake had stopped it.
    fn watch_again(&self) {
        let Some(rw) = self.round.get() else { return };
        lock(&rw.watch).boundary(now());
        if rw.stop.swap(false, Ordering::Relaxed)
            && let (Some(tree), Some(env)) = (self.tree.get(), self.env())
        {
            let cfg = self.cfg();
            tokio::spawn(monitor(
                rw.clone(),
                tree.clone(),
                env.ctl.clone(),
                env.clone(),
                cfg.poll,
                cfg.look_every,
            ));
        }
    }

    /// The user's cancel, the deadline or a stall: the engine's loop is told to stop, because its follow-up rounds ignore `session/cancel`.
    fn stop_loop(&self) {
        let (paths, owner) = {
            let mut c = lock(&self.core);
            if matches!(c.phase, Phase::Off) {
                return;
            }
            c.phase = Phase::Finished;
            (c.paths.clone(), c.owner)
        };
        self.watch_done();
        if let Some(state) = paths.and_then(|p| p.state) {
            let _ = write_state(&state, &cleared_state(), owner);
        }
    }

    /// The loop is over: the monitor of the brake inside a round has nothing more to watch.
    fn watch_done(&self) {
        if let Some(rw) = self.round.get() {
            rw.stop.store(true, Ordering::Relaxed);
        }
    }

    /// The vote that ends the run with the brake's words; the brake's rule is kept for the summary's `goalStop` (issue 1174).
    fn stop_for(&self, brake: &Brake) -> TurnVote {
        *lock(&self.stopped_by) = Some(brake.rule);
        TurnVote::Stop {
            detail: scrub_detail(&brake.detail),
        }
    }

    /// Issue 461: the vote that hands the brake's stop to the driver's question rule. The run with no answer window ends with it as with
    /// [`Self::stop_for`], and so does a stage that does not classify as `stopped_no_changes`; with a window the driver asks the person when
    /// its rule asks for the stop (a turn that ended with a message and changed no file, or, issue 1338, a `blocked-twice` line that names
    /// options after any turn that ended with a message), and the seal votes the plain stop with the same words when the run is about to end ([`DirectHook::on_seal`]).
    fn stop_unless_asked(&self, brake: Brake) -> TurnVote {
        *lock(&self.stopped_by) = Some(brake.rule);
        let detail = scrub_detail(&brake.detail);
        let mut c = lock(&self.core);
        // Issue 1338: judged now, at the stop, against the decisions folder as the run left it.
        c.asks_to_choose = brake.rule == Rule::Blocked
            && brake.line.as_deref().is_some_and(|line| {
                c.paths.as_ref().is_some_and(|p| {
                    rounds::names_options(line, &p.repo, records_base(p).as_deref())
                })
            });
        c.asked_stop = Some(brake);
        TurnVote::StopUnlessAsked { detail }
    }

    /// Issue 461: a prompt went out after the stop was handed to the question rule: the person's answer in the same session (or the
    /// first prompt of the fresh session the answer asked for). The brake is no longer the run's end: the goal is set again, the brake's
    /// rule leaves `goalStop`, and the loop pursues the goal with the answer.
    fn answered_after_stop(&self) {
        if lock(&self.core).asked_stop.is_some() {
            self.rearm(true);
        }
    }

    /// The brake the monitor raised, if one is waiting: the engine's own loop is told to stop, the module goes to braking and the vote is
    /// the drain's (the round in flight, or the prompt that was cancelled, may finish; then the run ends). Nothing happens when the loop is
    /// over or another brake is already draining.
    fn round_brake(&self, at: Instant, end: &TurnEnd<'_>) -> Option<TurnVote> {
        let interrupted = end.interrupted;
        let rw = self.round.get()?;
        let mut brake = lock(&rw.brake).take()?;
        // Issue 1139: the progress check leaves the lifecycle records out; when only they were written in the stretch the brake is about,
        // its words say so. The look is made here, when the prompt has ended, so an edit made just before the cancel is seen.
        let since = lock(&rw.brake_since).take();
        if let (Some(since), Some(tree)) = (since, self.tree.get())
            && tree.records_changed_since(since)
        {
            brake.detail = records_changed_words(&brake.detail);
        }
        let (paths, owner, over) = {
            let c = lock(&self.core);
            (
                c.paths.clone(),
                c.owner,
                matches!(
                    c.phase,
                    Phase::Finished | Phase::Braking { .. } | Phase::Final { .. }
                ),
            )
        };
        if over {
            return None;
        }
        let Some(paths) = paths else {
            return Some(self.stop_for(&brake));
        };
        if let Some(state) = &paths.state
            && let Err(e) = write_state(state, &cleared_state(), owner)
            && let Some(env) = self.env()
        {
            env.log.line(&format!(
                "direct turn goal loop: the state file could not be cleared: {e}"
            ));
        }
        self.note_with(
            "brake",
            &brake.detail,
            json!({"rule": brake.rule.word(), "heldS": rw.held_s.load(Ordering::Relaxed)}),
        );
        if interrupted {
            // The prompt that polled was cancelled by this module's own interrupt: no round is in flight, and the driver does not hold a
            // run after an interrupt, so the engine is idle (unless it ignored the cancel) and gets its last turn; then the run ends here
            // with the module's words.
            let answered = !matches!(end.raw.watched, Watched::Done(Err(AcpError::CancelIgnored)));
            if answered && self.final_wanted(&brake, end.time_left) {
                return Some(self.begin_final(brake, end.time_left));
            }
            lock(&self.core).phase = Phase::Finished;
            self.watch_done();
            return Some(self.stop_for(&brake));
        }
        if self.drives_itself() {
            // No round of a plugin can be in flight: the turn has ended, so the run ends here with the brake's words.
            lock(&self.core).phase = Phase::Finished;
            self.watch_done();
            return Some(self.stop_for(&brake));
        }
        lock(&self.core).phase = Phase::Braking {
            since: at,
            deadline: at + self.cfg().drain,
            brake,
        };
        Some(self.drain(at, &paths, end.time_left))
    }

    /// Whether the brake gets the last turn: the user did not switch it off, the brake is the one raised in the middle of a round (the
    /// round rules end a round that has its message already), and enough of the run is left.
    fn final_wanted(&self, brake: &Brake, time_left: Duration) -> bool {
        self.cfg().final_message
            && brake.rule == Rule::RoundNoProgress
            && time_left >= FINAL_MIN_LEFT
    }

    /// The brake becomes the last turn: the engine is idle, the plugin's state file is cleared, and one prompt asks for the final
    /// message in the same session. The turn takes at most the final window, cut to fit the deadline; when it ends, however it ends, the run
    /// ends with the brake's words (`after_final`).
    fn begin_final(&self, brake: Brake, time_left: Duration) -> TurnVote {
        *lock(&self.final_budget) = self
            .cfg()
            .final_window
            .min(time_left.saturating_sub(FINAL_MARGIN));
        lock(&self.core).phase = Phase::Final { brake };
        self.watch_done();
        self.note(
            "final",
            &format!(
                "Goal loop: the harness asks {} for a final message before it ends the run.",
                self.engine.label
            ),
        );
        // Issue 1234: the prompt names the rule of the watch that fired; another brake keeps the one text.
        let kind = self.round.get().and_then(|rw| lock(&rw.kind).take());
        let cfg = self.cfg();
        let text = kind.map_or_else(
            || FINAL_PROMPT.to_string(),
            |k| {
                final_prompt_for(
                    k,
                    cfg.round_calls,
                    cfg.round_window,
                    cfg.command_grace.max(cfg.round_window),
                )
            },
        );
        *lock(&self.final_text) = Some(text.clone());
        TurnVote::Prompt(text)
    }

    /// The last turn ended (answered, cut short by its window or by the engine's grace): the run ends with the brake's words.
    fn after_final(&self) -> Option<TurnVote> {
        let mut c = lock(&self.core);
        let Phase::Final { brake } = &c.phase else {
            return None;
        };
        let brake = brake.clone();
        c.phase = Phase::Finished;
        drop(c);
        Some(self.stop_for(&brake))
    }

    /// The last turn was sent: its window starts. When the window passes with the prompt still open it is cancelled, once, through the
    /// driver, and `after_final` ends the run.
    fn final_turn_sent(&self, no: u32) {
        self.final_no.store(no, Ordering::Relaxed);
        self.final_open.store(true, Ordering::Relaxed);
        let Some(env) = self.env() else { return };
        let window = *lock(&self.final_budget);
        let ctl = env.ctl.clone();
        let open = self.final_open.clone();
        tokio::spawn(async move {
            tokio::time::sleep(window).await;
            if open.swap(false, Ordering::Relaxed) {
                let _ = ctl.interrupt();
            }
        });
    }

    /// The tool calls and the text of the engine, for the brake inside a round. Counted whatever the phase of the loop: a run that polls
    /// is stuck with or without the goal loop.
    fn watch_wire(&self, msg: &Value) {
        let Some(rw) = self.round.get() else { return };
        if msg.get("method").and_then(Value::as_str) != Some("session/update") {
            return;
        }
        let Some(u) = msg.pointer("/params/update") else {
            return;
        };
        let tools = watch::WireTools {
            completion: self.engine.completion_tool,
            delegate: self.engine.delegate_tool,
            title: self.engine.title,
        };
        watch::feed_update(&mut lock(&rw.watch), now(), u, tools);
        lock(&self.news).update(u, tools);
    }

    /// A wait for helper agents that reached a limit. The monitor cancelled the prompt, which ended every helper call it held
    /// (`session/cancel` has no per-call form), so the engine is told in the same session and goes on; the plugin's state file is left as it
    /// is, because the goal is not over. The prompt ended by itself in the meantime: nothing to tell. More cancels than
    /// [`HELPER_STALLS_MAX`]: the run ends as a stall of the brake ends, with the harness's words and the engine's last turn.
    fn helper_stall_vote(&self, at: Instant, end: &TurnEnd<'_>) -> Option<TurnVote> {
        let rw = self.round.get()?;
        let stall = lock(&rw.helper).take()?;
        let over = matches!(
            lock(&self.core).phase,
            Phase::Finished | Phase::Braking { .. } | Phase::Final { .. } | Phase::Stopping { .. }
        );
        if !end.interrupted || over {
            lock(&rw.watch).helper_reset(at);
            return None;
        }
        // Issue 1439: this module's cancel of the wait is the cause of the round it ended, when that round ends aborted.
        lock(&self.core).machine.cancel_seen(Cancel::Helpers);
        let count = self.helper_stalls.fetch_add(1, Ordering::Relaxed) + 1;
        if count > HELPER_STALLS_MAX {
            let brake = {
                let mut w = lock(&rw.watch);
                w.helper_reset(at);
                w.helper_gave_up(HELPER_STALLS_MAX)
            };
            *lock(&rw.kind) = None;
            *lock(&rw.brake) = Some(brake);
            return self.round_brake(at, end);
        }
        lock(&rw.watch).helper_reset(at);
        let told = end.time_left >= HELPER_NOTICE_MIN_LEFT;
        let (text, fields) = helper_stall_note(&stall, self.engine.label, true, told, count);
        self.note_with("helper-stall", &text, fields);
        // X13: the notice names the tool as the model knows it, which an engine's adapter may title otherwise on the wire.
        told.then(|| {
            TurnVote::Prompt(helper_notice(
                &stall,
                count,
                self.engine.model_delegate_tool(),
            ))
        })
    }

    /// The user's cancel (`ham stop`) is up.
    fn user_cancelled(&self) -> bool {
        self.env().is_some_and(|e| *e.controls.subscribe().borrow())
    }

    fn on_wire_line(&self, msg: &Value) {
        let mut w = lock(&self.wire);
        w.last_line = Some(now());
        if msg.get("method").and_then(Value::as_str) != Some("session/update") {
            return;
        }
        let Some(u) = msg.pointer("/params/update") else {
            return;
        };
        let id = match u.get("toolCallId") {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Number(n)) => Some(n.to_string()),
            _ => None,
        };
        if u.get("sessionUpdate").and_then(Value::as_str) == Some("tool_call") {
            w.turn_calls = w.turn_calls.saturating_add(1);
        }
        let named = !self.engine.completion_tool.is_empty()
            && u.get("title")
                .and_then(Value::as_str)
                .is_some_and(|t| t.starts_with(self.engine.completion_tool));
        match (u.get("sessionUpdate").and_then(Value::as_str), id) {
            (Some("tool_call"), Some(id)) if named => {
                w.tool_ids.insert(id);
            }
            (Some("tool_call_update"), Some(id)) => {
                let ours = named || w.tool_ids.contains(&id);
                let completed = u.get("status").and_then(Value::as_str) == Some("completed");
                // Only an exact `true` counts: the plugin answers `completed:false` to a call that came too early.
                let accepted = u.pointer("/rawOutput/completed") == Some(&Value::Bool(true));
                if ours && completed && accepted && w.candidate.is_none() {
                    let summary = u
                        .pointer("/rawOutput/summary")
                        .and_then(Value::as_str)
                        .map(|s| s.chars().take(SUMMARY_CHARS).collect::<String>())
                        .filter(|s| !s.trim().is_empty());
                    w.candidate = Some(summary);
                }
            }
            _ => {}
        }
    }

    async fn step(&self, end: &TurnEnd<'_>) -> TurnVote {
        let at = now();
        // The last turn of a brake ended: the run ends with the brake's words, also when the window cut the turn short.
        if let Some(vote) = self.after_final() {
            return vote;
        }
        // A brake raised inside a round is answered first, also when it was this module's own interrupt that ended the prompt.
        if let Some(vote) = self.round_brake(at, end) {
            return vote;
        }
        // A stalled wait for helper agents: the prompt was cancelled, and the engine is told and goes on.
        if let Some(vote) = self.helper_stall_vote(at, end) {
            return vote;
        }
        // A module's interrupt (a user's message that cannot wait) is answered by that module; this one has no opinion. Issue 1390: the
        // round that message ended, and the continues before it, count toward no brake for no change.
        if end.interrupted {
            lock(&self.core).machine.person_interrupted(at);
            return TurnVote::Done;
        }
        // The loop the harness drives: this turn is a round, and the module asks again itself (`harness`).
        if self.drives_itself() && matches!(lock(&self.core).phase, Phase::Running) {
            return self.harness_step(at, end).await;
        }
        enum Kind {
            Idle,
            Armed,
            Running,
            Braking,
            Stopping,
        }
        let (kind, paths) = {
            let c = lock(&self.core);
            let kind = match c.phase {
                Phase::Off | Phase::Finished | Phase::Final { .. } => Kind::Idle,
                Phase::Armed => Kind::Armed,
                Phase::Running => Kind::Running,
                Phase::Braking { .. } => Kind::Braking,
                Phase::Stopping { .. } => Kind::Stopping,
            };
            (kind, c.paths.clone())
        };
        let Some(paths) = paths else {
            return TurnVote::Done;
        };
        match kind {
            Kind::Idle => TurnVote::Done,
            Kind::Braking => self.drain(at, &paths, end.time_left),
            Kind::Stopping => self.stopping(at, &paths),
            Kind::Armed => self.advance(at, &paths, true).await,
            Kind::Running => self.advance(at, &paths, false).await,
        }
    }

    /// One read of the rounds log. The tokens of the runs it found are kept for [`DirectHook::usage_outside_prompts`].
    fn poll_rounds(&self) -> rounds::Polled {
        let polled = lock(&self.reader)
            .as_mut()
            .map(RoundsReader::poll)
            .unwrap_or_default();
        if !polled.usage.is_empty() {
            let mut o = lock(&self.outside);
            for run in &polled.usage {
                o.run_ended(*run);
            }
        }
        self.note_rounds(&polled);
        polled
    }

    /// The start of a round of the engine's own and the end of every round get one line of the log each, beside the
    /// note of a round's end: the round's number, the engine's time of the line and the worker's clock at this read, in the
    /// order the rounds log holds them ([`rounds::round_lines`]). Nothing else follows from them.
    /// Every read of the rounds log comes here: a look ([`Self::poll_rounds`]) and the read at the run's end
    /// ([`DirectHook::usage_outside_prompts`]), which is the first to read what the engine wrote after the last look.
    fn note_rounds(&self, polled: &rounds::Polled) {
        if polled.starts.is_empty() && polled.ends.is_empty() {
            return;
        }
        // Issue 1110: the summary lists the rounds the log held.
        lock(&self.seen).read(polled);
        let lines = rounds::round_lines(
            polled,
            &mut lock(&self.own_starts),
            &mut lock(&self.ends_noted),
            now_ms(),
        );
        if let Some(env) = self.env() {
            for line in &lines {
                env.log.line(line);
            }
        }
    }

    /// One look at the loop: the done claim, the rounds log, the tree, the state file; then the rules decide. `armed`: the engine has not
    /// been seen to claim the goal yet, and this look decides whether it did.
    async fn advance(&self, at: Instant, paths: &Paths, armed: bool) -> TurnVote {
        let Some(state) = paths.state.clone() else {
            return TurnVote::Done;
        };
        // The done claim is taken before the rounds log is read: the round that made the call started before the call, so its start line
        // is in the file whenever the claim is seen.
        let (claim, last_line) = {
            let mut w = lock(&self.wire);
            (w.candidate.take(), w.last_line)
        };
        let polled = self.poll_rounds();
        let polled_present = polled.present;
        // Issue 1155: the plugin's own write may have put the goal of before the user's message back.
        let (has_heard, owner) = {
            let c = lock(&self.core);
            // Issue 1439: and the goal of before the checks of the card joined it.
            (!c.heard.is_empty() || c.quote_checks, c.owner)
        };
        if has_heard {
            self.write_goal(&state, owner);
        }
        if !polled.lines.is_empty()
            && let Some(rw) = self.round.get()
        {
            lock(&rw.watch).boundary(at);
        }
        let ends = polled
            .lines
            .iter()
            .filter(|l| matches!(l, RoundLine::End(_)))
            .count();
        let mut changed = false;
        let fp = if ends > 0 {
            match self.tree.get() {
                Some(t) => {
                    // Issue 1110: the files of the work that differ from the tree at the end read before, for the one round this read ended.
                    let earlier = lock(&self.last_end).take();
                    let made = t.fingerprint_since(earlier.as_deref()).await;
                    *lock(&self.last_end) = made.as_ref().map(|(f, _)| f.clone());
                    lock(&self.seen).note_changed(made.as_ref().and_then(|(_, n)| *n));
                    changed = made
                        .as_ref()
                        .is_none_or(|(f, _)| Some(f) != earlier.as_ref());
                    made.map(|(f, _)| f)
                }
                None => None,
            }
        } else {
            None
        };
        let news = if ends > 0 {
            self.round_news(changed).await
        } else {
            machine::News::default()
        };
        let goal = read_state(&state);
        let claim_seen = claim.is_some();
        let (decision, round_note, fallback_note, owner, promoted) = {
            let mut c = lock(&self.core);
            let mut seen = 0;
            // Issue 1508: rounds read together were read as one, so each is held or waited as that one is.
            let together = machine::News {
                waited: news.waited,
                quiet: news.quiet,
                working: news.working || c.machine.worked,
                ..machine::News::default()
            };
            for line in polled.lines {
                match line {
                    RoundLine::Start { n } => c.machine.observe(at, Obs::Start { n }),
                    RoundLine::End(end) => {
                        seen += 1;
                        // The tree is measured once for the rounds read together: the last of them carries it.
                        let fp = match (&fp, seen == ends) {
                            (_, false) => Fp::Same,
                            (Some(f), true) => Fp::Is(f.clone()),
                            (None, true) => Fp::Unknown,
                        };
                        let brought = if seen == ends { news } else { together };
                        c.machine.observe(at, Obs::News(brought));
                        c.machine.observe(at, Obs::End { end, fp });
                    }
                }
            }
            if let Some(l) = last_line {
                c.machine.observe(l, Obs::Line);
            }
            if let Some(summary) = claim {
                c.machine.observe(at, Obs::Candidate { summary });
            }
            if let GoalState::Seen { pending, active } = goal {
                c.machine.goal_seen(at, pending || active > 0);
            }
            // The goal was claimed when the state file shows an active goal, and also when the engine has gone on by itself: the loop can
            // finish between the first answer and this look (the goal then leaves the state file) and a read can meet the plugin's
            // half-written file.
            let evidence = matches!(goal, GoalState::Seen { active, .. } if active > 0)
                || claim_seen
                || c.machine.starts() >= 2;
            if armed && !evidence {
                let since = *c.unclaimed_since.get_or_insert(at);
                if at.saturating_duration_since(since) < self.settings.claim_wait {
                    // The claim wait is this module's own wait. Nothing says that the engine works: it ended its turn, and
                    // no sign of a claim or of a round of its own is seen. The vote keeps the run open for the next look and does
                    // not tell the driver or the modules asked later that the engine is at work.
                    return TurnVote::WaitIdle {
                        until: self.settings.poll,
                    };
                }
                drop(c);
                self.go_off(&format!(
                    "the engine did not claim the goal ({goal:?}); the run goes on as a plain run"
                ));
                return TurnVote::Done;
            }
            let promoted = armed;
            if promoted {
                c.phase = Phase::Running;
            }
            let decision = c.machine.decide(at);
            // Issue 1439: a vote that ends the loop (a done claim, a brake) writes the causes the spacing of round events
            // still holds back, in one last round event with no spacing, so none is dropped.
            let last = matches!(decision, Decision::Done { .. } | Decision::Brake(_))
                && c.machine.causes_pending();
            let round_note = self.round_note(&mut c, at, !last);
            let waiting = c
                .armed_at
                .is_some_and(|a| at.saturating_duration_since(a) >= OBSERVER_WAIT);
            let fallback_note = ((polled.damaged
                || (!polled.present && !c.machine.observed() && waiting))
                && !c.fallback_noted)
                .then(|| {
                    c.fallback_noted = true;
                    FALLBACK_WORDS
                });
            (decision, round_note, fallback_note, c.owner, promoted)
        };
        if ends > 0 {
            self.note_wait(at);
        }
        if promoted {
            self.note(
                "on",
                if self.cfg().prompt_goal {
                    "Goal loop on: your prompt is the goal, and the engine checks it after each round."
                } else {
                    "Goal loop on: the engine checks the goal after each round."
                },
            );
            // The observer writes its first line when the first run starts, before that run's answer: no file then means no observer.
            if !polled_present {
                lock(&self.core).fallback_noted = true;
                self.note("fallback", FALLBACK_WORDS);
            }
        }
        if let Some(text) = fallback_note {
            self.note("fallback", text);
        }
        if let Some((text, rounds, status)) = round_note {
            self.note_with("round", &text, json!({"rounds": rounds, "status": status}));
        }
        match decision {
            Decision::Wait => TurnVote::Wait {
                until: self.settings.poll,
            },
            Decision::GoOn { from, to, news } => {
                // Issue 1439: the plugin queues its next prompt itself, and a prompt sent beside it would only wait behind that round, so the
                // checks of the card go into the goal its prompt quotes.
                self.go_on(from, to, news);
                self.write_goal(&state, owner);
                TurnVote::Wait {
                    until: self.settings.poll,
                }
            }
            Decision::Done { summary } => {
                lock(&self.core).phase = Phase::Finished;
                self.watch_done();
                let fields = match &summary {
                    Some(s) => json!({"summary": s}),
                    None => json!({}),
                };
                let words = match &summary {
                    Some(s) => format!(
                        "Goal loop: {} called the goal-complete tool and its round ended with a message. Its summary: {s}",
                        self.engine.label
                    ),
                    None => format!(
                        "Goal loop: {} called the goal-complete tool and its round ended with a message.",
                        self.engine.label
                    ),
                };
                self.note_with("done", &words, fields);
                TurnVote::Done
            }
            Decision::Kick => {
                // Issue 1163: the note is written when the continue goes out (`on_event`, `PromptSent`); a message of the user that takes
                // its place at this turn end leaves no note.
                // Issue 1439: the first continue after a round that ended aborted is the open checks of the goal card,
                // when the card has numbered checks; the text is kept so that its `PromptSent` is known.
                let follows_abort = lock(&self.core).machine.continue_follows_abort();
                let card = follows_abort
                    .then(|| {
                        abort_checks_prompt(
                            &paths.repo,
                            goal_card(paths).as_deref(),
                            self.cfg().outside_note,
                        )
                    })
                    .flatten();
                match card {
                    Some(text) => {
                        lock(&self.core).abort_checks_text = Some(text.clone());
                        TurnVote::Prompt(text)
                    }
                    None => TurnVote::Prompt(self.cfg().kick_prompt()),
                }
            }
            Decision::Checks => {
                // Issue 1439: the loop stopped again after the continues the stage allows: the numbered checks of the goal card, in the same
                // session; the run goes on. The text is kept so that its `PromptSent` is known (it tells the machine and writes the note).
                let text = checks_prompt(
                    &paths.repo,
                    goal_card(paths).as_deref(),
                    &self.goal_now(),
                    self.cfg().outside_note,
                );
                lock(&self.core).checks_text = Some(text.clone());
                TurnVote::Prompt(text)
            }
            Decision::Brake(brake) => {
                // The engine's own loop is told to stop first; the round in flight may finish before the run ends.
                if let Err(e) = write_state(&state, &cleared_state(), owner)
                    && let Some(env) = self.env()
                {
                    env.log.line(&format!(
                        "direct turn goal loop: the state file could not be cleared: {e}"
                    ));
                }
                self.note_with("brake", &brake.detail, json!({"rule": brake.rule.word()}));
                lock(&self.core).phase = Phase::Braking {
                    since: at,
                    deadline: at + self.settings.drain,
                    brake,
                };
                TurnVote::Wait {
                    until: self.settings.poll,
                }
            }
        }
    }

    /// The words of a round event, at most one per `events_every`. Issue 1439: the event names the cause of every round that ended aborted
    /// since the last round event, so a cause the spacing of events held back is named by the next event; the next event comes at the next
    /// look after the spacing; a vote that ends the loop (a done claim, a brake) writes one at once before its own event, and the shutdown
    /// at the end of every run writes one for what is left ([`Self::flush_causes`]), so the spacing drops no cause.
    /// `spaced` false writes one with no spacing.
    fn round_note(&self, c: &mut Core, at: Instant, spaced: bool) -> Option<(String, u64, String)> {
        let ends = c.machine.ends();
        if ends == c.noted_ends {
            return None;
        }
        if spaced
            && c.last_round_event
                .is_some_and(|t| at.saturating_duration_since(t) < self.settings.events_every)
        {
            return None;
        }
        c.noted_ends = ends;
        c.last_round_event = Some(at);
        let status = c
            .machine
            .last_end()
            .map_or("unknown", |e| e.status.as_str())
            .to_string();
        // The causes no round event named yet ([`Machine::take_new_causes`]); a new machine has its own.
        let new = c.machine.take_new_causes();
        Some((round_event_text(ends, &status, &new), ends, status))
    }

    /// Issue 1439: the engine is gone ([`DirectHook::on_shutdown`], reached at every end of a run: a done claim, a brake,
    /// the user's stop or cancel, the deadline): when a round that ended aborted has a cause no round event named yet, one last round event
    /// names it, with no spacing.
    fn flush_causes(&self, at: Instant) {
        let note = {
            let mut c = lock(&self.core);
            if !c.machine.causes_pending() {
                return;
            }
            self.round_note(&mut c, at, false)
        };
        if let Some((text, rounds, status)) = note {
            self.note_with("round", &text, json!({"rounds": rounds, "status": status}));
        }
    }

    /// A look while the user's stop ends the loop ([`Phase::Stopping`]): the engine's rounds are read as the drain reads them; while one is
    /// under way, or the settle time after the last one has not passed, the run is held and the state file is cleared again if the plugin
    /// wrote a goal back; then the loop is over and the module has no opinion. No time limit of its own: the run's deadline, the silence
    /// limit and the brake inside a round bound a round that does not end.
    fn stopping(&self, at: Instant, paths: &Paths) -> TurnVote {
        let Some(state) = paths.state.clone() else {
            return TurnVote::Done;
        };
        let polled = self.poll_rounds();
        let goal = read_state(&state);
        let (over, owner) = {
            let mut c = lock(&self.core);
            for line in polled.lines {
                match line {
                    RoundLine::Start { n } => c.machine.observe(at, Obs::Start { n }),
                    RoundLine::End(end) => c.machine.observe(at, Obs::End { end, fp: Fp::Same }),
                }
            }
            let since = match c.phase {
                Phase::Stopping { since } => since,
                _ => at,
            };
            let quiet_since = c.machine.last_end_at().map_or(since, |e| e.max(since));
            let over = !c.machine.open_round()
                && at.saturating_duration_since(quiet_since) >= c.machine.limits().settle;
            if over {
                c.phase = Phase::Finished;
            }
            (over, c.owner)
        };
        if over {
            self.watch_done();
            return TurnVote::Done;
        }
        if matches!(goal, GoalState::Seen { pending, active } if pending || active > 0) {
            let _ = write_state(&state, &cleared_state(), owner);
        }
        TurnVote::Wait {
            until: self.settings.poll,
        }
    }

    /// After a brake: the round in flight may finish, then the run ends. The state file is cleared again if the goal came back.
    fn drain(&self, at: Instant, paths: &Paths, time_left: Duration) -> TurnVote {
        let Some(state) = paths.state.clone() else {
            return TurnVote::Done;
        };
        let polled = self.poll_rounds();
        let goal = read_state(&state);
        let (verdict, owner) = {
            let mut c = lock(&self.core);
            for line in polled.lines {
                match line {
                    RoundLine::Start { n } => c.machine.observe(at, Obs::Start { n }),
                    RoundLine::End(end) => c.machine.observe(at, Obs::End { end, fp: Fp::Same }),
                }
            }
            let owner = c.owner;
            let drained = match &c.phase {
                Phase::Braking {
                    brake,
                    since,
                    deadline,
                } => {
                    let quiet_since = c.machine.last_end_at().map_or(*since, |e| e.max(*since));
                    let idle = !c.machine.open_round()
                        && at.saturating_duration_since(quiet_since) >= c.machine.limits().settle;
                    (idle || at >= *deadline).then(|| Drained::Over {
                        brake: brake.clone(),
                        idle,
                    })
                }
                _ => Some(Drained::NotBraking),
            };
            if drained.is_some() {
                c.phase = Phase::Finished;
                if let Some(rw) = self.round.get() {
                    rw.stop.store(true, Ordering::Relaxed);
                }
            }
            (drained, owner)
        };
        match verdict {
            Some(Drained::NotBraking) => TurnVote::Done,
            // The round in flight ended by itself and the engine is idle: its last turn. A round still in flight at the end of the drain
            // would queue the prompt behind it, so that run ends at once.
            Some(Drained::Over { brake, idle: true }) if self.final_wanted(&brake, time_left) => {
                self.begin_final(brake, time_left)
            }
            Some(Drained::Over { brake, .. }) if asks_first(brake.rule) => {
                self.stop_unless_asked(brake)
            }
            Some(Drained::Over { brake, .. }) => self.stop_for(&brake),
            None => {
                if matches!(goal, GoalState::Seen { pending, active } if pending || active > 0) {
                    let _ = write_state(&state, &cleared_state(), owner);
                }
                TurnVote::Wait {
                    until: self.settings.poll,
                }
            }
        }
    }
}

/// Issue 461: the brakes of rounds that ended with a message, whose stop the driver's question rule goes before when the run has an answer
/// window: the same `BLOCKED:` line twice, text-only rounds, rounds with no change and nothing new, and a loop that stopped. A stop that changed no file
/// (the stage classifies as `stopped_no_changes`; any other stage is a plain stop, but for a `blocked-twice` line that names options, issue
/// 1338) is then a question, as a run without the loop asks it. The brake inside a round keeps its last turn, and the brakes of a claim keep their stop.
pub fn asks_first(rule: Rule) -> bool {
    matches!(
        rule,
        Rule::Blocked | Rule::TextOnly | Rule::NoProgress | Rule::DeadLoop
    )
}

/// Issue 1338: the records folder of the run as it is now, read as the `decisions` module reads it: the folder chosen at the start, or the
/// folder its `records` file names; `None` when that file says `off` or the repository holds both folders.
fn records_base(p: &Paths) -> Option<String> {
    let folder = p.records?;
    crate::direct::records::Records::read_in(&p.repo, folder)
        .base()
        .map(str::to_string)
}

/// Issue 1439: the goal card of the run, relative to the repository: `<records>/lifecycle/GOAL.md` of the records folder the run chose when
/// it started, as its locator reads now (`Records::goal`); `None` when the locator says `off` or the repository holds both folders.
fn goal_card(p: &Paths) -> Option<String> {
    let folder = p.records?;
    crate::direct::records::Records::read_in(&p.repo, folder).goal()
}

/// The paths the engine's profile says agentd moves aside at launch (`dir/**` and plain relative paths).
pub fn hidden_paths(profiles_dir: &std::path::Path, engine: &str) -> Vec<String> {
    harness_core::engine_profile::load_profile(&profiles_dir.join(format!("{engine}.toml")))
        .map(|p| p.hidden_paths)
        .unwrap_or_default()
}

impl DirectHook for GoalHook {
    fn name(&self) -> &'static str {
        "goal"
    }

    /// Issue 1234: the run's limits in a rules file of their own, so the engine reads the grace, its cap and what resets them before its first
    /// tool call. The numbers are the stage's with the request's `goal` member over them, as `arm` lays them; a run whose loop is switched off or
    /// that looks for no running command gets none.
    fn harness_rules(&self, request: &StartDirectRunRequest) -> Vec<RuleFile> {
        let cfg = match &request.goal {
            Some(g) if !g.enabled => return Vec::new(),
            Some(g) if check_goal(g).is_err() => return Vec::new(),
            Some(g) => self.settings.with_request(g),
            None => self.settings.clone(),
        };
        limits_rule(&cfg)
            .map(|content| RuleFile {
                path: LIMITS_RULE.to_string(),
                sha256: crate::direct::request::sha256_hex(content.as_bytes()),
                content,
            })
            .into_iter()
            .collect()
    }

    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            // The `goal` member is checked again with the one check `ham` and control-api call: agentd trusts neither a stale client nor
            // a hand-made request. The words name the member and its range, never the value.
            if let Some(g) = &ctx.request.goal
                && let Err(e) = check_goal(g)
            {
                return Err(e.to_string());
            }
            // The user's switch: the run is the plain run it was before the goal plugin. Nothing
            // is placed, no goal is written and no plugin mode is set, so the engine does not loop; one `off` event tells the card.
            if ctx.request.goal.is_some_and(|g| !g.enabled) {
                let _ = self.env.set(ctx.env.clone());
                self.note(
                    "off",
                    "Goal loop off: you switched it off for this run, so the run goes on as a plain run.",
                );
                return Ok(());
            }
            // The goal loop is a default, not a requirement: a run that cannot have it goes on without it.
            match self.arm(ctx).await {
                // The engine's plugin sends the follow-up prompts: the harness's nudge on top of them would be a second loop.
                Ok(()) => ctx.nudge_off = true,
                Err(why) => self.go_off(&why),
            }
            Ok(())
        })
    }

    fn on_wire(&self, wire: &Wire<'_>) {
        if wire.stale || wire.dir != Dir::FromEngine {
            return;
        }
        // Issue 1439: the answer of a prompt that reports a compaction: the engine no longer has what it read.
        if let Some(result) = wire.msg.get("result")
            && !crate::direct::compaction::read(result).entries.is_empty()
        {
            lock(&self.news).compaction_reported();
        }
        self.watch_wire(wire.msg);
        if matches!(
            lock(&self.core).phase,
            Phase::Off | Phase::Finished | Phase::Final { .. }
        ) {
            return;
        }
        self.on_wire_line(wire.msg);
    }

    fn on_event(&self, event: &Event<'_>) {
        // When each prompt went out and whether its answer reported usage.
        match event {
            Event::PromptSent(p) => {
                // Issue 461: the first prompt after the stop was handed to the question rule (the person's answer) sets the goal again.
                self.answered_after_stop();
                lock(&self.news).prompt_began();
                lock(&self.core).prompt_no = p.no;
                lock(&self.outside).prompt_sent(p.no, now_ms());
                // One more prompt begun in the engine process that runs now.
                lock(&self.own_starts).prompt_begun();
                // Issue 1139: the resume after a provider failure (also after a switch of route or model, or a wait for the routes)
                // starts the brake's counts and window again, as a round boundary does. The calls and the time of a try that the
                // provider ended are no stall of the model; the engine's own stop and the silence resume send other words and keep them.
                // Issue 1233: a resume that carries a user's `--next` message is the same resume.
                if is_provider_resume(p.text, p.origin)
                    && let Some(rw) = self.round.get()
                {
                    lock(&rw.watch).boundary(now());
                }
            }
            // The engine process was started anew: its runs are numbered from 1 again.
            Event::EngineStopped(EngineStop::Restarted) => {
                lock(&self.own_starts).engine_restarted();
                // Issue 1045: the old process is gone and the new one is not started yet: what the log holds now was written
                // by the processes before, and the question about an open round reads only what follows.
                let path = lock(&self.reader).as_ref().map(|r| r.path().to_path_buf());
                let len = path.map_or(0, |p| rounds::log_len(&p));
                self.process_from.store(len, Ordering::Relaxed);
            }
            Event::PromptReplied(r) => {
                // Issue 1163: the engine answered the prompt that carried the Stop message.
                if r.error.is_none()
                    && let Some((no, answered)) = lock(&self.core).stop_prompt.as_mut()
                    && *no == r.no
                {
                    *answered = true;
                }
                lock(&self.outside).prompt_replied(
                    r.no,
                    now_ms(),
                    r.usage.filter(|_| r.error.is_none()),
                );
            }
            Event::Ladder(LadderEvent::AnswerDropped) => lock(&self.outside).try_dropped(),
            _ => {}
        }
        match event {
            // The user's cancel ends the run: the engine's loop is told to stop (its rounds ignore `session/cancel`). A cancel the driver
            // wrote for a stall or the deadline is not final (the ladder may resume once, the deadline ends the run by itself), so the loop
            // is left alone.
            Event::Cancel { .. } if self.user_cancelled() => self.stop_loop(),
            // Issue 1439: any other cancel agentd wrote (the driver's at a stall, or the one a module's interrupt wrote, which that module's
            // turn end names) is a cause of the round it ends, when that round ends aborted.
            Event::Cancel { .. } => lock(&self.core).machine.cancel_seen(Cancel::Harness),
            // Issue 1439: the open checks of the goal card went out after a round that ended aborted: told to the machine as a
            // continue (the first after that round counts toward no stop), with its own note.
            Event::PromptSent(p)
                if p.origin == Some(self.name())
                    && lock(&self.core).abort_checks_text.as_deref() == Some(p.text) =>
            {
                let mut c = lock(&self.core);
                c.abort_checks_text = None;
                c.machine.kicked(now());
                c.note_on_write = Some((
                    p.no,
                    "Goal loop: the loop stopped; the open checks of the goal card are sent. It follows a round that ended aborted, so it counts toward no stop."
                        .to_string(),
                    json!({}),
                ));
            }
            // Issue 1163: the continue is this module's prompt by its origin; a message of the user with the same words is the user's.
            // Its note waits for the write.
            Event::PromptSent(p)
                if p.origin == Some(self.name()) && p.text == self.cfg().kick_prompt() =>
            {
                let mut c = lock(&self.core);
                // Issue 1439: the first continue after a round that ended aborted counts toward no stop, and its note says so.
                let after_abort = c.machine.continue_follows_abort();
                c.machine.kicked(now());
                let words = if after_abort {
                    "Goal loop: the loop stopped; one continue is sent. It follows a round that ended aborted, so it counts toward no stop."
                } else {
                    "Goal loop: the loop stopped; one continue is sent."
                };
                c.note_on_write = Some((p.no, words.to_string(), json!({})));
            }
            // Issue 1439: the numbered checks of the goal card went out: the machine starts its wait and its count of continues again.
            Event::PromptSent(p)
                if p.origin == Some(self.name())
                    && lock(&self.core).checks_text.as_deref() == Some(p.text) =>
            {
                let mut c = lock(&self.core);
                c.checks_text = None;
                let stops = c.machine.kicks().saturating_add(1);
                c.machine.checks_sent(now());
                let times = if stops == 1 {
                    "once".to_string()
                } else {
                    format!("{stops} times")
                };
                c.note_on_write = Some((
                    p.no,
                    format!(
                        "Goal loop: the loop stopped {times} with no change while the goal is open; the checks of the goal card are sent."
                    ),
                    json!({}),
                ));
            }
            Event::PromptSent(p)
                if p.text == FINAL_PROMPT || lock(&self.final_text).as_deref() == Some(p.text) =>
            {
                self.final_turn_sent(p.no)
            }
            // The loop the harness drives: its own follow-up went out, so a round that ends now may end in a claim.
            Event::PromptSent(p) if self.drives_itself() => self.prompt_sent(p),
            // Issue 1163: the note of this module's prompt, now that the request was written to the engine.
            Event::PromptWritten { no } => {
                let note = {
                    let mut c = lock(&self.core);
                    match c.note_on_write.take() {
                        Some((n, words, fields)) if n == *no => Some((words, fields)),
                        other => {
                            c.note_on_write = other;
                            None
                        }
                    }
                };
                if let Some((words, fields)) = note {
                    self.note_with("kick", &words, fields);
                }
            }
            Event::PromptReplied(r) if r.no == self.final_no.load(Ordering::Relaxed) => {
                self.final_open.store(false, Ordering::Relaxed);
            }
            // A session began: what the engine's user runs now is the engine's own, not a command of the model's.
            Event::SessionStarted(s) => {
                if let Some(probe) = self.round.get().and_then(|rw| rw.probe.as_ref()) {
                    probe.rebaseline();
                }
                if s.number >= 2 {
                    // Issue 1439: the new session knows nothing of what the one before it read.
                    lock(&self.news).session_began();
                    self.rearm(s.trigger == Some("user"));
                }
            }
            _ => {}
        }
    }

    fn on_turn_end<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        if end.files_changed.is_some() {
            *lock(&self.last_files) = end.files_changed;
        }
        Box::pin(async move { self.step(end).await })
    }

    /// Issue 461: the run is about to end and the stop this module handed to the question rule is still open (the rule did not ask, the
    /// person chose to finish, nobody answered): the run ends with the brake's words, as a run with no answer window ends.
    fn on_seal<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        let vote = match &lock(&self.core).asked_stop {
            Some(brake) => TurnVote::StopUnlessAsked {
                detail: scrub_detail(&brake.detail),
            },
            None => TurnVote::Done,
        };
        Box::pin(std::future::ready(vote))
    }

    fn on_shutdown<'a>(&'a self, _end: &'a Shutdown<'a>) -> BoxFuture<'a, ()> {
        // Issue 1439: the engine is gone, however the run ended (a user's cancel or the deadline reaches no seal): a
        // cause of an aborted round that the machine holds and no round event named yet is written here.
        self.flush_causes(now());
        self.watch_done();
        Box::pin(std::future::ready(()))
    }

    fn asks_to_choose(&self) -> bool {
        // Issue 1338: the brake that was handed to the question rule names options, until the answer sets the goal again.
        let c = lock(&self.core);
        c.asked_stop.is_some() && c.asks_to_choose
    }

    fn answered_stop(&self) -> bool {
        // Issue 1163: the newest message of the user that went out ended the loop, and the engine's answer to its prompt arrived.
        let c = lock(&self.core);
        c.last_was_stop && c.stop_prompt.is_some_and(|(_, answered)| answered)
    }

    fn round_open(&self, prompts_begun: u32) -> bool {
        // Answered from the observer's rounds log alone, with a reader of its own. Nothing of the loop's supervision is read
        // or changed and no vote is cast. The loop the harness drives has no such log: its rounds are prompts.
        // Issue 1045: judged by the engine process that runs now, from the place in the log where its lines begin.
        let path = lock(&self.reader).as_ref().map(|r| r.path().to_path_buf());
        let from = self.process_from.load(Ordering::Relaxed);
        path.is_some_and(|p| rounds::follow_up_open_from(&p, from, prompts_begun))
    }

    fn highest_run(&self) -> Option<u64> {
        // Issue 1035: read as `round_open` reads, from the observer's rounds log alone with a reader of its own.
        let path = lock(&self.reader).as_ref().map(|r| r.path().to_path_buf());
        path.and_then(|p| rounds::highest_run(&p))
    }

    /// Issue 1110: the rounds of the goal loop, after the read at the run's end (`usage_outside_prompts` comes before this hook).
    /// Issue 1410: the notes of the user's messages the engine's last message left unanswered, recorded before `turn.ended`; none for a
    /// session that ended on its deadline.
    fn on_summary<'a>(&'a self, ctx: SummaryCtx<'a>) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.note_answers(
                ctx.classified.outcome,
                ctx.summary.cline_message.as_deref(),
                ctx.summary.message_before_review.as_deref(),
            );
            ctx.summary.goal_rounds = lock(&self.seen).listed();
            // Issue 1174: the brake whose stop this module voted, with the files of the work outside the records. A summary whose run another
            // end replaced (a conflict, a summary that could not be written) still names the stop the module voted: run-session reads it only
            // for a run that ended `stopped_other`.
            ctx.summary.goal_stop = (*lock(&self.stopped_by)).map(|rule| DirectGoalStop {
                rule: rule.word().to_string(),
                work_files: ctx.work_files,
            });
        })
    }

    fn usage_outside_prompts(&self) -> Option<Usage> {
        // The engine is gone: read what it wrote last, a bounded number of reads, then add up.
        let mut found = Vec::new();
        if let Some(reader) = lock(&self.reader).as_mut() {
            rounds::read_to_end(reader, FINAL_READS, |polled| {
                // The start and end lines this read is the first to see get their lines as in a look. No module is
                // asked once the user's cancel is up, and a hold that reaches the run's time limit ends the run, so no look
                // reads them.
                self.note_rounds(&polled);
                found.extend(polled.usage);
            });
        }
        let mut o = lock(&self.outside);
        for run in found {
            o.run_ended(run);
        }
        o.total()
    }

    /// Issue 1335: the runs this module's reads of the rounds log took so far (`poll_rounds`, at each turn-end question; while a round of
    /// the engine's own runs the module asks to be asked again every `poll`), with no read of the rounds log here.
    fn usage_outside_prompts_so_far(&self) -> Option<Usage> {
        lock(&self.outside).total()
    }
}
