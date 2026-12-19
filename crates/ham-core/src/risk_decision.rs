//! Issue 763 (protocol 1.90.0): what `ham risk` and `ham watch` print of the people's decisions on a run's advisory risk report, written
//! once here so the two cannot drift.
//!
//! [`line`] is the one line of a decision (`ham watch <runId> --once` prints one per decision after the status line, and the final card of
//! a followed watch names the newest); [`history_lines`] adds the line that says when the stage left decisions out (`more`) or could not
//! read them (`unread`). [`calibration_lines`] are the counts of `ham risk calibration` and [`gate_line`] its activation gate, from the
//! user's two `[risk]` settings: `not set` until both are set, `incomplete` on a partial report, else `met` or `not met`. The gate is a line
//! of text; it enforces nothing and changes no run.

use harness_protocol::risk_decision::{
    RiskCalibrationResponse, RiskDecisionHistory, RiskDecisionView,
};

/// The most bytes of a reason a line shows, cut at a word and ended with `...`: the length of a search snippet
/// ([`crate::runsearch::SNIPPET_CHARS`]).
pub const REASON_LINE_BYTES: usize = crate::runsearch::SNIPPET_CHARS;

/// The first line of `reason`, terminal safe and redacted, cut to [`REASON_LINE_BYTES`] at a word.
fn reason_head(reason: &str) -> String {
    let first = reason.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let safe = crate::redact::redact_tokens(&crate::sanitize::display_line(first.trim()));
    let cut = crate::runsearch::clip_at_word(&safe, REASON_LINE_BYTES);
    if cut.len() < safe.len() || reason.trim().lines().count() > 1 {
        format!("{}...", cut.trim_end())
    } else {
        cut.to_string()
    }
}

/// One decision: `risk decision: <word> by <principal> at <time> (report: <disposition>)`, then `, hotfix run <id>` when it names one and
/// `: <first line of the reason>` when it has one.
pub fn line(d: &RiskDecisionView) -> String {
    use crate::sanitize::display_line;
    let mut s = format!(
        "risk decision: {} by {} at {} (report: {})",
        d.decision.word(),
        display_line(&d.principal_arn),
        display_line(&d.decided_at),
        display_line(&d.report_disposition)
    );
    if let Some(h) = &d.hotfix_run_id {
        s.push_str(&format!(", hotfix run {}", display_line(h)));
    }
    if let Some(r) = d.reason.as_deref().filter(|r| !r.trim().is_empty()) {
        s.push_str(&format!(": {}", reason_head(r)));
    }
    s
}

/// The lines of a run's decisions, newest first, and one more line when the stage left older ones out or could not read them.
pub fn history_lines(h: &RiskDecisionHistory) -> Vec<String> {
    let mut out: Vec<String> = h.decisions.iter().map(line).collect();
    if h.unread {
        out.push("risk decisions: the stage could not read them; ham watch <runId> --once reads them again".to_string());
    } else if h.more {
        out.push("risk decisions: older ones are not shown".to_string());
    }
    out
}

/// The user's two gate settings: the fewest cases and the least agreement in whole percent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gate {
    pub min_cases: Option<u32>,
    pub min_agreement_percent: Option<u32>,
}

impl Gate {
    /// The two keys of `[risk]` of `cfg`.
    pub fn of(cfg: &crate::config::Config) -> Gate {
        let risk = cfg.risk.clone().unwrap_or_default();
        Gate {
            min_cases: risk.gate_min_cases,
            min_agreement_percent: risk.gate_min_agreement_percent,
        }
    }
}

/// The gate line of `ham risk calibration`. The agreement compares `agreed * 100` with `min * cases` in whole numbers, so no rounding of
/// the shown percent decides it.
pub fn gate_line(gate: Gate, c: &RiskCalibrationResponse) -> String {
    let (cases, agreement) = match (gate.min_cases, gate.min_agreement_percent) {
        (None, None) => {
            return "activation gate: not set (set risk.gate_min_cases and risk.gate_min_agreement_percent)".to_string();
        }
        (Some(_), None) => {
            return "activation gate: not set (risk.gate_min_agreement_percent is missing)"
                .to_string();
        }
        (None, Some(_)) => {
            return "activation gate: not set (risk.gate_min_cases is missing)".to_string();
        }
        (Some(c), Some(a)) => (c, a),
    };
    if c.partial {
        return "activation gate: incomplete (the report is partial)".to_string();
    }
    let enough_cases = c.cases >= cases;
    let enough_agreement =
        u64::from(c.agreed) * 100 >= u64::from(agreement) * u64::from(c.cases) && c.cases > 0;
    let word = if enough_cases && enough_agreement {
        "met"
    } else {
        "not met"
    };
    format!(
        "activation gate: {word} (needs {cases} cases and {agreement}% agreement; has {} cases and {} agreement); it enforces nothing",
        c.cases,
        percent_text(c)
    )
}

/// The agreement as a whole percent, rounded down (`2/3` is 66%), or `no` at 0 cases.
fn percent_text(c: &RiskCalibrationResponse) -> String {
    if c.cases == 0 {
        return "no".to_string();
    }
    format!("{}%", u64::from(c.agreed) * 100 / u64::from(c.cases))
}

/// The lines of `ham risk calibration`: the counts, the agreement and the gate line.
pub fn calibration_lines(gate: Gate, c: &RiskCalibrationResponse) -> Vec<String> {
    let mut out = vec![
        format!(
            "runs read {}, with a risk decision {}: {} accept, {} override, {} revert",
            c.runs_read, c.cases, c.agreed, c.overridden, c.reverted
        ),
        format!(
            "agreement: {} (the share of newest decisions that accept the report; not a claim that the report was right)",
            percent_text(c)
        ),
    ];
    if c.partial {
        out.push("partial: some runs were not read; the counts leave them out".to_string());
    }
    out.push(gate_line(gate, c));
    out
}
