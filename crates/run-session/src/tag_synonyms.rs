//! The tag synonyms: four search phrases per owner and tag, written by the utility model once,
//! when the tag is first seen, so the tag explorer's find line can match a tag by what it means. The phrases live in one item per owner and
//! tag (`ham_core::runtag::dynamo::synonyms_put`: `PK = OWNER#<sha256 of the principal ARN>`, `SK = TSYN#<sha256 of the tag's comparison
//! key>`), written once and never overwritten; `control-api` serves them on `GET /v1/tags/synonyms`.
//!
//! Two paths fill them, both through [`fill_synonyms`]:
//! - the `name-run` op, after the join of its name and tag branches (so the automatic tags it just wrote are among them), with the run's
//!   effective tags (`ham_core::runtag::effective`), whatever the tag branch did and also when `run-tags` is off (a project tag or a
//!   person's start tags);
//! - the op `tag-synonyms` ([`tag_synonyms_op`]), which `control-api` invokes asynchronously after a person's edit added tags: for each run
//!   id it reads the run (its owner and `createdAt`, as `Store::parent_tags` does), then the run's search item, and fills its effective tags
//!   under the run's own owner.
//!
//! The fill, in order: the purpose must be served here (`UTILITY_PURPOSES`; a purpose not listed does not run at all) and the catalog row
//! must hold a passing smoke record for `tag-synonyms` (else `skipped`/`not_smoked`, no read and no call). The tags are deduplicated by
//! their comparison key. One batch read of their items (`Store::synonym_lookup`; a key still unprocessed after the second read is unknown,
//! not missing, and is not sent). The missing tags go to ONE Converse call as data under request-local ids
//! (`ham_core::runtag::synonyms::request`), the reply is judged as a whole and per tag (`judge_reply`), and a tag is stored only with
//! exactly four distinct valid phrases, so a short answer never seals it. Each put is conditional (`attribute_not_exists(SK)`): a lost
//! condition is another fill's answer, which stands. Two runs that miss the same tag at once may each make a call; one answer is stored.
//!
//! Every failure is an outcome in one log line (purpose, prompt version, run id, outcome, reason, counts, call time, tokens), never an error,
//! and the line never holds a tag, the prompt or the reply.

use crate::ports::{Res, Store};
use crate::utility::{UtilityCall, UtilityClient};
use ham_core::run_index::owner_pk;
use ham_core::runtag::MAX_EFFECTIVE;
use ham_core::runtag::dynamo::synonyms_put;
use ham_core::runtag::grammar::key_of;
use ham_core::runtag::synonyms::{self, PROMPT_VERSION, judge_reply};
use ham_core::utility::{UtilityFault, UtilityModel, UtilityPurpose, UtilityReply};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The time the synonyms may take: one attempt, the attempts, the pause between them, one fill, and the whole op `tag-synonyms`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SynonymBudget {
    pub attempt: Duration,
    pub attempts: u32,
    pub backoff_min: Duration,
    pub backoff_max: Duration,
    /// One fill: the reads, the call and the writes.
    pub total: Duration,
    /// The op `tag-synonyms` over all its runs, below the function's own limit (300 s).
    pub op_total: Duration,
}

impl SynonymBudget {
    /// The limits of `UtilityPurpose::TagSynonyms`: 6 s an attempt, 2 attempts, 200 to 400 ms between them, 30 s for one fill, which in
    /// `name-run` comes after the 30 s of the name and tag branches; 240 s for the whole op `tag-synonyms`.
    pub fn production() -> SynonymBudget {
        let purpose = UtilityPurpose::TagSynonyms;
        SynonymBudget {
            attempt: purpose.attempt_timeout(),
            attempts: purpose.attempts(),
            backoff_min: Duration::from_millis(200),
            backoff_max: Duration::from_millis(400),
            total: purpose.op_deadline(),
            op_total: Duration::from_secs(240),
        }
    }
}

impl Default for SynonymBudget {
    fn default() -> Self {
        Self::production()
    }
}

/// The outcome words of the log line.
pub mod outcome {
    /// At least one tag's phrases were stored.
    pub const WRITTEN: &str = "written";
    /// Every tag already had its item, or another fill stored it first.
    pub const KEPT: &str = "kept";
    /// Nothing was stored: a fault, a refused reply, a short answer, a store error.
    pub const NONE: &str = "none";
    /// The row serves no synonyms (no smoke record), or the run has no tag or does not exist.
    pub const SKIPPED: &str = "skipped";
    /// The utility model is `off` or the function cannot call it.
    pub const OFF: &str = "off";
}

/// The reason codes the fill decides itself. The model's faults use `UtilityFault::code`, the judge's refusals
/// `ham_core::runtag::synonyms::Reason::as_str`.
pub mod why {
    pub const WRITTEN: &str = "-";
    pub const NOT_SMOKED: &str = "not_smoked";
    pub const DISABLED: &str = "disabled";
    pub const NO_RUN: &str = "no_run";
    pub const NO_TAGS: &str = "no_tags";
    pub const KEPT: &str = "kept";
    pub const UNKNOWN_KEYS: &str = "unknown_keys";
    pub const SHORT: &str = "short";
    pub const STORE_ERROR: &str = "store_error";
    pub const OP_DEADLINE: &str = "op_deadline";
}

/// What one fill did, for its log line: fixed words and counts, never a tag, the prompt or the reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SynonymReport {
    pub outcome: &'static str,
    pub reason: &'static str,
    /// Distinct tags (by comparison key) the run shows.
    pub tags: usize,
    /// Tags whose item already exists.
    pub held: usize,
    /// Tags whose key stayed unprocessed (not sent).
    pub unknown: usize,
    /// Tags sent to the model.
    pub asked: usize,
    /// Tags stored by this fill.
    pub stored: usize,
    /// Tags whose put lost its condition (another fill stored them first).
    pub lost: usize,
    /// Asked tags with fewer than four valid phrases (not stored).
    pub short: usize,
    pub route: Option<String>,
    pub attempts: u32,
    pub call_ms: Option<u64>,
    /// The stop reason and the input and output tokens of the reply.
    pub reply: Option<(String, u64, u64)>,
    pub rejected: BTreeMap<&'static str, usize>,
}

impl SynonymReport {
    /// A report that did nothing, with this outcome and reason.
    pub fn ended(outcome: &'static str, reason: &'static str) -> SynonymReport {
        SynonymReport {
            outcome,
            reason,
            tags: 0,
            held: 0,
            unknown: 0,
            asked: 0,
            stored: 0,
            lost: 0,
            short: 0,
            route: None,
            attempts: 0,
            call_ms: None,
            reply: None,
            rejected: BTreeMap::new(),
        }
    }

    fn end(&mut self, outcome: &'static str, reason: &'static str) {
        self.outcome = outcome;
        self.reason = reason;
    }

    /// The one log line of the fill for `run_id`, in the op `op`. Counts and fixed words only.
    pub fn line(&self, op: &str, run_id: &str) -> String {
        let mut m = Map::new();
        m.insert("function".into(), json!("run-session"));
        m.insert("op".into(), json!(op));
        m.insert(
            "purpose".into(),
            json!(UtilityPurpose::TagSynonyms.as_str()),
        );
        m.insert("promptVersion".into(), json!(PROMPT_VERSION));
        m.insert("runId".into(), json!(run_id));
        m.insert("outcome".into(), json!(self.outcome));
        m.insert("reason".into(), json!(self.reason));
        for (name, n) in [
            ("tags", self.tags),
            ("held", self.held),
            ("unknown", self.unknown),
            ("asked", self.asked),
            ("stored", self.stored),
            ("lost", self.lost),
            ("short", self.short),
        ] {
            m.insert(name.into(), json!(n));
        }
        if let Some(route) = &self.route {
            m.insert("route".into(), json!(route));
        }
        if self.attempts > 0 {
            m.insert("attempts".into(), json!(self.attempts));
        }
        if let Some(ms) = self.call_ms {
            m.insert("callMs".into(), json!(ms));
        }
        if let Some((stop, input, output)) = &self.reply {
            m.insert("stopReason".into(), json!(stop));
            m.insert("inputTokens".into(), json!(input));
            m.insert("outputTokens".into(), json!(output));
        }
        if !self.rejected.is_empty() {
            m.insert("rejected".into(), json!(self.rejected));
        }
        Value::Object(m).to_string()
    }
}

/// What a fill needs: the store, the model client and the catalog row, the time and the limits.
pub struct SynonymDeps<'a, S> {
    pub store: &'a S,
    pub client: &'a dyn UtilityClient,
    pub model: &'a UtilityModel,
    pub now_ms: u64,
    pub budget: SynonymBudget,
}

impl<S> std::fmt::Debug for SynonymDeps<'_, S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SynonymDeps")
            .field("model", &self.model.id)
            .field("budget", &self.budget)
            .finish_non_exhaustive()
    }
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

fn jitter(min: Duration, max: Duration) -> Duration {
    let span = millis(max.saturating_sub(min));
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::from(d.subsec_nanos()))
        .unwrap_or(0);
    min + Duration::from_millis(nanos % (span + 1))
}

/// The tags of `tags` that are distinct by comparison key, in order, the first spelling of each key, at most `MAX_EFFECTIVE`.
pub fn distinct_tags(tags: &[String]) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    tags.iter()
        .filter(|t| seen.insert(key_of(t)))
        .take(MAX_EFFECTIVE)
        .cloned()
        .collect()
}

/// Up to the purpose's attempts at the one route: a transient fault is worth another, a refusal or an empty answer is not.
async fn ask(
    deps: &SynonymDeps<'_, impl Store>,
    body: &Value,
    rep: &mut SynonymReport,
) -> Result<UtilityReply, UtilityFault> {
    let budget = deps.budget;
    let mut attempt = 1;
    loop {
        rep.attempts = attempt;
        let started = Instant::now();
        let call = UtilityCall {
            route: &deps.model.id,
            region: &deps.model.region,
            body,
            timeout: budget.attempt,
        };
        let result = match tokio::time::timeout(budget.attempt, deps.client.converse(&call)).await {
            Ok(r) => r,
            Err(_) => Err(UtilityFault::Timeout),
        };
        rep.call_ms = Some(millis(started.elapsed()));
        match result {
            Ok(reply) => return Ok(reply),
            Err(fault) if fault.retryable() && attempt < budget.attempts => {
                tokio::time::sleep(jitter(budget.backoff_min, budget.backoff_max)).await;
                attempt += 1;
            }
            Err(fault) => return Err(fault),
        }
    }
}

/// Fills the synonyms of `tags` (a run's effective tags) in the partition of the owner `owner_arn`. Never fails, never waits past the
/// budget's `total`; the caller has already checked that the purpose is served here.
pub async fn fill_synonyms<S: Store>(
    deps: &SynonymDeps<'_, S>,
    owner_arn: &str,
    tags: &[String],
) -> SynonymReport {
    let mut rep = SynonymReport::ended(outcome::SKIPPED, why::NO_TAGS);
    // A model is used for a purpose only with a passing smoke record for that purpose (root invariant 6).
    if !deps.model.selectable_for(UtilityPurpose::TagSynonyms) {
        rep.end(outcome::SKIPPED, why::NOT_SMOKED);
        return rep;
    }
    let distinct = distinct_tags(tags);
    rep.tags = distinct.len();
    if distinct.is_empty() {
        return rep;
    }
    let total = deps.budget.total;
    if tokio::time::timeout(total, fill(deps, owner_arn, &distinct, &mut rep))
        .await
        .is_err()
    {
        let word = if rep.stored > 0 {
            outcome::WRITTEN
        } else {
            outcome::NONE
        };
        rep.end(word, why::OP_DEADLINE);
    }
    rep
}

async fn fill<S: Store>(
    deps: &SynonymDeps<'_, S>,
    owner_arn: &str,
    distinct: &[String],
    rep: &mut SynonymReport,
) {
    let partition = owner_pk(owner_arn);
    let lookup = match deps.store.synonym_lookup(&partition, distinct).await {
        Ok(l) => l,
        Err(_) => return rep.end(outcome::NONE, why::STORE_ERROR),
    };
    let held: HashSet<String> = lookup.held.iter().map(|t| key_of(t)).collect();
    let unknown: HashSet<String> = lookup.unknown.iter().map(|t| key_of(t)).collect();
    let missing: Vec<String> = distinct
        .iter()
        .filter(|t| {
            let k = key_of(t);
            !held.contains(&k) && !unknown.contains(&k)
        })
        .cloned()
        .collect();
    rep.unknown = distinct
        .iter()
        .filter(|t| unknown.contains(&key_of(t)) && !held.contains(&key_of(t)))
        .count();
    rep.held = distinct.len() - missing.len() - rep.unknown;
    if missing.is_empty() {
        let reason = if rep.unknown > 0 {
            why::UNKNOWN_KEYS
        } else {
            why::KEPT
        };
        let word = if rep.unknown > 0 {
            outcome::NONE
        } else {
            outcome::KEPT
        };
        return rep.end(word, reason);
    }

    let extra = deps
        .model
        .additional_model_request_fields
        .clone()
        .unwrap_or(Value::Null);
    let body = synonyms::request(&extra, &missing);
    rep.asked = missing.len();
    rep.route = Some(deps.model.id.clone());
    let reply = match ask(deps, &body, rep).await {
        Ok(reply) => reply,
        Err(fault) => return rep.end(outcome::NONE, fault.code()),
    };
    rep.reply = Some((
        reply.stop_reason.clone(),
        reply.input_tokens,
        reply.output_tokens,
    ));
    let judged = judge_reply(&reply.stop_reason, &reply.text, &missing);
    for reason in &judged.rejects {
        *rep.rejected.entry(reason.as_str()).or_default() += 1;
    }
    if judged.synonyms.is_empty()
        && let Some(first) = judged.rejects.first()
    {
        // The whole reply was refused: nothing of it is kept.
        return rep.end(outcome::NONE, first.as_str());
    }
    let complete = judged.complete();
    rep.short = missing.len() - complete.len();
    let at = dispatcher::items::rfc3339(deps.now_ms / 1000);
    let mut failed = false;
    for (tag, phrases) in &complete {
        let spec = synonyms_put(
            &partition,
            tag,
            phrases,
            &at,
            &deps.model.id,
            PROMPT_VERSION,
        );
        match deps.store.put_synonyms(&spec).await {
            Ok(true) => rep.stored += 1,
            Ok(false) => rep.lost += 1,
            Err(_) => failed = true,
        }
    }
    if rep.stored > 0 {
        rep.end(outcome::WRITTEN, why::WRITTEN);
    } else if failed {
        rep.end(outcome::NONE, why::STORE_ERROR);
    } else if rep.lost > 0 {
        rep.end(outcome::KEPT, why::KEPT);
    } else {
        rep.end(outcome::NONE, why::SHORT);
    }
}

/// The effective tags of `run` as its search item holds them (`runtag::effective`, the list row's own function); an error when the
/// item cannot be read.
pub async fn run_tags<S: Store>(
    store: &S,
    run: &harness_protocol::store::RunItem,
) -> Res<Vec<String>> {
    let lists = store.run_tag_lists(run).await?.unwrap_or_default();
    let repository = if lists.repository.is_empty() {
        ham_core::run_index::target_text(&run.target)
    } else {
        lists.repository.clone()
    };
    Ok(
        ham_core::runtag::effective::effective(&repository, &lists.auto, &lists.user, &lists.off)
            .tags,
    )
}

/// The most run ids one `tag-synonyms` op reads (the edit route sends at most `runtag::wire::MAX_EDITS`).
pub const MAX_OP_RUNS: usize = ham_core::runtag::wire::MAX_EDITS;

/// The op `tag-synonyms`: for each run id (at most [`MAX_OP_RUNS`], each once, each a run id), the run is read, then its search item
/// in the partition of the run's own owner, and its effective tags are filled. Answers the outcome per run; logs one line per run. A
/// purpose that is not served answers `off` with no read.
pub async fn tag_synonyms_op<S, T, M, R, B, P>(
    deps: &crate::ops::Deps<S, T, M, R, B, P>,
    run_ids: &[String],
) -> Res<Value>
where
    S: Store,
    T: crate::ports::Tokens,
    M: worker_api::handler::Minter,
    R: crate::ports::Sessions,
    B: crate::ports::Blobs,
    P: crate::ports::PackageTokens,
{
    if !deps.cfg.serves(UtilityPurpose::TagSynonyms) {
        return Ok(json!({"synonyms": outcome::OFF, "reason": why::DISABLED}));
    }
    let (Some(model), Some(client)) = (deps.cfg.utility.as_ref(), deps.namer.client.as_ref())
    else {
        return Ok(json!({"synonyms": outcome::OFF, "reason": why::DISABLED}));
    };
    let syn = SynonymDeps {
        store: &deps.store,
        client: client.as_ref(),
        model,
        now_ms: deps.cfg.now_ms(),
        budget: deps.namer.synonym_budget,
    };
    let mut seen: HashSet<&str> = HashSet::new();
    let ids: Vec<&String> = run_ids
        .iter()
        .filter(|id| harness_protocol::common::is_ulid(id) && seen.insert(id.as_str()))
        .take(MAX_OP_RUNS)
        .collect();
    let mut results = Map::new();
    // A row without a passing record of the purpose serves none (root invariant 6): each run is skipped before any read of the run or
    // its search item, as the step of `name-run` is.
    let smoked = model.selectable_for(UtilityPurpose::TagSynonyms);
    let work = async {
        for id in ids {
            let report = if !smoked {
                SynonymReport::ended(outcome::SKIPPED, why::NOT_SMOKED)
            } else {
                match deps.store.get_run(id).await {
                    Ok(Some(run)) => match run_tags(&deps.store, &run).await {
                        Ok(tags) => fill_synonyms(&syn, &run.owner_principal_arn, &tags).await,
                        Err(_) => SynonymReport::ended(outcome::NONE, why::STORE_ERROR),
                    },
                    Ok(None) => SynonymReport::ended(outcome::SKIPPED, why::NO_RUN),
                    Err(_) => SynonymReport::ended(outcome::NONE, why::STORE_ERROR),
                }
            };
            (deps.namer.log)(&report.line("tag-synonyms", id));
            results.insert(id.clone(), json!(report.outcome));
        }
    };
    let finished = tokio::time::timeout(syn.budget.op_total, work)
        .await
        .is_ok();
    Ok(json!({"synonyms": results, "finished": finished}))
}
