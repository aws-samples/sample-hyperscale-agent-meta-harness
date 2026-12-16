//! `ham decisions [--json] [--download <file>]` (issue 1262): the open decision records of the user's runs, as `GET /v1/decisions` answers
//! them (needed-by time first, then the run, then the path). Each row names the run, the question, the pick, the needed-by time, what the
//! run does without an answer and how to answer: `ham say <runId> '<text>'` for a run that works, `ham continue <runId> '<text>'` for one
//! that ended (a run without a live session refuses a message). Every text of a record is the engine's: it is printed through
//! `ham_core::sanitize`, no link is made of it and no label or state is derived from it. `--download <file>` writes every row to one
//! Markdown file and writes nothing else (root invariant 5). A stage that predates the route (404 `no such route`) gets one sentence
//! that names `ham update`.
//!
//! With two backends or more and no `--backend` (issue 1263, the fan-out of issue 1262), every backend is read at once, each through an `Api`
//! aimed at it; each record names its backend (` on <alias>` after the run id, a `backend` member in `--json`, a `- Backend:` line in the
//! file), in config order, and each backend that could not be read gets one line on standard error while the others are still listed. The
//! command then exits 1, as it does when its one backend cannot be read. With one backend, or `--backend`, it prints the bytes of before.

use crate::api::{Api, ApiError};
use crate::http::ControlPlane;
use crate::json_error::JsonError;
use crate::output::Output;
use ham_core::sanitize::sanitize_line;
use harness_protocol::decisions::{DecisionRow, DecisionsResponse};
use harness_protocol::goal::GoalStatus;

/// The sentence for a stage that predates `GET /v1/decisions`.
pub const PREDATES: &str = "this stage predates the list of decisions (it has no GET /v1/decisions): update it with ham update, or ask the person who runs the stage";

/// How to answer the record of `row`: a run that works takes the answer as a message; a run that ended has no session to take one, so the
/// answer starts a follow-up from its delivered work.
pub fn answer_hint(row: &DecisionRow) -> String {
    let run = sanitize_line(&row.run_id);
    if row.run_status == GoalStatus::Active {
        format!("ham say {run} '<your answer>'")
    } else {
        format!("ham continue {run} '<your answer>'")
    }
}

fn plain(text: &str) -> String {
    sanitize_line(text)
}

/// The plain lines of the answer: one block per record, a blank line between them, and a line that says how many and whether some were
/// left out.
pub fn lines(answer: &DecisionsResponse) -> Vec<String> {
    let mut out = Vec::new();
    if answer.decisions.is_empty() {
        out.push("no open decisions in your runs".to_string());
    }
    for (i, row) in answer.decisions.iter().enumerate() {
        if i > 0 {
            out.push(String::new());
        }
        out.push(format!("run {}  {}", plain(&row.run_id), plain(&row.path)));
        out.push(format!("  Question: {}", plain(&row.question)));
        for option in &row.options {
            out.push(format!("  - {}", plain(option)));
        }
        out.push(format!("  Pick: {}", plain(&row.pick)));
        out.push(format!("  Needed by: {}", plain(&row.needed_by)));
        out.push(format!(
            "  Without an answer: {}",
            plain(&row.without_answer)
        ));
        if row.cut {
            out.push(
                "  (the record was longer than the harness keeps; the run's file has all of it)"
                    .to_string(),
            );
        }
        out.push(format!("  Answer: {}", answer_hint(row)));
    }
    if answer.partial {
        out.push(
            "some runs could not be read or were left out: ask again for the rest".to_string(),
        );
    }
    out
}

/// The Markdown file of `--download`: a title, then one section per record with its lines and how to answer it.
pub fn markdown(answer: &DecisionsResponse) -> String {
    let mut o = String::from("# Open decisions\n");
    if answer.decisions.is_empty() {
        o.push_str("\nNo open decisions in your runs.\n");
    }
    for row in &answer.decisions {
        section(&mut o, row, None);
    }
    if answer.partial {
        o.push_str("\nSome runs could not be read or were left out.\n");
    }
    o
}

/// The section of one record in the `--download` file; `backend`, with several backends, adds the `- Backend:` line right after `- Run:`,
/// written in the same step so that no text of a record (an option that reads `Run: `...``) can move it.
fn section(o: &mut String, row: &DecisionRow, backend: Option<&str>) {
    o.push_str(&format!("\n## {}\n\n", plain(&row.question)));
    o.push_str(&format!("- Run: `{}`\n", plain(&row.run_id)));
    if let Some(alias) = backend {
        o.push_str(&format!("- Backend: `{}`\n", plain(alias)));
    }
    o.push_str(&format!("- Record: `{}`\n", plain(&row.path)));
    o.push_str(&format!("- Pick: {}\n", plain(&row.pick)));
    o.push_str(&format!("- Needed by: {}\n", plain(&row.needed_by)));
    o.push_str(&format!(
        "- Without an answer: {}\n",
        plain(&row.without_answer)
    ));
    o.push_str(&format!("- Answer with: `{}`\n", answer_hint(row)));
    if !row.options.is_empty() {
        o.push_str("\nOptions:\n\n");
        for option in &row.options {
            o.push_str(&format!("- {}\n", plain(option)));
        }
    }
    if row.cut {
        o.push_str(
            "\nThe record was longer than the harness keeps; the run's file has all of it.\n",
        );
    }
}

/// Whether the stage answered as one that predates the route: 404 `not-found` with "no such route", as the handler answers a path it does
/// not know.
pub fn route_missing(e: &ApiError) -> bool {
    crate::api::check_route_missing(e)
}

/// What one backend gave for `GET /v1/decisions`: its answer, or why it gave none (the sentence of a stage that predates the route, or the
/// error).
type BackendDecisions = (String, Result<DecisionsResponse, String>);

/// Issue 1263 (issue 1262 over several backends): `GET /v1/decisions` of every backend at once, in config order, each through an `Api`
/// aimed at that backend ([`Api::on`]) with the deadline of a read the person asked for (`api_multi::MANUAL_DEADLINE`, the one `ham runs`
/// and `ham costs` give each backend) and the two tries of a list read. `None` when this Api names a backend (`--backend`) or the client
/// has one: the caller sends the one read of before.
async fn every_backend<P: ControlPlane>(api: &Api<P>) -> Option<Vec<BackendDecisions>> {
    let aliases = api.multi_aliases()?;
    api.plane.retry_down();
    let deadline = api.list_deadlines.1;
    let mut set = tokio::task::JoinSet::new();
    for (i, alias) in aliases.iter().cloned().enumerate() {
        let one = api.on(&alias).with_retry(crate::api::Retry {
            attempts: 2,
            base: std::time::Duration::from_millis(200),
        });
        set.spawn(async move {
            let r = match tokio::time::timeout(deadline, one.list_decisions()).await {
                Ok(Ok(a)) => Ok(a),
                Ok(Err(e)) if route_missing(&e) => Err(PREDATES.to_string()),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => {
                    one.plane.note_slow(&alias);
                    Err(format!("no answer in {} s", deadline.as_secs().max(1)))
                }
            };
            (i, r)
        });
    }
    let mut results: Vec<Option<Result<DecisionsResponse, String>>> =
        (0..aliases.len()).map(|_| None).collect();
    while let Some(joined) = set.join_next().await {
        if let Ok((i, r)) = joined {
            results[i] = Some(r);
        }
    }
    Some(
        aliases
            .into_iter()
            .zip(results)
            .map(|(alias, r)| {
                let r = r.unwrap_or_else(|| Err("the read ended without an answer".to_string()));
                (alias, r)
            })
            .collect(),
    )
}

/// The plain lines of the answers of several backends, in config order: each record as [`lines`] writes it with ` on <alias>` after the run
/// id, a blank line between records, and the line about runs left out when a backend's answer says so or a backend gave no answer
/// (`unread`, as `--json` says `partial`); standard error names each backend that gave none.
pub fn lines_of_backends(
    answers: &[(String, DecisionsResponse)],
    unread: &[(String, String)],
) -> Vec<String> {
    let mut out = Vec::new();
    for (alias, answer) in answers {
        for row in &answer.decisions {
            if !out.is_empty() {
                out.push(String::new());
            }
            let one = DecisionsResponse {
                decisions: vec![row.clone()],
                partial: false,
            };
            let mut block = lines(&one);
            if let Some(head) = block.first_mut() {
                *head = format!(
                    "run {} on {}  {}",
                    plain(&row.run_id),
                    plain(alias),
                    plain(&row.path)
                );
            }
            out.extend(block);
        }
    }
    if out.is_empty() {
        out.push("no open decisions in your runs".to_string());
    }
    if answers.iter().any(|(_, a)| a.partial) || !unread.is_empty() {
        out.push(
            "some runs could not be read or were left out: ask again for the rest".to_string(),
        );
    }
    out
}

/// The Markdown of `--download` over several backends: the title and every record's section as [`markdown`] writes them, in config order,
/// each section with a `- Backend:` line after its run, written with the record itself (never found again in the rendered text); then the
/// line about runs left out and one sentence for each backend that gave no answer.
pub fn markdown_of_backends(
    answers: &[(String, DecisionsResponse)],
    unread: &[(String, String)],
) -> String {
    let mut o = String::from("# Open decisions\n");
    if answers.iter().all(|(_, a)| a.decisions.is_empty()) {
        o.push_str("\nNo open decisions in your runs.\n");
    }
    for (alias, answer) in answers {
        for row in &answer.decisions {
            section(&mut o, row, Some(alias));
        }
    }
    if answers.iter().any(|(_, a)| a.partial) || !unread.is_empty() {
        o.push_str("\nSome runs could not be read or were left out.\n");
    }
    for (alias, why) in unread {
        o.push_str(&format!(
            "\nThe decisions of the backend `{}` could not be read: {}\n",
            plain(alias),
            plain(why)
        ));
    }
    o
}

/// The JSON of several backends: `decisions` with a `backend` member on each record, in config order; `partial` when a backend's answer
/// left rows out or a backend gave no answer; `unread`, one `{backend, reason}` for each backend that gave none.
pub fn json_of_backends(
    answers: &[(String, DecisionsResponse)],
    unread: &[(String, String)],
) -> serde_json::Value {
    let decisions: Vec<serde_json::Value> = answers
        .iter()
        .flat_map(|(alias, a)| {
            a.decisions.iter().map(move |row| {
                let mut v = serde_json::to_value(row).unwrap_or_default();
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("backend".into(), serde_json::json!(alias));
                }
                v
            })
        })
        .collect();
    let mut body = serde_json::json!({ "decisions": decisions });
    if let Some(obj) = body.as_object_mut() {
        if answers.iter().any(|(_, a)| a.partial) || !unread.is_empty() {
            obj.insert("partial".into(), serde_json::json!(true));
        }
        if !unread.is_empty() {
            let list: Vec<serde_json::Value> = unread
                .iter()
                .map(|(alias, why)| serde_json::json!({"backend": alias, "reason": why}))
                .collect();
            obj.insert("unread".into(), serde_json::json!(list));
        }
    }
    body
}

/// The command with several backends: the decisions of every backend that answered, then one line on standard error for each that did not.
/// Exit 1 when a backend could not be read, the code the command gives when its one backend cannot be read, so a script never takes a list
/// with a backend missing for a whole one; 0 when every backend answered.
fn run_on_backends(
    each: Vec<BackendDecisions>,
    download: Option<&str>,
    json: bool,
    out: &Output,
) -> i32 {
    let mut answers: Vec<(String, DecisionsResponse)> = Vec::new();
    let mut unread: Vec<(String, String)> = Vec::new();
    for (alias, r) in each {
        match r {
            Ok(a) => answers.push((alias, a)),
            Err(why) => unread.push((alias, why)),
        }
    }
    if !answers.is_empty() {
        if let Some(file) = download
            && let Err(e) = std::fs::write(file, markdown_of_backends(&answers, &unread))
        {
            return fail(out, format!("{file}: {e}"));
        }
        if json {
            out.out_line(json_of_backends(&answers, &unread));
        } else if let Some(file) = download {
            let n: usize = answers.iter().map(|(_, a)| a.decisions.len()).sum();
            out.out_line(format!(
                "wrote {n} open decision(s) to {}",
                sanitize_line(file)
            ));
        } else {
            for line in lines_of_backends(&answers, &unread) {
                out.out_line(line);
            }
        }
    }
    for (alias, why) in &unread {
        out.err_line(format!(
            "{}: its decisions could not be read: {}",
            sanitize_line(alias),
            sanitize_line(why)
        ));
    }
    // Issue 1367: no backend answered, so no list was printed; under --json the error is one JSON object on standard output whose message is
    // the lines above, joined with `; `. A list with a backend missing is the answer itself (its `partial` and `unread` say so) and gets no
    // second object.
    if answers.is_empty() && !unread.is_empty() {
        let said: Vec<String> = unread
            .iter()
            .map(|(alias, why)| {
                format!(
                    "{}: its decisions could not be read: {}",
                    sanitize_line(alias),
                    sanitize_line(why)
                )
            })
            .collect();
        crate::json_error::write(out, &JsonError::error(said.join("; ")));
    }
    i32::from(!unread.is_empty())
}

/// Runs the command. With two backends or more and no `--backend`, every backend is read ([`every_backend`]); otherwise the one read of
/// before, with the bytes of before.
pub async fn run<P: ControlPlane>(
    api: &Api<P>,
    download: Option<&str>,
    json: bool,
    out: &Output,
) -> i32 {
    if let Some(each) = every_backend(api).await {
        return run_on_backends(each, download, json, out);
    }
    let answer = match api.list_decisions().await {
        Ok(a) => a,
        Err(e) if route_missing(&e) => {
            return fail_with(out, JsonError::predates_route(&e, PREDATES), PREDATES);
        }
        Err(e) => {
            let words = format!("GET /v1/decisions: {e}");
            return fail_with(out, JsonError::refused(&e, &words), words);
        }
    };
    if let Some(file) = download {
        // One file and nothing else; an existing file is replaced, as a download names a file of the user's choosing.
        if let Err(e) = std::fs::write(file, markdown(&answer)) {
            return fail(out, format!("{file}: {e}"));
        }
    }
    if json {
        match serde_json::to_string(&answer) {
            Ok(line) => out.out_line(line),
            Err(e) => return fail(out, e),
        }
    } else if let Some(file) = download {
        out.out_line(format!(
            "wrote {} open decision(s) to {}",
            answer.decisions.len(),
            sanitize_line(file)
        ));
    } else {
        for line in lines(&answer) {
            out.out_line(line);
        }
    }
    0
}

/// An error: `ham: <msg>` on standard error and exit 1; under `--json` also the object of [`crate::json_error`] (issue 1367), with the
/// code `error`.
fn fail(out: &Output, msg: impl std::fmt::Display) -> i32 {
    fail_with(out, JsonError::error(&msg), msg)
}

/// [`fail`] whose object under `--json` is `json`.
fn fail_with(out: &Output, json: JsonError, msg: impl std::fmt::Display) -> i32 {
    out.err_line(format!("ham: {msg}"));
    crate::json_error::write(out, &json);
    1
}
