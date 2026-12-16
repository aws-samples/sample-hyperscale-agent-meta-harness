//! The engine's earlier messages for the plan's record (issue 1344). A last message can point back to an earlier one ("the finding table
//! in my previous message"), and the summary keeps only the last message and the message before the review round. `plan-delivery`
//! therefore reads the engine's messages from the run's stored conversation (the transcript prefix the chat index reads,
//! `runs/<run>/agents/direct/turns/1/transcript/`) and writes them into `evidence/direct.json` as `earlierMessages`, which the packager
//! quotes in EVIDENCE.md. They never enter the plan's answer or the package request, which ride in the Step Functions state.
//!
//! The prefix is one the engine can write, so the reader follows the rules of [`crate::index`] and reuses its helpers: it lists with
//! sizes ([`index::list_chunks`]), never fetches an object over 1 MiB and decodes with the whole-chunk checks ([`index::read_chunk`]),
//! reads at most [`index::MAX_CHUNK_READS`] chunks inside [`index::READ_BUDGET`] and the whole step inside [`index::TOTAL_BUDGET`], and
//! marks the read partial for a missing chunk number, an unreadable chunk, a record number that skips (inside a chunk or from one chunk
//! to the next) or a `gap` record; each of these also ends the message in progress there. A message is rebuilt the way agentd's collector builds the final message: the text of the
//! `agent_message_chunk` records since the last `tool_call` or `prompt` record, its fragments joined, control characters removed
//! (`agentd::direct::classify::clean_message`) and passed through the shared redaction function. Blank messages and the messages the record
//! already quotes (the last message and the message before the review round, compared after the same cleaning; a message over the bound by
//! the last [`MAX_CLINE_MESSAGE_CHARS`] characters of its cleaned text, cut before the redaction, as agentd cuts it) are left out. The rest are
//! kept newest first while they fit in [`MAX_CLINE_MESSAGE_CHARS`] characters together and [`MAX_EARLIER_JSON_BYTES`] of JSON text; the
//! first that does not fit and every older one are cut and counted.
//!
//! A failure or a time-out never fails or delays the plan past the budget: the member then says the read failed. Each call writes one log
//! line with the run id, an outcome word and counts, never text from the conversation.

use crate::index::{self, IndexLimits};
use crate::ops::Deps;
use crate::ports::{Blobs, Res, Store};
use agentd::direct::classify::clean_message;
use ham_core::transcript::{Chunk, Dir, Edge, boundary_hole, chunk_edge, record_hole_before};
use harness_core::refusal::redact;
use harness_protocol::api::internal::TurnCompleteRequest;
use harness_protocol::direct::{DirectSummary, MAX_CLINE_MESSAGE_CHARS, json_len};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Instant;

/// The most bytes of JSON text the kept messages take in the plan's record, beside the character bound: the readers of the record take at
/// most 2 MiB of it, which holds a summary of at most 1 MiB and a prompt of at most 256 KiB (`text::OBJECTIVE_RECORD_MAX_BYTES`) as well.
pub const MAX_EARLIER_JSON_BYTES: usize = 256 * 1024;

/// What one kept message adds to the record beside its own escaped text, as `plan-delivery` writes the record (`to_vec_pretty`): its
/// two quotes, the comma and newline after the element before it, and the six spaces of indent of an element of `messages` inside
/// `earlierMessages`.
const ELEMENT_OVERHEAD_BYTES: usize = 10;

/// `earlierMessages` of `evidence/direct.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EarlierMessages {
    /// The kept messages, oldest first, cleaned and redacted.
    pub messages: Vec<String>,
    /// How many older messages did not fit and were left out (of the part of the conversation that was read).
    pub cut: u64,
    /// Whether the stored conversation was read whole.
    pub read: EarlierRead,
}

/// How much of the stored conversation was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EarlierRead {
    /// Every chunk, with no hole.
    Whole,
    /// Some of it could not be read: a hole, an unreadable chunk, a record the writer shed, or a limit that ended the reads.
    Partial,
    /// Nothing could be read: a failed call or the time limit.
    Failed,
}

impl EarlierRead {
    fn word(self) -> &'static str {
        match self {
            EarlierRead::Whole => "whole",
            EarlierRead::Partial => "partial",
            EarlierRead::Failed => "failed",
        }
    }
}

/// The text `s` as this module compares it: control characters removed, redacted, trimmed.
fn normal(s: &str) -> String {
    redact(&clean_message(s)).trim().to_string()
}

/// The messages the walk has finished, newest first, and what it keeps of them.
struct Gather {
    /// The messages the record already quotes, each matched at most once (a later message with the same words is the engine's own).
    quoted: Vec<(String, bool)>,
    kept: Vec<String>,
    kept_chars: usize,
    kept_json: usize,
    /// Once a message did not fit, it and every older message are only counted.
    full: bool,
    cut: u64,
    /// The fragments of the message the walk is inside, newest first, each with its control characters removed (`clean_message`, which
    /// drops characters one by one, so cleaning each fragment is cleaning the message), at most the bound plus one cleaned character of
    /// its end.
    pending: Vec<String>,
    pending_chars: usize,
    /// The message in progress is longer than the bound.
    pending_over: bool,
}

impl Gather {
    fn new(quoted: &[&str]) -> Self {
        Gather {
            quoted: quoted
                .iter()
                .map(|q| normal(q))
                .filter(|q| !q.is_empty())
                .map(|q| (q, false))
                .collect(),
            kept: Vec::new(),
            kept_chars: 0,
            kept_json: 0,
            full: false,
            cut: 0,
            pending: Vec::new(),
            pending_chars: 0,
            pending_over: false,
        }
    }

    /// A fragment of the message in progress, met before the fragments that precede it. It is held cleaned: agentd keeps the last
    /// [`MAX_CLINE_MESSAGE_CHARS`] characters of the cleaned message, so the bound is counted in cleaned characters and control
    /// characters in the raw tail take no room of it.
    fn fragment(&mut self, text: &str) {
        if self.pending_over || text.is_empty() {
            return;
        }
        let text = clean_message(text);
        let text = text.as_str();
        let room = MAX_CLINE_MESSAGE_CHARS + 1 - self.pending_chars;
        let n = text.chars().count();
        if n <= room {
            self.pending.push(text.to_string());
            self.pending_chars += n;
        } else {
            // Only the end of the message is held: it is too long to be kept and is compared by its end alone.
            let skip = n - room;
            self.pending.push(text.chars().skip(skip).collect());
            self.pending_chars += room;
            self.pending_over = true;
        }
    }

    /// The message in progress ends here (a tool call, a prompt, a hole or the start of the conversation).
    fn end(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let joined: String = self.pending.iter().rev().map(String::as_str).collect();
        let over = self.pending_over;
        self.pending.clear();
        self.pending_chars = 0;
        self.pending_over = false;
        // The fragments are clean already; the message is redacted whole, so a value split over two fragments is found.
        let text = redact(&joined);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        // The summary holds the last characters of the cleaned message when it is longer than the bound, so a long message is compared
        // by its end: the same last characters of the cleaned text, cut before the redaction, which can change how many there are, and
        // then redacted as the quoted message is ([`normal`]). The held text is at most the bound plus one cleaned character, so a
        // message over the bound is one whose held text passes it.
        let over = over || joined.chars().count() > MAX_CLINE_MESSAGE_CHARS;
        let compared = if over {
            let n = joined.chars().count();
            let end: String = joined
                .chars()
                .skip(n.saturating_sub(MAX_CLINE_MESSAGE_CHARS))
                .collect();
            redact(&end).trim().to_string()
        } else {
            trimmed.to_string()
        };
        if let Some(q) = self
            .quoted
            .iter_mut()
            .find(|(q, used)| !*used && *q == compared)
        {
            q.1 = true;
            return;
        }
        let chars = text.chars().count();
        let bytes = json_len(&text) + ELEMENT_OVERHEAD_BYTES;
        if !self.full
            && !over
            && self.kept_chars + chars <= MAX_CLINE_MESSAGE_CHARS
            && self.kept_json + bytes <= MAX_EARLIER_JSON_BYTES
        {
            self.kept_chars += chars;
            self.kept_json += bytes;
            self.kept.push(text);
        } else {
            self.full = true;
            self.cut += 1;
        }
    }

    /// The records of one chunk, newest first. Returns whether the chunk holds a `gap` record (records the writer shed). A record number
    /// that skips with no `gap` record to say why (the rule of `ham_core::transcript::record_hole_in`: after the last record the header
    /// claims, between two records, or before the first one) ends the message in progress there, as a chunk number that skips does: the
    /// records lost there may hold the tool call or prompt between two messages.
    fn chunk(&mut self, chunk: &Chunk) -> bool {
        let mut shed = false;
        if chunk
            .records
            .last()
            .is_some_and(|r| r.kind != "gap" && r.n < chunk.header.last_rec)
        {
            self.end();
        }
        for (i, rec) in chunk.records.iter().enumerate().rev() {
            // The number this record should have after the one before it (or the header's first number for the first record).
            let (expected, after_gap) = match i.checked_sub(1).map(|j| &chunk.records[j]) {
                Some(before) => (before.n.checked_add(1), before.kind == "gap"),
                None => (Some(chunk.header.first_rec), false),
            };
            let hole_before =
                expected.is_some_and(|e| rec.n > e) && rec.kind != "gap" && !after_gap;
            // The outer kind and the payload's own update word must agree, as for the index; a record that contradicts itself is skipped. A
            // hole right before it still ends the message in progress, as before any other record.
            if let Some(inner) = rec.data.get("sessionUpdate").and_then(Value::as_str)
                && inner != rec.kind
            {
                if hole_before {
                    self.end();
                }
                continue;
            }
            match (rec.kind.as_str(), rec.dir) {
                ("agent_message_chunk", Dir::In) => {
                    if let Some(t) = message_text(&rec.data) {
                        self.fragment(t);
                    }
                }
                ("tool_call", Dir::In) | ("prompt", Dir::Out) => self.end(),
                ("gap", _) => {
                    shed = true;
                    self.end();
                }
                _ => {}
            }
            if hole_before {
                self.end();
            }
        }
        shed
    }
}

/// The text of a message fragment: `content.text` of a text block (or of a block that names no type).
fn message_text(data: &Value) -> Option<&str> {
    let content = data.get("content")?;
    match content.get("type").and_then(Value::as_str) {
        Some("text") | None => content.get("text").and_then(Value::as_str),
        Some(_) => None,
    }
}

/// What one read found, for the record and the log line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// `None`: nothing to add to the record (no stored conversation, or none but the messages the record quotes).
    pub earlier: Option<EarlierMessages>,
    pub chunks_read: usize,
}

/// Reads the engine's earlier messages of `run_id`; `quoted` are the messages the record already quotes. Errors are the store's or the
/// bucket's; [`best_effort`] turns them into a failed read.
pub async fn read_earlier<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    quoted: &[&str],
    limits: &IndexLimits,
) -> Res<Found>
where
    S: Store,
    B: Blobs,
{
    let none = Found {
        earlier: None,
        chunks_read: 0,
    };
    if !deps.store.transcript_supported(run_id).await? {
        return Ok(none);
    }
    let (chunks, mut all_read) = index::list_chunks(deps, run_id, limits).await?;
    if chunks.is_empty() && all_read {
        return Ok(none);
    }
    let mut gather = Gather::new(quoted);
    let started = Instant::now();
    let mut reads = 0usize;
    let mut hi = chunks.len();
    let mut newer: Option<u64> = None;
    // The edge of the chunk read just before (the next newer one), while it was read whole.
    let mut newer_edge: Option<Edge> = None;
    let mut edges: Vec<Edge> = Vec::new();
    while hi > 0 && reads < limits.max_reads && started.elapsed() < limits.read_budget {
        hi -= 1;
        let (seq, key, size) = (chunks[hi].0, chunks[hi].1.as_str(), chunks[hi].2);
        // A chunk number that skips is a hole: the message after it starts there.
        if newer.is_some_and(|n| n != seq.saturating_add(1)) {
            gather.end();
        }
        newer = Some(seq);
        reads += 1;
        match index::read_chunk(deps, seq, key, size).await {
            Some(chunk) => {
                all_read &= record_hole_before(&chunk, None).is_none();
                let edge = chunk_edge(&chunk);
                // Record numbers that skip from this chunk to the next newer one end the message in progress there.
                if let (Some(e), Some(n)) = (&edge, &newer_edge)
                    && n.seq == e.seq.saturating_add(1)
                    && boundary_hole(e, n)
                {
                    gather.end();
                }
                newer_edge.clone_from(&edge);
                edges.extend(edge);
                if gather.chunk(&chunk) {
                    all_read = false;
                }
            }
            None => {
                all_read = false;
                newer_edge = None;
                gather.end();
            }
        }
    }
    if hi > 0 {
        // Older chunks were never read.
        all_read = false;
    }
    // The oldest message read ends at the start of what was read.
    gather.end();
    // Record numbers that skip from one chunk to the next, with nothing to say why, are a loss the chunk numbers do not show.
    edges.reverse();
    if edges
        .windows(2)
        .any(|w| w[1].seq == w[0].seq + 1 && boundary_hole(&w[0], &w[1]))
    {
        all_read = false;
    }
    let Gather { mut kept, cut, .. } = gather;
    if kept.is_empty() && cut == 0 && all_read {
        return Ok(Found {
            earlier: None,
            chunks_read: reads,
        });
    }
    kept.reverse();
    Ok(Found {
        earlier: Some(EarlierMessages {
            messages: kept,
            cut,
            read: if all_read {
                EarlierRead::Whole
            } else {
                EarlierRead::Partial
            },
        }),
        chunks_read: reads,
    })
}

/// The messages the plan's record quotes already: the summary's last message and message before the review round, else the turn's
/// message (what the package's evidence quotes for a run without a summary).
pub fn quoted<'a>(
    summary: Option<&'a DirectSummary>,
    turn: Option<&'a TurnCompleteRequest>,
) -> Vec<&'a str> {
    match summary {
        Some(s) => [&s.cline_message, &s.message_before_review]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect(),
        None => turn
            .and_then(|t| t.summary.as_deref())
            .into_iter()
            .collect(),
    }
}

/// Runs [`read_earlier`] inside [`index::TOTAL_BUDGET`] and writes one log line. It never fails: a call that fails or runs out of time
/// gives a member that says the read failed, with no message.
pub async fn best_effort<S, T, M, R, B, P>(
    deps: &Deps<S, T, M, R, B, P>,
    run_id: &str,
    quoted: &[&str],
) -> Option<EarlierMessages>
where
    S: Store,
    B: Blobs,
{
    let result = tokio::time::timeout(
        index::TOTAL_BUDGET,
        read_earlier(deps, run_id, quoted, &IndexLimits::default()),
    )
    .await;
    let failed = EarlierMessages {
        messages: Vec::new(),
        cut: 0,
        read: EarlierRead::Failed,
    };
    let (earlier, reason, chunks_read) = match result {
        Ok(Ok(f)) => (f.earlier, None, f.chunks_read),
        Ok(Err(e)) => (Some(failed), Some(e.error_type()), 0),
        Err(_) => (Some(failed), Some("timeout"), 0),
    };
    println!(
        "{}",
        log_line(run_id, earlier.as_ref(), reason, chunks_read)
    );
    earlier
}

/// One JSON log line: the run, a bounded outcome word and counts; no text from the conversation.
pub fn log_line(
    run_id: &str,
    earlier: Option<&EarlierMessages>,
    reason: Option<&str>,
    chunks_read: usize,
) -> String {
    let outcome = earlier.map_or("none", |e| e.read.word());
    json!({
        "function": "run-session", "op": "earlier-messages", "runId": run_id, "outcome": outcome, "reason": reason,
        "kept": earlier.map_or(0, |e| e.messages.len()), "cut": earlier.map_or(0, |e| e.cut), "chunksRead": chunks_read,
    })
    .to_string()
}
