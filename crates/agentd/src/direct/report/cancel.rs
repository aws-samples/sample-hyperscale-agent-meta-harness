//! The user's cancel while the report runs (issue 1494).
//!
//! `ham cancel` reaches agentd on every heartbeat answer while it is recorded (`TurnControls::deliver` raises the run's cancel signal), and the
//! heartbeat goes on during the report, so the report reads the same signal ([`Cancel`]). The value counts, not only a change: a cancel raised
//! before the report began is seen at once. From the moment it is up, the command that runs is stopped with its whole process group by the
//! same steps as a command at its limit, no further command or service starts, a git call or a `chown` that starts just after it is ended at
//! once, the services the report started are stopped, a wait for a removal has a bound ([`Cancel::within`]), and the report keeps the
//! commands that had finished ([`Stopped`]). The store of the report is not cancelled. The words a cancelled report carries are here.
//!
//! The reason of a report with a finished command starts with [`NOT_RUN_PREFIX`] (review of issue 1494): the protocol's sentence of a report
//! whose commands that ran all exited 0 is then that reason itself, so the `Tests` line says that the cancel stopped the report and how many
//! commands had finished, and nothing that reads as a pass. After a failed command, or one stopped at its own limit (which keeps the report
//! `timed_out`), the protocol's sentence names that command first and then the cancel, with the count of every test command (issue 1500); it
//! reads the cancel from this reason.

use harness_protocol::direct::{
    CANCEL_STOPPED_REPORT, NOT_RUN_PREFIX, STOPPED_BY_CANCEL_REASON, TestReportStatus,
};
use std::future::Future;
use std::time::Duration;
use tokio::sync::watch;

/// The reason of the command that ran when the cancel came: it is listed as not run, with nothing that reads as a result.
pub const STOPPED_BY_CANCEL: &str = STOPPED_BY_CANCEL_REASON;
/// The reason of each command behind it, which never started.
pub const NOT_STARTED_CANCELLED: &str = "not started: the run was cancelled";
/// The reason of a report the cancel stopped before a command had finished: a `not_run` report without steps.
pub const BEFORE_A_COMMAND: &str = "ham cancel stopped the report before a command finished";
/// The text of the `ended` event of a report stopped before a command had finished.
pub const ENDED_BEFORE_A_COMMAND: &str =
    "Stopped by ham cancel before a test command finished; no test results are saved.";

/// How long the report goes on waiting for a removal, a look for processes or a `kill` once the cancel came ([`Cancel::within`]): the
/// report's commands end within about ten seconds of the cancel.
pub const CANCELLED_WAIT: Duration = Duration::from_secs(2);

/// Where the cancel stopped the report: `finished` of the `of` planned commands had run to their end before it (a command listed as not run
/// is not counted).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stopped {
    pub finished: usize,
    pub of: usize,
}

impl Stopped {
    /// `finished` of the `of` commands, as a pair.
    pub fn with((finished, of): (usize, usize)) -> Self {
        Self { finished, of }
    }

    /// The status the last event names for a report of `status` that the cancel stopped here: a session that ran no command still leaves the
    /// results of the sessions before it to the run's report (issue 1339).
    pub fn status(self, status: TestReportStatus) -> TestReportStatus {
        if status == TestReportStatus::NotRun && self.finished > 0 {
            TestReportStatus::Ran
        } else {
            status
        }
    }

    /// The report's `reason` when at least one command had finished: `NOT RUN: ham cancel stopped the report: N of M commands had finished`.
    pub fn reason(self) -> String {
        format!(
            "{NOT_RUN_PREFIX}{CANCEL_STOPPED_REPORT}: {} of {} commands had finished",
            self.finished, self.of
        )
    }

    /// The one log line of a cancelled report.
    pub fn log_line(self) -> String {
        format!(
            "direct report stopped by the user's cancel: {} of {} commands had finished",
            self.finished, self.of
        )
    }

    /// The text of the `ended` event of a cancelled report that is stored whole.
    pub fn ended_text(self) -> String {
        if self.finished == 0 {
            ENDED_BEFORE_A_COMMAND.to_string()
        } else {
            format!(
                "Stopped by ham cancel: {} of {} commands had finished; the report is saved with the run.",
                self.finished, self.of
            )
        }
    }
}

/// The run's cancel as the report reads it; [`Cancel::never`] for a caller that has none (the base leg, the step tests).
#[derive(Clone, Debug, Default)]
pub struct Cancel(Option<watch::Receiver<bool>>);

impl Cancel {
    /// A cancel that is never raised.
    pub fn never() -> Self {
        Self(None)
    }

    /// The cancel signal of a run (`TurnControls::subscribe`).
    pub fn of(rx: watch::Receiver<bool>) -> Self {
        Self(Some(rx))
    }

    /// Whether the cancel is up now.
    pub fn is_up(&self) -> bool {
        self.0.as_ref().is_some_and(|rx| *rx.borrow())
    }

    /// Ends when the cancel is up, at once when it already is; never for [`Cancel::never`] or a signal whose sender is gone unraised.
    pub async fn raised(&self) {
        if let Some(rx) = &self.0 {
            let mut rx = rx.clone();
            if rx.wait_for(|up| *up).await.is_ok() {
                return;
            }
        }
        std::future::pending::<()>().await;
    }

    /// `work` unless the cancel comes first: `None` then, and `work` is dropped.
    pub async fn or<F: Future>(&self, work: F) -> Option<F::Output> {
        tokio::select! {
            biased;
            () = self.raised() => None,
            v = work => Some(v),
        }
    }

    /// `work`, waited for to its end unless the cancel comes: then for [`CANCELLED_WAIT`] more at most (counted from the call when the cancel
    /// was up already), and the answer is `None`. Work on a thread of its own (`spawn_blocking`) goes on there past the bound.
    pub async fn within<F: Future>(&self, work: F) -> Option<F::Output> {
        let bound = async {
            self.raised().await;
            tokio::time::sleep(CANCELLED_WAIT).await;
        };
        tokio::select! {
            biased;
            v = work => Some(v),
            () = bound => None,
        }
    }
}
