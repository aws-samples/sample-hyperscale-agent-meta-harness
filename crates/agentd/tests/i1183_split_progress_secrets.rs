//! Issue 1183: a progress line of the engine's message is recorded as the chunks arrive, so a session value that arrives in two pieces
//! must not show its start in the line made between them. The collector holds back the end of the line that could start a hidden form
//! (the value or one of its encoded forms): at most [`SHOWN`] characters of such a start are ever shown, a held line goes out when the
//! next piece shows it was no value (or the value is whole and hidden), and it waits at most [`HOLD_LIMIT`], after which it goes out
//! without the start. The stand-in value is made at run time from ordinary words and the process id; it is no secret.
#![allow(clippy::unwrap_used)]

use agentd::acp::AcpHandler;
use agentd::direct::collector::DirectCollector;
use agentd::events::EventRecorder;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD};
use harness_protocol::envelope::{EventType, Payload};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// The most characters of the start of a hidden form that a progress line may show (`collector::PROGRESS_SHOWN_START_CHARS`).
const SHOWN: usize = 3;
/// The longest a progress line waits for the piece after it (`collector::PROGRESS_HOLD_LIMIT`).
const HOLD_LIMIT: Duration = Duration::from_secs(10);

/// A stand-in session value made now: ordinary words and the process id.
fn stand_in() -> String {
    format!("harbor-lantern-{}-meadow", std::process::id())
}

fn chunk(text: &str) -> Value {
    json!({"sessionId": "s1", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}})
}

fn collector(value: &str) -> (DirectCollector, Arc<EventRecorder>) {
    let rec = EventRecorder::new("run-1", "direct");
    (
        DirectCollector::new(rec.clone()).with_secrets(vec![value.to_string()]),
        rec,
    )
}

/// The texts of the message progress lines recorded since the last call.
fn lines(rec: &EventRecorder) -> Vec<String> {
    rec.drain()
        .into_iter()
        .filter(|e| e.event_type == EventType::TurnProgress)
        .filter_map(|e| match e.payload {
            Payload::Inline { value } if value["kind"] == "message" => {
                Some(value["text"].as_str().unwrap().to_string())
            }
            _ => None,
        })
        .collect()
}

/// The longest start of `form` (its first k characters) that `text` shows anywhere.
fn start_shown(text: &str, form: &str) -> usize {
    (1..=form.len())
        .rev()
        .find(|&k| text.contains(&form[..k]))
        .unwrap_or(0)
}

/// The value and the encoded forms the test checks: base64 in the standard alphabet with and without padding, and URL-safe.
fn forms(value: &str) -> Vec<String> {
    vec![
        value.to_string(),
        STANDARD.encode(value.as_bytes()),
        STANDARD_NO_PAD.encode(value.as_bytes()),
        URL_SAFE_NO_PAD.encode(value.as_bytes()),
    ]
}

fn assert_no_start(all: &[String], value: &str) {
    for line in all {
        for form in forms(value) {
            let shown = start_shown(line, &form);
            assert!(
                shown <= SHOWN,
                "a progress line shows {shown} characters of the start of a hidden form: {line:?}"
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn i1183_a_value_split_across_two_notifications_shows_no_start_in_any_progress_line() {
    let value = stand_in();
    let (mut c, rec) = collector(&value);
    c.on_notification(
        "session/update",
        &chunk(&format!("the value is {}", &value[..10])),
    );
    let mut all = lines(&rec);
    c.on_notification(
        "session/update",
        &chunk(&format!("{} and more", &value[10..])),
    );
    all.extend(lines(&rec));
    assert_no_start(&all, &value);
    assert_eq!(
        all.last().map(String::as_str),
        Some("the value is <redacted> and more"),
        "the line goes out once the value is whole and hidden: {all:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn i1183_a_base64_form_split_across_two_notifications_shows_no_start_in_any_progress_line() {
    let value = stand_in();
    let encoded = STANDARD.encode(value.as_bytes());
    let (mut c, rec) = collector(&value);
    c.on_notification(
        "session/update",
        &chunk(&format!("auth {}", &encoded[..12])),
    );
    let mut all = lines(&rec);
    c.on_notification(
        "session/update",
        &chunk(&format!("{} done", &encoded[12..])),
    );
    all.extend(lines(&rec));
    assert_no_start(&all, &value);
    assert_eq!(
        all.last().map(String::as_str),
        Some("auth <redacted> done"),
        "{all:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn i1183_a_held_line_is_released_without_the_start_when_the_hold_limit_ends() {
    let value = stand_in();
    let (mut c, rec) = collector(&value);
    c.on_notification("session/update", &chunk(&format!("word {}", &value[..10])));
    assert!(lines(&rec).is_empty(), "the line waits for the next piece");
    tokio::time::sleep(HOLD_LIMIT - Duration::from_secs(1)).await;
    assert!(
        lines(&rec).is_empty(),
        "the line still waits inside the limit"
    );
    tokio::time::sleep(Duration::from_secs(2)).await;
    let all = lines(&rec);
    assert_eq!(
        all,
        ["word "],
        "at the limit the line goes out without the start"
    );
    assert_no_start(&all, &value);
}

#[tokio::test(start_paused = true)]
async fn i1183_a_held_line_is_released_when_the_next_piece_shows_it_was_no_value() {
    let value = stand_in();
    let (mut c, rec) = collector(&value);
    c.on_notification("session/update", &chunk(&format!("go to {}", &value[..10])));
    assert!(lines(&rec).is_empty(), "the line waits for the next piece");
    tokio::time::sleep(Duration::from_secs(1)).await;
    c.on_notification("session/update", &chunk("ding now"));
    assert_eq!(
        lines(&rec),
        [format!("go to {}ding now", &value[..10])],
        "the next piece shows the text was no value: the whole line goes out at once"
    );
}

#[tokio::test(start_paused = true)]
async fn i1183_a_held_line_goes_out_without_the_start_at_the_next_tool_call() {
    let value = stand_in();
    let (mut c, rec) = collector(&value);
    c.on_notification("session/update", &chunk(&format!("note {}", &value[..10])));
    assert!(lines(&rec).is_empty(), "the line waits for the next piece");
    c.on_notification(
        "session/update",
        &json!({"sessionId": "s1", "update": {"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run", "kind": "execute", "status": "pending"}}),
    );
    let all = lines(&rec);
    assert_eq!(
        all,
        ["note "],
        "the message ended: the line goes out without the start"
    );
    assert_no_start(&all, &value);
}

#[tokio::test(start_paused = true)]
async fn i1183_a_short_ending_that_starts_a_form_is_shown_at_once() {
    // An ending of at most SHOWN characters is ordinary text far more often than a value: the line is not held for it.
    let value = stand_in();
    let (mut c, rec) = collector(&value);
    c.on_notification(
        "session/update",
        &chunk(&format!("see {}", &value[..SHOWN])),
    );
    assert_eq!(lines(&rec), [format!("see {}", &value[..SHOWN])]);
}

#[tokio::test(start_paused = true)]
async fn i1183_a_line_the_limit_released_counts_for_the_five_second_spacing_of_progress_lines() {
    // The limit's release is a progress line: the next one comes no sooner than 5 s after it, as every progress line does.
    let value = stand_in();
    let (mut c, rec) = collector(&value);
    c.on_notification("session/update", &chunk(&format!("word {}", &value[..10])));
    tokio::time::sleep(HOLD_LIMIT + Duration::from_secs(1)).await;
    assert_eq!(lines(&rec), ["word "], "the limit released the line");
    c.on_notification("session/update", &chunk("ding now"));
    assert!(
        lines(&rec).is_empty(),
        "a chunk 1 s after the released line makes no line of its own"
    );
    // 13 s after the hold began, 3 s after the release: the spacing counts from the release, not from the line that was held.
    tokio::time::sleep(Duration::from_secs(2)).await;
    c.on_notification("session/update", &chunk(" and"));
    assert!(
        lines(&rec).is_empty(),
        "a chunk 3 s after the released line makes no line of its own"
    );
    tokio::time::sleep(Duration::from_secs(3)).await;
    c.on_notification("session/update", &chunk("!"));
    assert_eq!(lines(&rec), [format!("word {}ding now and!", &value[..10])]);
}

#[tokio::test(start_paused = true)]
async fn i1183_a_held_line_goes_out_without_the_start_when_the_collector_ends() {
    // The session's collector is dropped before the end sequence records `turn.ended`: a line still held goes out then.
    let value = stand_in();
    let (mut c, rec) = collector(&value);
    c.on_notification("session/update", &chunk(&format!("last {}", &value[..10])));
    assert!(lines(&rec).is_empty(), "the line waits for the next piece");
    drop(c);
    let all = lines(&rec);
    assert_eq!(
        all,
        ["last "],
        "the end releases the line without the start"
    );
    assert_no_start(&all, &value);
    tokio::time::sleep(HOLD_LIMIT * 2).await;
    assert!(
        lines(&rec).is_empty(),
        "the timer of the ended hold records nothing more"
    );
}

#[tokio::test(start_paused = true)]
async fn i1183_a_held_line_goes_out_without_the_start_at_a_new_prompt() {
    let value = stand_in();
    let (mut c, rec) = collector(&value);
    c.on_notification("session/update", &chunk(&format!("then {}", &value[..10])));
    assert!(lines(&rec).is_empty(), "the line waits for the next piece");
    c.begin_prompt();
    let all = lines(&rec);
    assert_eq!(
        all,
        ["then "],
        "a new prompt releases the line without the start"
    );
    assert_no_start(&all, &value);
}

#[tokio::test(start_paused = true)]
async fn i1183_a_value_split_across_three_pieces_updates_the_held_line_and_the_limit_releases_it() {
    // The first piece opens a value; the second ends it (hidden) and opens it again, so the held line moves on to the newer text
    // without its ending; the third piece still leaves that start open, and the limit releases the newest held line.
    let value = stand_in();
    let (mut c, rec) = collector(&value);
    c.on_notification("session/update", &chunk(&format!("alpha {}", &value[..8])));
    assert!(lines(&rec).is_empty(), "the line waits for the next piece");
    tokio::time::sleep(Duration::from_secs(1)).await;
    c.on_notification(
        "session/update",
        &chunk(&format!("{} beta {}", &value[8..], &value[..8])),
    );
    assert!(
        lines(&rec).is_empty(),
        "the second piece leaves a start open"
    );
    tokio::time::sleep(Duration::from_secs(1)).await;
    c.on_notification("session/update", &chunk(&value[8..14]));
    assert!(
        lines(&rec).is_empty(),
        "the third piece leaves the start open"
    );
    tokio::time::sleep(HOLD_LIMIT - Duration::from_secs(1)).await;
    let all = lines(&rec);
    assert_eq!(
        all,
        ["alpha <redacted> beta "],
        "the limit releases the held line as the second piece left it, without the open start"
    );
    assert_no_start(&all, &value);
}

#[tokio::test(start_paused = true)]
async fn i1183_text_after_a_release_at_the_limit_goes_out_when_the_message_ends_before_the_tool_call()
 {
    // The limit released the line; the piece that ends the value comes 1 s later, inside the 5 s spacing, so it waits for the
    // message's end, which writes it before the summary of the tool call that ends the message.
    let value = stand_in();
    let (mut c, rec) = collector(&value);
    c.on_notification("session/update", &chunk(&format!("alpha {}", &value[..8])));
    tokio::time::sleep(Duration::from_secs(1)).await;
    c.on_notification("session/update", &chunk(&value[8..14]));
    tokio::time::sleep(HOLD_LIMIT).await;
    assert_eq!(lines(&rec), ["alpha "], "the limit released the line");
    c.on_notification("session/update", &chunk(&format!("{} gamma", &value[14..])));
    assert!(
        lines(&rec).is_empty(),
        "a piece 1 s after the released line makes no line of its own"
    );
    c.on_notification(
        "session/update",
        &json!({"sessionId": "s1", "update": {"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run", "kind": "execute", "status": "pending"}}),
    );
    let ev = rec.drain();
    let progress = ev
        .iter()
        .position(|e| {
            e.event_type == EventType::TurnProgress
                && matches!(&e.payload, Payload::Inline { value } if value["text"] == "alpha <redacted> gamma")
        })
        .expect("the message's end writes the text after the release");
    let summary = ev
        .iter()
        .position(|e| e.event_type == EventType::ToolSummary)
        .unwrap();
    assert!(
        progress < summary,
        "the message comes before the tool call it ends"
    );
}

#[tokio::test(start_paused = true)]
async fn i1183_a_held_line_goes_out_without_the_start_when_the_prompt_is_answered() {
    // The prompt's answer ends the message: a line still held goes out then, not at the limit.
    let value = stand_in();
    let (mut c, rec) = collector(&value);
    c.on_notification("session/update", &chunk(&format!("done {}", &value[..10])));
    assert!(lines(&rec).is_empty(), "the line waits for the next piece");
    c.message_ended();
    let all = lines(&rec);
    assert_eq!(
        all,
        ["done "],
        "the answer releases the line without the start"
    );
    assert_no_start(&all, &value);
    tokio::time::sleep(HOLD_LIMIT * 2).await;
    assert!(
        lines(&rec).is_empty(),
        "the timer of the ended hold records nothing more"
    );
}

#[tokio::test(start_paused = true)]
async fn i1183_a_line_the_spacing_held_back_goes_out_at_the_answer_without_an_open_start() {
    // The first chunk went out at once; the next came inside 5 s and ends in the start of a value: the message's end writes the
    // line at once, without that start.
    let value = stand_in();
    let (mut c, rec) = collector(&value);
    c.on_notification("session/update", &chunk("Al"));
    tokio::time::sleep(Duration::from_secs(1)).await;
    c.on_notification("session/update", &chunk(&format!("so {}", &value[..10])));
    assert_eq!(
        lines(&rec),
        ["Al"],
        "the spacing holds the second chunk back"
    );
    c.message_ended();
    let all = lines(&rec);
    assert_eq!(
        all,
        ["Also "],
        "the message's end writes the line without the start"
    );
    assert_no_start(&all, &value);
}

/// Issue 1218: a stand-in value made now whose 4th character is a `/`, so its `\/` form (a JSON writer that escapes the slash) has a
/// `\` as its 4th character.
fn slashed_stand_in() -> String {
    format!("orc/hard-lantern-{}-meadow", std::process::id())
}

#[tokio::test(start_paused = true)]
async fn i1218_a_text_that_ends_in_three_characters_of_the_escaped_form_and_its_backslash_is_held()
{
    // The chunk ends with `orc\`: the first 4 characters of the `\/` form. The trailing `\` is not the escape of a line break but
    // the form's own next byte, so it counts with the start, and the line waits instead of showing 4 characters of the form.
    let value = slashed_stand_in();
    let escaped = value.replace('/', "\\/");
    let (mut c, rec) = collector(&value);
    c.on_notification(
        "session/update",
        &chunk(&format!("the value is {}", &escaped[..SHOWN + 1])),
    );
    let mut all = lines(&rec);
    c.on_notification(
        "session/update",
        &chunk(&format!("{} and more", &escaped[SHOWN + 1..])),
    );
    all.extend(lines(&rec));
    for line in &all {
        let shown = start_shown(line, &escaped);
        assert!(
            shown <= SHOWN,
            "a progress line shows {shown} characters of the start of the \\/ form: {line:?}"
        );
    }
    assert_no_start(&all, &value);
    assert_eq!(
        all.last().map(String::as_str),
        Some("the value is <redacted> and more"),
        "the line goes out once the value is whole and hidden: {all:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn i1218_a_plain_text_that_ends_in_a_backslash_is_shown_at_once() {
    // No form's start goes on with this `\`: the line is not held for it.
    let value = slashed_stand_in();
    let (mut c, rec) = collector(&value);
    c.on_notification("session/update", &chunk("the folder is C:\\"));
    assert_eq!(lines(&rec), ["the folder is C:\\"]);
}
