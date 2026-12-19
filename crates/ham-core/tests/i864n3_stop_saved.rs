//! Issue 864, point N3: the worker's word that its session was asked to end and that the work as it was then is kept.
//!
//! Before, the worker said something about a request to end only when the copy of that request could not be saved
//! (`STOP_COPY_NOT_SAVED`, reason `copy_not_saved`). A request whose copy was stored, or whose work had not changed since the last copy,
//! left the client with nothing: no `end_asked`, no note and no `endRequestedAt`. The worker now says such a request in a notice of its
//! own (reason `stop_work_saved`, the sentence `STOP_WORK_SAVED`, `askedAt`), after the event of the copy it stored. The client reads
//! it as the request to end with the work saved: the note names the copy that holds the work at the request, and nothing in the view
//! calls it trouble with a copy.
#![allow(clippy::unwrap_used)]

use ham_core::lost_session::{CAUSE_NO_HEARTBEAT, FROM_RECOVERED, KIND, SessionLost, THEN_RESTART};
use ham_core::notice::{NoticeKind, notice_of};
use ham_core::state::{RunState, RunView, SessionGap};
use harness_protocol::direct::{MAX_LOST_SLICES, SESSION_LOST_AFTER_S};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

const RUN: &str = "01JABCDEFGHJKMNPQRSTVWXYZ0";
/// 2026-11-14T07:00:00Z in Unix seconds.
const T0: i64 = 1_794_639_600;
/// The worker's sentence for a request to end whose work is kept (`agentd::direct::STOP_WORK_SAVED`).
const KEPT: &str = "The session was asked to end, and the work as it was then is kept in the newest saved copy or the files it started from.";
/// The worker's reason word of that notice (`agentd::direct::STOP_WORK_SAVED_REASON`).
const KEPT_REASON: &str = "stop_work_saved";
/// What that notice reads when the event carries no sentence (`ham_core::notice::STOP_WORK_SAVED_FALLBACK`).
const KEPT_FALLBACK: &str = "The session was asked to end, and the work as it was then is kept.";
/// The worker's sentence for a request to end whose copy could not be saved (`agentd::direct::STOP_COPY_NOT_SAVED`).
const STOP: &str = "The session was asked to end, and a copy of the work could not be saved.";
const NOT_SAVED: &str = "A copy of the work could not be saved; ham keeps trying.";
const HEAD: &str = "29a235e2ea242b5e494b8dca989a4ea841132055";

fn ulid(n: u64) -> String {
    format!("01J9ZZZZZZ00000000000000{n:02}")
}

/// `07:MM:SS` on 2026-11-14 as an RFC 3339 UTC time, for a second count after 07:00:00.
fn at(secs: i64) -> String {
    format!("2026-11-14T07:{:02}:{:02}Z", secs / 60, secs % 60)
}

fn ev(n: u64, secs: i64, t: EventType, authority: Authority, payload: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: ulid(n),
        run_id: RUN.into(),
        task_id: None,
        agent_id: (authority == Authority::Agent).then(|| "direct".to_string()),
        seq: n,
        ts: at(secs),
        event_type: t,
        authority,
        payload: Payload::Inline { value: payload },
    }
}

fn h(n: u64, secs: i64, t: EventType, p: Value) -> Envelope {
    ev(n, secs, t, Authority::Harness, p)
}

fn a(n: u64, secs: i64, t: EventType, p: Value) -> Envelope {
    ev(n, secs, t, Authority::Agent, p)
}

fn started(n: u64, secs: i64, session: u32) -> Envelope {
    a(
        n,
        secs,
        EventType::TurnStarted,
        json!({"turn": 1, "engine": "cline", "model": "us.anthropic.claude-opus-5-5", "role": "direct", "session": session, "beatS": 60}),
    )
}

fn copy(n: u64, secs: i64, count: u32, session: u32) -> Envelope {
    a(
        n,
        secs,
        EventType::TurnProgress,
        json!({"turn": 1, "savedCopy": {"at": at(secs), "count": count, "headSha": HEAD, "session": session}}),
    )
}

fn copy_notice(n: u64, secs: i64, sentence: &str) -> Envelope {
    a(
        n,
        secs,
        EventType::TurnProgress,
        json!({"turn": 1, "kind": "notify", "reason": "copy_not_saved", "outageMinutes": null, "detail": sentence}),
    )
}

/// The worker's notice that the work at a request to end is kept, written at `secs`, for the request at `asked` when it is given.
fn kept(n: u64, secs: i64, asked: Option<i64>) -> Envelope {
    let mut p = json!({"turn": 1, "kind": "notify", "reason": KEPT_REASON, "outageMinutes": null, "detail": KEPT});
    if let Some(asked) = asked {
        p["askedAt"] = json!(at(asked));
    }
    a(n, secs, EventType::TurnProgress, p)
}

/// A run whose first session started at 07:03:10.
fn begun() -> Vec<Envelope> {
    vec![
        h(1, 188, EventType::RunCreated, json!({"target": "s3-only"})),
        h(
            2,
            189,
            EventType::GoalStatus,
            json!({"status": "active", "phase": "green"}),
        ),
        h(
            3,
            189,
            EventType::SessionStarted,
            json!({"agentId": "direct", "engine": "cline", "modelId": "us.anthropic.claude-opus-5-5"}),
        ),
        started(4, 190, 1),
    ]
}

fn view_of(events: Vec<Envelope>) -> RunView {
    let mut s = RunState::new(RUN);
    for e in events {
        s.apply(e);
    }
    s.view()
}

fn lost_session(session: u32, decided: i64, read_back: bool) -> SessionLost {
    SessionLost {
        cancelled_at: None,
        storage_full: None,
        end_reason: None,
        pause_s: None,
        start_failure: None,
        kind: KIND.to_string(),
        session,
        decided_at: at(decided),
        last_heartbeat_at: Some(at(decided - 600)),
        cause: CAUSE_NO_HEARTBEAT.to_string(),
        silence_s: SESSION_LOST_AFTER_S,
        lost_in_a_row: 1,
        limit: Some(MAX_LOST_SLICES),
        then: THEN_RESTART.to_string(),
        next_session: Some(session + 1),
        from: Some(if read_back { FROM_RECOVERED } else { "copy" }.to_string()),
        saved_at: Some(at(211)),
        delivers: None,
        ended_at: None,
        recovery: None,
        read_back_session: read_back.then_some(session),
        run_id: String::new(),
    }
}

fn lost_event(n: u64, l: &SessionLost, secs: i64) -> Envelope {
    h(
        n,
        secs,
        EventType::RunWaiting,
        serde_json::to_value(l).unwrap(),
    )
}

/// A stop whose copy was stored: the copy's event, then the notice. The request is kept from the notice's `askedAt`, the note names the
/// copy that holds the work at the request, and nothing calls it a late copy or a copy from before the request.
#[test]
fn i864n3_a_stop_whose_copy_was_stored_is_the_request_to_end_with_the_work_saved() {
    let mut events = begun();
    events.push(copy(5, 211, 1, 1));
    events.push(copy(6, 599, 2, 1));
    events.push(kept(7, 601, Some(598)));
    let v = view_of(events);
    assert_eq!(
        v.end_asked.as_deref(),
        Some("2026-11-14T07:09:58Z"),
        "TRIGGER PRESENT: the worker said that its session was asked to end"
    );
    assert_eq!(v.session_gap_at(Some(T0 + 610)), Some(SessionGap::Ending));
    let note = v.end_request_note().unwrap();
    assert_eq!(
        note,
        "The session was asked to end at 2026-11-14 07:09 UTC. The work at that request is in the saved copy of 2026-11-14 07:09 UTC; \
         ham pull 01JABCDEFGHJKMNPQRSTVWXYZ0 --snapshot downloads it."
    );
    assert!(!note.contains("from before that request"), "{note}");
    assert!(!note.contains("could not be saved"), "{note}");
    assert_eq!(
        v.copy_late(),
        None,
        "a request with its work saved is no late copy"
    );
    assert!(!v.copies_failed_before_end_request());
    assert!(
        v.copy_notices.is_empty(),
        "the notice is no notice of trouble with a copy: {:?}",
        v.copy_notices
    );
    // The conversation shows the worker's sentence as it is.
    let n = v.notices.last().unwrap();
    assert_eq!(n.text, KEPT);
    assert_eq!(n.kind, NoticeKind::Notify);
}

/// A stop with no change since the last copy stores none: the newest saved copy holds the work at the request, and the note says so.
#[test]
fn i864n3_a_stop_with_no_change_names_the_newest_copy() {
    let mut events = begun();
    events.push(copy(5, 211, 1, 1));
    events.push(kept(6, 599, Some(598)));
    let v = view_of(events);
    assert_eq!(v.end_asked.as_deref(), Some("2026-11-14T07:09:58Z"));
    assert_eq!(
        v.end_request_note().as_deref(),
        Some(
            "The session was asked to end at 2026-11-14 07:09 UTC. The work at that request is in the saved copy of 2026-11-14 07:03 \
             UTC; ham pull 01JABCDEFGHJKMNPQRSTVWXYZ0 --snapshot downloads it."
        )
    );
    assert_eq!(v.copy_late(), None);
    assert_eq!(v.session_gap_at(Some(T0 + 610)), Some(SessionGap::Ending));
}

/// A run that saved no copy at all and whose files had not changed: no copy was needed, and the note says that, not that no copy could
/// be saved.
#[test]
fn i864n3_a_stop_with_no_copy_in_the_run_says_that_none_was_needed() {
    let mut events = begun();
    events.push(kept(5, 300, Some(299)));
    let v = view_of(events);
    assert_eq!(v.end_asked.as_deref(), Some("2026-11-14T07:04:59Z"));
    let note = v.end_request_note().unwrap();
    assert_eq!(
        note,
        "The session was asked to end at 2026-11-14 07:04 UTC. No copy of the work was needed: the files are the ones the session \
         started from."
    );
    assert!(!note.contains("could not be saved"), "{note}");
}

/// A notice without `askedAt` (a worker that names none) is dated by its own time.
#[test]
fn i864n3_a_notice_without_asked_at_is_dated_by_its_time() {
    let mut events = begun();
    events.push(copy(5, 211, 1, 1));
    events.push(kept(6, 420, None));
    assert_eq!(
        view_of(events).end_asked.as_deref(),
        Some("2026-11-14T07:07:00Z")
    );
}

/// A copy the worker stored after the notice (the timer of a process that runs on) is a copy saved after the request.
#[test]
fn i864n3_a_copy_after_the_notice_is_a_copy_saved_after_the_request() {
    let mut events = begun();
    events.push(copy(5, 211, 1, 1));
    events.push(kept(6, 599, Some(598)));
    events.push(copy(7, 630, 2, 1));
    let v = view_of(events);
    assert_eq!(
        v.end_request_note().as_deref(),
        Some(
            "The session was asked to end at 2026-11-14 07:09 UTC. A copy of the work was saved after that request: 2026-11-14 07:10 \
             UTC; ham pull 01JABCDEFGHJKMNPQRSTVWXYZ0 --snapshot downloads it."
        )
    );
}

/// A failed copy before the request keeps its meaning: the run still says that a copy is late, and the request that follows is no
/// request whose copy failed.
#[test]
fn i864n3_a_failed_copy_before_the_notice_keeps_its_meaning() {
    let mut events = begun();
    events.push(copy(5, 211, 1, 1));
    events.push(copy_notice(6, 400, NOT_SAVED));
    events.push(kept(7, 599, Some(598)));
    let v = view_of(events);
    let late = v.copy_late().unwrap();
    assert_eq!(late.since, "2026-11-14T07:06:40Z");
    assert!(!v.copies_failed_before_end_request());
    assert_eq!(
        v.copy_notices
            .iter()
            .map(|n| n.text.as_str())
            .collect::<Vec<_>>(),
        vec![NOT_SAVED]
    );
    assert_eq!(v.end_asked.as_deref(), Some("2026-11-14T07:09:58Z"));
}

/// The failed stop reads as before, also after a request whose work was kept.
#[test]
fn i864n3_the_failed_stop_reads_as_before() {
    let mut events = begun();
    events.push(copy(5, 211, 1, 1));
    events.push(kept(6, 300, Some(299)));
    events.push(copy_notice(7, 598, STOP));
    let v = view_of(events);
    assert_eq!(v.end_asked.as_deref(), Some("2026-11-14T07:09:58Z"));
    assert_eq!(
        v.end_request_note().as_deref(),
        Some(
            "The session was asked to end at 2026-11-14 07:09 UTC. The last saved copy is from before that request: 2026-11-14 07:03 \
             UTC; ham pull 01JABCDEFGHJKMNPQRSTVWXYZ0 --snapshot downloads it."
        )
    );
    assert_eq!(v.copy_late(), None);
}

/// A later session's start and the service's word that the session was lost end the request, as they end the request of a failed stop.
#[test]
fn i864n3_a_later_session_and_a_lost_session_clear_the_request() {
    let mut events = begun();
    events.push(copy(5, 211, 1, 1));
    events.push(kept(6, 599, Some(598)));
    let mut later = events.clone();
    later.push(started(7, 700, 2));
    let v = view_of(later);
    assert_eq!(v.end_asked, None);
    assert_eq!(v.end_request_note(), None);
    let mut lost = events;
    lost.push(lost_event(7, &lost_session(1, 1_253, false), 1_253));
    let v = view_of(lost);
    assert_eq!(v.end_asked, None);
    assert_eq!(v.end_request_note(), None);
}

/// A session that started from the files the service read back and saved no copy of its own: its work is those files, which are newer
/// than the copy the view holds, and the note names them.
#[test]
fn i864n3_a_session_from_files_read_back_names_those_files() {
    let mut events = begun();
    events.push(copy(5, 211, 1, 1));
    events.push(lost_event(6, &lost_session(1, 1_253, true), 1_253));
    events.push(started(7, 1_260, 2));
    events.push(kept(8, 1_400, Some(1_399)));
    let v = view_of(events);
    let note = v
        .end_request_note()
        .expect("TRIGGER PRESENT: the worker said that its session was asked to end");
    assert_eq!(
        note,
        "The session was asked to end at 2026-11-14 07:23 UTC. The work at that request is in the files the service read back from \
         session 1's storage; ham pull 01JABCDEFGHJKMNPQRSTVWXYZ0 --snapshot downloads them."
    );
}

/// The client's reason word and sentence are the worker's: read from the worker's source. The sentence starts with the words the
/// client knows a request to end by.
#[test]
fn i864n3_the_reason_and_the_sentence_are_the_workers() {
    let worker = include_str!("../../agentd/src/direct/mod.rs");
    assert!(
        worker.contains(&format!(
            "pub const STOP_WORK_SAVED_REASON: &str = \"{KEPT_REASON}\";"
        )),
        "the worker's reason word of the notice that the work at a request to end is kept"
    );
    assert!(
        worker.contains(&format!("\"{KEPT}\"")),
        "the worker's sentence of the notice that the work at a request to end is kept"
    );
    let client = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/notice.rs"),
    )
    .unwrap();
    assert!(
        client.contains(&format!(
            "pub const STOP_WORK_SAVED: &str = \"{KEPT_REASON}\";"
        )),
        "the client's copy of the worker's reason word"
    );
    assert!(KEPT.starts_with(ham_core::notice::END_REQUEST_WORDS));
    // The notice shows the worker's sentence, and a notice without one the client's own words, never the reason word.
    let n = notice_of(&kept(5, 300, Some(299))).unwrap();
    assert_eq!(n.text, KEPT);
    let mut bare = kept(6, 300, None);
    if let Payload::Inline { value } = &mut bare.payload {
        value["detail"] = Value::Null;
    }
    let n = notice_of(&bare).unwrap();
    assert_eq!(n.text, KEPT_FALLBACK);
    assert!(n.text.starts_with(ham_core::notice::END_REQUEST_WORDS));
    assert!(!n.text.contains(KEPT_REASON), "{}", n.text);
}

/// An older client knows no `stop_work_saved` and prints "Notice from the run (<word>). <sentence>", cut to the longest notice line. The
/// worker's sentence fits there whole: a reason word of the same length that this client does not know takes that older path.
#[test]
fn i864n3_an_older_client_shows_the_whole_sentence() {
    let unknown = "stop_work_savex";
    assert_eq!(unknown.len(), KEPT_REASON.len());
    let mut e = kept(5, 300, Some(299));
    if let Payload::Inline { value } = &mut e.payload {
        value["reason"] = json!(unknown);
    }
    let n = notice_of(&e).unwrap();
    assert!(
        n.text
            .starts_with(&format!("Notice from the run ({unknown})")),
        "{}",
        n.text
    );
    assert!(
        n.text.ends_with(KEPT),
        "an older client cuts the worker's sentence: {}",
        n.text
    );
}

/// The view's own facts of the notice: a lost session and a later session end it, and a request whose work is kept after a copy that
/// was saved after an earlier request names the work it keeps, not that copy as one saved after the request.
#[test]
fn i864n3_the_view_holds_the_notice_until_the_session_is_over() {
    let mut events = begun();
    events.push(copy(5, 211, 1, 1));
    events.push(kept(6, 599, Some(598)));
    assert!(
        view_of(events.clone())
            .end_request_note()
            .is_some_and(|n| n.contains("The work at that request is in the saved copy")),
        "TRIGGER PRESENT: the note names the copy that holds the work"
    );
    let mut lost = events.clone();
    lost.push(lost_event(7, &lost_session(1, 1_253, false), 1_253));
    assert_eq!(view_of(lost).end_request_note(), None);
    let mut later = events;
    later.push(started(7, 700, 2));
    assert_eq!(view_of(later).end_request_note(), None);
    // A failed stop, a copy saved after it, then a second request whose work is kept.
    let mut again = begun();
    again.push(copy(5, 211, 1, 1));
    again.push(copy_notice(6, 300, STOP));
    again.push(copy(7, 310, 2, 1));
    again.push(kept(8, 400, Some(399)));
    assert_eq!(
        view_of(again).end_request_note().as_deref(),
        Some(
            "The session was asked to end at 2026-11-14 07:06 UTC. The work at that request is in the saved copy of 2026-11-14 07:05 \
             UTC; ham pull 01JABCDEFGHJKMNPQRSTVWXYZ0 --snapshot downloads it."
        )
    );
}

/// A run whose service reads a stopped session's storage back: after a request whose work is kept, the note does not add the sentence
/// about that read, because a copy or the files the session started from hold the work.
#[test]
fn i864n3_the_note_leaves_out_the_read_of_the_storage() {
    let mut events = begun();
    events[2] = h(
        3,
        189,
        EventType::SessionStarted,
        json!({"agentId": "direct", "engine": "cline", "modelId": "us.anthropic.claude-opus-5-5", "storageReadBack": true}),
    );
    events.push(copy(5, 211, 1, 1));
    let mut failed = events.clone();
    failed.push(copy_notice(6, 598, STOP));
    assert!(
        view_of(failed)
            .end_request_note()
            .unwrap()
            .contains(ham_core::saved_copy::READS_STORAGE_BACK),
        "TRIGGER PRESENT: the service reads the storage back for this run"
    );
    events.push(kept(6, 599, Some(598)));
    let note = view_of(events)
        .end_request_note()
        .expect("TRIGGER PRESENT: the worker said that its session was asked to end");
    assert!(
        !note.contains(ham_core::saved_copy::READS_STORAGE_BACK),
        "{note}"
    );
}

/// `end_request_note` is already `None` once `end_asked` is, so only this fact shows the clearing; line mode reads it
/// (`ham::watch::LineMemo`) and would hold back every later `saved:` line.
#[test]
fn d864n3fix_a_lost_session_and_a_later_session_clear_the_kept_notice() {
    let mut events = begun();
    events.push(copy(5, 211, 1, 1));
    events.push(kept(6, 599, Some(598)));
    assert!(
        view_of(events.clone()).end_work_saved.is_some(),
        "TRIGGER PRESENT: the view holds the worker's word that the work is kept"
    );
    let mut lost = events.clone();
    lost.push(lost_event(7, &lost_session(1, 1_253, false), 1_253));
    let v = view_of(lost);
    assert!(
        v.end_work_saved.is_none(),
        "a lost session clears the kept notice: {:?}",
        v.end_work_saved
    );
    assert!(!v.saved_after_end_asked);
    let mut later = events;
    later.push(started(7, 700, 2));
    let v = view_of(later);
    assert!(
        v.end_work_saved.is_none(),
        "a later session clears the kept notice: {:?}",
        v.end_work_saved
    );
    assert!(!v.saved_after_end_asked);
}
