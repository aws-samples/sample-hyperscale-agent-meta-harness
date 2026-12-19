//! `ham costs`: the table of the stage's cost totals (`GET /v1/costs`, `CostsResponse`). One row per model (the
//! default), per run or per UTC day of a run's creation, each with its tokens (the four kinds together), its USD and the part of the USD
//! that the prompt-cache writes and the cache reads cost, then a `total` row, the price table's version and one sentence that the bill is
//! the authority. A partial answer adds that the totals are lower bounds. Every text of the answer is printed through
//! [`crate::sanitize::sanitize_line`]: no key reaches the terminal with a control character.
//!
//! The review of issue 21 adds [`CostsAnswer`]: the totals with what the stage says beside them, as members of the answer's object that an
//! older client skips. `ranges` gives the low end of each row that is a range: a model with a long-context tier whose sessions passed the
//! threshold in sum, priced at the tier (`usd`, the most it can cost) and at the base rate (the least), because the size of each request is
//! not recorded yet. A stage that sends `ranges` (empty when no row is one) lets the table mark exactly those rows and say why only then;
//! without it the table says what the row of a model with a tier may be ([`TIER_NOTE`]). `sessionsWithoutUsage` and `runsWithoutUsage`
//! count what no row holds. [`merge`] adds the answers of several backends.

use crate::sanitize::sanitize_line;
use crate::tables::group_digits;
use harness_protocol::api::v1::{CostTotal, CostsResponse};
use harness_protocol::common::Usage;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// How `ham costs` groups the totals (`--by`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CostsBy {
    Run,
    #[default]
    Model,
    Day,
}

impl CostsBy {
    /// The three words of `--by`, in the order the help lists them.
    pub const WORDS: [&'static str; 3] = ["run", "model", "day"];

    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "run" => Some(Self::Run),
            "model" => Some(Self::Model),
            "day" => Some(Self::Day),
            _ => None,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Model => "model",
            Self::Day => "day",
        }
    }

    fn rows(self, answer: &CostsResponse) -> &[CostTotal] {
        match self {
            Self::Run => &answer.by_run,
            Self::Model => &answer.by_model,
            Self::Day => &answer.by_day,
        }
    }
}

impl fmt::Display for CostsBy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.word())
    }
}

/// The sentence under every table: where the prices come from and what decides.
pub const PRICES_NOTE: &str = "Prices from the stage's pinned price table; the Bedrock bill of your AWS account is the authority.";
/// Issue 21: the sentence of a stage that does not say which rows are ranges (an answer without `ranges`): a `CostTotal` carries no tier,
/// so only the rule can be said, for the rows of a model with a tier.
pub const TIER_NOTE: &str = "The row of a model with a long-context price may be the high end of a range: a session whose prompts passed the threshold in sum is counted at that price, the most it can cost.";
/// The sentence under a table with a row that is a range (`<low> to <high>`).
pub const RANGE_NOTE: &str = "A row read <low> to <high> is a range: its sessions passed a model's long-context threshold in sum, and the size of each request is not recorded yet, so the base price is the least it can cost and the long-context price the most.";
/// The sentence of a partial answer.
pub const PARTIAL_NOTE: &str =
    "Some runs could not be read or priced, or were left out: these totals are lower bounds.";
/// The line of an answer without a row.
pub const EMPTY_NOTE: &str = "no cost reported for your runs in this range";
/// Issue 1335: the sentence under a table with a row marked `(active)` (`CostTotal.active`).
pub const ACTIVE_NOTE: &str = "A row marked (active) holds a run that is still working: its tokens and dollars rise until its session ends.";

fn tokens(t: &CostTotal) -> u64 {
    let u = &t.usage;
    u.input_tokens
        .saturating_add(u.output_tokens)
        .saturating_add(u.cache_read_input_tokens)
        .saturating_add(u.cache_write_input_tokens)
}

fn usd(x: Option<f64>) -> String {
    x.map_or_else(|| "-".to_string(), |v| format!("{v:.2}"))
}

/// Review of issue 21: the low end of every row that is a range, by grouping and key (`CostsAnswer.ranges`). A row not named has one price,
/// its `usd`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostRanges {
    #[serde(default)]
    pub by_run: BTreeMap<String, f64>,
    #[serde(default)]
    pub by_model: BTreeMap<String, f64>,
    #[serde(default)]
    pub by_day: BTreeMap<String, f64>,
}

impl CostRanges {
    fn of(&self, by: CostsBy) -> &BTreeMap<String, f64> {
        match by {
            CostsBy::Run => &self.by_run,
            CostsBy::Model => &self.by_model,
            CostsBy::Day => &self.by_day,
        }
    }

    fn of_mut(&mut self, by: CostsBy) -> &mut BTreeMap<String, f64> {
        match by {
            CostsBy::Run => &mut self.by_run,
            CostsBy::Model => &mut self.by_model,
            CostsBy::Day => &mut self.by_day,
        }
    }
}

/// A backend `ham costs` could not read, with why.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnreadBackend {
    pub alias: String,
    pub reason: String,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// The answer of `GET /v1/costs` as this release's stage writes it and `ham costs` reads it: [`CostsResponse`] (protocol 1.84.0) with
/// members beside it that an older client skips and an older stage leaves out. `ranges` is absent from a stage that does not say which rows
/// are ranges; the two counts are left out at 0; `backends` and `unread` are the client's own, filled by [`merge`] when it read several
/// backends.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostsAnswer {
    #[serde(flatten)]
    pub totals: CostsResponse,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ranges: Option<CostRanges>,
    /// Sessions (Turn items) of the counted runs that reported no usage: their tokens are in no row.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub sessions_without_usage: u32,
    /// Runs in the range that have no reported usage at all (still working with no live figure yet, or every session stopped without
    /// usage): in no row.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub runs_without_usage: u32,
    /// The backends that were read, in config order, when there were several.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub backends: Vec<String>,
    /// The backends that could not be read; their runs are in no row and the answer is partial.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unread: Vec<UnreadBackend>,
}

/// Adds `t` into `into`.
fn add_total(into: &mut CostTotal, t: &CostTotal) {
    let (a, b) = (&mut into.usage, &t.usage);
    *a = Usage {
        input_tokens: a.input_tokens.saturating_add(b.input_tokens),
        output_tokens: a.output_tokens.saturating_add(b.output_tokens),
        cache_read_input_tokens: a
            .cache_read_input_tokens
            .saturating_add(b.cache_read_input_tokens),
        cache_write_input_tokens: a
            .cache_write_input_tokens
            .saturating_add(b.cache_write_input_tokens),
    };
    into.usd += t.usd;
    into.cache_write_usd = into
        .cache_write_usd
        .zip(t.cache_write_usd)
        .map(|(x, y)| x + y);
    into.cache_read_usd = into
        .cache_read_usd
        .zip(t.cache_read_usd)
        .map(|(x, y)| x + y);
    // Issue 1335: a row that holds a run still working on any backend still does.
    into.active |= t.active;
}

/// The answers of several backends as one (review of issue 21): every run row, newest first (a run id is a ULID, so the larger id is the
/// newer run); the rows of one model or one day added up, models in key order and days oldest first; the low end of a row that is a range
/// in any answer added from the parts (a part that is no range adds its one price). The answer names no ranges when one backend did not
/// name its own, and is partial when one was partial or a backend in `unread` was not read. The counts add up.
pub fn merge(read: Vec<(String, CostsAnswer)>, unread: Vec<UnreadBackend>) -> CostsAnswer {
    let mut out = CostsAnswer {
        ranges: read
            .iter()
            .all(|(_, a)| a.ranges.is_some())
            .then(CostRanges::default),
        unread,
        ..CostsAnswer::default()
    };
    out.totals.partial = !out.unread.is_empty();
    let mut versions: Vec<String> = Vec::new();
    let mut rows: [BTreeMap<String, CostTotal>; 3] = Default::default();
    for (alias, a) in &read {
        out.backends.push(alias.clone());
        out.totals.partial |= a.totals.partial;
        out.sessions_without_usage = out
            .sessions_without_usage
            .saturating_add(a.sessions_without_usage);
        out.runs_without_usage = out.runs_without_usage.saturating_add(a.runs_without_usage);
        if !versions.contains(&a.totals.prices_version) {
            versions.push(a.totals.prices_version.clone());
        }
        for (i, by) in [CostsBy::Run, CostsBy::Model, CostsBy::Day]
            .into_iter()
            .enumerate()
        {
            for t in by.rows(&a.totals) {
                let part_low = a
                    .ranges
                    .as_ref()
                    .and_then(|r| r.of(by).get(&t.key).copied());
                if let Some(r) = out.ranges.as_mut() {
                    let had = rows[i].get(&t.key).map(|x| x.usd);
                    let low = r.of_mut(by);
                    match (part_low, low.get(&t.key).copied()) {
                        (Some(p), Some(l)) => {
                            low.insert(t.key.clone(), l + p);
                        }
                        (Some(p), None) => {
                            low.insert(t.key.clone(), had.unwrap_or(0.0) + p);
                        }
                        (None, Some(l)) => {
                            low.insert(t.key.clone(), l + t.usd);
                        }
                        (None, None) => {}
                    }
                }
                match rows[i].get_mut(&t.key) {
                    Some(into) => add_total(into, t),
                    None => {
                        rows[i].insert(t.key.clone(), t.clone());
                    }
                }
            }
        }
    }
    out.totals.prices_version = versions.join(", ");
    let [by_run, by_model, by_day] = rows;
    out.totals.by_run = by_run.into_values().rev().collect();
    out.totals.by_model = by_model.into_values().collect();
    out.totals.by_day = by_day.into_values().collect();
    out
}

/// The USD cell of a row: its one price, or `<low> to <high>` for a range.
fn usd_cell(low: Option<f64>, high: f64) -> String {
    match low {
        Some(l) => format!("{l:.2} to {high:.2}"),
        None => format!("{high:.2}"),
    }
}

fn count_line(n: u32, one: &str, many: &str) -> Option<String> {
    match n {
        0 => None,
        1 => Some(format!("1 {one}")),
        n => Some(format!("{n} {many}")),
    }
}

/// The lines `ham costs` prints for `answer`, grouped `by`: a stage's answer without the members beside the totals.
pub fn lines(answer: &CostsResponse, by: CostsBy) -> Vec<String> {
    answer_lines(
        &CostsAnswer {
            totals: answer.clone(),
            ..CostsAnswer::default()
        },
        by,
    )
}

/// The lines `ham costs` prints for `answer`, grouped `by`: the table (a range reads `<low> to <high>`, and so does the total of a table
/// with one), the price table's version, the note of a range only under a table with one ([`RANGE_NOTE`]; [`TIER_NOTE`] for a stage that
/// names no ranges), the backends read and the ones not read, the sessions and runs without usage, and the partial note.
pub fn answer_lines(answer: &CostsAnswer, by: CostsBy) -> Vec<String> {
    let rows = by.rows(&answer.totals);
    let lows = answer.ranges.as_ref().map(|r| r.of(by));
    let low_of = |r: &CostTotal| lows.and_then(|l| l.get(&r.key).copied());
    let any_range = rows.iter().any(|r| low_of(r).is_some());
    let mut out = Vec::new();
    if rows.is_empty() {
        out.push(EMPTY_NOTE.to_string());
    } else {
        let mut table: Vec<[String; 5]> = vec![[
            by.word().to_uppercase(),
            "TOKENS".into(),
            "USD".into(),
            "CACHE WRITE".into(),
            "CACHE READ".into(),
        ]];
        let (mut all, mut sum, mut low, mut write, mut read) =
            (0u64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
        for r in rows {
            // Issue 1335: the row of a run still working says so beside its key.
            let key = if r.active {
                format!("{} (active)", sanitize_line(&r.key))
            } else {
                sanitize_line(&r.key)
            };
            table.push([
                key,
                group_digits(tokens(r)),
                usd_cell(low_of(r), r.usd),
                usd(r.cache_write_usd),
                usd(r.cache_read_usd),
            ]);
            all = all.saturating_add(tokens(r));
            sum += r.usd;
            low += low_of(r).unwrap_or(r.usd);
            write += r.cache_write_usd.unwrap_or(0.0);
            read += r.cache_read_usd.unwrap_or(0.0);
        }
        table.push([
            "total".into(),
            group_digits(all),
            usd_cell(any_range.then_some(low), sum),
            usd(Some(write)),
            usd(Some(read)),
        ]);
        let widths: Vec<usize> = (0..5)
            .map(|c| {
                table
                    .iter()
                    .map(|r| r[c].chars().count())
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        for r in &table {
            let mut line = format!("{:<w$}", r[0], w = widths[0]);
            for c in 1..5 {
                line.push_str(&format!("  {:>w$}", r[c], w = widths[c]));
            }
            out.push(line.trim_end().to_string());
        }
    }
    out.push(String::new());
    out.push(format!(
        "{PRICES_NOTE} Price table {}.",
        sanitize_line(&answer.totals.prices_version)
    ));
    if rows.iter().any(|r| r.active) {
        out.push(ACTIVE_NOTE.to_string());
    }
    match &answer.ranges {
        None => out.push(TIER_NOTE.to_string()),
        Some(_) if any_range => out.push(RANGE_NOTE.to_string()),
        Some(_) => {}
    }
    if answer.backends.len() >= 2 {
        let names: Vec<String> = answer.backends.iter().map(|b| sanitize_line(b)).collect();
        out.push(format!("Backends read: {}.", names.join(", ")));
    }
    for u in &answer.unread {
        out.push(format!(
            "{} was not read: {}",
            sanitize_line(&u.alias),
            sanitize_line(&u.reason)
        ));
    }
    out.extend(count_line(
        answer.sessions_without_usage,
        "session reported no usage and is not in these totals.",
        "sessions reported no usage and are not in these totals.",
    ));
    out.extend(count_line(
        answer.runs_without_usage,
        "run has no reported usage yet and is in no row.",
        "runs have no reported usage yet and are in no row.",
    ));
    if answer.totals.partial {
        out.push(PARTIAL_NOTE.to_string());
    }
    out
}
