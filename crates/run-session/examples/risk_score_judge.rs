//! The product's own half of the smoke probe of risk scoring: the probe
//! has no judge of its own, so it asks this program what `run-session`'s op `score-risk` sends and how it judges a reply.
//!
//! `cargo run -p run-session --example risk_score_judge -- plan --corpus <corpus.json>` prints one JSON line per case of the corpus
//! (`{"caseId", "user", "system", "maxTokens", "stop"}`, the user turn of `risk_model::user_turn` and the pinned system text), then one
//! header line `{"tool": "risk-score-plan", "evaluator", "systemTextSha256", "answerSchemaSha256", "maxTokens", "stop", "cases"}`.
//!
//! `... -- judge --corpus <corpus.json> --replies <replies.jsonl>` reads the replies (`{"promptId", "rep", "text"}` each) and prints one
//! JSON line per reply with the verdict of `risk_model::judge` (`state`, and for each judged dimension `score`, `uncertain` and `why`),
//! then a count line `RISK-SCORE-JUDGE replies=<n> evaluator=<word>` on standard error. A case is the fixed report the bundle validator
//! writes (`report`), the change record (`changes`) and the prompt; the corpus holds no secret.
#![allow(clippy::print_stdout, clippy::print_stderr)]

use run_session::risk_model::{
    EVALUATOR, MAX_TOKENS, STOP, answer_schema, judge, system_text, user_turn,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn sha(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn arg(args: &[String], name: &str) -> Result<String, String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .cloned()
        .ok_or_else(|| format!("{name} is required"))
}

fn read(path: &str) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))
}

fn cases(path: &str) -> Result<Vec<Value>, String> {
    let v: Value = serde_json::from_str(&read(path)?).map_err(|e| format!("{path}: {e}"))?;
    v.as_array()
        .cloned()
        .filter(|a| !a.is_empty())
        .ok_or_else(|| format!("{path}: no list of cases"))
}

fn turn(case: &Value) -> (String, run_session::risk_model::ChangedPaths) {
    user_turn(
        case["prompt"].as_str().unwrap_or_default(),
        &case["report"],
        Some(&case["changes"]),
    )
}

fn run(args: &[String]) -> Result<(), String> {
    let corpus = cases(&arg(args, "--corpus")?)?;
    match args.first().map(String::as_str) {
        Some("plan") => {
            let system = system_text();
            for c in &corpus {
                let (user, _) = turn(c);
                println!(
                    "{}",
                    json!({"caseId": c["id"], "user": user, "system": system, "maxTokens": MAX_TOKENS, "stop": STOP})
                );
            }
            println!(
                "{}",
                json!({"tool": "risk-score-plan", "evaluator": EVALUATOR, "systemTextSha256": sha(&system),
                    "answerSchemaSha256": sha(answer_schema()), "maxTokens": MAX_TOKENS, "stop": STOP, "cases": corpus.len()})
            );
            Ok(())
        }
        Some("judge") => {
            let replies = read(&arg(args, "--replies")?)?;
            let mut n = 0;
            for line in replies.lines().filter(|l| !l.trim().is_empty()) {
                let r: Value =
                    serde_json::from_str(line).map_err(|e| format!("a reply line: {e}"))?;
                let case = corpus
                    .iter()
                    .find(|c| c["id"] == r["promptId"])
                    .ok_or_else(|| format!("the reply names no case: {}", r["promptId"]))?;
                let (_, paths) = turn(case);
                let j = judge(r["text"].as_str().unwrap_or_default(), &paths);
                let dims: Vec<Value> = j
                    .dimensions
                    .iter()
                    .map(|d| json!({"id": d["id"], "score": d["score"], "uncertain": d["uncertain"], "why": d["why"]}))
                    .collect();
                println!(
                    "{}",
                    json!({"promptId": r["promptId"], "rep": r["rep"], "state": j.state, "reason": j.reason,
                        "ignored": j.ignored, "dimensions": dims})
                );
                n += 1;
            }
            eprintln!("RISK-SCORE-JUDGE replies={n} evaluator={EVALUATOR}");
            Ok(())
        }
        _ => Err("usage: risk_score_judge plan|judge --corpus <file> [--replies <file>]".into()),
    }
}

fn main() {
    // nosemgrep: args -- the first element, the program path, is skipped and the rest is the example's own mode and file options, read as data; no security decision rests on them
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&args) {
        eprintln!("risk_score_judge: {e}");
        std::process::exit(2);
    }
}
