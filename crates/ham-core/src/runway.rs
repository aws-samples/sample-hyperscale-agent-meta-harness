//! Issue 1263: the runway of a deployment, the hours until its queued and working runs are expected to end, and when. It is computed in
//! the client from the rows `ham runs` reads (`GET /v1/runs`), with no route, no stored state and no clock of its own: [`of`] takes the
//! rows and the time now in Unix seconds. It reads only a row's `runId`, `status`, `kind`, `createdAt`, `lastActivity`,
//! `cancelRequestedAt`, `startWhen` and `updateWaitSince`, never a text member (the outcome label, the title, the name or a reason), so no
//! goal card, forecast or last message of a run can move it.
//!
//! - Each counted run is counted at the median wall time of the deployment's last delivered runs ([`RUNWAY_HISTORY`] at most, the newest
//!   by end, probe runs left out): `lastActivity - createdAt`, from the start request to the end, so a wait before the start counts too.
//!   With no delivered run to measure, each run is counted at the time limit of a run, `DEFAULT_MAX_RUN_S`: the listing carries no
//!   run's own limit.
//! - Counted runs: every `active` run that is no probe and has no recorded cancel. A working run ends at `max(createdAt + t, now)`. A run
//!   held until a time ends at `max(at, now) + t`; a run held after another run ends at that run's expected end plus `t` when that run is
//!   counted, at `now + t` when it delivered, is not counted or is not in the listing, and is not counted when that run ended without
//!   delivering. A loop of held runs, which the stage refuses, counts from now.
//! - The stage starts every ready run at once, so the runs run side by side: the runway ends at the latest expected end, not at the sum.
//!
//! Issue 1264: [`ask`] compares the runway with the setting `run.runway_ask_hours` and gives the line that asks for more work, naming the
//! counted run that ends last ([`Runway::last`]), the run new work can start behind with `--after`. It is a function of the runway value and
//! the setting alone: no clock, no I/O, no text member of a row. The product proposes no work: the line names what to type with the user's
//! own prompt.
//!
//! Several backends (issue 1263): `ham` computes one runway for each deployment, from that deployment's rows alone; a deployment the client
//! reaches under several aliases is one runway whose line ([`Runway::line_for`] with the aliases joined by `, `) and ask
//! ([`Ask::line_for_aliases`]) name every alias.

use crate::run_index::RunRow;
use harness_protocol::api::v1::RunSummary;
use harness_protocol::common::{parse_utc_unix, rfc3339_of_unix};
use harness_protocol::direct::DEFAULT_MAX_RUN_S;
use harness_protocol::goal::GoalStatus;
use std::collections::{HashMap, HashSet};

/// How many delivered runs, the newest by end, the median is measured from.
pub const RUNWAY_HISTORY: usize = 20;

/// What each counted run is counted at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    /// The measured median wall time of the last delivered runs.
    Median,
    /// The time limit of a run: no delivered run to measure.
    Ceiling,
}

impl Basis {
    /// The word of `basis` in `ham runs --json`.
    pub fn word(self) -> &'static str {
        match self {
            Basis::Median => "median",
            Basis::Ceiling => "ceiling",
        }
    }
}

/// The runway of one listing at one time now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Runway {
    /// The queued and working runs counted.
    pub runs: usize,
    /// The latest expected end of the counted runs, Unix seconds; `None` when none is counted.
    pub end: Option<i64>,
    /// `end - now`, 0 when none is counted.
    pub seconds: i64,
    pub basis: Basis,
    /// The delivered runs the median was measured from; 0 for [`Basis::Ceiling`].
    pub basis_runs: usize,
    /// The time each run is counted at, in seconds.
    pub basis_seconds: i64,
    /// The id of the counted run with the latest expected end (on a tie the id that sorts last, which for these ids is the run created
    /// last); `None` when none is counted. Neither the line nor the JSON of the runway writes it; the ask names it.
    pub last: Option<String>,
}

/// The end and wall time of a delivered run, `(end, end - created)`; `None` for a row that is no measured history.
fn measured(s: &RunSummary, last: Option<&str>) -> Option<(i64, i64)> {
    if !s.status.is_delivered() || s.is_probe() {
        return None;
    }
    let created = parse_utc_unix(&s.created_at)?;
    let end = parse_utc_unix(last?)?;
    (end >= created).then_some((end, end - created))
}

/// The median of `v` (not empty): the middle value, or the mean of the two middle values rounded down.
fn median(mut v: Vec<i64>) -> i64 {
    v.sort_unstable();
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]).div_euclid(2)
    }
}

/// A run the stage has started or will start: `active`, no probe, no recorded cancel.
fn counted(s: &RunSummary) -> bool {
    s.status == GoalStatus::Active && !s.is_probe() && s.cancel_requested_at.is_none()
}

/// The run a held run waits for, when it waits for one.
fn after_of(s: &RunSummary) -> Option<&str> {
    let w = s.start_when.as_ref()?;
    if w.at.is_some() {
        return None;
    }
    w.after_run.as_deref()
}

struct Ends<'a> {
    by_id: HashMap<&'a str, &'a RunSummary>,
    in_loop: HashSet<&'a str>,
    memo: HashMap<&'a str, Option<i64>>,
    now: i64,
    t: i64,
}

impl<'a> Ends<'a> {
    /// The expected end of the counted run `s`, or `None` when the stage will not start it.
    fn end(&mut self, s: &'a RunSummary) -> Option<i64> {
        let id = s.run_id.as_str();
        if let Some(e) = self.memo.get(id) {
            return *e;
        }
        let (now, t) = (self.now, self.t);
        let held = s.start_when.is_some() || s.update_wait_since.is_some();
        let e = if !held {
            let created = parse_utc_unix(&s.created_at).unwrap_or(now);
            Some((created + t).max(now))
        } else if let Some(after) = after_of(s) {
            if self.in_loop.contains(id) {
                Some(now + t)
            } else {
                match self.by_id.get(after).copied() {
                    Some(p) if counted(p) => self.end(p).map(|e| e + t),
                    Some(p) if p.status != GoalStatus::Active && !p.status.is_delivered() => None,
                    _ => Some(now + t),
                }
            }
        } else {
            let at = s
                .start_when
                .as_ref()
                .and_then(|w| w.at.as_deref())
                .and_then(parse_utc_unix)
                .unwrap_or(now);
            Some(at.max(now) + t)
        };
        self.memo.insert(id, e);
        e
    }
}

/// The runway of `rows` at `now` (Unix seconds).
pub fn of(rows: &[RunRow], now: i64) -> Runway {
    let mut history: Vec<(i64, i64)> = rows
        .iter()
        .filter_map(|r| measured(&r.summary, r.last_activity.as_deref()))
        .collect();
    history.sort_by_key(|h| std::cmp::Reverse(h.0));
    history.truncate(RUNWAY_HISTORY);
    let (basis, basis_runs, t) = if history.is_empty() {
        (Basis::Ceiling, 0, i64::from(DEFAULT_MAX_RUN_S))
    } else {
        let n = history.len();
        (
            Basis::Median,
            n,
            median(history.into_iter().map(|(_, d)| d).collect()),
        )
    };
    let by_id: HashMap<&str, &RunSummary> = rows
        .iter()
        .map(|r| (r.summary.run_id.as_str(), &r.summary))
        .collect();
    // Each held run waits for at most one run, so a walk of `afterRun` that comes back to where it started is a loop.
    let in_loop: HashSet<&str> = by_id
        .keys()
        .copied()
        .filter(|start| {
            let mut at = *start;
            for _ in 0..by_id.len() {
                match by_id.get(at).copied().and_then(after_of) {
                    Some(next) if next == *start => return true,
                    Some(next) => at = next,
                    None => return false,
                }
            }
            false
        })
        .collect();
    let mut ends = Ends {
        by_id,
        in_loop,
        memo: HashMap::new(),
        now,
        t,
    };
    let mut runs = 0;
    let mut latest: Option<(i64, &str)> = None;
    for r in rows.iter().filter(|r| counted(&r.summary)) {
        if let Some(e) = ends.end(&r.summary) {
            runs += 1;
            let here = (e, r.summary.run_id.as_str());
            latest = Some(latest.map_or(here, |x| x.max(here)));
        }
    }
    let end = latest.map(|(e, _)| e);
    Runway {
        runs,
        end,
        seconds: end.map_or(0, |e| (e - now).max(0)),
        basis,
        basis_runs,
        basis_seconds: t,
        last: latest.map(|(_, id)| id.to_string()),
    }
}

/// Seconds as tenths of an hour, rounded half up.
fn tenths_of(secs: i64) -> i64 {
    (secs.max(0) * 10 + 1_800) / 3_600
}

fn hours_text(tenths: i64) -> String {
    format!("{}.{}", tenths / 10, tenths % 10)
}

impl Runway {
    /// The runway in tenths of an hour, as the line and the JSON write it.
    pub fn tenths(&self) -> i64 {
        tenths_of(self.seconds)
    }

    /// The `ham runs` line, with the end written by `clock` (Unix seconds to a local date and time). The line holds no time now.
    pub fn line(&self, clock: impl Fn(i64) -> String) -> String {
        self.line_for(None, clock)
    }

    /// [`Runway::line`] for the backend `alias` (`runway <alias>: ...`), for a client with several backends.
    pub fn line_for(&self, alias: Option<&str>, clock: impl Fn(i64) -> String) -> String {
        let head = alias.map_or_else(|| "runway:".to_string(), |a| format!("runway {a}:"));
        let Some(end) = self.end else {
            return format!("{head} none queued");
        };
        let runs = match self.runs {
            1 => "1 queued and working run".to_string(),
            n => format!("{n} queued and working runs"),
        };
        let each = if self.runs == 1 { "" } else { "each " };
        let basis = match self.basis {
            Basis::Median => {
                let measured = match self.basis_runs {
                    1 => "the measured time of 1 delivered run".to_string(),
                    n => format!("the measured median of the last {n} delivered runs"),
                };
                format!(
                    "{each}counted at {} h, {measured} from start request to end",
                    hours_text(tenths_of(self.basis_seconds))
                )
            }
            Basis::Ceiling => {
                let limit = if self.basis_seconds % 3_600 == 0 {
                    (self.basis_seconds / 3_600).to_string()
                } else {
                    hours_text(tenths_of(self.basis_seconds))
                };
                format!(
                    "{each}counted at the {limit} h limit of a run: no delivered run to measure"
                )
            }
        };
        let tail = if self.tenths() == 0 {
            "the queue runs out now".to_string()
        } else {
            format!("the queue runs out at about {}", clock(end))
        };
        format!(
            "{head} about {} h ({runs}, {basis}); {tail}",
            hours_text(self.tenths())
        )
    }

    /// The `runway` member of `ham runs --json`: `hours` (one decimal, the number of the line), `endsAt` (UTC; left out when none is
    /// queued), `runs`, `basis` (`median` or `ceiling`), `basisRuns` and `basisSeconds`. No member holds the time now.
    pub fn json(&self) -> serde_json::Value {
        let mut v = serde_json::json!({
            "hours": self.tenths() as f64 / 10.0,
            "runs": self.runs,
            "basis": self.basis.word(),
            "basisRuns": self.basis_runs,
            "basisSeconds": self.basis_seconds,
        });
        if let (Some(end), Some(obj)) = (self.end, v.as_object_mut()) {
            obj.insert("endsAt".into(), serde_json::json!(rfc3339_of_unix(end)));
        }
        v
    }
}

/// `YYYY-MM-DD HH:MM UTC` of Unix seconds: the end on the line when the local zone cannot be read (`ham::link::local_date_clock`).
pub fn utc_date_clock(epoch: i64) -> String {
    let s = rfc3339_of_unix(epoch);
    format!("{} {} UTC", &s[..10], &s[11..16])
}

/// The ask for more work of one runway (issue 1264): the setting it fell below, the hours the runway line shows, and the counted run that
/// ends last, which new work can start behind; `after` is `None` when nothing is queued.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    /// `run.runway_ask_hours`, the hours the runway fell below.
    pub below_hours: u32,
    /// The runway in tenths of an hour, as its line shows it.
    pub tenths: i64,
    /// The id of the counted run that ends last.
    pub after: Option<String>,
}

/// The ask of `runway` at the setting `below_hours`: `None` when the setting is 0 or the hours the runway line shows are equal to or above
/// it. The shown hours are compared, not the exact seconds, so "about 24.0 h" never stands beside "below 24 h".
pub fn ask(runway: &Runway, below_hours: u32) -> Option<Ask> {
    let tenths = runway.tenths();
    if below_hours == 0 || tenths >= i64::from(below_hours) * 10 {
        return None;
    }
    Some(Ask {
        below_hours,
        tenths,
        after: runway.last.clone(),
    })
}

impl Ask {
    /// The line `ham runs` prints on standard error right after the runway line, for the backend `alias` when the client has several:
    /// `runway below <N> h: ...` or `runway <alias> below <N> h: ...`. It holds no clock and no time now.
    pub fn line_for(&self, alias: Option<&str>) -> String {
        match alias {
            Some(a) => self.line_for_aliases(&[a]),
            None => self.line_for_aliases(&[]),
        }
    }

    /// [`Ask::line_for`] for one deployment that the client reaches under several aliases (issue 1263): the head names every alias,
    /// `runway work, spare below <N> h: ...`, and the command names the first, `--backend work`, as one start goes to one backend. No alias
    /// is the line of a client with one backend.
    pub fn line_for_aliases(&self, aliases: &[&str]) -> String {
        let (head, backend) = match aliases.first() {
            Some(first) => (
                format!("runway {} below", aliases.join(", ")),
                format!(" --backend {first}"),
            ),
            None => ("runway below".to_string(), String::new()),
        };
        let n = self.below_hours;
        match &self.after {
            Some(id) => format!(
                "{head} {n} h: queue more work (ham \"<prompt>\" <target> --direct{backend} --after {id} to start when it ends)"
            ),
            None => format!(
                "{head} {n} h: nothing queued: queue work (ham \"<prompt>\" <target> --direct{backend})"
            ),
        }
    }

    /// The `runwayAsk` member of `ham runs --json`: `belowHours` (the setting), `hours` (the runway's shown hours) and `after` (the run
    /// that ends last; left out when nothing is queued).
    pub fn json(&self) -> serde_json::Value {
        let mut v = serde_json::json!({
            "belowHours": self.below_hours,
            "hours": self.tenths as f64 / 10.0,
        });
        if let (Some(id), Some(obj)) = (&self.after, v.as_object_mut()) {
            obj.insert("after".into(), serde_json::json!(id));
        }
        v
    }
}
