//! Per-run token cost: tokens times the pinned price table (`prices.json`,
//! USD per 1M tokens for input, cache write, cache read and output). `GET /v1/runs/{runId}` shows
//! the run's cost from its turns' engine-reported usage by model and engine; `ham` prints it on the final card.
//! A row may carry a long-context tier (issue 21), which [`run_cost`] applies request by request; every priced line carries the part of
//! its USD that the prompt-cache writes and reads cost.

use harness_protocol::api::v1::{CostLine, PriceTier, RunCost};
use harness_protocol::common::{CallSize, Engine, Usage};
use harness_protocol::store::{AgentItem, TurnItem};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// The pinned price table (Pricing API, us-west-2, 2026-09-24).
pub const PINNED_PRICES: &str = include_str!("prices.json");

static PINNED: LazyLock<PriceTable> = LazyLock::new(|| {
    PriceTable::parse(PINNED_PRICES).unwrap_or_else(|e| panic!("cost/prices.json: {e}"))
});

/// One model's prices in USD per 1M tokens.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelPrice {
    pub model_id: String,
    pub input: f64,
    pub cache_write: f64,
    pub cache_read: f64,
    pub output: f64,
    pub source: String,
    /// Issue 21: the price of a request whose input passes a threshold, when the model card lists one. Absent: the four prices above
    /// apply to every request.
    #[serde(default)]
    pub tier: Option<LongContextTier>,
}

/// The tier word of a request at or below a row's threshold (`PriceTier.kind`).
pub const STANDARD_TIER: &str = "standard";
/// The one kind a row's `tier` may have, and the tier word of a line that holds a total above the threshold: a range.
pub const LONG_CONTEXT_TIER: &str = "long-context";
/// The tier word of a line with requests above the threshold, each priced at its own size.
pub const PER_CALL_TIER: &str = "per-call";

/// Issue 21: a long-context tier of a price row. A request whose input tokens (uncached input, cache reads and cache writes) are above
/// `aboveInputTokens` is billed whole at these four prices, USD per 1M tokens.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LongContextTier {
    pub kind: String,
    pub above_input_tokens: u64,
    pub input: f64,
    pub cache_write: f64,
    pub cache_read: f64,
    pub output: f64,
    pub source: String,
}

/// The four prices of one request, USD per 1M tokens.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rates {
    input: f64,
    cache_write: f64,
    cache_read: f64,
    output: f64,
}

impl Rates {
    fn of_row(p: &ModelPrice) -> Self {
        Rates {
            input: p.input,
            cache_write: p.cache_write,
            cache_read: p.cache_read,
            output: p.output,
        }
    }

    fn of_tier(t: &LongContextTier) -> Self {
        Rates {
            input: t.input,
            cache_write: t.cache_write,
            cache_read: t.cache_read,
            output: t.output,
        }
    }

    fn all(self) -> [f64; 4] {
        [self.input, self.cache_write, self.cache_read, self.output]
    }

    fn usd(self, u: &Usage) -> f64 {
        (u.input_tokens as f64 * self.input
            + u.cache_write_input_tokens as f64 * self.cache_write
            + u.cache_read_input_tokens as f64 * self.cache_read
            + u.output_tokens as f64 * self.output)
            / 1_000_000.0
    }

    fn cache_write_usd(self, u: &Usage) -> f64 {
        u.cache_write_input_tokens as f64 * self.cache_write / 1_000_000.0
    }

    fn cache_read_usd(self, u: &Usage) -> f64 {
        u.cache_read_input_tokens as f64 * self.cache_read / 1_000_000.0
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PriceTable {
    pub version: String,
    pub currency: String,
    pub unit: String,
    pub source: String,
    pub models: Vec<ModelPrice>,
}

impl PriceTable {
    /// A table in `prices.json` form: USD per 1M tokens, one row per model, no negative price. A row's tier (issue 21) is of kind
    /// `long-context`, has a threshold above 0 and no negative price.
    pub fn parse(text: &str) -> Result<Self, String> {
        let t: PriceTable = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if t.currency != "USD" || t.unit != "1M tokens" {
            return Err(format!(
                "prices must be USD per 1M tokens, not {} per {}",
                t.currency, t.unit
            ));
        }
        let bad = |rates: Rates| rates.all().iter().any(|p| !p.is_finite() || *p < 0.0);
        for (i, m) in t.models.iter().enumerate() {
            if bad(Rates::of_row(m)) {
                return Err(format!("{} has a negative or non-finite price", m.model_id));
            }
            if let Some(tier) = &m.tier {
                if tier.kind != LONG_CONTEXT_TIER {
                    return Err(format!(
                        "the tier of {} is of kind {}; a tier is of kind {LONG_CONTEXT_TIER}",
                        m.model_id, tier.kind
                    ));
                }
                if tier.above_input_tokens == 0 {
                    return Err(format!(
                        "the tier of {} needs a threshold above 0 input tokens",
                        m.model_id
                    ));
                }
                if bad(Rates::of_tier(tier)) {
                    return Err(format!(
                        "the tier of {} has a negative or non-finite price",
                        m.model_id
                    ));
                }
            }
            if t.models[..i].iter().any(|o| o.model_id == m.model_id) {
                return Err(format!("{} is listed twice", m.model_id));
            }
        }
        Ok(t)
    }

    pub fn price(&self, model_id: &str) -> Option<&ModelPrice> {
        let m = model_of(model_id);
        self.models.iter().find(|p| p.model_id == m)
    }

    /// The USD cost of `usage` on `model_id` at the row's base rates; `None` for a model without a row. A tier is not applied: `usage`
    /// may be the sum of many requests ([`run_cost`] knows their sizes).
    pub fn usd(&self, model_id: &str, usage: &Usage) -> Option<f64> {
        self.price(model_id).map(|p| Rates::of_row(p).usd(usage))
    }
}

/// The pinned table every run is priced with.
pub fn pinned() -> &'static PriceTable {
    &PINNED
}

/// The model an ID names: an invocation log may record an inference-profile or foundation-model
/// ARN, whose last path segment is the model ID.
pub fn model_of(id: &str) -> &str {
    if id.starts_with("arn:") {
        id.rsplit('/').next().unwrap_or(id)
    } else {
        id
    }
}

/// USD to the micro-dollar, so sums do not carry float noise.
pub fn round_usd(x: f64) -> f64 {
    (x * 1_000_000.0).round() / 1_000_000.0
}

/// The line of a priced model: its short requests, its long ones and the totals that may hold either.
fn priced_line(
    row: &ModelPrice,
    model_id: String,
    engine: Engine,
    [short, long, unsplit]: [Usage; 3],
) -> CostLine {
    let usage = short.plus(long).plus(unsplit);
    let base = Rates::of_row(row);
    let high = row.tier.as_ref().map_or(base, Rates::of_tier);
    let above = long.plus(unsplit);
    let most = |part: fn(Rates, &Usage) -> f64| part(base, &short) + part(high, &above);
    let none = Usage::default();
    let range = row.tier.is_some() && unsplit != none;
    let least = base.usd(&short.plus(unsplit)) + high.usd(&long);
    CostLine {
        tier: row.tier.as_ref().map(|t| PriceTier {
            kind: match (range, long != none) {
                (true, _) => LONG_CONTEXT_TIER,
                (false, true) => PER_CALL_TIER,
                (false, false) => STANDARD_TIER,
            }
            .to_string(),
            threshold_tokens: Some(t.above_input_tokens),
        }),
        model_id,
        engine,
        usage,
        usd: round_usd(most(Rates::usd)),
        low_usd: range.then(|| round_usd(least)),
        cache_write_usd: Some(round_usd(most(Rates::cache_write_usd))),
        cache_read_usd: Some(round_usd(most(Rates::cache_read_usd))),
    }
}

/// The run's cost from its turns' engine-reported usage, one line per model and engine (the
/// turn's Agent item names both). Issue 1335: a turn counts its `usage`, else the live figure a heartbeat of its session reported
/// ([`TurnItem::counted_usage`]). `None` until a turn has a figure. A turn without one or
/// without its Agent item counts in `turnsWithoutUsage`; a model without a price row counts its
/// tokens at zero USD and is named in `unpricedModels`. `answered` is what the turns' stored
/// conversation summaries declare as the tokens of the prompts that answered
/// ([`answered_of_turns`]); `answeredTokens` is their sum over the turns that are in the lines.
///
/// Issues 894, 21 and 1290: every request is priced at its own model and size, from the sums the worker sent (`usageByModel`): `short` at the
/// row's base rates and `long` at its tier. An `unsplit` sum is a total above the threshold whose requests the engine did not tell apart: the
/// tier is the most it can cost (`usd`) and the base rate the least (`lowUsd`). What a turn holds beyond its sums, and the whole turn of a worker
/// without them, is one total of the run's own model: `short` at or below the threshold, since no request in it can be above, else `unsplit`.
/// Issue 845: every priced line carries the part of `usd` that its cache writes and its cache reads cost.
pub fn run_cost(
    agents: &[AgentItem],
    turns: &[TurnItem],
    answered: &BTreeMap<(String, u32), u64>,
    prices: &PriceTable,
) -> Option<RunCost> {
    let by_agent: BTreeMap<&str, &AgentItem> =
        agents.iter().map(|a| (a.agent_id.as_str(), a)).collect();
    // Per line: the short requests, the long ones and the totals that may hold either.
    let mut lines: BTreeMap<(String, Engine), [Usage; 3]> = BTreeMap::new();
    let mut count = |model: &str, engine: Engine, size: CallSize, tokens: Usage| {
        let line = lines.entry((model_of(model).to_string(), engine));
        let sum = &mut line.or_default()[size as usize];
        *sum = sum.plus(tokens);
    };
    let mut without = 0u32;
    // The tokens of the prompts that answered, over exactly the turns whose usage goes into the lines. One of them without
    // a declared number, or a sum past the largest number, and there is no number.
    let mut answered_sum: Option<u64> = Some(0);
    for t in turns {
        // Issue 1335: a turn counts what it reported at its end, else the newest live figure of its session.
        let counted = t.counted_usage();
        match (counted, by_agent.get(t.agent_id.as_str())) {
            (Some(u), Some(a)) => {
                let mut rest = u;
                for part in &t.usage_by_model {
                    count(&part.model_id, a.engine, part.size, part.usage);
                    rest = rest.less(part.usage);
                }
                if rest != Usage::default() || t.usage_by_model.is_empty() {
                    let tier = prices.price(&a.model_id).and_then(|p| p.tier.as_ref());
                    let above = tier.is_some_and(|t| rest.prompt_tokens() > t.above_input_tokens);
                    let size = if above {
                        CallSize::Unsplit
                    } else {
                        CallSize::Short
                    };
                    count(&a.model_id, a.engine, size, rest);
                }
                answered_sum = answered_sum.and_then(|sum| {
                    answered
                        .get(&(t.agent_id.clone(), t.n))
                        .and_then(|tokens| sum.checked_add(*tokens))
                });
            }
            _ => without += 1,
        }
    }
    if lines.is_empty() {
        return None;
    }
    let mut unpriced: Vec<String> = Vec::new();
    let lines = lines
        .into_iter()
        .map(|((model_id, engine), [short, long, unsplit])| {
            let Some(row) = prices.price(&model_id) else {
                if !unpriced.contains(&model_id) {
                    unpriced.push(model_id.clone());
                }
                return CostLine {
                    model_id,
                    engine,
                    usage: short.plus(long).plus(unsplit),
                    usd: 0.0,
                    tier: None,
                    low_usd: None,
                    cache_write_usd: None,
                    cache_read_usd: None,
                };
            };
            priced_line(row, model_id, engine, [short, long, unsplit])
        })
        .collect();
    Some(RunCost {
        prices_version: prices.version.clone(),
        lines,
        turns_without_usage: without,
        unpriced_models: unpriced,
        answered_tokens: answered_sum,
    })
}

/// Issue 1335: the run has a turn that is still open and whose tokens are a live figure ([`TurnItem::live_open`]).
pub fn live_open(turns: &[TurnItem]) -> bool {
    turns.iter().any(TurnItem::live_open)
}

/// Issue 1335: the sum over `turns` of what each counts ([`TurnItem::counted_usage`]), each count saturating; `None` when no turn has a
/// figure. The run list's and the detail's `summary.usage` of an active run.
pub fn counted_sum<'a>(turns: impl IntoIterator<Item = &'a TurnItem>) -> Option<Usage> {
    turns
        .into_iter()
        .filter_map(TurnItem::counted_usage)
        .reduce(Usage::plus)
}

/// The tokens a run's turns reported: the four kinds of token on every line of its cost (`RunDetail.tokensUsed`). The sum the delivery card
/// prints; 0 until a turn reports usage.
pub fn total_tokens(cost: Option<&RunCost>) -> u64 {
    cost.map_or(0, |c| {
        let lines = c.lines.iter().map(|l| l.usage.total());
        lines.fold(0, u64::saturating_add)
    })
}

/// The sum of a cost's lines: the most the run can cost (a `long-context` line counts at its tier).
pub fn total_usd(cost: &RunCost) -> f64 {
    round_usd(cost.lines.iter().map(|l| l.usd).sum())
}

/// The least one cost line can cost: `usd` for a line that is exact.
pub fn line_low_usd(line: &CostLine) -> f64 {
    line.low_usd.unwrap_or(line.usd)
}

/// The least a run can cost (`RunDetail.costUsd`): [`total_usd`] for a run whose every line is exact.
pub fn total_low_usd(cost: &RunCost) -> f64 {
    round_usd(cost.lines.iter().map(line_low_usd).sum())
}

/// What the Turn items of a run (raw attributes) declare as the tokens of the prompts that answered: the member
/// `answeredTokens` of each item's stored conversation summary (`transcript`, written by worker-api at turn-complete), by agent and
/// turn number. An item without a summary, a summary without the member (a worker that predates it) and a member that is no
/// whole number give no entry.
pub fn answered_of_turns(turns: &[serde_json::Value]) -> BTreeMap<(String, u32), u64> {
    turns
        .iter()
        .filter_map(|turn| {
            let agent = turn.get("agentId")?.as_str()?;
            let n = u32::try_from(turn.get("n")?.as_u64()?).ok()?;
            let tokens = turn.pointer("/transcript/answeredTokens")?.as_u64()?;
            Some(((agent.to_string(), n), tokens))
        })
        .collect()
}
