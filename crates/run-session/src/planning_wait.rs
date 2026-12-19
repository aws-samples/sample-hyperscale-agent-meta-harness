//! Issue 1395, part two: the wait of a run whose planning CodeCommit throttles, as its review changed it.
//!
//! The run machine's StageRepo and CreateRepo catch repo-gateway's `Throttled` (a CodeCommit call or a git remote call that CodeCommit
//! still throttled once the call's own tries were spent) and go back to `Prepare`, whose payload carries the machine's state, the caught
//! error at `throttled` included, and the execution's start time. [`decide`] decides from them and the run's deadline ([`deadline_ms`], read from
//! the Run item on every try): it writes the run's `statusReason` (`throttled: <the call> is throttled ...; the next try is at <time>`,
//! the run stays `active` in phase `planning`) and answers the pause in whole seconds (`wait.pauseS`). `prepare` sleeps nothing: the
//! machine's `NeedsRepo` sends an answer with a pause to the Wait state `PlanningWait`, which sleeps it and goes back to `Prepare`, which
//! builds the payloads again; a waiting run holds no Lambda concurrency. When Lambda throttles the invoke of `Prepare`, `StageRepo` or
//! `CreateRepo` through the state's own Retry (`Lambda.TooManyRequestsException`), no function can compute a pause: the state's catch
//! goes to the Pass state `PlanningPause`, which writes the stage's pause ([`STAGE_PAUSE_S`], with `unreachable`) where `PlanningWait`
//! reads it, and the `prepare` after that wait counts the loops it took as tries ([`after_unreachable`]). While Lambda throttles `Prepare`
//! itself no function runs, so the machine ends that loop by itself from the first answer of `prepare` on, with no count of tries: every
//! answer writes [`WaitLimit`] (the deadline in ISO 8601 UTC and the events left in the wait's budget): the payloads before any throttle
//! with no try spent, every decision beside `wait`, and the `prepare` after a wait beside the payloads; the Choice `PlanningLeft` after
//! `PlanningPause` sends the run to `Blocked` when it is entered at or past that deadline or with fewer events left than one loop writes
//! ([`EVENTS_PER_UNREACHABLE_LOOP`]), and the Pass `PlanningCount` takes one loop's events off the count. `mark-blocked` then writes the
//! reason ([`machine_end_reason`]): the time limit, or the 25,000 events of the execution's history. One window is left: a Lambda throttle
//! of the very first `Prepare`, before any answer, finds no limit, and `PlanningLeft` takes its Default. That loop (`Prepare` with every
//! attempt of its Retry, `PlanningPause`, `PlanningLeft` and `PlanningWait`, 29 events) fills the history after 861 loops, at least
//! 28 h 42 min of pauses of 120 s, and the execution fails; the reaper then clears the run.
//! A step that answered once is not asked again: CreateRepo's answer (`$.created`) keeps `prepare` from naming the new repository again.
//!
//! No count of tries ends a wait; only the deadline does. The history of one Standard execution holds at most 25,000 events
//! ([`crate::hold::HISTORY_EVENTS_MAX`], the service's quota). [`REST_OF_A_RUN_EVENTS`] of them are kept for everything after planning and
//! [`PLANNING_ONCE_EVENTS`] for the planning states that run once, which leaves [`WAIT_BUDGET_EVENTS`] for the wait; a decided try costs at
//! most [`EVENTS_PER_TRY`] (each state at its worst, with every attempt of its Retry, read from `statemachines/direct.asl.json`), so the
//! budget holds [`WAIT_TRIES_MAX`] tries, N. The budget sets the spacing, never the end. The tries are slots anchored at the first throttle
//! (`since`) and the deadline D, H = D - since ([`slot_ms`]): nominal ceilings c_i of [`FIRST_PAUSE_S`] doubling to [`MAX_PAUSE_S`], their
//! sums B_i, and the time they leave, E = max(H - B_N, 0), spread over the tries after [`FIRST_CAPPED_TRY`] by a cube,
//! T_i = min(H, B_i + E x (max(i - K, 0) / (N - K))^3). So a short throttle is tried again within seconds, and a long one is still inside
//! the history. A try wakes at 3/4 to all of its slot's gap, drawn from the run id and the try ([`jitter_per_mille`]), so the runs of one
//! burst do not wake together and a decision can be worked out again ([`decide`] is pure); a try that finds its slot past takes the first
//! future one, and the slots it skipped count as spent ([`next_slot`]). Slot N is the deadline wake, no try: the run waits to the deadline
//! exactly (`wait.last`, rounded up to the whole second, its reason says that the run waits until its time limit) and ends blocked there
//! with a reason that names the call and how long it was throttled (`<call> throttled for <time> until the run's time limit`).
//! `tests/i1395b_planning_wait.rs`, `tests/d1395bfix_planning_wait.rs`, `tests/d1395bfixfix_planning_wait.rs` and
//! `tests/d1395bfixfixfix_planning_wait.rs` walk it.

use crate::error::RunSessionError;
use crate::ops::StatesFailure;
use crate::ports::Res;
use harness_protocol::common::{parse_utc_unix, rfc3339_of_unix};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The code in front of the `statusReason` of a run that waits.
pub const WAIT_CODE: &str = "throttled";
/// The nominal ceiling of the first try's slot.
pub const FIRST_PAUSE_S: u64 = 10;
/// The highest nominal ceiling of a slot: 4 minutes; the early tries of a wait follow each other within it.
pub const MAX_PAUSE_S: u64 = 240;
/// The first try whose nominal ceiling is capped at [`MAX_PAUSE_S`] (10 s doubling: 10, 20, 40, 80, 160, 240): K of the schedule. The time
/// a long wait has to spare is spread only over the tries after it.
pub const FIRST_CAPPED_TRY: u32 = 6;
/// The pause of a try that Lambda throttled (`Lambda.TooManyRequestsException` of `Prepare`, `StageRepo` or `CreateRepo` past the
/// state's Retry): the stage's pause, [`harness_protocol::direct::HOLD_LOOK_AGAIN_S`] (120 s), the same for every run, in place of the
/// backoff. `PlanningPause` writes it when `Prepare` itself could not be invoked; `infra/test/statemachines-direct-planning-wait.test.ts`
/// holds the definition to it.
pub const STAGE_PAUSE_S: u64 = harness_protocol::direct::HOLD_LOOK_AGAIN_S as u64;
/// The error type Lambda answers when it throttles an invoke; the planning steps' catch keeps it at `throttled`.
pub const LAMBDA_THROTTLE: &str = "Lambda.TooManyRequestsException";
/// The history events of one decided try at its worst, counted from `statemachines/direct.asl.json` (`tests/d1395bfix_history_budget.rs`
/// holds it to the definition): StageRepo or CreateRepo with all 6 attempts of its Retry (20), `Prepare` with all 7 attempts of its Retry
/// (23) and `NeedsRepo` (2) to decide, `PlanningWait` (2), and `Prepare` (23) and `NeedsRepo` (2) again after the wait. `PlanningLeft` and
/// `PlanningCount` lie only on the path of a Lambda throttle of `Prepare` ([`EVENTS_PER_UNREACHABLE_LOOP`]); a decided try passes neither.
pub const EVENTS_PER_TRY: u64 = 72;
/// The most history events the states after planning can write: every other state with every attempt of its Retry and the session loop
/// 257 times, each pass through `PauseCheck` and `Pause` too (23,828 in `statemachines/direct.asl.json`, rounded up to the next 50; the walker
/// tests hold it at least that, and `tests/d1395bfix_history_budget.rs` holds the session list to the machine's loop through `StartSession`).
pub const REST_OF_A_RUN_EVENTS: u64 = 23_850;
/// The planning states that run once and the end of the wait: the execution's start and end, `Name` with its Retry, a first `Prepare`
/// and `NeedsRepo`, the last try's step, and the `Blocked` state of a wait that ends at the deadline (110 events, rounded up).
pub const PLANNING_ONCE_EVENTS: u64 = 110;
/// What the history of one execution leaves for the tries of a wait: 25,000 - 23,850 - 110 = 1,040 events, [`WAIT_TRIES_MAX`] tries.
pub const WAIT_BUDGET_EVENTS: u64 = 25_000 - REST_OF_A_RUN_EVENTS - PLANNING_ONCE_EVENTS;
/// The tries the history budget holds: 14, N of the schedule ([`slot_ms`]). They space a wait and never end it: slot N is the deadline.
pub const WAIT_TRIES_MAX: u32 = (WAIT_BUDGET_EVENTS / EVENTS_PER_TRY) as u32;

/// What a wait has counted, kept in the answer of `prepare` (`$.prep.result.planningWait`) for the next try.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanningWait {
    /// When the first throttle of the run was caught (RFC 3339 UTC).
    pub since: String,
    /// The tries the wait has spent of the history budget: the throttles caught, and each loop a Lambda throttle took.
    pub tries: u32,
    /// When the pause the last decision answered ends (Unix ms); from it `prepare` counts the loops a Lambda throttle took.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_at_ms: Option<u64>,
}

/// The pause `prepare` answers for the machine's Wait state (`$.prep.result.wait`), or the one `PlanningPause` writes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitFor {
    /// The seconds `PlanningWait` sleeps (`SecondsPath`): a whole number, never past the deadline.
    pub pause_s: u64,
    /// The pause ends at the deadline: no try follows, and the `prepare` after it blocks the run.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub last: bool,
    /// Written by `PlanningPause`: Lambda throttled a planning step, and no function computed this pause.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unreachable: bool,
}

/// What `prepare` answers when it decided a wait: the machine's `NeedsRepo` sends it to `PlanningWait`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitAnswer {
    pub wait: WaitFor,
    pub planning_wait: PlanningWait,
    /// Where the machine ends a loop of Lambda throttles of `Prepare` by itself (`PlanningLeft`, `PlanningCount`).
    pub wait_limit: WaitLimit,
}

/// The end of the wait as the run machine reads it (`$.prep.result.waitLimit`), written by every answer of `prepare`: the payloads before
/// any throttle ([`WaitLimit::first`]), every decision, and every `prepare` after a wait. While Lambda throttles the invoke of `Prepare` no
/// function runs, so the Choice `PlanningLeft` ends that loop from these two alone. No count of tries is in it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitLimit {
    /// The deadline of the wait in ISO 8601 UTC to the second (`YYYY-MM-DDTHH:MM:SSZ`, rounded up), which `PlanningLeft` compares with
    /// `$$.State.EnteredTime`.
    pub deadline: String,
    /// The history events left in the wait's budget once the tries spent so far are paid: [`WAIT_BUDGET_EVENTS`] less [`EVENTS_PER_TRY`]
    /// for each, and less one loop ([`EVENTS_PER_UNREACHABLE_LOOP`]) held back, so the loop that `PlanningLeft` ends is paid for too.
    /// `PlanningCount` takes one loop's events off it for each loop that goes on.
    pub events_left: u64,
}

impl WaitLimit {
    /// The limit after the wait `w`, whose deadline is `deadline_ms`.
    pub fn of(w: &PlanningWait, deadline_ms: u64) -> WaitLimit {
        WaitLimit {
            deadline: rfc3339_of_unix(
                i64::try_from(deadline_ms.div_ceil(1000)).unwrap_or(i64::MAX),
            ),
            events_left: WAIT_BUDGET_EVENTS
                .saturating_sub(u64::from(w.tries).saturating_mul(EVENTS_PER_TRY))
                .saturating_sub(EVENTS_PER_UNREACHABLE_LOOP),
        }
    }

    /// The limit before any throttle, whose deadline is `deadline_ms`: no try spent. The first answer of `prepare` writes it, so a
    /// Lambda throttle of every `Prepare` after that answer still meets a limit in `PlanningLeft`.
    pub fn first(deadline_ms: u64) -> WaitLimit {
        WaitLimit::of(
            &PlanningWait {
                since: String::new(),
                tries: 0,
                next_at_ms: None,
            },
            deadline_ms,
        )
    }
}

/// Whether `reason`, a Run item's `statusReason`, is the reason of a run that waits at planning.
pub fn is_wait_reason(reason: Option<&str>) -> bool {
    reason.is_some_and(|r| r.starts_with(&format!("{WAIT_CODE}: ")))
}

/// The nominal ceiling of try `k` (1 or more) in milliseconds: [`FIRST_PAUSE_S`] doubling, at most [`MAX_PAUSE_S`] (c_k of the schedule).
pub fn ceiling_ms(k: u32) -> u64 {
    (FIRST_PAUSE_S * 1000)
        .saturating_mul(1u64 << k.saturating_sub(1).min(16))
        .min(MAX_PAUSE_S * 1000)
}

/// The offset of slot `i` from the first throttle in milliseconds, for a wait of `span_ms` (the deadline less the first throttle): the sum
/// B_i of the ceilings of tries 1 to `i`, plus the time the ceilings leave, E = max(span - B_N, 0) for N = [`WAIT_TRIES_MAX`], spread over
/// the tries after K = [`FIRST_CAPPED_TRY`] by a cube: T_i = min(span, B_i + E x (max(i - K, 0) / (N - K))^3). The early tries keep the
/// doubling backoff, the later ones stretch to the deadline, and slot N is the deadline itself.
pub fn slot_ms(i: u32, span_ms: u64) -> u64 {
    let n = WAIT_TRIES_MAX;
    let i = i.min(n);
    let sum = |to: u32| (1..=to).map(ceiling_ms).fold(0u64, u64::saturating_add);
    let spare = span_ms.saturating_sub(sum(n));
    let k = u128::from(i.saturating_sub(FIRST_CAPPED_TRY));
    let spread = u128::from(spare) * k.pow(3) / u128::from(n - FIRST_CAPPED_TRY).pow(3);
    span_ms.min(sum(i).saturating_add(u64::try_from(spread).unwrap_or(u64::MAX)))
}

/// The share of its slot's gap at which try `i` of run `run_id` wakes, in thousandths, from 750 to 1000: drawn from the SHA-256 of the run
/// id and the try, so the runs of one burst wake apart and a decision can be worked out again.
pub fn jitter_per_mille(run_id: &str, i: u32) -> u64 {
    let digest = dispatcher::items::sha256_hex(&format!("{run_id}:{i}"));
    750 + u64::from_str_radix(digest.get(..12).unwrap_or("0"), 16).unwrap_or(0) % 251
}

/// `secs` as a person reads a length of time: `2 d 3 h 4 min`, `6 h 2 min`, `5 min 9 s`, `40 s`.
pub fn length_words(secs: u64) -> String {
    let (d, h, m, s) = (
        secs / 86_400,
        secs % 86_400 / 3_600,
        secs % 3_600 / 60,
        secs % 60,
    );
    match (d, h) {
        (0, 0) if m == 0 => format!("{s} s"),
        (0, 0) => format!("{m} min {s} s"),
        (0, _) => format!("{h} h {m} min"),
        _ => format!("{d} d {h} h {m} min"),
    }
}

/// The throttled call as repo-gateway named it (`CodeCommit GetRepository of <repository>`), from the caught error's message
/// (`throttled: CodeCommit <call> of <repository>: <text>`); `Lambda Invoke of repo-gateway` for a throttle of Lambda's invoke.
pub fn throttled_call(failure: &StatesFailure) -> String {
    if is_lambda_throttle(failure) {
        return "Lambda Invoke of repo-gateway".to_string();
    }
    let message = crate::ops::failure_reason(failure);
    let rest = message.strip_prefix("throttled: ").unwrap_or(&message);
    let call = match rest.find(": ") {
        Some(i) => &rest[..i],
        None => rest,
    };
    let call = call.trim();
    if call.is_empty() {
        "a CodeCommit call".to_string()
    } else {
        harness_protocol::direct::head_chars(call, 200).to_string()
    }
}

/// What the machine passes to a `prepare` that follows a throttle: the state it holds, as `Prepare`'s payload names it.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Retried {
    /// The error StageRepo or CreateRepo caught (`$.throttled`).
    #[serde(default)]
    pub throttled: Option<StatesFailure>,
    /// What the `prepare` before the throttle left (`$.prep`, its answer at `result`), which carries the wait so far.
    #[serde(default)]
    pub prep: Option<Value>,
    /// CreateRepo's answer, once it answered (`$.created`).
    #[serde(default)]
    pub created: Option<Value>,
    /// The execution's start (`$$.Execution.StartTime`).
    #[serde(default)]
    pub started_at: Option<String>,
}

/// What [`decide`] makes of a throttle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Write `reason` on the run and answer `wait` (with `planning_wait`) for the machine's Wait state.
    Wait {
        reason: String,
        wait: WaitFor,
        planning_wait: PlanningWait,
        wait_limit: WaitLimit,
    },
    /// The run ends blocked with this reason.
    Block(String),
}

/// The reason a wait ends with at the deadline: `<call> throttled for <time> until the run's time limit`.
pub fn deadline_reason(call: &str, since: &str, now_ms: u64) -> String {
    let now_s = i64::try_from(now_ms / 1000).unwrap_or(i64::MAX);
    let since_s = parse_utc_unix(since).unwrap_or(now_s);
    let throttled_for = u64::try_from(now_s.saturating_sub(since_s)).unwrap_or(0);
    format!(
        "{call} throttled for {} until the run's time limit",
        length_words(throttled_for)
    )
}

/// The first slot after `spent` tries whose end lies after `now_ms` (`since_ms` the first throttle, `span_ms` the time from it to the
/// deadline): the try a decision takes. The slots that passed while no decision could be made (time spent in loops of a Lambda throttle)
/// count as spent. [`WAIT_TRIES_MAX`] at most: slot N is the deadline itself.
pub fn next_slot(spent: u32, since_ms: u64, span_ms: u64, now_ms: u64) -> u32 {
    let mut i = spent.saturating_add(1);
    while i < WAIT_TRIES_MAX && since_ms.saturating_add(slot_ms(i, span_ms)) <= now_ms {
        i += 1;
    }
    i.min(WAIT_TRIES_MAX)
}

/// The decision after a throttle of `call` at `now_ms` for run `run_id`; pure, so the same inputs give the same decision. `before` is the
/// wait so far (none at the first throttle), `deadline_ms` the end of the run's wait ([`deadline_ms`]), `lambda` a throttle of Lambda's
/// invoke, which waits at least [`STAGE_PAUSE_S`]. The try takes the first future slot ([`next_slot`]) and wakes 3/4 to all of its slot's
/// gap after the slot before it ([`jitter_per_mille`]), at most one gap after `now_ms`, in whole seconds rounded up. Slot N, or a wake at
/// or past the deadline, is no try: the run waits to the deadline exactly, rounded up to the whole second (`last`). At or past the deadline
/// it is blocked; the deadline is compared before anything is subtracted from it.
pub fn decide(
    run_id: &str,
    call: &str,
    before: Option<&PlanningWait>,
    now_ms: u64,
    deadline_ms: u64,
    lambda: bool,
) -> Decision {
    let now_s = i64::try_from(now_ms / 1000).unwrap_or(i64::MAX);
    let since = before.map_or_else(|| rfc3339_of_unix(now_s), |w| w.since.clone());
    if now_ms >= deadline_ms {
        return Decision::Block(deadline_reason(call, &since, now_ms));
    }
    // The first throttle anchors the schedule at its own millisecond, so its first pause is 3/4 to all of the first slot (8 to 10 s in
    // whole seconds); a later try reads the anchor from `since`, to the second.
    let since_ms = match before {
        None => now_ms,
        Some(_) => parse_utc_unix(&since)
            .and_then(|t| u64::try_from(t).ok())
            .map_or(now_ms, |t| t.saturating_mul(1000))
            .min(now_ms),
    };
    let span_ms = deadline_ms - since_ms;
    let spent = before.map_or(0, |w| w.tries);
    let slot = next_slot(spent, since_ms, span_ms, now_ms);
    let slot_end_ms = since_ms.saturating_add(slot_ms(slot, span_ms));
    let wake_ms = if slot >= WAIT_TRIES_MAX || slot_end_ms >= deadline_ms {
        deadline_ms
    } else {
        let slot_start_ms = since_ms.saturating_add(slot_ms(slot - 1, span_ms));
        let gap_ms = slot_end_ms - slot_start_ms;
        let drawn = slot_start_ms.saturating_add(gap_ms * jitter_per_mille(run_id, slot) / 1000);
        let wake = drawn.min(now_ms.saturating_add(gap_ms)).max(now_ms + 1);
        if lambda {
            wake.max(now_ms + STAGE_PAUSE_S * 1000)
        } else {
            wake
        }
    };
    let last = wake_ms >= deadline_ms;
    let pause_s = (wake_ms.min(deadline_ms) - now_ms).div_ceil(1000);
    let end_ms = now_ms.saturating_add(pause_s * 1000);
    let next = rfc3339_of_unix(i64::try_from(end_ms / 1000).unwrap_or(i64::MAX));
    let reason = if last {
        format!(
            "{WAIT_CODE}: {call} is throttled since {since} (try {slot}); the run waits until its time limit at {next} and ends blocked there"
        )
    } else {
        format!(
            "{WAIT_CODE}: {call} is throttled since {since} (try {slot}); the run waits, and the next try is at {next}"
        )
    };
    let planning_wait = PlanningWait {
        since,
        tries: slot,
        next_at_ms: Some(end_ms),
    };
    Decision::Wait {
        reason,
        wait: WaitFor {
            pause_s,
            last,
            unreachable: false,
        },
        wait_limit: WaitLimit::of(&planning_wait, deadline_ms),
        planning_wait,
    }
}

/// The wait after loops in which Lambda throttled the invoke of `Prepare` (`PlanningPause`, [`WaitFor::unreachable`]): the machine
/// slept at least [`STAGE_PAUSE_S`] in each loop and wrote at most [`EVENTS_PER_UNREACHABLE_LOOP`] events, so the loops since `from_ms`
/// (the end of the last pause a decision answered, else the execution's start) are charged as tries, an upper bound, at least one loop.
/// Without a decision before them no schedule was anchored yet: the wait's `since`, the anchor of [`slot_ms`], is `now_ms`, when
/// run-session could answer again, so the schedule of a throttle that follows starts with its short tries.
pub fn after_unreachable(before: Option<&PlanningWait>, from_ms: u64, now_ms: u64) -> PlanningWait {
    let from_ms = before.and_then(|w| w.next_at_ms).unwrap_or(from_ms);
    let loops = (now_ms.saturating_sub(from_ms) / (STAGE_PAUSE_S * 1000)).max(1);
    let charged = u32::try_from((loops * EVENTS_PER_UNREACHABLE_LOOP).div_ceil(EVENTS_PER_TRY))
        .unwrap_or(u32::MAX);
    let now_s = i64::try_from(now_ms / 1000).unwrap_or(i64::MAX);
    PlanningWait {
        since: before.map_or_else(|| rfc3339_of_unix(now_s), |w| w.since.clone()),
        tries: before.map_or(0, |w| w.tries).saturating_add(charged),
        next_at_ms: Some(now_ms),
    }
}

/// The history events of one loop in which Lambda throttles the invoke of `Prepare` through its Retry: `Prepare` with all 7 attempts
/// (23), and `PlanningPause`, `PlanningLeft`, `PlanningCount` and `PlanningWait` (2 each), read from `statemachines/direct.asl.json`.
/// `PlanningCount` takes it off `waitLimit.eventsLeft` for each loop, and `PlanningLeft` ends the loop when fewer are left.
pub const EVENTS_PER_UNREACHABLE_LOOP: u64 = 31;

/// The pause the machine slept before this `prepare` (`$.prep.result.wait`): written by the `prepare` that decided it, or by
/// `PlanningPause`.
pub fn waited(retried: &Retried) -> Res<Option<WaitFor>> {
    match retried
        .prep
        .as_ref()
        .and_then(|p| p.get("result"))
        .and_then(|r| r.get("wait"))
    {
        None | Some(Value::Null) => Ok(None),
        Some(v) => serde_json::from_value(v.clone())
            .map(Some)
            .map_err(|e| RunSessionError::Invalid(format!("wait: {e}"))),
    }
}

/// The bound of the loop of a Lambda throttle of `Prepare` that the run machine reached (`PlanningLeft` sent the run to `Blocked`): the
/// reason `mark-blocked` writes, or `None` when the state is no such end. `state` is the machine's state at `Blocked`: the stage's pause
/// of `PlanningPause` at `prep.result.wait` (with `unreachable`), and the `waitLimit` and `planningWait` of the last decision. At or past
/// the deadline the reason names the time limit; before it the 25,000 events of the execution's history, the measured resource.
pub fn machine_end_reason(state: &Value, now_ms: u64) -> Option<String> {
    if state.get("failure").is_some_and(|f| !f.is_null()) {
        return None;
    }
    let result = state.get("prep")?.get("result")?;
    let wait: WaitFor = serde_json::from_value(result.get("wait")?.clone()).ok()?;
    let limit: WaitLimit = serde_json::from_value(result.get("waitLimit")?.clone()).ok()?;
    if !wait.unreachable {
        return None;
    }
    // Without a decision (Lambda throttled every `Prepare` after the first answer) the throttle is counted from that answer.
    let since = result
        .get("planningWait")
        .and_then(|w| serde_json::from_value::<PlanningWait>(w.clone()).ok())
        .map(|w| w.since)
        .or_else(|| {
            result
                .get("answeredAt")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| rfc3339_of_unix(i64::try_from(now_ms / 1000).unwrap_or(i64::MAX)));
    let call = "Lambda Invoke of run-session";
    let deadline_s = parse_utc_unix(&limit.deadline).unwrap_or(i64::MAX);
    if i64::try_from(now_ms / 1000).unwrap_or(i64::MAX) >= deadline_s {
        return Some(deadline_reason(call, &since, now_ms));
    }
    let now_s = i64::try_from(now_ms / 1000).unwrap_or(i64::MAX);
    let throttled_for =
        u64::try_from(now_s.saturating_sub(parse_utc_unix(&since).unwrap_or(now_s))).unwrap_or(0);
    Some(format!(
        "{call} throttled for {}; the run's Step Functions history ({} events) has no room for another try",
        length_words(throttled_for),
        thousands(u64::try_from(crate::hold::HISTORY_EVENTS_MAX).unwrap_or(0))
    ))
}

/// `n` with a comma between each group of three digits: 25,000.
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Whether the caught error is Lambda's throttle of an invoke rather than repo-gateway's `Throttled`.
pub fn is_lambda_throttle(failure: &StatesFailure) -> bool {
    failure.error.as_deref() == Some(LAMBDA_THROTTLE)
}

/// The most the states after a run's sessions can take (Plan, ValidateBundle, ScoreRisk, PushPullRequest, Package and Finalize, each at
/// its timeout on every attempt, with its retries' waits: about 5 h 54 min in `statemachines/direct.asl.json`), rounded up. A test reads
/// the definition and holds this at least that.
pub const DELIVERY_RESERVE_S: u64 = 6 * 3600;

/// When a run's wait ends, in Unix milliseconds: the earlier of the run's own time limit, the execution's start plus the run's total
/// (`max_run_s`, `--max-run-hours`; 24 hours when the request names none, `crate::slices::total_s`), and the latest moment from which
/// the whole total and [`DELIVERY_RESERVE_S`] still end before the run machine's `TimeoutSeconds` ([`crate::hold::RUN_MACHINE_TIMEOUT_S`]).
/// The session time counts from the first session, so the wait comes on top of it; past that moment the execution would time out and its
/// work would not be delivered. Without a start time the clock stands in for it.
pub fn deadline_ms(started_at: Option<&str>, max_run_s: Option<u32>, now_ms: u64) -> u64 {
    let start_ms = start_ms(started_at, now_ms);
    let total_ms = u64::from(crate::slices::total_s(max_run_s)) * 1000;
    let machine_ms = u64::try_from(crate::hold::RUN_MACHINE_TIMEOUT_S).unwrap_or(0) * 1000;
    start_ms.saturating_add(wait_span_ms(total_ms, machine_ms))
}

/// How long a wait may last from the execution's start, for a run of `total_ms` in a machine of `machine_ms`: the smaller of the total and
/// what the machine leaves after the total and [`DELIVERY_RESERVE_S`]. At a total of 724 hours or more in the machine of 730 hours that is
/// nothing, never an underflow: the comparison comes before the subtraction, so a run whose total and delivery the machine cannot hold has
/// no wait, and `prepare` blocks it at its first throttle.
pub fn wait_span_ms(total_ms: u64, machine_ms: u64) -> u64 {
    let reserve_ms = DELIVERY_RESERVE_S * 1000;
    if total_ms.saturating_add(reserve_ms) >= machine_ms {
        return 0;
    }
    total_ms.min(machine_ms - total_ms - reserve_ms)
}

/// The execution's start (`$$.Execution.StartTime`) in Unix milliseconds; the clock without one.
pub fn start_ms(started_at: Option<&str>, now_ms: u64) -> u64 {
    started_at
        .and_then(|t| parse_utc_unix(t.get(..19).map(|h| format!("{h}Z")).as_deref().unwrap_or(t)))
        .and_then(|s| u64::try_from(s).ok())
        .map_or(now_ms, |s| s * 1000)
}

/// The wait so far, from the previous answer of `prepare`.
pub fn before(retried: &Retried) -> Res<Option<PlanningWait>> {
    match retried
        .prep
        .as_ref()
        .and_then(|p| p.get("result"))
        .and_then(|r| r.get("planningWait"))
    {
        None | Some(Value::Null) => Ok(None),
        Some(v) => serde_json::from_value(v.clone())
            .map(Some)
            .map_err(|e| RunSessionError::Invalid(format!("planningWait: {e}"))),
    }
}
