//! The product's own half of the smoke probe of the tag synonyms: the
//! probe has no prompt and no judge of its own, so it asks this program what `run-session`'s synonym fill sends and how it judges a reply.
//!
//! `cargo run -p run-session --example tag_synonyms_judge -- plan --corpus <corpus.json>` prints one JSON line per case of the corpus
//! (`{"caseId", "system", "user", "maxTokens", "stop"}`: the request of `ham_core::runtag::synonyms::request` for the case's tags), then one
//! header line `{"tool": "tag-synonyms-plan", "promptVersion", "systemTextSha256", "maxTokens", "stop", "cases"}`.
//!
//! `... -- judge --corpus <corpus.json> --replies <replies.jsonl>` reads the replies (`{"promptId", "rep", "stopReason", "text"}` each) and
//! prints one JSON line per reply with the verdict of `ham_core::runtag::synonyms::judge_reply`: `asked`, `complete` (the tags with exactly
//! four valid synonyms, the ones the fill would store), `refused` (the reason of a reply refused as a whole, else null) and `rejects` (the
//! counts by reason), then a count line `TAG-SYNONYMS-JUDGE replies=<n>` on standard error. A case is a list of tags; the corpus holds no secret.
#![allow(clippy::print_stdout, clippy::print_stderr)]

use ham_core::runtag::synonyms::{
    MAX_TOKENS, PROMPT_VERSION, STOP, judge_reply, request, system_text, user_text,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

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

/// The cases of the corpus: an id and its tags each.
fn cases(path: &str) -> Result<Vec<(String, Vec<String>)>, String> {
    let v: Value = serde_json::from_str(&read(path)?).map_err(|e| format!("{path}: {e}"))?;
    let list = v
        .as_array()
        .filter(|a| !a.is_empty())
        .ok_or_else(|| format!("{path}: no list of cases"))?;
    list.iter()
        .map(|c| {
            let id = c["id"].as_str().ok_or("a case without an id")?.to_string();
            let tags = c["tags"]
                .as_array()
                .ok_or("a case without tags")?
                .iter()
                .map(|t| {
                    t.as_str()
                        .map(str::to_string)
                        .ok_or("a tag that is no text")
                })
                .collect::<Result<Vec<String>, &str>>()?;
            Ok((id, tags))
        })
        .collect::<Result<Vec<_>, &str>>()
        .map_err(|e| format!("{path}: {e}"))
}

fn run(args: &[String]) -> Result<(), String> {
    let corpus = cases(&arg(args, "--corpus")?)?;
    match args.first().map(String::as_str) {
        Some("plan") => {
            for (id, tags) in &corpus {
                let body = request(&Value::Null, tags);
                debug_assert_eq!(body["messages"][0]["content"][0]["text"], user_text(tags));
                println!(
                    "{}",
                    json!({"caseId": id, "system": system_text(), "user": user_text(tags), "maxTokens": MAX_TOKENS, "stop": STOP})
                );
            }
            println!(
                "{}",
                json!({"tool": "tag-synonyms-plan", "promptVersion": PROMPT_VERSION, "systemTextSha256": sha(system_text()),
                       "maxTokens": MAX_TOKENS, "stop": STOP, "cases": corpus.len()})
            );
            Ok(())
        }
        Some("judge") => {
            let by_id: BTreeMap<&str, &Vec<String>> =
                corpus.iter().map(|(id, tags)| (id.as_str(), tags)).collect();
            let replies = read(&arg(args, "--replies")?)?;
            let mut n = 0;
            for line in replies.lines().filter(|l| !l.trim().is_empty()) {
                let r: Value = serde_json::from_str(line).map_err(|e| format!("a reply line: {e}"))?;
                let id = r["promptId"].as_str().unwrap_or_default();
                let tags = by_id
                    .get(id)
                    .ok_or_else(|| format!("reply of {id:?}: no such case"))?;
                let judged = judge_reply(
                    r["stopReason"].as_str().unwrap_or_default(),
                    r["text"].as_str().unwrap_or_default(),
                    tags,
                );
                let refused = judged
                    .synonyms
                    .is_empty()
                    .then(|| judged.rejects.first().map(|x| x.as_str()))
                    .flatten();
                let mut rejects: BTreeMap<&str, usize> = BTreeMap::new();
                for reason in &judged.rejects {
                    *rejects.entry(reason.as_str()).or_default() += 1;
                }
                println!(
                    "{}",
                    json!({"promptId": id, "rep": r["rep"], "asked": tags.len(), "complete": judged.complete().len(),
                           "refused": refused, "rejects": rejects})
                );
                n += 1;
            }
            eprintln!("TAG-SYNONYMS-JUDGE replies={n}");
            Ok(())
        }
        _ => Err("usage: tag_synonyms_judge plan|judge --corpus <corpus.json> [--replies <replies.jsonl>]".into()),
    }
}

fn main() {
    // nosemgrep: args -- the first element, the program path, is skipped and the rest is the example's own mode and file options, read as data; no security decision rests on them
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(e) = run(&args) {
        eprintln!("tag_synonyms_judge: {e}");
        std::process::exit(2);
    }
}
