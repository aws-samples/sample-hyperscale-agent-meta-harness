//! A report that goes on in a later session of the run (issue 1339).
//!
//! A command starts while the session has time left: its limit is a ceiling, not an estimate of how long it takes. When the session's own
//! time ends, the session stores the report as far as it came, under its own key, and owes the rest ([`waiting`]). The report session after it
//! reads that object ([`fetch`]), takes every command that has a result there as settled ([`GoesOn::of`], [`GoesOn::after`]) and goes on with
//! the first one that has none. These marks carry this between the sessions and to run-session, each the `NOT RUN:` reason of a step that
//! only agentd can mark as not run ([`TestStep::is_not_run`]):
//!
//! - [`OWED`]: the command has no result yet and was not started in this session.
//! - [`cut_reason`]: the end of this session stopped the command before it had a whole session. It has no result either, says how many seconds
//!   it had, and is the first command of the next report session, where it runs from its start.
//! - [`finished_in`]: the command has its line in the report that session stored, as `finished` or, when it did not end there, as `listed`;
//!   run-session puts that line in its place.
//! - [`longer_than_a_session`]: a report session gave the command all it had and it did not end: the command's result, with both numbers. When
//!   the setup steps in front of it had used more of the session than it got, [`setup_used_the_session`] says that instead.
//!
//! A later session has a new checkout. Its setup steps run again, and its first test command says that the checkout is a new one
//! ([`NEW_CHECKOUT_PREFIX`]), because a file that an earlier test command made is not there.
//!
//! What an engine could write. The objects lie under the agent's own prefix, which the engine of the first session can write too, so a part
//! read here only decides which commands are not started again. The results themselves are taken by run-session, from the version each
//! session's `turn-complete` recorded (`run_session::report_session`), and never from what this module read.
//!
//! What ends the chain: the first command without a result has a whole session in a report session, because nothing but the setup steps runs
//! before it and no session can give it more. So it gets its result there, and a command is stopped by the end of a session at most once before
//! that. The bound: at most as many report sessions as commands the engine's session left without a result. The run's own length
//! (`run.max_run_hours`), the most sessions of a run and the user's cancel end it earlier.

use super::TimeEnd;
use super::plan::PlannedStep;
use super::results::SAID;
use crate::direct::hooks::HookEnv;
use crate::direct::messages::earlier::says_absent;
use crate::s3::S3Objects;
use harness_core::refusal::redact;
use harness_protocol::direct::{
    DirectInvocationRequest, LEFT_FOR_THE_NEXT_SESSION, MAX_DIRECT_TIMEOUT_S, MAX_REPORT_BYTES,
    MAX_REPORT_COMMAND_CHARS, NOT_RUN_PREFIX, NOT_STARTED_START, SERVICE_COMMAND_PREFIX,
    SETUP_USED_THE_SESSION, STOPPED_AFTER_START, TestReport, TestStep, TestStepRole, s3,
};
use harness_protocol::runtime::RepoSource;
use std::time::Duration;

/// The reason of a command that waits for the next session of the run: it has no result yet.
pub const OWED: &str = LEFT_FOR_THE_NEXT_SESSION;
/// Behind [`OWED`] in the reason of a command that the end of the session stopped; the seconds it had follow, then [`CUT_END`].
const CUT: &str = ": stopped after ";
const CUT_END: &str = " s when this session ended, so it runs again from its start";
/// Why a command that waits for a later session never runs there: the user's cancel.
pub const CANCELLED: &str = "the run was cancelled";
/// How the line of the first test command of a later session starts when test commands before it ran in an earlier checkout.
pub const NEW_CHECKOUT_PREFIX: &str = "NEW CHECKOUT: ";
/// How the reason of a command starts whose result is in the report of an earlier session; the session's number follows.
const FINISHED_IN: &str = "finished in session ";
/// The same for a command that has its line in the report of an earlier session and did not end there: it was listed as not run, or a whole
/// session could not hold it.
const LISTED_IN: &str = "listed in session ";
/// The most a command keeps of its output when the end of a session stopped it. A report over its size is cut at its longest outputs, from
/// their start, where the mark of such a command is: one this short is never among them, so the mark stays.
const STOPPED_TAIL: usize = 8 * 1024;
/// How the reason of a command starts that a whole session could not hold; the summary reads it (issue 1339).
pub use harness_protocol::direct::LONGER_THAN_A_SESSION;
/// The start of the line that says that a step ran again in a later session.
pub const AGAIN_PREFIX: &str = "RUN AGAIN: ";
/// How often the part of an earlier session is asked for before the report starts over.
const READ_TRIES: u32 = 3;

/// The report session of a run, as its invocation says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReportSession {
    /// The session whose final bundle this one restores: its report is the one to go on with. `None` for a start from anything else.
    pub from: Option<u32>,
    /// The session has the longest time a session can have.
    pub longest: bool,
}

impl ReportSession {
    /// `Some` for an invocation whose only work is the report (`slice.reportOnly`).
    pub fn of(req: &DirectInvocationRequest) -> Option<Self> {
        req.slice.as_ref().filter(|s| s.report_only)?;
        let RepoSource::S3Bundle { uri } = &req.repo else {
            return None;
        };
        let key = s3::split_uri(uri).map(|(_, key)| key);
        Some(Self {
            from: (1..req.turn).find(|n| key == Some(s3::bundle_key_t(&req.run_id, *n).as_str())),
            longest: req.timeout_s >= MAX_DIRECT_TIMEOUT_S,
        })
    }
}

/// `longer than a whole session can give: 27,705 s given, its limit is 27,900 s`, in plain digits.
pub fn longer_than_a_session(given_s: u32, limit_s: u32) -> String {
    format!("{LONGER_THAN_A_SESSION}: {given_s} s given, its limit is {limit_s} s")
}

/// `the setup steps used 20,000 s of the session and left 7,705 s for it; its limit is 27,900 s`, in plain digits: the result of a command that did
/// not end in what the setup steps had left of a whole session, when they had used more than that or had kept it from its limit.
pub fn setup_used_the_session(setup_s: u64, given_s: u32, limit_s: u32) -> String {
    format!(
        "{SETUP_USED_THE_SESSION}{setup_s} s of the session and left {given_s} s for it; its limit is {limit_s} s"
    )
}

/// The step of a command whose line is in the report of `session`; `finished`: it ended there.
pub fn finished_step(planned: &PlannedStep, session: u32, finished: bool) -> TestStep {
    let mark = if finished { FINISHED_IN } else { LISTED_IN };
    TestStep::not_run(
        planned.role,
        planned.source,
        &redact(&planned.command),
        &format!("{mark}{session}"),
        planned.logged,
    )
}

/// The session whose report holds the line of `step`, when this step only stands for it.
pub fn finished_in(step: &TestStep) -> Option<u32> {
    let why = step.is_not_run().then(|| step.not_run_reason()).flatten()?;
    [FINISHED_IN, LISTED_IN]
        .iter()
        .find_map(|mark| why.strip_prefix(mark))?
        .parse()
        .ok()
}

/// The reason of a command that the end of the session stopped after `given_s` seconds, before it had a whole session.
pub fn cut_reason(given_s: u32) -> String {
    format!("{OWED}{CUT}{given_s}{CUT_END}")
}

/// How many seconds the command had when the end of its session stopped it, when `step` waits for a later session for that reason.
pub fn cut_after_s(step: &TestStep) -> Option<u32> {
    step.is_not_run()
        .then(|| step.not_run_reason())
        .flatten()?
        .strip_prefix(OWED)?
        .strip_prefix(CUT)?
        .strip_suffix(CUT_END)?
        .parse()
        .ok()
}

/// Whether `step` waits for a later session: it was not started, or the end of the session stopped it before it had a whole one.
pub fn is_owed(step: &TestStep) -> bool {
    (step.is_not_run() && step.not_run_reason() == Some(OWED)) || cut_after_s(step).is_some()
}

/// Keeps the end of the output of `step`, at most [`STOPPED_TAIL`] bytes; the `DISK:` line of a command that was stopped on a full disk (issue
/// 1346) stays whole in front of it.
pub fn cut_output(step: &mut TestStep) {
    super::run::keeping_disk_line(step, STOPPED_TAIL, |step, cap| {
        let mut start = step.output_tail.len().saturating_sub(cap);
        while !step.output_tail.is_char_boundary(start) {
            start += 1;
        }
        step.output_tail.drain(..start);
        step.output_truncated |= start > 0;
    });
}

/// Marks `step`, which waits for a session that never comes, with the cause `why`. One that was stopped keeps the seconds it had and its output.
/// The words are short because the report's sentence keeps 120 characters of a reason, and the cause has to be among them.
pub fn never_ran(step: &mut TestStep, why: &str) {
    no_result(step, "not run again", why);
}

/// [`never_ran`] when a later session began and left no result: whether a command that was stopped ran again there is not known.
pub fn no_result_known(step: &mut TestStep, why: &str) {
    no_result(step, "no later result", why);
}

fn no_result(step: &mut TestStep, then: &str, why: &str) {
    let reason = match cut_after_s(step) {
        Some(given) => {
            format!("{STOPPED_AFTER_START}{given} s, {then}: {why}")
        }
        None => format!("{NOT_STARTED_START}{why}"),
    };
    set_reason(step, &reason);
}

/// Marks `step`, which waits for a session whose report cannot be read, with the cause `why`: whether it ran there is not known, so nothing says
/// that it did not start.
pub fn result_not_read(step: &mut TestStep, why: &str) {
    if cut_after_s(step).is_some() {
        no_result_known(step, why);
    } else {
        set_reason(step, why);
    }
}

fn set_reason(step: &mut TestStep, reason: &str) {
    let output = step.output_tail.split_once('\n').map(|(_, rest)| rest);
    step.output_tail = match output {
        Some(rest) => format!("{NOT_RUN_PREFIX}{reason}\n{rest}"),
        None => format!("{NOT_RUN_PREFIX}{reason}"),
    };
}

/// [`never_ran`] for the user's cancel.
pub fn never_ran_cancelled(step: &mut TestStep) {
    never_ran(step, CANCELLED);
}

/// Whether `step` is marked by [`never_ran_cancelled`].
pub fn kept_from_running_by_the_cancel(step: &TestStep) -> bool {
    step.is_not_run()
        && step.not_run_reason().is_some_and(|why| {
            why.strip_suffix(CANCELLED).is_some_and(|start| {
                start == NOT_STARTED_START
                    || (start.starts_with(STOPPED_AFTER_START)
                        && start.ends_with(", not run again: "))
            })
        })
}

/// Whether the command of `step` ran to its end: here, or in an earlier session.
pub fn has_result(step: &TestStep) -> bool {
    !step.is_not_run()
        || (finished_in(step).is_some()
            && step
                .not_run_reason()
                .is_some_and(|why| why.starts_with(FINISHED_IN)))
}

/// How many commands of `report` wait for a later session, and how many commands it lists (the services the report starts are none).
pub fn waiting(report: &TestReport) -> (usize, usize) {
    let commands = || {
        report
            .steps
            .iter()
            .filter(|s| !s.command.starts_with(SERVICE_COMMAND_PREFIX))
    };
    (
        commands().filter(|s| is_owed(s)).count(),
        commands().count(),
    )
}

/// The mark of `step` that has to stay when the outputs of a report are left out (`store::without_outputs`); empty for any other step.
pub fn mark_of(step: &TestStep) -> String {
    match step.not_run_reason() {
        Some(why)
            if is_owed(step)
                || finished_in(step).is_some()
                || (step.is_not_run()
                    && (why.starts_with(LONGER_THAN_A_SESSION)
                        || why.starts_with(SETUP_USED_THE_SESSION))) =>
        {
            format!("{NOT_RUN_PREFIX}{why}")
        }
        _ => String::new(),
    }
}

/// What the report session found of the sessions before it.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Earlier {
    /// Nothing is stored: that session had no time for a report, or could not store it.
    #[default]
    None,
    /// The report session `from` stored.
    Part { from: u32, report: Box<TestReport> },
    /// Something is stored and cannot be used; the words say why. Every command runs, and the report says that.
    Unusable { from: u32, why: String },
}

impl Earlier {
    /// How many commands have a result in what the earlier sessions stored, and how many commands that lists.
    pub fn kept(&self) -> (usize, usize) {
        let Self::Part { report, .. } = self else {
            return (0, 0);
        };
        let commands = || {
            report
                .steps
                .iter()
                .filter(|s| !s.command.starts_with(SERVICE_COMMAND_PREFIX))
        };
        (
            commands().filter(|s| has_result(s)).count(),
            commands().count(),
        )
    }
}

/// Reads what session `from` stored of the report of `head`, at most [`READ_TRIES`] times.
pub async fn fetch(env: &HookEnv, from: u32, head: &str) -> Earlier {
    let unusable = |why: &str| {
        env.log.line(&format!(
            "direct report: what session {from} stored is not used: {why}"
        ));
        Earlier::Unusable {
            from,
            why: why.to_string(),
        }
    };
    let objects = S3Objects::new(env.region.clone(), env.s3_endpoint.clone());
    let uri = s3::uri(&env.bucket, &s3::test_report_key_t(&env.run_id, from));
    let mut pause = env.cfg.direct.upload_retry_pause;
    let mut tries = 0;
    let bytes = loop {
        tries += 1;
        let Ok(creds) = env.creds.current().await else {
            return unusable("the run had no credentials for the store");
        };
        match objects
            .get_prefix(&uri, &creds, MAX_REPORT_BYTES as u64 + 1)
            .await
        {
            Ok(bytes) => break bytes,
            Err(e) if says_absent(&e) => return Earlier::None,
            Err(_) if tries >= READ_TRIES => return unusable("the store did not give it"),
            Err(_) => {
                tokio::time::sleep(pause).await;
                pause *= 2;
            }
        }
    };
    match serde_json::from_slice::<TestReport>(&bytes) {
        Ok(r) if r.validate(&env.run_id, head).is_ok() => Earlier::Part {
            from,
            report: Box::new(r),
        },
        _ => unusable("it is no report of this head"),
    }
}

/// How the steps of one session's report stand to the sessions before and after it. The default is a report of one session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GoesOn {
    /// The session that runs.
    pub turn: u32,
    /// The session whose report this one goes on with ([`ReportSession::from`]).
    pub from: Option<u32>,
    /// The run has time for a session after this one (`slice.reportSessionOk`), so what the end of this one's time leaves without a result is owed.
    pub owe: bool,
    /// No session can give a command more than this one gives its first.
    pub whole: bool,
    /// For each planned step, the session that settled it; empty when no session did.
    pub(super) settled: Vec<Option<u32>>,
    /// For each planned step, whether it ran to its end in the session that settled it.
    pub(super) ended: Vec<bool>,
    /// For each planned step that runs again, the session that ran it first.
    pub(super) again: Vec<Option<u32>>,
    /// For each planned step, the seconds it had when the end of session [`GoesOn::from`] stopped it.
    pub(super) cut: Vec<Option<u32>>,
    /// For each planned step, whether it is a test command that ran in an earlier checkout.
    pub(super) ran_earlier: Vec<bool>,
    /// What the first step that runs says of the sessions before it: what they stored is not used, or a session left no result.
    pub(super) before: Option<String>,
    /// The place of the settled step whose output says what the harness adds for the counts ([`SAID`], issue 1543): no later step says it again.
    pub(super) said: Option<usize>,
}

impl GoesOn {
    /// Session `turn` of a run: `session` when it is a report session, `owe` when the run has time for a session after it.
    pub fn of(turn: u32, session: Option<ReportSession>, owe: bool) -> Self {
        Self {
            turn,
            from: session.and_then(|s| s.from),
            owe,
            whole: session.is_some_and(|s| s.longest || owe),
            ..Self::default()
        }
    }

    /// Goes on after what the report session found of the sessions before it.
    pub fn after(&mut self, steps: &[PlannedStep], earlier: Earlier) {
        if let Some(from) = self.from.filter(|f| f + 1 < self.turn) {
            let sessions = match (from + 1, self.turn - 1) {
                (a, b) if a == b => format!("session {a}"),
                (a, b) => format!("sessions {a} to {b}"),
            };
            self.before = Some(format!(
                "{sessions} left no result, so what ran there runs again in session {}",
                self.turn
            ));
        }
        let (from, why) = match earlier {
            Earlier::None => {
                // Whether that session had no time for a report or could not store the one it made is not known here.
                if let Some(from) = self.from {
                    let stored_none = format!(
                        "session {from} stored no report, so any command it ran runs again in session {}",
                        self.turn
                    );
                    self.before = Some(match self.before.take() {
                        Some(lost) => format!("{stored_none}; {lost}"),
                        None => stored_none,
                    });
                }
                return;
            }
            Earlier::Part { from, report } if self.take(steps, from, &report) => return,
            Earlier::Part { from, .. } => (
                from,
                "its commands are not the ones planned here".to_string(),
            ),
            Earlier::Unusable { from, why } => (from, why),
        };
        self.before = Some(format!(
            "every command was run again in session {}: what session {from} stored is not used ({why})",
            self.turn
        ));
    }

    /// Whether the commands from here on are left for the next session: `left` of this one's time remains, which is nothing, the session's own
    /// end is what bounds the report, and the run has time for one more session. While any time is left, a command starts, whatever its limit.
    pub fn leaves_to_the_next(&self, left: Option<Duration>, end: TimeEnd) -> bool {
        self.owes_for(end) && left == Some(Duration::ZERO)
    }

    /// Whether what the end of the time leaves without a result waits for the next session of the run: the session's own time ended it, and the
    /// run has time for one more. An overall time a stage turned on bounds the whole report, so another session would not lengthen it.
    pub fn owes_for(&self, end: TimeEnd) -> bool {
        self.owe && end == TimeEnd::Deadline
    }

    /// Takes over what `report`, the part session `from` stored, has a result for. `false` when its commands are not those of `steps`:
    /// nothing is taken then. A setup step that a command without a result needs runs again, since a later session has a new checkout.
    fn take(&mut self, steps: &[PlannedStep], from: u32, report: &TestReport) -> bool {
        let Some(services) = report.steps.len().checked_sub(steps.len()) else {
            return false;
        };
        let (front, stored) = report.steps.split_at(services);
        let same = front
            .iter()
            .all(|s| s.command.starts_with(SERVICE_COMMAND_PREFIX))
            && steps.iter().zip(stored).all(|(p, s)| {
                p.role == s.role
                    && (shown(&p.command) == s.command
                        || p.fallback.as_deref().is_some_and(|f| shown(f) == s.command))
            });
        if !same {
            return false;
        }
        let first: Vec<Option<u32>> = stored
            .iter()
            .map(|s| (!is_owed(s)).then(|| finished_in(s).unwrap_or(from)))
            .collect();
        let needed = |i: usize| {
            steps[i].role == TestStepRole::Setup
                && (i + 1..steps.len()).any(|j| {
                    first[j].is_none()
                        && steps[j].role == TestStepRole::Test
                        && (steps[i].install.is_none() || steps[i].install == steps[j].install)
                })
        };
        self.again = (0..steps.len())
            .map(|i| first[i].filter(|_| needed(i)))
            .collect();
        self.cut = stored.iter().map(cut_after_s).collect();
        self.ended = stored.iter().map(has_result).collect();
        let started = |s: &TestStep| has_result(s) || s.limit_s.is_some();
        self.ran_earlier = stored
            .iter()
            .map(|s| s.role == TestStepRole::Test && started(s))
            .collect();
        self.settled = (0..steps.len())
            .map(|i| first[i].filter(|_| !needed(i)))
            .collect();
        self.said = (0..steps.len())
            .find(|i| self.settled[*i].is_some() && stored[*i].output_tail.contains(SAID));
        true
    }

    /// The session that settled step `i`, when it is not to run here.
    pub fn settled(&self, i: usize) -> Option<u32> {
        self.settled.get(i).copied().flatten()
    }

    /// The step of the settled step `i`, `planned`, which session `session` settled.
    pub fn settled_step(&self, i: usize, planned: &PlannedStep, session: u32) -> TestStep {
        let mut step = finished_step(planned, session, self.ended.get(i) == Some(&true));
        if self.said == Some(i) {
            // For the session after this one, which reads this part; the one report takes the step of session `session`.
            step.output_tail.push_str(&format!("\n{SAID}"));
        }
        step
    }

    /// The line for step `i` when it runs again here, or when it is the first to run and the sessions before left something to say.
    pub fn again_line(&self, i: usize) -> Option<String> {
        let first_to_run = (0..i).all(|k| self.settled(k).is_some());
        let before = self.before.clone().filter(|_| first_to_run);
        let again = self.again.get(i).copied().flatten().map(|first| {
            format!(
                "run again in session {}, whose checkout is a new one; it ran in session {first} before",
                self.turn
            )
        });
        let cut = self.cut.get(i).copied().flatten().map(|given| {
            format!(
                "stopped after {given} s when session {} ended; it ran again from its start in session {}, whose checkout is a new one",
                self.from.unwrap_or_default(),
                self.turn
            )
        });
        let said: Vec<String> = before.into_iter().chain(again).chain(cut).collect();
        (!said.is_empty()).then(|| format!("{AGAIN_PREFIX}{}", said.join("; ")))
    }

    /// The line for step `i`, the first test command that ran in this session, when test commands before it ran in an earlier checkout; when it
    /// failed (`failed`), the line says what that can mean.
    pub fn new_checkout_line(&self, i: usize, failed: bool) -> Option<String> {
        self.ran_earlier.iter().take(i).any(|ran| *ran).then(|| {
            let more = if failed {
                "; commands before it ran in an earlier checkout, so a file they made is not in this one"
            } else {
                ""
            };
            format!(
                "{NEW_CHECKOUT_PREFIX}the first test command of session {}, whose checkout is a new one{more}",
                self.turn
            )
        })
    }

    /// The steps of `rest`, whose first is step `at` of the plan: a settled one keeps its mark, every other one is listed as `not_run` says.
    pub fn rest<'a>(
        &'a self,
        at: usize,
        rest: &'a [PlannedStep],
        not_run: impl Fn(usize, &PlannedStep) -> TestStep + 'a,
    ) -> impl Iterator<Item = TestStep> + 'a {
        rest.iter()
            .enumerate()
            .map(move |(k, planned)| match self.settled(at + k) {
                Some(session) => self.settled_step(at + k, planned, session),
                None => not_run(at + k, planned),
            })
    }
}

/// A command as a stored report holds it: redacted, without control characters, cut to its bound (`TestReport::bounded`).
fn shown(command: &str) -> String {
    redact(command)
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_REPORT_COMMAND_CHARS)
        .collect()
}
