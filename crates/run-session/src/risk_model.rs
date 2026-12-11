//! The `score-risk` op: the model-scored part of the advisory risk report. It runs after the bundle validator wrote the fixed
//! report of the delivered change (`runs/<run>/deliverable/risk.json`, `delivery::risk`) and before the packager, and asks the utility model
//! once, with the pinned system text ([`system_text`]), for a score of 0 to 3 and the evidence of each judged dimension ([`JUDGED`]). It writes
//! `runs/<run>/evidence/risk-model.json` ([`record_key`]), which the packager reads with the run's other evidence objects and merges by
//! pinned code (`delivery::risk_model`): each judged score is the maximum of the fixed floor, the model's bounded score and the uncertainty
//! floor; the total, the disposition and the hard stops are never the model's.
//!
//! What the model reads: the run's prompt as `ham_core::utility::excerpt` gives it (redacted, cut, escaped), the changed paths of
//! `changes.json`, the fixed floors, and the redacted excerpt of the added lines that the validator wrote into its record (`modelInput`),
//! redacted again here. It never reads what the engine said of its own work (the summary, the decision record, the session's messages).
//!
//! Bounds: the model's answer is read as data. A score counts only as an integer of 0 to 3; an entry that is missing, malformed, out of
//! range, has no evidence, names a path the change does not hold or makes a claim the product never makes (an evidence string with a word
//! of `harness_protocol::direct::BANNED_CLAIM_WORDS`, which is dropped) is recorded as uncertain (and its score, if any, as unsupported);
//! anything else in the answer (a total, a disposition, a hard stop, a dimension that is not judged) is named in `ignored` and not kept.
//! A failed, late or malformed answer makes every judged dimension uncertain, never 0. The op never fails: every fault of the model side,
//! and a write that fails, is an `Ok` answer, so a run's delivery never waits on it.
//!
//! Gate: the stage's utility model is set, its row holds a smoke record for risk scoring
//! (`ham_core::utility::UtilityModel::selectable_for_risk`, root invariant 6, checked against the system text's SHA-256), the stage's
//! `UTILITY_PURPOSES` lists `risk-score` (`Config::risk_scoring`), the function has a client, the fixed report exists for the head, and
//! the base commit's policy leaves `model` on. The call is signed with the function's own role (`crate::utility`); no worker credential is
//! minted or used. The state `ScoreRisk` of the run machine invokes the op between a passing validation and the delivery.
//!
//! The pinned prompt is `ham_core::utility::risk_score`: the system text and the answer schema are assets of `ham-core`, so the smoke
//! probe of the purpose sends the same text.

use crate::ops::Deps;
use crate::ports::{Blobs, Res, Store};
use crate::utility::UtilityCall;
use ham_core::utility::{UtilityFault, UtilityModel, request_body, risk_score};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// The rules of this op and of its record, named in every record; a change of the prompt, the schema or a bound raises the number.
/// `risk-model/2`: the claim words of the evidence, the paths bound of the user turn and the cited paths in their shown form.
/// `risk-model/3`: a cited path is judged against the change before a claim word in it is masked (review of run D762fixb).
pub const EVALUATOR: &str = "risk-model/3";
/// `schemaVersion` of `risk-model.json`.
pub const SCHEMA_VERSION: u32 = 1;
/// The dimensions the model judges, in the order of the report (the same list as `delivery::risk_model::JUDGED`).
pub const JUDGED: [&str; 5] = [
    "blast-radius",
    "reversibility",
    "spec-ambiguity",
    "verification-gaps",
    "architectural-novelty",
];
/// The least score of a dimension the answer left uncertain, as the packager applies it.
pub const UNCERTAIN_FLOOR: u8 = 1;
/// The stop sequence: the model closes its answer with it (`ham_core::utility::risk_score::STOP`).
pub const STOP: &str = risk_score::STOP;
/// `maxTokens` of the request (`ham_core::utility::risk_score::MAX_TOKENS`).
pub const MAX_TOKENS: u32 = risk_score::MAX_TOKENS;
/// The most characters of the user turn.
pub const MAX_USER_CHARS: usize = 40_000;
/// The most changed paths the user turn lists.
const MAX_PATHS: usize = 200;
/// The most bytes of the paths block of the user turn: 200 paths of up to 1,024 bytes would be about
/// 200 KB, five times the whole turn. The paths past it are counted, never cut in the middle.
pub const MAX_PATHS_BYTES: usize = 12_000;
/// The most bytes of the floors block; it holds eight short lines.
const MAX_FLOORS_BYTES: usize = 1_000;
/// The most evidence strings of one entry, the characters of one, and the paths of one entry the record keeps.
const MAX_EVIDENCE: usize = 5;
const MAX_EVIDENCE_CHARS: usize = 300;
const MAX_ENTRY_PATHS: usize = 20;
/// The most bytes of the fixed report and of the change record the op reads.
const MAX_READ_BYTES: usize = 2 * 1024 * 1024;

/// The shape of the answer, pinned beside the system text (`ham_core::utility::risk_score::answer_schema`); its SHA-256 is recorded.
pub fn answer_schema() -> &'static str {
    risk_score::answer_schema()
}

/// The time the op may spend: the whole operation, one attempt, and the pause before the one retry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RiskBudget {
    pub op: Duration,
    pub attempt: Duration,
    pub backoff: Duration,
}

impl RiskBudget {
    /// 45 s for the operation, 20 s for an attempt, 300 ms before the retry.
    pub fn production() -> RiskBudget {
        RiskBudget {
            op: Duration::from_secs(45),
            attempt: Duration::from_secs(20),
            backoff: Duration::from_millis(300),
        }
    }
}

impl Default for RiskBudget {
    fn default() -> Self {
        Self::production()
    }
}

/// `runs/<run>/evidence/risk-model.json`: among the run's evidence objects, so the packager reads it and both zips hold it.
pub fn record_key(run_id: &str) -> String {
    format!("runs/{run_id}/evidence/risk-model.json")
}

fn risk_key(run_id: &str) -> String {
    format!("runs/{run_id}/deliverable/risk.json")
}

fn changes_key(run_id: &str) -> String {
    format!("runs/{run_id}/deliverable/changes.json")
}

fn sha256_hex(text: &str) -> String {
    risk_score::sha256_hex(text)
}

/// The full system text the request carries: the instructions and the answer schema (`ham_core::utility::risk_score::system_text`).
pub fn system_text() -> String {
    risk_score::system_text()
}

/// `&`, `<` and `>` as entities, so the data cannot close a tag of the user turn.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

/// One line of data: redacted, on one line, escaped.
fn data(text: &str) -> String {
    let one: String = text.replace(['\n', '\r'], " ");
    escape(&ham_core::redact::redact_tokens(&one))
}

/// The changed paths the answer's evidence may name: each path as the model was shown it ([`data`]: redacted, on one line, escaped) and
/// as it is. A path the model cites in either form is the change's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChangedPaths {
    raw: BTreeSet<String>,
    shown: BTreeSet<String>,
}

impl ChangedPaths {
    fn insert(&mut self, path: &str) {
        self.shown.insert(data(path));
        self.raw.insert(path.to_string());
    }

    /// Whether `cited` names a changed path, as the model was shown it or as it is.
    pub fn holds(&self, cited: &str) -> bool {
        self.shown.contains(cited) || self.raw.contains(cited)
    }

    pub fn len(&self) -> usize {
        self.raw.len()
    }

    pub fn is_empty(&self) -> bool {
        self.raw.is_empty()
    }
}

/// The lines of a section, in order, as long as they fit in `budget` bytes; a line that does not fit is counted and left out whole, never
/// cut in the middle. Answers the text and how many lines were left out.
fn fit(lines: impl IntoIterator<Item = String>, budget: usize) -> (String, usize) {
    let (mut out, mut left) = (String::new(), 0usize);
    for l in lines {
        if left == 0 && out.len() + l.len() < budget {
            out.push_str(&l);
            out.push('\n');
        } else {
            left += 1;
        }
    }
    (out, left)
}

/// The first `max` characters of `text`, cut at a line end when there is one (so no line of data is cut in the middle), with `true` when
/// something was left out.
fn head(text: &str, max: usize) -> (String, bool) {
    if text.chars().count() <= max {
        return (text.to_string(), false);
    }
    let cut: String = text.chars().take(max).collect();
    let at = cut.rfind('\n').map_or(cut.len(), |i| i + 1);
    (cut[..at].to_string(), true)
}

/// The user turn: the request, the changed paths, the fixed floors and the excerpt of the added lines, each inside its own tag, every
/// piece redacted and escaped. Each section is bounded on its own before the turn is built: the paths
/// within [`MAX_PATHS`] and [`MAX_PATHS_BYTES`], the floors within a small budget, and the added lines within what is left of
/// [`MAX_USER_CHARS`]; so every tag the turn opens is closed, in order, and the turn stays within its bound. `paths` is the set of changed
/// paths the answer's evidence may name.
pub fn user_turn(prompt: &str, report: &Value, changes: Option<&Value>) -> (String, ChangedPaths) {
    let mut paths = ChangedPaths::default();
    for f in changes
        .and_then(|c| c["files"].as_array())
        .into_iter()
        .flatten()
        .chain(
            report["modelInput"]["files"]
                .as_array()
                .into_iter()
                .flatten(),
        )
    {
        if let Some(p) = f["path"].as_str() {
            paths.insert(p);
        }
    }
    let request = format!(
        "<request>{}</request>\n",
        ham_core::utility::excerpt(prompt).escaped
    );
    let (mut listed, mut left) = fit(paths.shown.iter().take(MAX_PATHS).cloned(), MAX_PATHS_BYTES);
    left += paths.len().saturating_sub(MAX_PATHS);
    if left > 0 {
        listed.push_str(&format!("and {left} more\n"));
    }
    let section_paths = format!("<paths>\n{listed}</paths>\n");
    let (floors, _) = fit(
        report["dimensions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|d| {
                format!(
                    "{}: {}",
                    data(d["id"].as_str().unwrap_or_default()),
                    d["floor"].as_u64().unwrap_or(0)
                )
            }),
        MAX_FLOORS_BYTES,
    );
    let section_floors = format!("<floors>\n{floors}</floors>\n");
    let mut added = String::new();
    for f in report["modelInput"]["files"]
        .as_array()
        .into_iter()
        .flatten()
    {
        added.push_str(&format!(
            "== {}\n",
            data(f["path"].as_str().unwrap_or_default())
        ));
        for l in f["lines"].as_array().into_iter().flatten() {
            added.push_str(&format!("+{}\n", data(l.as_str().unwrap_or_default())));
        }
    }
    if report["modelInput"]["cut"] == true {
        added.push_str("(the excerpt was cut)\n");
    }
    const ADDED_OPEN: &str = "<added>\n";
    const ADDED_CLOSE: &str = "</added>\n";
    const CUT: &str = "(cut)\n";
    let used = [&request, &section_paths, &section_floors]
        .iter()
        .map(|s| s.chars().count())
        .sum::<usize>()
        + ADDED_OPEN.len()
        + ADDED_CLOSE.len()
        + CUT.len();
    let (mut added, cut) = head(&added, MAX_USER_CHARS.saturating_sub(used));
    if cut {
        added.push_str(CUT);
    }
    let out = format!("{request}{section_paths}{section_floors}{ADDED_OPEN}{added}{ADDED_CLOSE}");
    (out, paths)
}

/// The model's answer, judged: one entry per judged dimension, the members it gave that are not kept, and the state of the whole answer.
#[derive(Clone, Debug, PartialEq)]
pub struct Judged {
    pub dimensions: Vec<Value>,
    pub ignored: Vec<String>,
    /// `scored`: the answer parsed; `uncertain`: it did not, and every dimension is uncertain.
    pub state: &'static str,
    pub reason: Option<String>,
}

/// Every judged dimension uncertain, for `why`.
pub fn all_uncertain(why: &str) -> Vec<Value> {
    JUDGED
        .iter()
        .map(|id| json!({"id": id, "score": null, "uncertain": true, "supported": false, "evidence": [], "paths": [], "why": why}))
        .collect()
}

fn strings(v: &Value, max: usize, chars: usize) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(|s| {
                    let one = ham_core::redact::redact_tokens(
                        &s.split_whitespace().collect::<Vec<_>>().join(" "),
                    );
                    one.chars().take(chars).collect::<String>()
                })
                .filter(|s| !s.is_empty())
                .take(max)
                .collect()
        })
        .unwrap_or_default()
}

/// What the record keeps for a cited path that holds a claim word (review of run D762fixb, finding 3): the path is judged against the
/// change as it is, and only then masked, so it is still counted and an unknown one still leaves its entry unsupported.
pub const MASKED_PATH: &str = "(a path the record does not repeat)";

/// The strings of `v`, redacted, on one line, cut at `chars`, at most `max` of them, leaving out every string that holds a word of
/// `harness_protocol::direct::BANNED_CLAIM_WORDS`.
/// Answers whether one was left out.
fn strings_without_claims(v: &Value, max: usize, chars: usize) -> (Vec<String>, bool) {
    let mut claimed = false;
    let kept = v
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(|s| {
                    let one = ham_core::redact::redact_tokens(
                        &s.split_whitespace().collect::<Vec<_>>().join(" "),
                    );
                    one.chars().take(chars).collect::<String>()
                })
                .filter(|s| !s.is_empty())
                .filter(|s| {
                    let claim = harness_protocol::direct::banned_claim_word(s).is_some();
                    claimed |= claim;
                    !claim
                })
                .take(max)
                .collect()
        })
        .unwrap_or_default();
    (kept, claimed)
}

/// What stands in `ignored` for a name of the model that holds a claim word.
pub const MASKED_NAME: &str = "(a name the record does not repeat)";

/// Why an entry whose evidence made a claim is uncertain. It holds no claim word itself.
pub const CLAIM_WHY: &str =
    "the model's evidence made a claim the report never makes, so that evidence is not kept";

/// The JSON object of a reply: the text up to the stop sequence, from its first `{` to its last `}`.
fn object_of(text: &str) -> Option<Map<String, Value>> {
    let text = text.split(STOP).next().unwrap_or(text);
    let (start, end) = (text.find('{')?, text.rfind('}')?);
    if end < start {
        return None;
    }
    match serde_json::from_str::<Value>(&text[start..=end]) {
        Ok(Value::Object(m)) => Some(m),
        _ => None,
    }
}

/// Judges the reply text against the changed `paths`: each judged dimension gets one entry; a score that is not an integer of 0 to 3 is
/// none, and the entry is uncertain; an entry with no evidence, with evidence that made a claim (that evidence is dropped), or whose paths
/// are not all changed paths (in the form the model was shown or as they are), is unsupported and uncertain.
pub fn judge(text: &str, paths: &ChangedPaths) -> Judged {
    let Some(obj) = object_of(text) else {
        return Judged {
            dimensions: all_uncertain("the model's answer was no JSON object"),
            ignored: Vec::new(),
            state: "uncertain",
            reason: Some("malformed".into()),
        };
    };
    let mut ignored: Vec<String> = obj
        .keys()
        .filter(|k| k.as_str() != "dimensions")
        .map(|k| k.chars().take(40).collect())
        .collect();
    let given: Vec<&Value> = obj
        .get("dimensions")
        .and_then(Value::as_array)
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    for e in &given {
        if let Some(id) = e["id"].as_str()
            && !JUDGED.contains(&id)
        {
            ignored.push(id.chars().take(40).collect());
        }
    }
    for name in &mut ignored {
        if harness_protocol::direct::banned_claim_word(name).is_some() {
            *name = MASKED_NAME.to_string();
        }
    }
    ignored.sort();
    ignored.dedup_by(|a, b| a == b && a != MASKED_NAME);
    let dimensions = JUDGED
        .iter()
        .map(|id| {
            let Some(e) = given.iter().find(|e| e["id"] == *id) else {
                return json!({"id": id, "score": null, "uncertain": true, "supported": false, "evidence": [], "paths": [],
                    "why": "the model's answer holds no entry for this dimension"});
            };
            let score = e["score"].as_u64().filter(|s| *s <= 3);
            let (evidence, claimed) =
                strings_without_claims(&e["evidence"], MAX_EVIDENCE, MAX_EVIDENCE_CHARS);
            // The cited paths are read without the claim filter and judged first; a path that holds a claim word is masked in what the
            // record keeps only after that (review of run D762fixb, finding 3).
            let cited = strings(&e["paths"], MAX_ENTRY_PATHS, 1024);
            let unknown: Vec<&String> = cited.iter().filter(|p| !paths.holds(p)).collect();
            let why = if score.is_none() {
                Some("the model gave no score of 0 to 3".to_string())
            } else if claimed {
                Some(CLAIM_WHY.to_string())
            } else if evidence.is_empty() {
                Some("the model gave no evidence for its score".to_string())
            } else if !unknown.is_empty() {
                Some(format!(
                    "the model's evidence names {} path(s) the change does not hold",
                    unknown.len()
                ))
            } else {
                None
            };
            let supported = score.is_some() && why.is_none();
            let kept: Vec<&str> = cited
                .iter()
                .map(|p| {
                    if harness_protocol::direct::banned_claim_word(p).is_some() {
                        MASKED_PATH
                    } else {
                        p.as_str()
                    }
                })
                .collect();
            let mut entry = json!({"id": id, "score": score, "uncertain": why.is_some(), "supported": supported,
                "evidence": evidence, "paths": kept});
            if let Some(w) = why {
                entry["why"] = json!(w);
            }
            entry
        })
        .collect();
    Judged {
        dimensions,
        ignored,
        state: "scored",
        reason: None,
    }
}

/// The time of a call, in milliseconds.
fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// The base commit's policy switch the validator's record carries; a record without it (a validator of an earlier release) reads as on.
fn switch_of(report: &Value) -> &str {
    report["modelScoring"].as_str().unwrap_or("on")
}

/// Runs the op for `run_id` with the limits of the function's namer. `head` is the delivered head the machine names; `None` takes the
/// head of the fixed report.
pub async fn score_risk<S: Store, T, M, R, B: Blobs, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    head: Option<&str>,
) -> Res<Value> {
    score_risk_with(deps, run_id, head, deps.namer.risk_budget).await
}

/// [`score_risk`] within `budget`. It answers `{"scored": <word>, "reason": <code>}` and writes one JSON line through the namer's log
/// with fixed words, times and counts only. It never fails.
pub async fn score_risk_with<S: Store, T, M, R, B: Blobs, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    head: Option<&str>,
    budget: RiskBudget,
) -> Res<Value> {
    let started = Instant::now();
    let mut log = Map::new();
    let (scored, reason) = flow(deps, run_id, head, budget, &mut log).await;
    log.insert("op".into(), json!("score-risk"));
    log.insert("runId".into(), json!(run_id));
    log.insert("scored".into(), json!(scored));
    log.insert("reason".into(), json!(reason));
    log.insert("ms".into(), json!(millis(started.elapsed())));
    (deps.namer.log)(&Value::Object(log).to_string());
    Ok(json!({"scored": scored, "reason": reason}))
}

async fn read_json<B: Blobs>(blobs: &B, key: &str) -> Result<Option<Value>, &'static str> {
    match blobs.get(key).await {
        Ok(None) => Ok(None),
        Ok(Some(b)) if b.len() > MAX_READ_BYTES => Err("too_large"),
        Ok(Some(b)) => serde_json::from_slice(&b)
            .map(Some)
            .map_err(|_| "unreadable"),
        Err(_) => Err("read_failed"),
    }
}

async fn flow<S: Store, T, M, R, B: Blobs, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    head: Option<&str>,
    budget: RiskBudget,
    log: &mut Map<String, Value>,
) -> (&'static str, String) {
    let Some(model) = deps.cfg.utility.as_ref() else {
        return ("off", "helper_off".into());
    };
    if !model.selectable_for_risk() {
        return ("off", "no_smoke_record".into());
    }
    if !deps.cfg.risk_scoring {
        return ("off", "purpose_off".into());
    }
    let Some(client) = deps.namer.client.as_deref() else {
        return ("off", "no_client".into());
    };
    let report = match read_json(&deps.blobs, &risk_key(run_id)).await {
        Ok(Some(r)) => r,
        Ok(None) => return ("skipped", "no_report".into()),
        Err(why) => return ("skipped", format!("report_{why}")),
    };
    let report_head = report["headSha"].as_str().unwrap_or_default().to_string();
    if report["runId"].as_str() != Some(run_id) || head.is_some_and(|h| h != report_head) {
        return ("skipped", "head_mismatch".into());
    }
    if switch_of(&report) == "off" {
        return ("off", "policy_off".into());
    }
    let changes = read_json(&deps.blobs, &changes_key(run_id))
        .await
        .ok()
        .flatten();
    let changes = changes.filter(|c| c["headSha"].as_str() == Some(report_head.as_str()));
    let prompt = match deps.store.get_root_goal(run_id).await {
        Ok(Some(goal)) => goal.objective,
        _ => String::new(),
    };
    let (user, paths) = user_turn(&prompt, &report, changes.as_ref());
    let system = system_text();
    let body = request_body(model, &system, &user, MAX_TOKENS, &[STOP]);
    log.insert("userChars".into(), json!(user.chars().count()));
    let (result, attempts) = call(client, model, &body, budget).await;
    log.insert("attempts".into(), json!(attempts));
    let judged = match result {
        Ok(reply) => {
            log.insert(
                "tokens".into(),
                json!([reply.input_tokens, reply.output_tokens]),
            );
            judge(&reply.text, &paths)
        }
        Err(fault) => Judged {
            dimensions: all_uncertain("the model call failed or was late, so no score was given"),
            ignored: Vec::new(),
            state: "uncertain",
            reason: Some(fault.code().into()),
        },
    };
    let record = json!({
        "schemaVersion": SCHEMA_VERSION, "runId": run_id, "base": report["base"], "headSha": report_head,
        "policySha256": report["policy"]["sha256"], "fixedEvaluator": report["evaluator"], "evaluator": EVALUATOR, "advisory": true,
        "state": judged.state, "reason": judged.reason,
        "prompt": {"sha256": sha256_hex(&system)}, "answerSchemaSha256": sha256_hex(answer_schema()),
        "model": {"id": model.id, "region": model.region, "maxTokens": MAX_TOKENS, "stop": STOP},
        "judged": JUDGED, "uncertainFloor": UNCERTAIN_FLOOR, "dimensions": judged.dimensions, "ignored": judged.ignored,
    });
    let bytes = serde_json::to_vec_pretty(&record).unwrap_or_default();
    if deps.blobs.put(&record_key(run_id), &bytes).await.is_err() {
        return ("unwritten", "write_failed".into());
    }
    (judged.state, judged.reason.unwrap_or_else(|| "-".into()))
}

/// One call, and one more after a transient fault while the operation's time allows; each attempt is cut at its own limit.
async fn call(
    client: &dyn crate::utility::UtilityClient,
    model: &UtilityModel,
    body: &Value,
    budget: RiskBudget,
) -> (Result<ham_core::utility::UtilityReply, UtilityFault>, u32) {
    let started = Instant::now();
    let mut attempts = 0;
    loop {
        attempts += 1;
        let left = budget.op.saturating_sub(started.elapsed());
        let limit = budget.attempt.min(left);
        let c = UtilityCall {
            route: &model.id,
            region: &model.region,
            body,
            timeout: limit,
        };
        let result = match tokio::time::timeout(limit, client.converse(&c)).await {
            Ok(r) => r,
            Err(_) => Err(UtilityFault::Timeout),
        };
        match result {
            Err(f)
                if f.retryable()
                    && attempts < 2
                    && started.elapsed() + budget.backoff < budget.op =>
            {
                tokio::time::sleep(budget.backoff).await;
            }
            r => return (r, attempts),
        }
    }
}
