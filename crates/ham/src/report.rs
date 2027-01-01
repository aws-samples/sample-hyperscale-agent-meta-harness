//! The clean-checkout test report in a pulled zip.
//!
//! The harness puts the report in the zip as `<top>/evidence/test-report.json` (run-session copies the worker's checked report there).
//! The client reads that one entry, recomputes the summary from its steps (a summary the file carries is not read) and shows one `Tests`
//! line beside the label: `ham pull` and `ham watch` print it, and the delivery card of the terminal app has it once the zip is downloaded
//! ([`with_tests`] puts it on the card; the terminal app reads the zip once, when the download ends, and keeps the line). The line never
//! changes the label or the exit code. A zip without the entry, an entry that is too large or not a report, or a zip that cannot be read
//! gives nothing. The line counts the commands of the plan only when the worker that made the report lists them all, so the client also reads the
//! worker's protocol from `<top>/evidence/direct.json` (issue 1516). A blocked run has no zip: its line comes from the summary the service
//! computed. When a command was stopped at its time limit the line also says which setting raises the limit.

use crate::api::Api;
use crate::http::ControlPlane;
use crate::pull::Pulled;
use ham_core::redact::redact_tokens;
use ham_core::render::{FinalCard, TESTS_LABEL};
use ham_core::sanitize::sanitize_line;
use harness_protocol::direct::{
    MAX_REPORT_BYTES, MAX_SUMMARY_DETAIL_CHARS, TestReport, TestReportSummary, raise_limit_advice,
    suggested_report_minutes,
};
use harness_protocol::store::ArtifactKind;
use std::io::Read;
use std::path::Path;

/// The name of the report inside a delivered zip: one top directory, then `evidence/test-report.json`.
fn is_report_entry(name: &str) -> bool {
    let parts: Vec<&str> = name.split('/').collect();
    parts.len() == 3
        && !parts[0].is_empty()
        && parts[1] == "evidence"
        && parts[2] == "test-report.json"
}

/// The report of a zip with the protocol of the worker that made it (issue 1516); `None` for a zip that names none.
#[derive(Debug)]
pub struct ZipReport {
    pub report: TestReport,
    pub worker: Option<String>,
}

impl ZipReport {
    /// The summary, computed anew from the steps ([`TestReport::summary_of_worker`]).
    pub fn summary(&self) -> TestReportSummary {
        self.report.summary_of_worker(self.worker.as_deref())
    }
}

/// The report of the delivered zip at `path` with its worker's protocol; `None` when the zip has no report, it is too large or it cannot be read.
pub fn report_of_zip(path: &Path) -> Option<ZipReport> {
    Some(ZipReport {
        report: read_report(path)?,
        worker: crate::flow::worker_protocol_of_zip(path),
    })
}

/// `evidence/test-report.json` of the delivered zip at `path`, parsed.
fn read_report(path: &Path) -> Option<TestReport> {
    let file = std::fs::File::open(path).ok()?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).ok()?;
    let name = (0..zip.len()).find_map(|i| {
        let entry = zip.by_index_raw(i).ok()?;
        let name = entry.name().ok()?;
        is_report_entry(&name).then(|| name.into_owned())
    })?;
    let entry = zip.by_name(&name).ok()?;
    let limit = u64::try_from(MAX_REPORT_BYTES).ok()?;
    if entry.size() > limit {
        return None;
    }
    let mut body = Vec::new();
    entry.take(limit + 1).read_to_end(&mut body).ok()?;
    if u64::try_from(body.len()).ok()? > limit {
        return None;
    }
    serde_json::from_slice(&body).ok()
}

/// The summary of `evidence/test-report.json` in the delivered zip at `path`, recomputed from its steps ([`report_of_zip`]); `None` when the
/// zip has none or it cannot be read.
pub fn summary_of_zip(path: &Path) -> Option<TestReportSummary> {
    report_of_zip(path).map(|r| r.summary())
}

/// The mark that leads a block whose step printed more lines than it shows.
pub const EARLIER_LINES: &str = "(earlier lines not shown)";

/// The blocks under the `Tests` line (issue 1475): for each step of `report`, in order, that exited with a code other than 0 or timed out and
/// kept output, the heading ``Last output of `<command>`:`` and the last `lines` non-blank lines of its `outputTail`, oldest first, indented,
/// each through [`sanitize_line`] and cut to [`MAX_SUMMARY_DETAIL_CHARS`] characters; [`EARLIER_LINES`] first when lines were left out. A step
/// that never started (its tail is only the `NOT RUN:` reason) has no block, and `lines` 0 gives none. agentd redacted the text when it kept
/// it; nothing more is redacted here.
pub fn failed_output(report: &TestReport, lines: usize) -> Vec<String> {
    let mut out = Vec::new();
    if lines == 0 {
        return out;
    }
    for step in &report.steps {
        let failed = step.timed_out || step.exit_code.is_some_and(|c| c != 0);
        let kept: Vec<&str> = step
            .output_tail
            .lines()
            .filter(|l| !l.trim().is_empty())
            .collect();
        if !failed || kept.is_empty() {
            continue;
        }
        out.push(format!(
            "Last output of `{}`:",
            sanitize_line(&step.command)
        ));
        let start = kept.len().saturating_sub(lines);
        if start > 0 {
            out.push(format!("  {EARLIER_LINES}"));
        }
        for line in &kept[start..] {
            let line: String = sanitize_line(line)
                .chars()
                .take(MAX_SUMMARY_DETAIL_CHARS)
                .collect();
            out.push(format!("  {line}"));
        }
    }
    out
}

/// The setting that raises the time one command may run.
pub const LIMIT_KEY: &str = "run.report_command_minutes";

/// The setting that sets the most hours one run may take in all: the run's deadline, which ends a report that is still going (issue 1296).
pub const RUN_TIME_KEY: &str = harness_protocol::direct::RUN_TIME_SETTING;

/// The words after the label: the sentence of the summary, and for a command that was stopped at its time limit the setting that raises it,
/// with the minutes of [`suggested_report_minutes`]: twice the larger of the limit the command had and the stage's own limit
/// ([`harness_protocol::direct::DEFAULT_REPORT_STEP_S`]), in whole minutes, at most the largest the setting takes. For a command stopped
/// when a stage's overall time ran out the basis is the report's own overall time (its duration, at least that time), so the advice
/// lengthens that time on a stage whose own step is longer than the default. A command is given the
/// step limit or what is left of the report's budget, whichever is less, so one stopped when the budget ran out records only that rest (6 s,
/// 65 s and 143 s were seen); a number based on it would lower the step limit and the same stop would come again. A limit already at the
/// largest gets no advice. A sentence that names the setting with `<minutes>` (a command stopped while still building) gets that number in
/// its place in place of a second advice. A guess listed as not run while still building has no timed-out command: its sentence
/// already carries the advice with the same number ([`TestReportSummary::sentence`]), so nothing is added.
pub fn tests_text(summary: &TestReportSummary) -> String {
    let sentence = summary.sentence();
    let Some(t) = &summary.timed_out else {
        return sentence;
    };
    // Issue 1296: a stop at the run's deadline is not changed by the limit for one command; the run's longest time is what the line names.
    if summary.stopped_at_deadline() {
        if sentence.contains(RUN_TIME_KEY) {
            return sentence;
        }
        return format!(
            "{sentence} Lengthen the run with `ham config set {RUN_TIME_KEY} <hours>`."
        );
    }
    // Issue 683: a command stopped when a stage's overall time ran out had only the rest of that time, and the stage's own step may be above
    // the default one, so neither gives a number that moves the stop. The report's overall time (its duration, at least the stage's budget
    // and its step) does: a step above it lengthens the budget whatever the stage's step is (`Settings::with_step_s` in agentd).
    let basis = if summary.stopped_at_rest_of_time() {
        let overall_s = u32::try_from(summary.duration_ms.div_ceil(1000)).unwrap_or(u32::MAX);
        t.after_s.max(overall_s)
    } else {
        t.after_s
    };
    let Some(suggested) = suggested_report_minutes(basis) else {
        return sentence;
    };
    // A sentence that already names the setting gets the number in its place, so the
    // line names the setting once.
    let placeholder = format!("`ham config set {LIMIT_KEY} <minutes>`");
    if sentence.contains(&placeholder) {
        return sentence.replace(
            &placeholder,
            &format!("`ham config set {LIMIT_KEY} {suggested}`"),
        );
    }
    format!("{sentence} {}", raise_limit_advice(suggested))
}

/// The `Tests` line of the card: a fixed label and the words of [`tests_text`].
pub fn card_line(summary: &TestReportSummary) -> String {
    format!("{TESTS_LABEL}{}", tests_text(summary))
}

/// The words of the `Tests` line for `summary`, safe for a screen.
pub(crate) fn screen_text(summary: &TestReportSummary) -> String {
    sanitize_line(&tests_text(summary))
}

/// Issue 864: the words of the `Tests` line of the blocked run `run_id`, from the report its stage stored: such a run has no zip, so the line
/// names no file of one (issue 1541). Empty for a run without a report and on a stage before the route; `None` when the read failed. The
/// secret scan of a delivery never read this report, so token-shaped text is hidden here.
pub(crate) async fn tests_of_blocked<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
) -> Option<String> {
    let mut words = match api.test_report(run_id).await {
        Ok(summary) => redact_tokens(&screen_text(&summary)),
        Err(e) => return (e.status() == Some(404)).then(String::new),
    };
    for file in [
        "; details are in EVIDENCE.md",
        "; see evidence/test-report.json",
        "; evidence/test-report.json lists every step",
    ] {
        words = words.replace(file, "");
    }
    Some(words)
}

/// The report in the zip `pulled` names, when it is the delivered zip and holds one: for a caller that needs the
/// summary itself (`ham pull` adds it to `--json`) and the blocks of the failed steps ([`failed_output`]).
pub fn report_of_pulled(pulled: &Pulled) -> Option<ZipReport> {
    (pulled.artifact.kind == ArtifactKind::Zip)
        .then(|| report_of_zip(&pulled.path))
        .flatten()
}

/// The summary of the report in the zip `pulled` names ([`report_of_pulled`]).
pub fn summary_of_pulled(pulled: &Pulled) -> Option<TestReportSummary> {
    report_of_pulled(pulled).map(|r| r.summary())
}

/// `card` with the `Tests` line of `summary`, the report of a zip that was already read; no summary, no line.
pub fn with_summary(card: FinalCard, summary: Option<&TestReportSummary>) -> FinalCard {
    FinalCard {
        tests: summary.map(screen_text),
        ..card
    }
}

/// `card` with the `Tests` line of `report` and, under it, the blocks of its failed steps with the last `lines` lines of each
/// ([`failed_output`], issue 1475); no report, no line and no block.
pub fn with_report(card: FinalCard, report: Option<&ZipReport>, lines: usize) -> FinalCard {
    let summary = report.map(ZipReport::summary);
    FinalCard {
        failed_output: report.map_or_else(Vec::new, |r| failed_output(&r.report, lines)),
        ..with_summary(card, summary.as_ref())
    }
}

/// `card` with the `Tests` line of the zip `pulled` names, when it is the delivered zip and holds a report, and the blocks of its failed
/// steps with the last `lines` lines of each. Reads the zip at each call: a caller that draws the card again and again keeps the line instead (the
/// terminal app).
pub fn with_tests(card: FinalCard, pulled: Option<&Pulled>, lines: usize) -> FinalCard {
    with_report(card, pulled.and_then(report_of_pulled).as_ref(), lines)
}
