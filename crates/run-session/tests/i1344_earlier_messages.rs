//! Issue 1344: a `ham continue` round's last message said that a finding table was "in my previous message", and the delivered
//! EVIDENCE.md kept only the last message and the message before the review round, so the table was lost. `plan-delivery` now reads the
//! engine's earlier messages from the run's stored conversation into the plan's record (`earlierMessages` of `evidence/direct.json`), with
//! the bounds and the hostile-input rules of the chat index, and the packager quotes them under "## <engine>'s earlier messages". Nothing of
//! it enters the plan's answer, which rides in the Step Functions state. A run with no stored conversation keeps the record of before.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::packager::{PackageRequest, PlanFacts, render_evidence_for};
use ham_core::transcript::{
    CHUNK_VERSION, Chunk, ChunkHeader, ChunkRecord, Dir, chunk_gzip_stored, chunk_key,
};
use harness_protocol::direct::{DirectOutcome, DirectSummary, MAX_CLINE_MESSAGE_CHARS, s3};
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

const INC: &str = "01K83DA0A0A0A0A0A0A0A0A0A0";
const LAST: &str =
    "Check 4: Done. The finding table in my previous message has one row per finding ID.";

/// Stored chunks: (number, object bytes).
type Chunks = Vec<(u64, Vec<u8>)>;

/// One record of the stored conversation.
enum Rec<'a> {
    /// A prompt agentd sent the engine.
    Prompt,
    /// A fragment of the engine's message, with its `messageId`.
    Text(&'a str, &'a str),
    /// A tool call.
    Tool,
    /// A record whose kind says a message fragment while its `sessionUpdate` says a tool call: a record that contradicts itself, which the
    /// reader skips.
    Contradicts,
}

fn record(n: u64, r: &Rec) -> ChunkRecord {
    let (dir, kind, data) = match r {
        Rec::Prompt => (
            Dir::Out,
            "prompt",
            json!({"id": n, "sessionId": "s1", "prompt": [{"type": "text", "text": "Go on."}]}),
        ),
        Rec::Text(id, text) => (
            Dir::In,
            "agent_message_chunk",
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}, "messageId": id}),
        ),
        Rec::Contradicts => (
            Dir::In,
            "agent_message_chunk",
            json!({"sessionUpdate": "tool_call", "toolCallId": format!("call-{n}"), "title": "Read file", "kind": "read", "status": "pending"}),
        ),
        Rec::Tool => (
            Dir::In,
            "tool_call",
            json!({"sessionUpdate": "tool_call", "toolCallId": format!("call-{n}"), "title": "Read file", "kind": "read", "status": "pending"}),
        ),
    };
    ChunkRecord {
        n,
        t: None,
        dir,
        kind: kind.into(),
        data,
    }
}

/// Chunk `seq` holding `recs`, numbered from `first`.
fn chunk(seq: u64, first: u64, recs: &[Rec]) -> Vec<u8> {
    let records: Vec<ChunkRecord> = recs
        .iter()
        .enumerate()
        .map(|(i, r)| record(first + i as u64, r))
        .collect();
    chunk_gzip_stored(&Chunk {
        header: ChunkHeader {
            v: CHUNK_VERSION,
            seq,
            incarnation: INC.into(),
            first_rec: first,
            last_rec: first + recs.len().saturating_sub(1) as u64,
            created_at: "2026-10-16T10:00:00.000Z".into(),
            engine: "cline".into(),
            protocol: "1.87.0".into(),
        },
        records,
    })
}

/// A repository run whose summary is `s`, whose image writes a transcript when `supported`, with `chunks` (number, bytes) stored.
fn world(s: DirectSummary, supported: bool, chunks: Vec<(u64, Vec<u8>)>) -> Mem {
    let mem = Mem::default();
    mem.seed(repo_target(), "Fix the findings of the review.", MODEL);
    mem.put_bundle();
    mem.put_summary(&s);
    *mem.0.transcript_supported.lock().unwrap() = supported;
    for (seq, bytes) in chunks {
        mem.put_blob(&chunk_key(RUN, seq), bytes);
    }
    mem
}

fn done(last: &str) -> DirectSummary {
    summary(DirectOutcome::ReportedDone, Some(last), true)
}

/// The plan's answer and the bytes of the plan's record.
async fn plan(mem: &Mem) -> (Value, Vec<u8>) {
    let op: Op = serde_json::from_value(
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .unwrap();
    let p = handle(&mem.deps(), &op).await.unwrap();
    (p, mem.blob(&s3::evidence_key(RUN)).unwrap())
}

fn json_of(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}

/// EVIDENCE.md as the packager renders it from the plan's package request and the plan's record.
fn evidence_md(p: &Value, record: &[u8]) -> String {
    let pkg: PackageRequest = serde_json::from_value(p["package"].clone()).unwrap();
    render_evidence_for(&pkg, None, None, &PlanFacts::from_record(record, RUN))
}

/// The section of `md` that starts at the heading of the earlier messages.
fn earlier_section(md: &str) -> &str {
    let at = md
        .find("## Cline's earlier messages")
        .unwrap_or_else(|| panic!("TRIGGER PRESENT: no section of earlier messages: {md}"));
    &md[at..]
}

/// The finding table of the issue: one row per finding ID.
fn table() -> String {
    let mut t = String::from("| Finding | Status |\n| --- | --- |\n");
    for i in 1..=47 {
        t.push_str(&format!("| F{i:02} | fixed in commit {i} |\n"));
    }
    t.trim_end().to_string()
}

/// A conversation in one chunk: a prompt, the table, a tool call, the last message.
fn table_conversation(t: &str) -> Vec<(u64, Vec<u8>)> {
    vec![(
        0,
        chunk(
            0,
            0,
            &[
                Rec::Prompt,
                Rec::Text("m1", "Here is the finding table:\n"),
                Rec::Text("m1", t),
                Rec::Tool,
                Rec::Text("m2", LAST),
            ],
        ),
    )]
}

#[tokio::test]
async fn i1344_a_last_message_that_points_back_gets_the_earlier_message_whole_in_the_record_and_evidence()
 {
    let t = table();
    let mem = world(done(LAST), true, table_conversation(&t));
    let (p, bytes) = plan(&mem).await;
    let record = json_of(&bytes);
    let whole = format!("Here is the finding table:\n{t}");
    assert_eq!(
        record["earlierMessages"]["messages"],
        json!([whole]),
        "TRIGGER PRESENT: the record holds no earlier message: {record:#}"
    );
    assert_eq!(record["earlierMessages"]["cut"], json!(0));
    assert_eq!(record["earlierMessages"]["read"], json!("whole"));
    let md = evidence_md(&p, &bytes);
    let section = earlier_section(&md);
    let last_at = md.find("## Cline's last message").unwrap();
    assert!(
        last_at < md.find("## Cline's earlier messages").unwrap(),
        "{md}"
    );
    assert!(
        section.contains("> | F47 | fixed in commit 47 |"),
        "{section}"
    );
    assert!(
        section.contains("> Here is the finding table:"),
        "{section}"
    );
    assert!(section.contains("stored conversation"), "{section}");
    assert!(
        !section.contains(LAST),
        "the last message is quoted once: {section}"
    );
    assert!(!section.contains("could not be read"), "{section}");
    assert!(
        harness_protocol::direct::banned_claim_word(section).is_none(),
        "{section}"
    );
}

#[tokio::test]
async fn i1344_the_plan_answer_holds_no_earlier_message() {
    let t = table();
    let mem = world(done(LAST), true, table_conversation(&t));
    let (p, bytes) = plan(&mem).await;
    assert!(
        json_of(&bytes)["earlierMessages"].is_object(),
        "TRIGGER PRESENT: the record holds no earlier message"
    );
    let answer = p.to_string();
    assert!(!answer.contains("F47"), "{answer}");
    assert!(!answer.contains("earlierMessages"), "{answer}");
}

#[tokio::test]
async fn i1344_messages_over_the_bound_keep_the_newest_and_count_the_cut() {
    // Five messages of 60,000 characters each: the newest three fit in the bound of 200,000, the two oldest are cut.
    let texts: Vec<String> = ["a", "b", "c", "d", "e"]
        .iter()
        .map(|c| c.repeat(60_000))
        .collect();
    let ids = ["m1", "m2", "m3", "m4", "m5"];
    let mut recs = vec![Rec::Prompt];
    for (i, t) in texts.iter().enumerate() {
        recs.push(Rec::Text(ids[i], t));
        recs.push(Rec::Tool);
    }
    recs.push(Rec::Text("m6", LAST));
    let mem = world(done(LAST), true, vec![(0, chunk(0, 0, &recs))]);
    let (p, bytes) = plan(&mem).await;
    let record = json_of(&bytes);
    let held: Vec<String> = serde_json::from_value(record["earlierMessages"]["messages"].clone())
        .unwrap_or_else(|_| panic!("TRIGGER PRESENT: no earlier messages in the record"));
    assert_eq!(held, texts[2..].to_vec(), "the newest three, oldest first");
    assert!(held.iter().map(|m| m.chars().count()).sum::<usize>() <= MAX_CLINE_MESSAGE_CHARS);
    assert_eq!(record["earlierMessages"]["cut"], json!(2));
    let md = evidence_md(&p, &bytes);
    let section = earlier_section(&md);
    assert!(section.contains("2 older messages"), "{section}");
    assert!(section.contains(&format!("`ham watch {RUN}`")), "{section}");
}

#[tokio::test]
async fn i1344_a_key_shaped_value_in_an_earlier_message_is_redacted_in_the_record_and_evidence() {
    // Built at run time: the shape of an access key id, never written whole in the source.
    let value = format!("{}{}", ["AK", "IA"].concat(), "Q7".repeat(8));
    let earlier = format!("I used {value} to call the service.");
    let chunks = vec![(
        0,
        chunk(
            0,
            0,
            &[
                Rec::Prompt,
                Rec::Text("m1", &earlier),
                Rec::Tool,
                Rec::Text("m2", LAST),
            ],
        ),
    )];
    let mem = world(done(LAST), true, chunks);
    let (p, bytes) = plan(&mem).await;
    let record = json_of(&bytes);
    assert_eq!(
        record["earlierMessages"]["messages"],
        json!(["I used <redacted> to call the service."]),
        "TRIGGER PRESENT: {record:#}"
    );
    assert!(!String::from_utf8_lossy(&bytes).contains(&value));
    let md = evidence_md(&p, &bytes);
    assert!(!md.contains(&value), "{md}");
    assert!(
        earlier_section(&md).contains("> I used <redacted> to call the service."),
        "{md}"
    );
}

#[tokio::test]
async fn i1344_a_chunk_hole_marks_the_read_partial() {
    let chunks = vec![
        (
            0,
            chunk(
                0,
                0,
                &[Rec::Prompt, Rec::Text("m1", "First part."), Rec::Tool],
            ),
        ),
        // Chunk 1 is missing.
        (
            2,
            chunk(
                2,
                6,
                &[
                    Rec::Text("m3", "The table is below."),
                    Rec::Tool,
                    Rec::Text("m4", LAST),
                ],
            ),
        ),
    ];
    let mem = world(done(LAST), true, chunks);
    let (p, bytes) = plan(&mem).await;
    let record = json_of(&bytes);
    assert_eq!(
        record["earlierMessages"]["read"],
        json!("partial"),
        "TRIGGER PRESENT: {record:#}"
    );
    assert_eq!(
        record["earlierMessages"]["messages"],
        json!(["First part.", "The table is below."])
    );
    let md = evidence_md(&p, &bytes);
    let section = earlier_section(&md);
    assert!(section.contains("could not be read"), "{section}");
    assert!(section.contains(&format!("`ham watch {RUN}`")), "{section}");
}

#[tokio::test]
async fn i1344_a_read_that_fails_never_fails_the_plan_and_says_so() {
    let t = table();
    let mem = world(done(LAST), true, table_conversation(&t));
    mem.fail("list", RunSessionError::Unavailable("SlowDown".into()));
    let (p, bytes) = plan(&mem).await;
    let record = json_of(&bytes);
    assert_eq!(
        record["earlierMessages"],
        json!({"messages": [], "cut": 0, "read": "failed"}),
        "TRIGGER PRESENT: {record:#}"
    );
    let md = evidence_md(&p, &bytes);
    let section = earlier_section(&md);
    assert!(section.contains("could not be read"), "{section}");
}

#[tokio::test]
async fn i1344_the_message_before_the_review_round_is_not_quoted_twice() {
    let before = "Work turn report: all 47 findings are fixed.";
    let mut s = done(LAST);
    s.message_before_review = Some(before.into());
    let chunks = vec![(
        0,
        chunk(
            0,
            0,
            &[
                Rec::Prompt,
                Rec::Text("m1", "Starting with F01."),
                Rec::Tool,
                Rec::Text("m2", before),
                Rec::Prompt,
                Rec::Text("m3", LAST),
            ],
        ),
    )];
    let mem = world(s, true, chunks);
    let (_, bytes) = plan(&mem).await;
    assert_eq!(
        json_of(&bytes)["earlierMessages"]["messages"],
        json!(["Starting with F01."]),
        "TRIGGER PRESENT"
    );
}

/// Without a stored conversation the record is the one of the base, byte for byte: the golden file is the record `plan-delivery` wrote
/// at the base of issue 1344 for this run (`UPDATE_GOLDEN=1` rewrites it, which only a run at that base may do). EVIDENCE.md is rendered
/// from that record, so it is the file of the base too (the packager's own test holds its text). The last part holds the same run with a
/// stored earlier message, which gets the member.
#[tokio::test]
async fn i1344_a_run_with_no_stored_conversation_writes_the_record_of_the_base() {
    let path = format!(
        "{}/tests/fixtures/i1344-record-without-conversation.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let t = table();
    let only_last = vec![(0, chunk(0, 0, &[Rec::Prompt, Rec::Text("m2", LAST)]))];
    let cases: [(&str, bool, Chunks); 3] = [
        // The image writes no transcript: chunks in the bucket are not read.
        ("unsupported", false, table_conversation(&t)),
        // The image writes one, and none is stored.
        ("no chunks", true, vec![]),
        // The conversation holds only the last message.
        ("only the last message", true, only_last),
    ];
    for (name, supported, chunks) in cases {
        let mem = world(done(LAST), supported, chunks);
        let (_, bytes) = plan(&mem).await;
        // The file names the bucket `<bucket>`: the stage's bucket name holds an account number, which no committed file may add.
        if std::env::var_os("UPDATE_GOLDEN").is_some() && name == "unsupported" {
            let text = String::from_utf8(bytes.clone()).unwrap();
            std::fs::write(&path, text.replace(BUCKET, "<bucket>")).unwrap();
        }
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            std::fs::read_to_string(&path)
                .unwrap()
                .replace("<bucket>", BUCKET),
            "{name}: the record changed (UPDATE_GOLDEN=1 rewrites the file, which is the record of the base of issue 1344)"
        );
    }
    let mem = world(done(LAST), true, table_conversation(&t));
    let (_, bytes) = plan(&mem).await;
    assert!(
        json_of(&bytes)["earlierMessages"].is_object(),
        "TRIGGER PRESENT: a stored earlier message gets the member"
    );
}

#[tokio::test]
async fn i1344_a_last_message_one_character_over_the_bound_is_matched_by_its_end_and_not_counted() {
    // A guard, not a trigger: the base writes no member for any run, so this passes there; it failed on the first form of the reader,
    // which counted such a last message as an earlier one that was cut.
    // The summary holds the last 200,000 characters of a message one character longer.
    let whole: String = std::iter::once('x')
        .chain("y".repeat(MAX_CLINE_MESSAGE_CHARS).chars())
        .collect();
    let tail: String = whole.chars().skip(1).collect();
    let chunks = vec![(0, chunk(0, 0, &[Rec::Prompt, Rec::Text("m1", &whole)]))];
    let mem = world(done(&tail), true, chunks);
    let (_, bytes) = plan(&mem).await;
    let record = json_of(&bytes);
    assert!(
        record.get("earlierMessages").is_none(),
        "the last message is no earlier message: {}",
        record["earlierMessages"]
    );
}

/// The bound of the earlier messages in the plan's record, in bytes of its JSON text as the record is written (pretty, with the indent of
/// the member): `run_session::earlier::MAX_EARLIER_JSON_BYTES`, written out so the test also builds where that constant does not exist.
const EARLIER_JSON_BOUND: usize = 256 * 1024;

#[tokio::test]
async fn i1344_many_short_messages_keep_the_record_inside_its_json_bound() {
    // 48,000 messages of two characters, in 16 chunks: far under the character bound, so the JSON bound decides what is kept.
    let (per_chunk, chunks_n) = (3_000u64, 16u64);
    let mut chunks = Vec::new();
    for seq in 0..chunks_n {
        let ids: Vec<String> = (0..per_chunk).map(|i| format!("m{seq}-{i}")).collect();
        let mut recs = Vec::new();
        for id in &ids {
            recs.push(Rec::Text(id, "ab"));
            recs.push(Rec::Tool);
        }
        chunks.push((seq, chunk(seq, seq * per_chunk * 2, &recs)));
    }
    let mem = world(done(LAST), true, chunks);
    let (_, bytes) = plan(&mem).await;
    let mut record = json_of(&bytes);
    let kept = record["earlierMessages"]["messages"]
        .as_array()
        .unwrap_or_else(|| panic!("TRIGGER PRESENT: the record holds no earlier message"))
        .len();
    assert!(kept > 1_000, "the bound keeps messages: {kept}");
    assert!(record["earlierMessages"]["cut"].as_u64().unwrap() > 0);
    // What the member adds to the record as it is written.
    record.as_object_mut().unwrap().remove("earlierMessages");
    let without = serde_json::to_vec_pretty(&record).unwrap().len();
    let added = bytes.len() - without;
    assert!(
        added <= EARLIER_JSON_BOUND + 256,
        "the member adds {added} bytes to the record, over the bound of {EARLIER_JSON_BOUND} ({kept} messages)"
    );
}

/// Issue 1344: a last message over the bound whose tail holds control characters and a value the redaction replaces. agentd keeps the
/// last 200,000 characters of the message after it removed the control characters (`tail_chars` of the cleaned text), so the reader must
/// hold enough of the raw end to cut the same characters, and compare after the same cleaning and redaction: the last message is matched
/// and is not counted as an earlier message that did not fit.
#[tokio::test]
async fn i1344_a_long_last_message_with_control_characters_and_a_redacted_value_in_its_tail_is_matched()
 {
    // A key-shaped value (upper case, lower case and digits, over 40 characters), built at run time.
    let value: String = (0..16).map(|i| format!("Q{i}z")).collect();
    let whole = format!(
        "{}{} the value {value} ends here.",
        "x".repeat(MAX_CLINE_MESSAGE_CHARS - 50),
        "\u{7}".repeat(500)
    );
    // What agentd writes into the summary: control characters removed, then the last 200,000 characters.
    let cleaned: String = whole.chars().filter(|c| !c.is_control()).collect();
    let n = cleaned.chars().count();
    assert!(
        n > MAX_CLINE_MESSAGE_CHARS,
        "the cleaned message is over the bound"
    );
    let last: String = cleaned.chars().skip(n - MAX_CLINE_MESSAGE_CHARS).collect();
    let chunks = vec![(
        0,
        chunk(
            0,
            0,
            &[
                Rec::Prompt,
                Rec::Text("m1", "An earlier note."),
                Rec::Tool,
                Rec::Text("m2", &whole),
            ],
        ),
    )];
    let mem = world(done(&last), true, chunks);
    let (_, bytes) = plan(&mem).await;
    let record = json_of(&bytes);
    assert_eq!(
        record["earlierMessages"],
        json!({"messages": ["An earlier note."], "cut": 0, "read": "whole"}),
        "TRIGGER PRESENT: the last message is counted as an earlier one that did not fit"
    );
}

/// Chunk `seq` holding `recs` with the record numbers given: a number that skips is a hole of the writer's records.
fn chunk_numbered(seq: u64, recs: &[(u64, Rec)]) -> Vec<u8> {
    let records: Vec<ChunkRecord> = recs.iter().map(|(n, r)| record(*n, r)).collect();
    chunk_gzip_stored(&Chunk {
        header: ChunkHeader {
            v: CHUNK_VERSION,
            seq,
            incarnation: INC.into(),
            first_rec: recs.first().map_or(0, |(n, _)| *n),
            last_rec: recs.last().map_or(0, |(n, _)| *n),
            created_at: "2026-10-16T10:00:00.000Z".into(),
            engine: "cline".into(),
            protocol: "1.87.0".into(),
        },
        records,
    })
}

/// Issue 1344: a record number that skips inside a chunk or from one chunk to the next ends the message in progress, as a chunk number
/// that skips does: the records lost there may hold the tool call or prompt between two messages, so the text on each side is a message
/// of its own, and the read is partial.
#[tokio::test]
async fn i1344_a_record_hole_inside_or_between_chunks_ends_the_message() {
    let inside = vec![(
        0,
        chunk_numbered(
            0,
            &[
                (0, Rec::Prompt),
                (1, Rec::Text("m1", "Alpha.")),
                // Record 2 is missing.
                (3, Rec::Text("m2", "Beta.")),
                (4, Rec::Tool),
                (5, Rec::Text("m3", LAST)),
            ],
        ),
    )];
    let between = vec![
        (
            0,
            chunk_numbered(0, &[(0, Rec::Prompt), (1, Rec::Text("m1", "Alpha."))]),
        ),
        // Chunk 1 starts at record 3: record 2 is missing between the chunks.
        (
            1,
            chunk_numbered(
                1,
                &[
                    (3, Rec::Text("m2", "Beta.")),
                    (4, Rec::Tool),
                    (5, Rec::Text("m3", LAST)),
                ],
            ),
        ),
    ];
    for (label, chunks) in [("inside", inside), ("between", between)] {
        let mem = world(done(LAST), true, chunks);
        let (_, bytes) = plan(&mem).await;
        let record = json_of(&bytes);
        assert_eq!(
            record["earlierMessages"]["messages"],
            json!(["Alpha.", "Beta."]),
            "TRIGGER PRESENT: {label}: two messages show as one: {record:#}"
        );
        assert_eq!(
            record["earlierMessages"]["read"],
            json!("partial"),
            "{label}"
        );
    }
}

/// Issue 1344: a record-number hole right before a record that contradicts its kind (it is skipped) still ends the message in progress, so
/// the messages on the two sides of the hole stay two.
#[tokio::test]
async fn i1344_a_hole_before_a_skipped_record_still_ends_the_message() {
    let chunks = vec![(
        0,
        chunk_numbered(
            0,
            &[
                (0, Rec::Prompt),
                (1, Rec::Text("m1", "Alpha.")),
                // Record 2 is missing; record 3 contradicts its kind and is skipped.
                (3, Rec::Contradicts),
                (4, Rec::Text("m2", "Beta.")),
                (5, Rec::Tool),
                (6, Rec::Text("m3", LAST)),
            ],
        ),
    )];
    let mem = world(done(LAST), true, chunks);
    let (_, bytes) = plan(&mem).await;
    let record = json_of(&bytes);
    assert_eq!(
        record["earlierMessages"]["messages"],
        json!(["Alpha.", "Beta."]),
        "TRIGGER PRESENT: two messages show as one: {record:#}"
    );
}
