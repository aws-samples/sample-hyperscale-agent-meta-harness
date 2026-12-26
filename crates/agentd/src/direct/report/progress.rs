//! What the report tells the event stream while it runs.
//!
//! The report takes minutes after the engine has ended, and the run's stored phase stays `green` until delivery starts. The module therefore writes
//! `turn.progress` events of kind `report` (`harness_protocol::direct::ReportProgress`): one when the clean checkout begins, one at the start of
//! each command (which command, how many, the time limit it was given) and one when the commands are over. They are ordinary agent events: they
//! change no status and no outcome, are written urgently so the screen moves at once, and carry plain words about what the harness is doing, never
//! about how the tests went. The command is a line of the repository's own files, so it passes the secret redaction the report applies to its
//! reasons before it is cut. The `ended` event comes after the report is stored and names what the store holds (issue 1488, [`ended_text`]);
//! a report the user's cancel stopped says so when it is stored whole (issue 1494, [`ended_text_cancelled`]).

use super::cancel::Stopped;
use super::store::Saved;
use crate::events::EventRecorder;
use harness_core::refusal::redact;
use harness_protocol::direct::{MAX_REPORT_STEP_S, ReportProgress, TestReportStatus};
use harness_protocol::envelope::EventType;
use std::sync::Arc;
use std::time::Duration;

/// Writes the report's progress events.
#[derive(Clone, Debug)]
pub struct Progress {
    rec: Arc<EventRecorder>,
}

/// A time limit in whole seconds, rounded up, from 1 to the longest limit the report accepts: the number a command records as `limitS`.
pub fn limit_seconds(limit: Duration) -> u32 {
    let whole = limit
        .as_secs()
        .saturating_add(u64::from(limit.subsec_nanos() > 0));
    u32::try_from(whole)
        .unwrap_or(MAX_REPORT_STEP_S)
        .clamp(1, MAX_REPORT_STEP_S)
}

/// A limit as a screen says it: `5 min` for a whole number of minutes, else `143 s`.
pub fn limit_words(secs: u32) -> String {
    if secs >= 60 && secs.is_multiple_of(60) {
        format!("{} min", secs / 60)
    } else {
        format!("{secs} s")
    }
}

impl Progress {
    pub fn new(rec: Arc<EventRecorder>) -> Self {
        Self { rec }
    }

    fn post(&self, p: &ReportProgress) {
        self.rec
            .record_urgent(EventType::TurnProgress, p.to_value());
    }

    /// The report began: the clean checkout is being made.
    pub fn checkout(&self) {
        self.post(&ReportProgress::checkout(
            "Making a clean checkout to run the repository's tests.",
        ));
    }

    /// The run's notices about little room before the first command (issue 1346), each a `notify` event with the reason `disk_low`.
    pub fn little_room(&self, notices: &[String]) {
        for detail in notices {
            self.rec.record_urgent(
                EventType::TurnProgress,
                serde_json::json!({
                    "turn": crate::direct::DIRECT_TURN,
                    "kind": "notify",
                    "reason": "disk_low",
                    "outageMinutes": null,
                    "detail": detail,
                }),
            );
        }
    }

    /// Command `step` of `of` starts with `limit` to run in; returns the whole seconds the command records as its limit.
    pub fn running(&self, step: usize, of: usize, command: &str, limit: Duration) -> u32 {
        let secs = limit_seconds(limit);
        let text = format!(
            "Running the repository's tests: command {step} of {of} (up to {}).",
            limit_words(secs)
        );
        self.post(&ReportProgress::running(
            u32::try_from(step).unwrap_or(u32::MAX),
            u32::try_from(of).unwrap_or(u32::MAX),
            &redact(command),
            secs,
            &text,
        ));
        secs
    }

    /// The commands are over, as `status` says, and the store holds what `saved` says (issue 1488: said after the store, so a report that
    /// is not in the store is never said to be saved). A report stored whole keeps the sentences it had; one stored without the commands'
    /// output says so and why; one that could not be stored says so with status `not_run`, and no test report goes into the zip.
    pub fn ended(&self, status: TestReportStatus, saved: &Saved) {
        self.ended_cancelled(status, None, saved);
    }

    /// The commands of this session are over and the report goes on in the next session of the run (issue 1339): `finished` of the `of`
    /// commands have a result so far.
    pub fn goes_on(&self, status: TestReportStatus, finished: usize, of: usize, saved: &Saved) {
        self.post(&ReportProgress::ended(
            status,
            &goes_on_text(finished, of, saved),
        ));
    }

    /// [`Progress::ended`] for a report the user's cancel may have stopped (issue 1494): `stopped` says where, and then a report stored whole
    /// says that the cancel stopped it ([`ended_text_cancelled`]).
    pub fn ended_cancelled(
        &self,
        status: TestReportStatus,
        stopped: Option<Stopped>,
        saved: &Saved,
    ) {
        let (status, text) = ended_text_cancelled(status, stopped, saved);
        self.post(&ReportProgress::ended(status, &text));
    }
}

/// The text of [`Progress::goes_on`]; it fits the 160 characters of the client's notice line with every fixed reason of `store.rs`.
pub fn goes_on_text(finished: usize, of: usize, saved: &Saved) -> String {
    match saved {
        Saved::Not { why } => {
            format!(
                "The test report so far could not be saved ({why}), so its results are not kept."
            )
        }
        _ => format!(
            "The test report goes on in the next session of this run: {finished} of {of} commands have a result so far."
        ),
    }
}

/// [`ended_text`] of a report the user's cancel stopped where `stopped` says (issue 1494; `None`: no cancel, the words of [`ended_text`]). A
/// report stored whole says `Stopped by ham cancel: N of M commands had finished; the report is saved with the run.`, or with none
/// finished `Stopped by ham cancel before a test command finished; no test results are saved.`; a report stored without the outputs or not
/// stored keeps the sentences of [`ended_text`]. Both fit the 160 characters of the client's notice line.
pub fn ended_text_cancelled(
    status: TestReportStatus,
    stopped: Option<Stopped>,
    saved: &Saved,
) -> (TestReportStatus, String) {
    match (stopped, saved) {
        (Some(stop), Saved::Whole { .. }) => (status, stop.ended_text()),
        _ => ended_text(status, saved),
    }
}

/// The status and the text of the `ended` event of a report whose commands ended as `status` and whose store holds what `saved` says. The
/// sentences of a report stored without the outputs or not at all put the news first and fit the 160 characters of the client's notice line
/// with every fixed reason of `store.rs` (`crates/agentd/tests/i1488_report_from_memory.rs`).
pub fn ended_text(status: TestReportStatus, saved: &Saved) -> (TestReportStatus, String) {
    match saved {
        Saved::Whole { .. } => (status, whole_text(status).to_string()),
        Saved::WithoutOutputs { why, .. } => (
            status,
            format!(
                "The test report is saved without the commands' output ({why}); it goes into the zip when one is delivered."
            ),
        ),
        Saved::Not { why } => (
            TestReportStatus::NotRun,
            format!("The test report could not be saved ({why}), so the zip has none."),
        ),
    }
}

/// The text of a report stored whole, as it was before issue 1488.
fn whole_text(status: TestReportStatus) -> &'static str {
    match status {
        TestReportStatus::Ran => {
            // Said before the delivery is decided, so it promises no zip: a run that ends blocked has none.
            "The repository's test commands ended; the report is saved with the run and goes into the zip when one is delivered."
        }
        TestReportStatus::TimedOut => {
            "The repository's test commands ended: a command timed out or the report's time ran out."
        }
        TestReportStatus::NoCommand => "No test command was found, so the report ran none.",
        TestReportStatus::NotRun | TestReportStatus::Off => {
            "The clean-checkout test report could not be made."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::direct::report::store;

    /// The words of a report that goes on fit the client's notice line with the longest numbers a report can have and the longest reason.
    #[test]
    fn i1339c_the_words_of_a_report_that_goes_on_fit_the_notice_line() {
        let not = Saved::Not {
            why: store::WHY_NOT_WRITTEN,
        };
        let short = Saved::WithoutOutputs {
            pin: harness_protocol::output_pins::OutputPin::for_body(b"x", None),
            why: store::WHY_OVER_BOUND,
        };
        for saved in [not, short] {
            let text = goes_on_text(63, 64, &saved);
            assert!(text.chars().count() <= 160, "{text}");
        }
    }
}
