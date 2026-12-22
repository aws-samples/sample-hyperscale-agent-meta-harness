//! Issue 1489: the pull request of a run whose review round stopped before it finished. The round ended with no text after its last tool
//! call and changed no file, so the summary's last message (`clineMessage`) is the work turn's report and `messageBeforeReview` is left out; the
//! round's record says `failed` with `changedFiles` false. The description quotes the report under "Cline's last message:" and says, in the
//! paragraph right before it, that the round did not end with a final message. The round's own notes, which name the candidates it had not
//! checked (9 to 11), stay in the run's stored conversation and come back as an earlier message (`earlierMessages`, EVIDENCE.md).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use delivery::packager::{PackageRequest, PlanFacts, render_evidence_for};
use ham_core::transcript::{
    CHUNK_VERSION, Chunk, ChunkHeader, ChunkRecord, Dir, chunk_gzip_stored, chunk_key,
};
use harness_protocol::common::Engine;
use harness_protocol::direct::{
    DirectOutcome, DirectReview, DirectSummary, REVIEW_COMPLETED, REVIEW_FAILED, REVIEW_RAN, s3,
};
use run_session::ops::{Op, handle};
use run_session::slices::brief_message;
use run_session::text::{self, PrFacts};
use serde_json::{Value, json};
use support::fakes::*;

const INC: &str = "01K83DA0A0A0A0A0A0A0A0A0A0";
const REPORT: &str = "Goal marked complete; all nine checks were run again.\n\n\
| # | Check | Result |\n| --- | --- | --- |\n| 1 | pytest -q | PASS |\n| 9 | python3 -m build | PASS |\n\n\
NOT DONE: the release upload - it needs the package index account; a maintainer must publish it.";
const NOTES: &str = "Next I'll look for defects. Candidates I'm suspicious of:\n\
9. the README wording of percent_change,\n10. the count pin of the calculator tests,\n11. the doc line of the zero base.\n\
Let me check whether the README wording over";
const PARAGRAPH: &str = "Cline's review round did not end with a final message, so the last message below is Cline's message from before the round.";

fn round(result: &str, changed: Option<bool>) -> DirectReview {
    DirectReview {
        status: REVIEW_RAN.into(),
        reason: None,
        commit_before: Some(HEAD.into()),
        commit_after: Some(HEAD.into()),
        changed_files: changed,
        seconds: Some(96),
        input_tokens: Some(4_321),
        output_tokens: Some(8_792),
        cache_read_input_tokens: Some(0),
        cache_write_input_tokens: Some(0),
        result: Some(result.into()),
        delivered_changed_path_count: None,
        delivered_changed_paths: None,
    }
}

/// The summary of the recorded run after the fix: reported done, the report as the last message, a failed round that changed no file.
fn unfinished() -> DirectSummary {
    let mut s = summary(DirectOutcome::ReportedDone, Some(REPORT), true);
    s.review = Some(round(REVIEW_FAILED, Some(false)));
    s
}

fn facts<'a>(message: Option<&'a str>, review: Option<&'a DirectReview>) -> PrFacts<'a> {
    PrFacts {
        run_id: RUN,
        engine: Engine::CLINE,
        outcome: DirectOutcome::ReportedDone,
        model_id: MODEL,
        wall_s: Some(3_731),
        sessions: None,
        last_session_s: None,
        message,
        message_before_review: None,
        detail: None,
        from_snapshot: false,
        read_back: false,
        snapshot_at: None,
        continues: None,
        starter: None,
        records_commit: None,
        started_from: None,
        review,
        switched: None,
        committed_by_harness: false,
    }
}

fn record(n: u64, kind: &str, text: Option<&str>) -> ChunkRecord {
    let (dir, data) = match (kind, text) {
        ("prompt", _) => (
            Dir::Out,
            json!({"id": n, "sessionId": "s1", "prompt": [{"type": "text", "text": "Go on."}]}),
        ),
        ("agent_message_chunk", Some(t)) => (
            Dir::In,
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": t}, "messageId": format!("m{n}")}),
        ),
        _ => (
            Dir::In,
            json!({"sessionUpdate": "tool_call", "toolCallId": format!("call-{n}"), "title": "Read README.md", "kind": "read", "status": "pending"}),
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

/// The stored conversation of the recorded run in one chunk: the work prompt, a tool call, the report; the review prompt, the notes, the
/// round's last tool call.
fn conversation() -> Vec<u8> {
    let recs = [
        record(0, "prompt", None),
        record(1, "tool_call", None),
        record(2, "agent_message_chunk", Some(REPORT)),
        record(3, "prompt", None),
        record(4, "agent_message_chunk", Some(NOTES)),
        record(5, "tool_call", None),
    ];
    chunk_gzip_stored(&Chunk {
        header: ChunkHeader {
            v: CHUNK_VERSION,
            seq: 0,
            incarnation: INC.into(),
            first_rec: 0,
            last_rec: 5,
            created_at: "2026-12-21T17:21:32.000Z".into(),
            engine: "cline".into(),
            protocol: "1.91.0".into(),
        },
        records: recs.to_vec(),
    })
}

/// The plan's answer and the bytes of the plan's record for summary `s`, with the stored conversation.
async fn plan(s: &DirectSummary) -> (Value, Vec<u8>) {
    let mem = Mem::default();
    mem.seed(repo_target(), "Fix issue 1489.", MODEL);
    mem.put_bundle();
    mem.put_summary(s);
    *mem.0.transcript_supported.lock().unwrap() = true;
    mem.put_blob(&chunk_key(RUN, 0), conversation());
    let op: Op = serde_json::from_value(
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .unwrap();
    let p = handle(&mem.deps(), &op).await.unwrap();
    (p, mem.blob(&s3::evidence_key(RUN)).unwrap())
}

#[test]
fn i1489_the_description_quotes_the_report_after_the_paragraph_about_the_unfinished_round() {
    let r = round(REVIEW_FAILED, Some(false));
    for review in [r.clone(), round(REVIEW_FAILED, None)] {
        let d = text::description(&facts(Some(REPORT), Some(&review)));
        let quoted = format!(
            "{PARAGRAPH}\n\nCline's last message:\n{}",
            text::quote(REPORT)
        );
        assert!(d.contains(&quoted), "{:?}: {d}", review.changed_files);
        assert!(d.contains("> NOT DONE: the release upload"), "{d}");
        assert!(!d.contains("message before the review round"), "{d}");
        assert_eq!(d.matches(PARAGRAPH).count(), 1, "{d}");
        assert!(d.chars().count() <= text::PR_DESCRIPTION_MAX_CHARS);
        assert_eq!(harness_protocol::direct::banned_claim_word(PARAGRAPH), None);
    }
    // A head that is a snapshot is not the session's final head: no paragraph.
    let mut f = facts(Some(REPORT), Some(&r));
    f.from_snapshot = true;
    assert!(!text::description(&f).contains(PARAGRAPH));
}

/// Pins today's behaviour (passes at the base): a completed round keeps both quotes in today's order and gets no paragraph; a failed round that
/// changed files gets no paragraph either (it shows both quotes and the review line already).
#[test]
fn i1489_a_completed_round_or_one_that_changed_files_keeps_todays_description() {
    let done = round(REVIEW_COMPLETED, Some(false));
    let mut f = facts(Some("Reviewed; no defect found."), Some(&done));
    f.message_before_review = Some(REPORT);
    let d = text::description(&f);
    let before = d
        .find("Cline's message before the review round:\n> Goal marked complete")
        .unwrap_or_else(|| panic!("{d}"));
    let last = d
        .find("Cline's last message:\n> Reviewed; no defect found.")
        .unwrap_or_else(|| panic!("{d}"));
    assert!(before < last, "{d}");
    assert!(!d.contains("did not end with a final message"), "{d}");
    let changed = round(REVIEW_FAILED, Some(true));
    let mut f = facts(Some(NOTES), Some(&changed));
    f.message_before_review = Some(REPORT);
    let d = text::description(&f);
    assert!(!d.contains(PARAGRAPH), "{d}");
    assert!(
        d.contains("Cline's message before the review round:"),
        "{d}"
    );
    let none = text::description(&facts(Some(REPORT), None));
    assert!(!none.contains(PARAGRAPH), "{none}");
}

/// The paragraph names the engine that ran.
#[test]
fn i1489_the_paragraph_names_the_engine_of_the_run() {
    let r = round(REVIEW_FAILED, Some(false));
    let mut f = facts(Some(REPORT), Some(&r));
    f.engine = Engine::new("opencode").unwrap();
    let d = text::description(&f);
    assert!(
        d.contains("OpenCode's review round did not end with a final message, so the last message below is OpenCode's message from before the round.\n\nOpenCode's last message:\n"),
        "{d}"
    );
}

/// Pins today's behaviour (passes at the base): the brief a slice hands the next is the report.
#[test]
fn i1489_the_brief_of_the_slice_is_the_report() {
    assert_eq!(brief_message(&unfinished()), Some(REPORT));
}

#[tokio::test]
async fn i1489_the_pull_request_and_evidence_quote_the_report_and_keep_the_notes_as_an_earlier_message()
 {
    let s = unfinished();
    let (p, bytes) = plan(&s).await;
    let d = p["pushPr"]["description"].as_str().unwrap();
    assert!(
        d.contains(&format!(
            "{PARAGRAPH}\n\nCline's last message:\n> Goal marked complete"
        )),
        "{d}"
    );
    assert!(d.contains("> NOT DONE: the release upload"), "{d}");
    // The round's notes, which name the candidates it left unchecked, are an earlier message of the record and not the report.
    let rec: Value = serde_json::from_slice(&bytes).unwrap();
    let earlier = rec["earlierMessages"]["messages"].as_array().unwrap();
    assert_eq!(earlier.len(), 1, "{rec:#}");
    let notes = earlier[0].as_str().unwrap();
    assert!(
        notes.starts_with("Next I'll look for defects. Candidates I'm suspicious of:"),
        "{notes}"
    );
    for n in ["9. ", "10. ", "11. "] {
        assert!(notes.contains(n), "{n}: {notes}");
    }
    assert!(!notes.contains("NOT DONE"), "{notes}");
    let pkg: PackageRequest = serde_json::from_value(p["package"].clone()).unwrap();
    let md = render_evidence_for(&pkg, None, None, &PlanFacts::from_record(&bytes, RUN));
    let last = md
        .find("## Cline's last message\n\n> Goal marked complete")
        .unwrap_or_else(|| panic!("{md}"));
    let earlier_at = md
        .find("## Cline's earlier messages")
        .unwrap_or_else(|| panic!("{md}"));
    assert!(last < earlier_at, "{md}");
    assert!(
        md[last..earlier_at].contains("> NOT DONE: the release upload"),
        "{md}"
    );
    assert!(
        md[earlier_at..].contains("> 11. the doc line of the zero base."),
        "{md}"
    );
    assert!(!md.contains("message before the review round"), "{md}");
    let review = md.find("## Review round").unwrap_or_else(|| panic!("{md}"));
    assert!(
        md[review..].contains("The round did not end with a final message from Cline, so the outcome of the run is the one the turn before it had, and the run's last message is Cline's message from before the round; Cline's words in the round are kept in the run's conversation."),
        "{md}"
    );
}
