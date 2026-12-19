//! Per-run token cost: tokens times the pinned price table (`prices.json`,
//! USD per 1M tokens for input, cache write, cache read and output). `GET /v1/runs/{runId}` shows
//! the run's cost from its turns' engine-reported usage by model and engine; `ham` prints it on the final card.
//! A row may carry a long-context tier (issue 21), which [`run_cost`] applies turn by turn; every priced line carries the part of
//! its USD that the prompt-cache writes and reads cost.

use harness_protocol::api::v1::{CostLine, PriceTier, RunCost};
use harness_protocol::common::{Engine, Usage};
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
/// The tier word of a request above it, and the one kind a row's `tier` may have.
pub const LONG_CONTEXT_TIER: &str = "long-context";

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

/// The input tokens a tier judges: the whole prompt, uncached input plus cache reads plus cache writes.
pub fn prompt_tokens(u: &Usage) -> u64 {
    u.input_tokens
        .saturating_add(u.cache_read_input_tokens)
        .saturating_add(u.cache_write_input_tokens)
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
    /// may be the sum of many requests ([`run_cost`] judges each turn).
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

pub fn add_usage(total: &mut Usage, u: &Usage) {
    total.input_tokens += u.input_tokens;
    total.output_tokens += u.output_tokens;
    total.cache_read_input_tokens += u.cache_read_input_tokens;
    total.cache_write_input_tokens += u.cache_write_input_tokens;
}

/// `total` less `part`, a part of it.
fn minus(total: &Usage, part: &Usage) -> Usage {
    Usage {
        input_tokens: total.input_tokens.saturating_sub(part.input_tokens),
        output_tokens: total.output_tokens.saturating_sub(part.output_tokens),
        cache_read_input_tokens: total
            .cache_read_input_tokens
            .saturating_sub(part.cache_read_input_tokens),
        cache_write_input_tokens: total
            .cache_write_input_tokens
            .saturating_sub(part.cache_write_input_tokens),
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
/// Issue 21: a model whose row has a tier is priced turn by turn. A Turn item holds the sum of its requests and no record holds the
/// size of one request, so a turn whose prompt ([`prompt_tokens`]) is at or below the threshold cannot hold a request above it and is
/// priced at the base rate, exactly; a turn above it is priced at the tier, the most it can cost. The line's `tier` is `standard` when
/// every turn was at or below the threshold, and `long-context` when one was above it: then `usd` is the high end of a range whose low
/// end is the base rate. A row without a tier prices the line's sum as it always did, and its line names no tier. Issue 845: every
/// priced line carries the part of `usd` that its cache writes and its cache reads cost, at the rates each turn was priced at.
pub fn run_cost(
    agents: &[AgentItem],
    turns: &[TurnItem],
    answered: &BTreeMap<(String, u32), u64>,
    prices: &PriceTable,
) -> Option<RunCost> {
    let by_agent: BTreeMap<&str, &AgentItem> =
        agents.iter().map(|a| (a.agent_id.as_str(), a)).collect();
    // Per line: the usage of every turn, and the usage of the turns above the row's threshold.
    let mut lines: BTreeMap<(String, Engine), (Usage, Usage)> = BTreeMap::new();
    let mut without = 0u32;
    // The tokens of the prompts that answered, over exactly the turns whose usage goes into the lines. One of them without
    // a declared number, or a sum past the largest number, and there is no number.
    let mut answered_sum: Option<u64> = Some(0);
    for t in turns {
        // Issue 1335: a turn counts what it reported at its end, else the newest live figure of its session.
        let counted = t.counted_usage();
        match (counted.as_ref(), by_agent.get(t.agent_id.as_str())) {
            (Some(u), Some(a)) => {
                let model = model_of(&a.model_id).to_string();
                let long = prices
                    .price(&model)
                    .and_then(|p| p.tier.as_ref())
                    .is_some_and(|tier| prompt_tokens(u) > tier.above_input_tokens);
                let (all, above) = lines.entry((model, a.engine)).or_default();
                add_usage(all, u);
                if long {
                    add_usage(above, u);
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
        .map(|((model_id, engine), (usage, above))| {
            let Some(row) = prices.price(&model_id) else {
                if !unpriced.contains(&model_id) {
                    unpriced.push(model_id.clone());
                }
                return CostLine {
                    model_id,
                    engine,
                    usage,
                    usd: 0.0,
                    tier: None,
                    cache_write_usd: None,
                    cache_read_usd: None,
                };
            };
            let base = Rates::of_row(row);
            let (usd, cache_write, cache_read) = match &row.tier {
                Some(tier) if above != Usage::default() => {
                    let rest = minus(&usage, &above);
                    let high = Rates::of_tier(tier);
                    (
                        base.usd(&rest) + high.usd(&above),
                        base.cache_write_usd(&rest) + high.cache_write_usd(&above),
                        base.cache_read_usd(&rest) + high.cache_read_usd(&above),
                    )
                }
                // Every turn at the base rate: the sum priced as it always was.
                _ => (
                    base.usd(&usage),
                    base.cache_write_usd(&usage),
                    base.cache_read_usd(&usage),
                ),
            };
            CostLine {
                tier: row.tier.as_ref().map(|t| PriceTier {
                    kind: if above == Usage::default() {
                        STANDARD_TIER
                    } else {
                        LONG_CONTEXT_TIER
                    }
                    .to_string(),
                    threshold_tokens: Some(t.above_input_tokens),
                }),
                model_id,
                engine,
                usage,
                usd: round_usd(usd),
                cache_write_usd: Some(round_usd(cache_write)),
                cache_read_usd: Some(round_usd(cache_read)),
            }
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
pub fn counted_sum(turns: &[TurnItem]) -> Option<Usage> {
    turns
        .iter()
        .filter_map(TurnItem::counted_usage)
        .reduce(|a, b| Usage {
            input_tokens: a.input_tokens.saturating_add(b.input_tokens),
            output_tokens: a.output_tokens.saturating_add(b.output_tokens),
            cache_read_input_tokens: a
                .cache_read_input_tokens
                .saturating_add(b.cache_read_input_tokens),
            cache_write_input_tokens: a
                .cache_write_input_tokens
                .saturating_add(b.cache_write_input_tokens),
        })
}

/// The tokens a run's turns reported: the four kinds of token on every line of its cost (`RunDetail.tokensUsed`). The sum the delivery card
/// prints; 0 until a turn reports usage.
pub fn total_tokens(cost: Option<&RunCost>) -> u64 {
    cost.map_or(0, |c| {
        c.lines.iter().fold(0u64, |sum, l| {
            let u = &l.usage;
            sum.saturating_add(u.input_tokens)
                .saturating_add(u.output_tokens)
                .saturating_add(u.cache_read_input_tokens)
                .saturating_add(u.cache_write_input_tokens)
        })
    })
}

/// The sum of a cost's lines: the most the run can cost (a `long-context` line counts at its tier).
pub fn total_usd(cost: &RunCost) -> f64 {
    round_usd(cost.lines.iter().map(|l| l.usd).sum())
}

/// Review of issue 21: the least one cost line can cost. A `long-context` line's sessions passed the threshold in sum, and no record says
/// whether one request did: every request may have been short, so the line's usage at the row's base rates is its low end. Every other line
/// has one price, its `usd`.
pub fn line_low_usd(line: &CostLine, prices: &PriceTable) -> f64 {
    let long = line
        .tier
        .as_ref()
        .is_some_and(|t| t.kind == LONG_CONTEXT_TIER);
    match prices.price(&line.model_id) {
        Some(row) if long => round_usd(Rates::of_row(row).usd(&line.usage)),
        _ => line.usd,
    }
}

/// The least a run can cost (`RunDetail.costUsd`): the sum of [`line_low_usd`]. It equals [`total_usd`] for a run with no `long-context`
/// line; for one with such a line it is the low end of the range whose high end the lines' `usd` give.
pub fn total_low_usd(cost: &RunCost, prices: &PriceTable) -> f64 {
    round_usd(cost.lines.iter().map(|l| line_low_usd(l, prices)).sum())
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
