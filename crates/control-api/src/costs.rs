//! `GET /v1/costs` (issue 21, protocol 1.84.0): the caller's cost totals by run, by model and by UTC day.
//!
//! The runs are the caller's own: `Store::list_runs` reads the owner partition (the run list's own page of 100 and its cursor), and the
//! owner is checked again on every row. The route reads at most the run list's [`FILTER_MAX_PAGES`] pages in [`SCAN_BUDGET`]; past either
//! it answers what it read with `partial`. Rows come newest first, so the scan stops at the first run created before `since`. Each run is
//! priced as `GET /v1/runs/{runId}` prices it ([`crate::cost::run_cost`] over `Store::run_usage`, the pinned table). A run's day is the UTC
//! day of its creation (`createdAt`, written when the start was submitted, also for a held start), and `since` and `until` (`YYYY-MM-DD`,
//! both inclusive) choose the runs by that day. A run whose usage cannot be read is left out, the reason goes to the log, and the answer is
//! `partial`; so is an answer with a model that has no price row (its tokens count and its USD is 0). The usage reads stop at
//! [`USAGE_BUDGET`] after the start of the call: the runs not read by then are left out with `partial`. The route writes nothing.
//!
//! Review of issue 21: the answer is a [`CostsAnswer`], the 1.84.0 `CostsResponse` with members beside it that an older client skips. A
//! line at the `long-context` tier counts at the tier in `usd` (the most it can cost), and `ranges` names the low end of every row that
//! holds such a line ([`crate::cost::line_low_usd`], the base rate: no record holds the size of one request); `ranges` is sent, possibly
//! empty, so a client knows the other rows are exact. `sessionsWithoutUsage` counts the Turn items of the runs in the range that have
//! no figure (no usage, and since issue 1335 no live figure either) and `runsWithoutUsage` the runs in the range that are in no row (no
//! figure yet, or none at all). Issue 1335: a row that holds an active run whose live turn is still open says `active`.

use crate::cost::{add_usage, line_low_usd, pinned, round_usd, run_cost};
use crate::handler::{
    Blobs, Deps, Execution, Reply, Store, StoreError, V1Request, error, json, unavailable,
};
use crate::run_index::{SCAN_BUDGET, join_bounded};
use ham_core::costs::{CostRanges, CostsAnswer};
use ham_core::run_index::FILTER_MAX_PAGES;
use harness_protocol::api::v1::{CostTotal, CostsResponse, RunCost};
use harness_protocol::common::{Usage, parse_utc_unix, rfc3339_of_unix};
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::RunItem;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// Usage reads in flight at once.
const USAGE_WIDTH: usize = 8;

/// How long after the start of the call the usage reads may go on: the run list's whole-call budget
/// ([`crate::run_index::TOTAL_BUDGET`]), so the answer is built and sent before the Lambda's 15 s.
pub const USAGE_BUDGET: Duration = crate::run_index::TOTAL_BUDGET;

/// The day of `value` when it is a calendar day in the form `YYYY-MM-DD`.
pub fn day_of_query(value: &str) -> Option<&str> {
    let unix = parse_utc_unix(&format!("{value}T00:00:00Z"))?;
    // A day the calendar does not have (2026-02-30) reads as another day: the round trip refuses it.
    (rfc3339_of_unix(unix).get(..10) == Some(value)).then_some(value)
}

/// The UTC day of a run's creation, `YYYY-MM-DD`; `None` for a time the store holds in another form.
pub fn day_of_run(run: &RunItem) -> Option<String> {
    parse_utc_unix(&run.created_at).map(|unix| rfc3339_of_unix(unix)[..10].to_string())
}

/// One total being summed.
#[derive(Default)]
struct Sum {
    usage: Usage,
    usd: f64,
    /// The least the lines can cost, and whether one of them is a range.
    low: f64,
    range: bool,
    cache_write_usd: f64,
    cache_read_usd: f64,
    /// Issue 1335: the row holds an active run whose live turn is still open.
    active: bool,
}

impl Sum {
    fn add(&mut self, l: &harness_protocol::api::v1::CostLine, low: f64) {
        add_usage(&mut self.usage, &l.usage);
        self.usd += l.usd;
        self.low += low;
        self.range |= low < l.usd;
        self.cache_write_usd += l.cache_write_usd.unwrap_or(0.0);
        self.cache_read_usd += l.cache_read_usd.unwrap_or(0.0);
    }

    /// The row of `key`, and the low end to put in `ranges` when it is a range.
    fn total(self, key: String, ranges: &mut BTreeMap<String, f64>) -> CostTotal {
        if self.range {
            ranges.insert(key.clone(), round_usd(self.low));
        }
        CostTotal {
            key,
            usage: self.usage,
            usd: round_usd(self.usd),
            cache_write_usd: Some(round_usd(self.cache_write_usd)),
            cache_read_usd: Some(round_usd(self.cache_read_usd)),
            active: self.active,
        }
    }
}

/// The totals of `runs`, each with its cost, in the order given (newest first): one row per run, one per model (in model order) and one
/// per UTC day of creation (oldest first), with the low end of every row that is a range in `ranges` and the sessions without usage of
/// these runs counted. `partial` is set when a model has no price. Issue 1335: every row that holds a run whose `active` flag is set is
/// marked `active` ([`active_run`]).
pub fn totals(runs: &[(RunItem, RunCost)], prices_version: &str) -> CostsAnswer {
    let marked: Vec<(RunItem, RunCost, bool)> = runs
        .iter()
        .map(|(r, c)| (r.clone(), c.clone(), false))
        .collect();
    totals_marked(&marked, prices_version)
}

/// Issue 1335: the run is still working and its tokens are a live figure: its status is `active` and one of its Turn items is open with a
/// live figure ([`crate::cost::live_open`]).
pub fn active_run(run: &RunItem, turns: &[harness_protocol::store::TurnItem]) -> bool {
    crate::cost::live_open(turns) && run.status == GoalStatus::Active
}

/// [`totals`] with each run's `active` flag ([`active_run`]).
pub fn totals_marked(runs: &[(RunItem, RunCost, bool)], prices_version: &str) -> CostsAnswer {
    let prices = pinned();
    let mut out = CostsAnswer {
        totals: CostsResponse {
            prices_version: prices_version.to_string(),
            ..CostsResponse::default()
        },
        ranges: Some(CostRanges::default()),
        ..CostsAnswer::default()
    };
    let mut ranges = CostRanges::default();
    let mut by_model: BTreeMap<String, Sum> = BTreeMap::new();
    let mut by_day: BTreeMap<String, Sum> = BTreeMap::new();
    for (run, cost, active) in runs {
        if !cost.unpriced_models.is_empty() {
            out.totals.partial = true;
        }
        out.sessions_without_usage = out
            .sessions_without_usage
            .saturating_add(cost.turns_without_usage);
        let day = day_of_run(run);
        let mut sum = Sum {
            active: *active,
            ..Sum::default()
        };
        for l in &cost.lines {
            let low = line_low_usd(l, prices);
            sum.add(l, low);
            let model = by_model.entry(l.model_id.clone()).or_default();
            model.add(l, low);
            model.active |= *active;
            if let Some(day) = &day {
                let d = by_day.entry(day.clone()).or_default();
                d.add(l, low);
                d.active |= *active;
            }
        }
        out.totals
            .by_run
            .push(sum.total(run.run_id.clone(), &mut ranges.by_run));
    }
    out.totals.by_model = by_model
        .into_iter()
        .map(|(k, s)| s.total(k, &mut ranges.by_model))
        .collect();
    out.totals.by_day = by_day
        .into_iter()
        .map(|(k, s)| s.total(k, &mut ranges.by_day))
        .collect();
    out.ranges = Some(ranges);
    out
}

/// `GET /v1/costs`.
pub(crate) async fn list<S: Store, B: Blobs, E: Execution>(
    req: &V1Request,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    let mut range: [Option<String>; 2] = [None, None];
    for (slot, name) in range.iter_mut().zip(["since", "until"]) {
        if let Some(value) = req.query.get(name) {
            match day_of_query(value) {
                Some(day) => *slot = Some(day.to_string()),
                None => {
                    return error(
                        400,
                        "bad-request",
                        &format!("{name} must be a UTC day in the form YYYY-MM-DD"),
                    );
                }
            }
        }
    }
    let [since, until] = range;
    if let (Some(s), Some(u)) = (&since, &until)
        && s > u
    {
        return error(400, "bad-request", "since must not be after until");
    }
    let started = Instant::now();
    let mut logs: Vec<String> = Vec::new();
    let mut partial = false;
    let mut without_sessions = 0u32;
    let mut chosen: Vec<RunItem> = Vec::new();
    let mut token: Option<String> = None;
    let mut pages = 0usize;
    loop {
        let (runs, next) = match deps.store.list_runs(caller, token.as_deref()).await {
            Ok(page) => page,
            Err(StoreError::BadCursor) => {
                return error(400, "bad-request", "the list of runs could not be read");
            }
            Err(e) => return unavailable(&e, "retry"),
        };
        pages += 1;
        let mut past_since = false;
        // `list_runs` reads the caller's partition only; the owner is checked again so no other caller's run can reach a row.
        for run in runs.into_iter().filter(|r| r.owner_principal_arn == caller) {
            let Some(day) = day_of_run(&run) else {
                logs.push(format!(
                    "costs: run {} has no readable createdAt",
                    run.run_id
                ));
                partial = true;
                continue;
            };
            if since.as_deref().is_some_and(|s| day.as_str() < s) {
                past_since = true;
                continue;
            }
            if until.as_deref().is_some_and(|u| day.as_str() > u) {
                continue;
            }
            chosen.push(run);
        }
        token = next;
        if token.is_none() || past_since {
            break;
        }
        if pages >= FILTER_MAX_PAGES || started.elapsed() >= SCAN_BUDGET {
            partial = true;
            break;
        }
    }
    let store = &deps.store;
    // Review of issue 21: the usage reads stop at the budget. Each read has the time left, so a run whose read did not finish by then is left
    // out with `partial` and every run read in time keeps its row.
    let deadline = started + USAGE_BUDGET;
    let reads: Vec<Option<Result<crate::handler::RunUsage, StoreError>>> = join_bounded(
        chosen
            .iter()
            .map(|run| async move {
                let left = deadline.saturating_duration_since(Instant::now());
                tokio::time::timeout(left, store.run_usage(&run.run_id))
                    .await
                    .ok()
            })
            .collect(),
        USAGE_WIDTH,
    )
    .await;
    let late = reads.iter().filter(|r| r.is_none()).count();
    if late > 0 {
        partial = true;
        logs.push(format!(
            "costs: the usage reads of {late} runs did not finish within the time limit of {} s; the answer is partial",
            USAGE_BUDGET.as_secs()
        ));
    }
    let prices = pinned();
    let mut priced: Vec<(RunItem, RunCost, bool)> = Vec::new();
    let mut without_usage = 0u32;
    for (run, read) in chosen.into_iter().zip(reads) {
        match read {
            Some(Ok(u)) => match run_cost(&u.agents, &u.turns, &u.answered, prices) {
                Some(cost) => {
                    let active = active_run(&run, &u.turns);
                    priced.push((run, cost, active));
                }
                // No turn reported usage: the run is in no row, and its sessions without usage are counted.
                None => {
                    without_usage += 1;
                    let sessions = u
                        .turns
                        .iter()
                        .filter(|t| t.counted_usage().is_none())
                        .count();
                    without_sessions = without_sessions
                        .saturating_add(u32::try_from(sessions).unwrap_or(u32::MAX));
                }
            },
            Some(Err(e)) => {
                partial = true;
                logs.push(format!("costs: usage of run {}: {e}", run.run_id));
            }
            None => {}
        }
    }
    let mut out = totals_marked(&priced, &prices.version);
    out.totals.partial |= partial;
    out.runs_without_usage = without_usage;
    out.sessions_without_usage = out.sessions_without_usage.saturating_add(without_sessions);
    let (resp, mut more) = json(200, &out);
    more.splice(0..0, logs);
    (resp, more)
}
