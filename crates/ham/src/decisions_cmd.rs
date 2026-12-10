//! `ham decisions [--json] [--download <file>]` (issue 1262): the open decision records of the user's runs, as `GET /v1/decisions` answers
//! them (needed-by time first, then the run, then the path). Each row names the run, the question, the pick, the needed-by time, what the
//! run does without an answer and how to answer: `ham say <runId> '<text>'` for a run that works, `ham continue <runId> '<text>'` for one
//! that ended (a run without a live session refuses a message). Every text of a record is the engine's: it is printed through
//! `ham_core::sanitize`, no link is made of it and no label or state is derived from it. `--download <file>` writes every row to one
//! Markdown file and writes nothing else (root invariant 5). A stage that predates the route (404 `no such route`) gets one sentence
//! that names `ham update`.

use crate::api::{Api, ApiError};
use crate::http::ControlPlane;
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
        o.push_str(&format!("\n## {}\n\n", plain(&row.question)));
        o.push_str(&format!("- Run: `{}`\n", plain(&row.run_id)));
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
    if answer.partial {
        o.push_str("\nSome runs could not be read or were left out.\n");
    }
    o
}

/// Whether the stage answered as one that predates the route: 404 `not-found` with "no such route", as the handler answers a path it does
/// not know.
pub fn route_missing(e: &ApiError) -> bool {
    crate::api::check_route_missing(e)
}

/// Runs the command.
pub async fn run<P: ControlPlane>(
    api: &Api<P>,
    download: Option<&str>,
    json: bool,
    out: &Output,
) -> i32 {
    let answer = match api.list_decisions().await {
        Ok(a) => a,
        Err(e) if route_missing(&e) => return fail(out, PREDATES),
        Err(e) => return fail(out, format!("GET /v1/decisions: {e}")),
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

fn fail(out: &Output, msg: impl std::fmt::Display) -> i32 {
    out.err_line(format!("ham: {msg}"));
    1
}
