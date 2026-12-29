//! The answer of `GET /v1/decisions` as this release's stage writes it and `ham decisions` reads it (issue 1536): the protocol's
//! [`DecisionsResponse`] with two members beside it that an older client skips and an older stage leaves out; and the rule of the short
//! list ([`keep_actionable`], issue 1542), which `ham` applies to the joined pages, so it needs nothing new of a stage.

use crate::run_index::RunRow;
use harness_protocol::common::parse_utc_unix;
use harness_protocol::decisions::{DecisionRow, DecisionsResponse, sort_rows};
use harness_protocol::goal::GoalStatus;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// `rows.partial` says that runs are missing from this answer, for any reason; the two members say which.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionsAnswer {
    #[serde(flatten)]
    pub rows: DecisionsResponse,
    /// Older runs are left: the same call with this `nextToken` reads them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_token: Option<String>,
    /// The records of a run of this answer could not be read.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub runs_unread: bool,
}

/// Issue 1542: keeps the decisions a person can still act on, in [`sort_rows`] order, and returns how many it took out. Kept are those of a
/// run that works and those of an ended run that is the newest of its chain (`continueFrom`) and ended in the last `days` days before `now`
/// (0: no limit); of the ended ones, a question (same file, same text) stands only when no newer run of the chain in the list has it: an
/// answer reaches one run, so each run that works keeps its own. A run id is a ULID, so the greater one is the newer run. An ended run whose
/// row has no last activity is kept, and so is one that `runs` does not hold, unless a run it holds continues that one.
pub fn keep_actionable(rows: &mut Vec<DecisionRow>, runs: &[RunRow], now: i64, days: u32) -> usize {
    let by_id: HashMap<&str, &RunRow> = runs
        .iter()
        .map(|r| (r.summary.run_id.as_str(), r))
        .collect();
    // The first run of the chain of `id`; bounded, so links that form a loop end too.
    let first_of = |id: &str| {
        std::iter::successors(Some(id.to_string()), |id| {
            by_id.get(id.as_str())?.summary.continue_from.clone()
        })
        .take(runs.len() + 1)
        .last()
    };
    let mut newest: HashMap<Option<String>, &str> = HashMap::new();
    for id in by_id.keys() {
        let last = newest.entry(first_of(id)).or_insert(id);
        *last = (*last).max(id);
    }
    let oldest_end = now - i64::from(days) * 86_400;
    let before = rows.len();
    rows.sort_by(|a, b| b.run_id.cmp(&a.run_id));
    let mut seen = HashSet::new();
    rows.retain(|row| {
        let id = row.run_id.as_str();
        let chain = first_of(id);
        let ended = by_id
            .get(id)
            .and_then(|r| parse_utc_unix(r.last_activity.as_deref()?));
        let works = row.run_status == GoalStatus::Active;
        let acts = works
            || (newest.get(&chain).is_none_or(|n| *n == id)
                && (days == 0 || ended.is_none_or(|t| t >= oldest_end)));
        acts && (seen.insert((chain, row.path.clone(), row.question.clone())) || works)
    });
    sort_rows(rows);
    before - rows.len()
}
