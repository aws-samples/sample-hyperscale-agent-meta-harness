//! `ham decisions [--all] [--json] [--download <file>]` (issue 1262): the open decision records of the user's runs, as `GET /v1/decisions` answers
//! them (needed-by time first, then the run, then the path). Each row names the run, the question, the pick, the needed-by time, what the
//! run does without an answer and how to answer: `ham say <runId> '<text>'` for a run that works, `ham continue <runId> '<text>'` for one
//! that ended (a run without a live session refuses a message). Every text of a record is the engine's: it is printed through
//! `ham_core::sanitize`, no link is made of it and no label or state is derived from it. `--download <file>` writes the list to one
//! Markdown file and writes nothing else (root invariant 5). A stage that predates the route (404 `no such route`) gets one sentence
//! that names `ham update`.
//!
//! Issue 1542: without `--all` the list holds what can still be acted on (`ham_core::decisions::keep_actionable`, judged against the run
//! list) and one line counts the rest (`notListed` in `--json`).
//!
//! With two backends or more and no `--backend` (issue 1263, the fan-out of issue 1262), every backend is read at once, each through an `Api`
//! aimed at it; each record names its backend (` on <alias>` after the run id, a `backend` member in `--json`, a `- Backend:` line in the
//! file), in config order, and each backend that could not be read gets one line on standard error while the others are still listed. The
//! command then exits 1, as it does when its one backend cannot be read. With one backend, or `--backend`, no backend is named.

use crate::api::{Api, ApiError};
use crate::http::{ControlPlane, TransportError};
use crate::json_error::JsonError;
use crate::output::Output;
use ham_core::decisions::keep_actionable;
use ham_core::sanitize::sanitize_line;
use harness_protocol::decisions::{DecisionRow, DecisionsResponse};
use harness_protocol::goal::GoalStatus;
use std::time::Duration;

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

/// The lists to print: each backend's alias (`None` with one backend) with its decisions, in config order; the backends that gave none, with
/// why; and how many open decisions are not listed.
#[derive(Default)]
struct Lists {
    answers: Vec<(Option<String>, DecisionsResponse)>,
    unread: Vec<(String, String)>,
    rest: usize,
}

impl Lists {
    fn rows(&self) -> impl Iterator<Item = (Option<&str>, &DecisionRow)> {
        self.answers
            .iter()
            .flat_map(|(alias, a)| a.decisions.iter().map(move |row| (alias.as_deref(), row)))
    }

    fn none_open(&self) -> bool {
        self.rest == 0 && self.rows().next().is_none()
    }

    fn partial(&self) -> bool {
        !self.unread.is_empty() || self.answers.iter().any(|(_, a)| a.partial)
    }

    /// The line that counts what is not listed.
    fn rest_line(&self) -> Option<String> {
        (self.rest > 0).then(|| format!("{} open decision(s) not listed (a newer run followed, or the run ended too long ago): ham decisions --all lists them", self.rest))
    }

    /// One line on standard error for each backend that gave no list.
    fn unread_lines(&self) -> Vec<String> {
        self.unread
            .iter()
            .map(|(alias, why)| {
                format!(
                    "{}: its decisions could not be read: {}",
                    plain(alias),
                    plain(why)
                )
            })
            .collect()
    }
}

/// The plain lines: one block per record, a blank line between them, then whether runs were left out and how many decisions are not listed.
fn lines(lists: &Lists) -> Vec<String> {
    let mut out = Vec::new();
    if lists.none_open() {
        out.push("no open decisions in your runs".to_string());
    }
    for (i, (alias, row)) in lists.rows().enumerate() {
        if i > 0 {
            out.push(String::new());
        }
        let on = alias.map_or(String::new(), |a| format!(" on {}", plain(a)));
        out.push(format!(
            "run {}{on}  {}",
            plain(&row.run_id),
            plain(&row.path)
        ));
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
    if lists.partial() {
        out.push(
            "some runs could not be read or were left out: ask again for the rest".to_string(),
        );
    }
    out.extend(lists.rest_line());
    out
}

/// The Markdown file of `--download`: a title, one section per record, then the lines under the list and one sentence for each backend
/// that gave no answer.
fn markdown(lists: &Lists) -> String {
    let mut o = String::from("# Open decisions\n");
    if lists.none_open() {
        o.push_str("\nNo open decisions in your runs.\n");
    }
    for (alias, row) in lists.rows() {
        section(&mut o, row, alias);
    }
    if lists.partial() {
        o.push_str("\nSome runs could not be read or were left out.\n");
    }
    for (alias, why) in &lists.unread {
        o.push_str(&format!(
            "\nThe decisions of the backend `{}` could not be read: {}\n",
            plain(alias),
            plain(why)
        ));
    }
    if let Some(line) = lists.rest_line() {
        o.push_str(&format!("\n{line}\n"));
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

/// The decisions of the one backend `api` is aimed at and how many are not listed, or the path of the read that failed and why. `days` is
/// `ui.decisions_days`; `None` (`--all`) lists every decision and reads no run list. Each page has `page_limit`.
async fn read<P: ControlPlane>(
    api: &Api<P>,
    page_limit: Duration,
    days: Option<u32>,
) -> Result<(DecisionsResponse, usize), (&'static str, ApiError)> {
    let mut answer = api
        .list_decisions(page_limit)
        .await
        .map_err(|e| ("/v1/decisions", e))?;
    let Some(days) = days.filter(|_| !answer.decisions.is_empty()) else {
        return Ok((answer, 0));
    };
    let runs = api
        .run_rows_within(page_limit)
        .await
        .map_err(|e| ("/v1/runs", e))?;
    let now = i64::try_from(crate::doctor::unix_now()).unwrap_or(i64::MAX);
    let rest = keep_actionable(&mut answer.decisions, &runs, now, days);
    Ok((answer, rest))
}

/// Issue 1263 (issue 1262 over several backends): [`read`] of every backend at once, in config order, each through an `Api`
/// aimed at that backend ([`Api::on`]) with the deadline of a read the person asked for (`api_multi::MANUAL_DEADLINE`) for each page, as
/// `ham runs` gives it, and the two tries of a list read. `None` when this Api names a backend (`--backend`) or the client
/// has one: the caller sends the one read of before.
async fn every_backend<P: ControlPlane>(api: &Api<P>, days: Option<u32>) -> Option<Lists> {
    let aliases = api.multi_aliases()?;
    api.plane.retry_down();
    let page_limit = api.list_deadlines.1;
    let mut set = tokio::task::JoinSet::new();
    for (i, alias) in aliases.iter().cloned().enumerate() {
        let one = api.on(&alias).with_retry(crate::api::Retry {
            attempts: 2,
            base: Duration::from_millis(200),
        });
        set.spawn(async move {
            let r = read(&one, page_limit, days)
                .await
                .map_err(|(_, e)| match e {
                    ApiError::Transport(TransportError::Timeout(why)) => {
                        one.plane.note_slow(&alias);
                        why
                    }
                    e if route_missing(&e) => PREDATES.to_string(),
                    e => e.to_string(),
                });
            (i, r)
        });
    }
    let mut results: Vec<_> = aliases.iter().map(|_| None).collect();
    while let Some(joined) = set.join_next().await {
        if let Ok((i, r)) = joined {
            results[i] = Some(r);
        }
    }
    let mut lists = Lists::default();
    for (alias, r) in aliases.into_iter().zip(results) {
        match r.unwrap_or_else(|| Err("the read ended without an answer".to_string())) {
            Ok((answer, rest)) => {
                lists.answers.push((Some(alias), answer));
                lists.rest += rest;
            }
            Err(why) => lists.unread.push((alias, why)),
        }
    }
    Some(lists)
}

/// The JSON: `decisions`, each record with a `backend` member when there are several; `partial` when a backend's answer left rows out or a
/// backend gave no answer; `unread`, one `{backend, reason}` for each backend that gave none; `notListed`, the count of the rest. The last
/// three are left out when there is nothing to say.
fn json_of(lists: &Lists) -> serde_json::Value {
    let decisions: Vec<serde_json::Value> = lists
        .rows()
        .map(|(alias, row)| {
            let mut v = serde_json::json!(row);
            if let Some(alias) = alias {
                v["backend"] = alias.into();
            }
            v
        })
        .collect();
    let mut body = serde_json::json!({ "decisions": decisions });
    if lists.partial() {
        body["partial"] = true.into();
    }
    if !lists.unread.is_empty() {
        body["unread"] = lists
            .unread
            .iter()
            .map(|(alias, why)| serde_json::json!({"backend": alias, "reason": why}))
            .collect();
    }
    if lists.rest > 0 {
        body["notListed"] = lists.rest.into();
    }
    body
}

/// Runs the command. With two backends or more and no `--backend`, every backend is read ([`every_backend`]), otherwise the one. Exit 1 when
/// a backend could not be read, so a script never takes a list with a backend missing for a whole one; 0 when every backend answered.
pub async fn run<P: ControlPlane>(
    api: &Api<P>,
    days: Option<u32>,
    download: Option<&str>,
    json: bool,
    out: &Output,
) -> i32 {
    let lists = match every_backend(api, days).await {
        Some(lists) => lists,
        None => match read(api, Duration::MAX, days).await {
            Ok((answer, rest)) => Lists {
                answers: vec![(None, answer)],
                rest,
                ..Lists::default()
            },
            Err((_, e)) if route_missing(&e) => {
                return fail_with(out, JsonError::predates_route(&e, PREDATES), PREDATES);
            }
            Err((path, e)) => {
                let words = format!("GET {path}: {e}");
                return fail_with(out, JsonError::refused(&e, &words), words);
            }
        },
    };
    let unread = lists.unread_lines();
    if !lists.answers.is_empty() {
        // One file and nothing else; an existing file is replaced, as a download names a file of the user's choosing.
        if let Some(file) = download
            && let Err(e) = std::fs::write(file, markdown(&lists))
        {
            return fail(out, format!("{file}: {e}"));
        }
        if json {
            out.out_line(json_of(&lists));
        } else if let Some(file) = download {
            out.out_line(format!(
                "wrote {} open decision(s) to {}",
                lists.rows().count(),
                plain(file)
            ));
        } else {
            for line in lines(&lists) {
                out.out_line(line);
            }
        }
    }
    for line in &unread {
        out.err_line(line);
    }
    // Issue 1367: no backend answered, so no list was printed; under --json the error is one JSON object on standard output whose message is
    // the lines above, joined with `; `. A list with a backend missing is the answer itself (its `partial` and `unread` say so) and gets no
    // second object.
    if lists.answers.is_empty() {
        crate::json_error::write(out, &JsonError::error(unread.join("; ")));
    }
    i32::from(!unread.is_empty())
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
