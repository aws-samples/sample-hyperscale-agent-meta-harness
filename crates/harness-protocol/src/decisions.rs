//! Issue 1262 (protocol 1.83.0): decisions raised ahead. A run whose work meets a choice only the user can make writes it as a file,
//! `.ham/decisions/<slug>.md` (the records folder of the run in place of `.ham`), and works on with its own pick. The grammar is the one of
//! step 10 of the lifecycle pack's delivery skill:
//!
//! ```text
//! Question: <one sentence>
//! Options:
//! - <option>: <what it changes>
//! Pick: <the option the run works on now>
//! Needed by: YYYY-MM-DDTHH:MMZ
//! Without an answer: <what the run does if no answer comes by then>
//! Answer: <the user's answer, added by the engine once it reached it>
//! ```
//!
//! Each named line starts at the beginning of its line; an option line starts with `- `. A record with an `Answer:` line is closed.
//!
//! How the stage learns them (`.ham/research/01-decision-source.md` of the change): agentd reads the folder at each turn end and at the
//! run's end and posts the files as one agent event, `decision.records` ([`DecisionRecordsPayload`]), only when the set changed.
//! worker-api keeps the newest set of a run in one item, [`DecisionsItem`] (`RUN#<run>` / `DECISIONS#<agent>`). `GET /v1/decisions` reads
//! that item for each of the caller's runs and answers the open records ([`DecisionsResponse`]). A record is the engine's text: it moves
//! no run, shows no link, makes no label and changes no status (root invariants 1 and 4).

use crate::common::parse_utc_unix;
use crate::goal::GoalStatus;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The folder of the records, relative to the records folder of the run (`.ham` unless the run's `records` file names another).
pub const DECISIONS_DIR: &str = "decisions";
/// The most records one event carries: the folder's first files in name order. Source: a list a person reads; each record names a choice
/// only the user can make, and a run with more than this asks to be steered, which is out of scope (issue 1262).
pub const MAX_RECORDS: usize = 16;
/// The most bytes of one record's text the event carries; a longer text is cut at a character boundary and ends with [`CUT_MARKER`].
/// Source: [`MAX_RECORDS`] records of this size with their paths and JSON escapes stay under [`MAX_PAYLOAD_BYTES`].
pub const MAX_RECORD_BYTES: usize = 768;
/// The most bytes of a record's path relative to the repository; a longer path is left out and counted.
pub const MAX_PATH_BYTES: usize = 128;
/// The bound of the compact JSON of a [`DecisionRecordsPayload`]: 15 KiB, under the 16 KiB inline limit of an event
/// ([`crate::envelope::MAX_INLINE_PAYLOAD_BYTES`]) with room for the envelope's own members.
pub const MAX_PAYLOAD_BYTES: usize = 15 * 1024;
/// What ends a record's text that was cut to [`MAX_RECORD_BYTES`].
pub const CUT_MARKER: &str = "\n[cut: the record is longer than the harness keeps]";
/// The most rows `GET /v1/decisions` answers; the answer says `partial` when it left rows out. Source: [`MAX_RECORDS`] for each of the
/// runs of about one page of the run list, which keeps an answer near 200 KB, far under the Lambda's 6 MB.
pub const MAX_ROWS: usize = 200;
/// The most pages of the caller's runs `GET /v1/decisions` reads (100 runs a page, `control_api::aws::RUNS_PAGE`); the answer says
/// `partial` when more were left.
pub const MAX_RUN_PAGES: usize = 10;

/// One file of the folder as agentd read it: its path relative to the repository and its text (cut to [`MAX_RECORD_BYTES`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DecisionFile {
    pub path: String,
    pub text: String,
    /// The text was longer and was cut; it ends with [`CUT_MARKER`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

/// The payload of `decision.records` (agent authority): every record of the folder at the moment agentd read it, in path order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DecisionRecordsPayload {
    pub records: Vec<DecisionFile>,
    /// Files of the folder left out by [`MAX_RECORDS`], [`MAX_PATH_BYTES`] or [`MAX_PAYLOAD_BYTES`].
    #[serde(default, skip_serializing_if = "is_zero")]
    pub omitted: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// `RUN#<runId>` / `DECISIONS#<agentId>`: the newest set of records an agent of the run posted, and the id of the event it came in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DecisionsItem {
    pub run_id: String,
    pub agent_id: String,
    pub event_id: String,
    pub records: DecisionRecordsPayload,
}

/// The sort key of a [`DecisionsItem`].
pub fn decisions_sk(agent_id: &str) -> String {
    format!("DECISIONS#{agent_id}")
}

/// One record as the parser reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Decision {
    pub question: String,
    pub options: Vec<String>,
    pub pick: String,
    /// The `Needed by:` value as written.
    pub needed_by: String,
    pub without_answer: String,
    /// The `Answer:` value; a record that has one is closed.
    pub answer: Option<String>,
}

impl Decision {
    /// No `Answer:` line yet.
    pub fn is_open(&self) -> bool {
        self.answer.is_none()
    }
}

/// A `Needed by:` value as Unix seconds: `YYYY-MM-DDTHH:MMZ` or `YYYY-MM-DDTHH:MM:SSZ` (UTC). `None` for anything else.
pub fn needed_by_unix(value: &str) -> Option<i64> {
    let v = value.trim();
    // `YYYY-MM-DDTHH:MMZ` is 17 characters; the seconds are added so that the one reader of UTC times reads it.
    if v.len() == 17 && v.ends_with('Z') {
        return parse_utc_unix(&format!("{}:00Z", &v[..16]));
    }
    if v.len() == 20 {
        return parse_utc_unix(v);
    }
    None
}

/// The value after `name` on `line`, when the line starts with it.
fn value_of<'a>(line: &'a str, name: &str) -> Option<&'a str> {
    line.strip_prefix(name).map(str::trim)
}

/// The record in `text`, read by the grammar of the module documentation. A line the grammar does not name is left out, so a record
/// that misses a line reads that line as empty and is still listed.
pub fn parse(text: &str) -> Decision {
    let mut d = Decision::default();
    let mut in_options = false;
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if let Some(v) = value_of(line, "Question:") {
            d.question = v.to_string();
        } else if let Some(v) = value_of(line, "Options:") {
            in_options = true;
            if !v.is_empty() {
                d.options.push(v.to_string());
            }
            continue;
        } else if let Some(v) = value_of(line, "Pick:") {
            d.pick = v.to_string();
        } else if let Some(v) = value_of(line, "Needed by:") {
            d.needed_by = v.to_string();
        } else if let Some(v) = value_of(line, "Without an answer:") {
            d.without_answer = v.to_string();
        } else if let Some(v) = value_of(line, "Answer:") {
            d.answer = Some(v.to_string());
        } else if in_options && let Some(v) = line.trim_start().strip_prefix("- ") {
            d.options.push(v.trim().to_string());
            continue;
        } else if in_options && line.trim().is_empty() {
            continue;
        }
        in_options = false;
    }
    d
}

/// `text` cut to at most `max` bytes at a character boundary.
fn cut_to(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// The payload of the files of the folder, `(path, bytes)` in any order: in path order, each text cut to [`MAX_RECORD_BYTES`] with
/// [`CUT_MARKER`], at most [`MAX_RECORDS`] records and [`MAX_PAYLOAD_BYTES`] in all; what is left out is counted in `omitted`. Bytes that
/// are not UTF-8 are read with the replacement character.
pub fn bounded(mut files: Vec<(String, Vec<u8>)>) -> DecisionRecordsPayload {
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = DecisionRecordsPayload::default();
    // The bytes of `{"records":[]}` and of the `omitted` member with a count of five digits, which the loop does not see.
    let mut size = r#"{"records":[],"omitted":99999}"#.len();
    for (path, bytes) in files {
        if out.records.len() == MAX_RECORDS || path.len() > MAX_PATH_BYTES {
            out.omitted += 1;
            continue;
        }
        let full = String::from_utf8_lossy(&bytes);
        let cut = full.len() > MAX_RECORD_BYTES;
        let text = if cut {
            format!("{}{CUT_MARKER}", cut_to(&full, MAX_RECORD_BYTES))
        } else {
            full.into_owned()
        };
        let file = DecisionFile { path, text, cut };
        let bytes = serde_json::to_vec(&file).map_or(usize::MAX, |v| v.len()) + 1;
        if size.saturating_add(bytes) > MAX_PAYLOAD_BYTES {
            out.omitted += 1;
            continue;
        }
        size += bytes;
        out.records.push(file);
    }
    out
}

/// One open record in the answer of `GET /v1/decisions`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DecisionRow {
    pub run_id: String,
    /// The status of the run when the stage answered: an `active` run takes the answer as a message.
    pub run_status: GoalStatus,
    pub path: String,
    pub question: String,
    pub options: Vec<String>,
    pub pick: String,
    pub needed_by: String,
    pub without_answer: String,
    /// The record was longer than the harness keeps and was cut.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

/// The answer of `GET /v1/decisions`: the open records of the caller's runs in [`sort_rows`] order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DecisionsResponse {
    pub decisions: Vec<DecisionRow>,
    /// Rows or runs were left out ([`MAX_ROWS`], [`MAX_RUN_PAGES`], a run whose records could not be read).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub partial: bool,
}

/// The rows of the open records of one run's stored set.
pub fn open_rows(
    run_id: &str,
    status: GoalStatus,
    set: &DecisionRecordsPayload,
) -> Vec<DecisionRow> {
    set.records
        .iter()
        .filter_map(|f| {
            let d = parse(&f.text);
            d.is_open().then(|| DecisionRow {
                run_id: run_id.to_string(),
                run_status: status,
                path: f.path.clone(),
                question: d.question,
                options: d.options,
                pick: d.pick,
                needed_by: d.needed_by,
                without_answer: d.without_answer,
                cut: f.cut,
            })
        })
        .collect()
}

/// The order of the list: a needed-by time the parser reads first, earliest first, then the run id, then the path; a record whose time
/// cannot be read comes after every timed one, in run id and path order.
pub fn sort_rows(rows: &mut [DecisionRow]) {
    rows.sort_by(|a, b| {
        let key = |r: &DecisionRow| {
            (
                needed_by_unix(&r.needed_by).map_or((1, 0), |t| (0, t)),
                r.run_id.clone(),
                r.path.clone(),
            )
        };
        key(a).cmp(&key(b))
    });
}
