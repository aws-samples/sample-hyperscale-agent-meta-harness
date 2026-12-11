//! Row R43: what the client says about a run that repeats on a clock (the protocol's `schedule` member, its `scheduledFrom`). The stage
//! holds one waiting run of a series at a time: the run it starts next. `ham runs`, its `--json` and the Runs screen of the terminal app
//! say of that run that it repeats ([`repeats_words`]); `ham cancel` of it ends it and with it the series ([`stopped_line`]). A run of a
//! series that has started says nothing of the series: the stage held the next one when it started it.

use harness_protocol::api::v1::{RunSummary, Schedule};
use harness_protocol::goal::GoalStatus;

/// The interval of `every_s` seconds in the words of `--every`: `day`, `week`, `<N>h` for whole hours, else `<N> s` (a schedule another
/// client sent; the protocol takes any number of seconds from 120).
pub fn interval_words(every_s: u32) -> String {
    match every_s {
        86_400 => "day".to_string(),
        604_800 => "week".to_string(),
        s if s % 3_600 == 0 => format!("{}h", s / 3_600),
        s => format!("{s} s"),
    }
}

/// `repeats every <interval>`, and ` until <time>` when the series ends, for the waiting run of a series: `r` is `active`, still held (it
/// carries `startWhen`) and carries a schedule. `None` for every other run. The words come from the service's members alone, each time
/// cleaned like every API string.
pub fn repeats_words(r: &RunSummary) -> Option<String> {
    if r.status != GoalStatus::Active || r.start_when.is_none() {
        return None;
    }
    let s: &Schedule = r.schedule.as_deref()?;
    let mut words = format!("repeats every {}", interval_words(s.every_s));
    if let Some(until) = s.until.as_deref() {
        words.push_str(&format!(" until {}", crate::sanitize::sanitize_line(until)));
    }
    Some(words)
}

/// The id of the series `r` belongs to: its `scheduledFrom`, else its own id when it carries a schedule (the first run of its series);
/// `None` for a run of no series.
pub fn series_id(r: &RunSummary) -> Option<&str> {
    r.schedule.as_ref()?;
    Some(r.scheduled_from.as_deref().unwrap_or(&r.run_id))
}

/// The line `ham cancel` prints after the status line when the run it ended was the waiting run of a series.
pub fn stopped_line(run_id: &str) -> String {
    format!(
        "The series of run {} is stopped: the stage starts no further run of it.",
        crate::sanitize::sanitize_line(run_id)
    )
}
