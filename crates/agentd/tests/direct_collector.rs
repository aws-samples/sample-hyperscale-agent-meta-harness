//! The collector of the direct driver: it records what Cline does and never decides. Message
//! chunks become the final message, tool calls become `tool.summary` events, a progress line goes out at most once per 5 s and once
//! more when the message ends, its tail cut at a word or line start,
//! and a permission request (none is expected with `--auto-approve true`) is answered allow, never refused.
#![allow(clippy::unwrap_used)]

use agentd::acp::AcpHandler;
use agentd::direct::collector::DirectCollector;
use agentd::events::EventRecorder;
use harness_protocol::envelope::{EventType, Payload};
use serde_json::{Value, json};
use std::time::Duration;

fn update(u: Value) -> Value {
    json!({"sessionId": "s1", "update": u})
}

fn chunk(text: &str) -> Value {
    update(
        json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}),
    )
}

fn tool_call(id: &str, title: &str) -> Value {
    update(
        json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": title, "kind": "edit", "status": "pending"}),
    )
}

fn events(rec: &EventRecorder) -> Vec<(EventType, Value)> {
    rec.drain()
        .into_iter()
        .map(|e| match e.payload {
            Payload::Inline { value } => (e.event_type, value),
            other => panic!("not inline: {other:?}"),
        })
        .collect()
}

fn collector() -> (DirectCollector, std::sync::Arc<EventRecorder>) {
    let rec = EventRecorder::new("run-1", "direct");
    (DirectCollector::new(rec.clone()), rec)
}

#[tokio::test(start_paused = true)]
async fn message_chunks_join_into_the_final_message() {
    let (mut c, _) = collector();
    c.on_notification("session/update", &chunk("Added "));
    c.on_notification("session/update", &chunk("percent_change."));
    assert_eq!(c.final_message(), "Added percent_change.");
}

#[tokio::test(start_paused = true)]
async fn the_final_message_is_the_text_after_the_last_tool_call() {
    let (mut c, _) = collector();
    c.on_notification("session/update", &chunk("I will edit the file."));
    c.on_notification("session/update", &tool_call("t1", "Edit src/calc.py"));
    c.on_notification("session/update", &chunk("Done: added the function."));
    assert_eq!(c.final_message(), "Done: added the function.");
}

#[tokio::test(start_paused = true)]
async fn a_turn_that_ends_on_a_tool_call_keeps_the_last_words_before_it() {
    // Cline may finish with a tool call that carries no further text; its last words still stand.
    let (mut c, _) = collector();
    c.on_notification("session/update", &chunk("Working on it."));
    c.on_notification("session/update", &tool_call("t1", "Edit src/calc.py"));
    assert_eq!(c.final_message(), "Working on it.");
}

#[tokio::test(start_paused = true)]
async fn a_turn_with_no_text_at_all_has_no_final_message() {
    let (mut c, _) = collector();
    c.on_notification("session/update", &tool_call("t1", "Edit src/calc.py"));
    assert_eq!(c.final_message(), "");
}

#[tokio::test(start_paused = true)]
async fn control_characters_are_removed_from_the_final_message() {
    let (mut c, _) = collector();
    c.on_notification("session/update", &chunk("ok\u{0}\u{7}\nnext"));
    assert_eq!(c.final_message(), "ok\nnext");
}

#[tokio::test(start_paused = true)]
async fn each_tool_call_is_counted_and_recorded_as_a_tool_summary() {
    let (mut c, rec) = collector();
    c.on_notification("session/update", &tool_call("t1", "Edit src/calc.py"));
    c.on_notification("session/update", &tool_call("t2", "Run tests"));
    assert_eq!(c.tool_calls(), 2);
    let ev: Vec<_> = events(&rec)
        .into_iter()
        .filter(|(t, _)| *t == EventType::ToolSummary)
        .collect();
    assert_eq!(ev.len(), 2);
    assert_eq!(ev[0].1["toolCallId"], "t1");
    assert_eq!(ev[0].1["title"], "Edit src/calc.py");
    assert_eq!(ev[0].1["kind"], "edit");
    assert_eq!(ev[0].1["status"], "pending");
}

#[tokio::test(start_paused = true)]
async fn a_tool_call_update_is_recorded_as_turn_progress() {
    let (mut c, rec) = collector();
    c.on_notification(
        "session/update",
        &update(
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed"}),
        ),
    );
    let ev = events(&rec);
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0].0, EventType::TurnProgress);
    assert_eq!(ev[0].1, json!({"toolCallId": "t1", "status": "completed"}));
}

#[tokio::test(start_paused = true)]
async fn the_latest_message_goes_out_as_progress_at_most_once_per_five_seconds() {
    let (mut c, rec) = collector();
    c.on_notification("session/update", &chunk("first"));
    let first = events(&rec);
    assert_eq!(first.len(), 1, "the first message is reported at once");
    assert_eq!(first[0].0, EventType::TurnProgress);
    assert_eq!(first[0].1["kind"], "message");
    assert_eq!(first[0].1["turn"], 1);
    assert_eq!(first[0].1["text"], "first");

    // Inside 5 s: nothing more.
    c.on_notification("session/update", &chunk(" second"));
    tokio::time::advance(Duration::from_secs(4)).await;
    c.on_notification("session/update", &chunk(" third"));
    assert!(events(&rec).is_empty());

    // After 5 s: the text so far, once.
    tokio::time::advance(Duration::from_secs(2)).await;
    c.on_notification("session/update", &chunk("!"));
    let later = events(&rec);
    assert_eq!(later.len(), 1);
    assert_eq!(later[0].1["text"], "first second third!");
}

#[tokio::test(start_paused = true)]
async fn the_progress_text_is_the_last_2000_characters() {
    let (mut c, rec) = collector();
    let long = format!("{}{}", "a".repeat(600), "b".repeat(2_000));
    c.on_notification("session/update", &chunk(&long));
    let ev = events(&rec);
    let text = ev[0].1["text"].as_str().unwrap();
    assert_eq!(text.chars().count(), 2_000);
    assert!(text.chars().all(|ch| ch == 'b'));
}

fn message_texts(ev: &[(EventType, Value)]) -> Vec<String> {
    ev.iter()
        .filter(|(t, v)| *t == EventType::TurnProgress && v["kind"] == "message")
        .map(|(_, v)| v["text"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_message_is_written_once_more_when_a_tool_call_starts() {
    // Issue 846: the first chunk went out at once ("Al"), the rest came inside 5 s, and the tool call moved the text aside unwritten.
    let (mut c, rec) = collector();
    c.on_notification("session/update", &chunk("Al"));
    c.on_notification("session/update", &chunk("l tests pass; "));
    tokio::time::advance(Duration::from_secs(1)).await;
    c.on_notification("session/update", &chunk("now I commit."));
    c.on_notification("session/update", &tool_call("t1", "git commit"));
    let ev = events(&rec);
    assert_eq!(
        message_texts(&ev),
        ["Al", "All tests pass; now I commit."],
        "the whole message is written before the tool call"
    );
    let progress = ev
        .iter()
        .position(|(t, v)| {
            *t == EventType::TurnProgress && v["text"] == "All tests pass; now I commit."
        })
        .unwrap();
    let summary = ev
        .iter()
        .position(|(t, _)| *t == EventType::ToolSummary)
        .unwrap();
    assert!(
        progress < summary,
        "the message comes before the tool call it ends"
    );
}

#[tokio::test(start_paused = true)]
async fn a_message_already_written_whole_is_not_written_again_at_a_tool_call() {
    let (mut c, rec) = collector();
    c.on_notification("session/update", &chunk("Running the tests."));
    c.on_notification("session/update", &tool_call("t1", "Run tests"));
    // A tool call with no text before it writes no message either.
    c.on_notification("session/update", &tool_call("t2", "Run tests again"));
    assert_eq!(message_texts(&events(&rec)), ["Running the tests."]);
}

#[tokio::test(start_paused = true)]
async fn the_next_message_after_a_tool_call_is_its_own_text() {
    let (mut c, rec) = collector();
    c.on_notification("session/update", &chunk("First"));
    c.on_notification("session/update", &chunk(" step."));
    c.on_notification("session/update", &tool_call("t1", "Edit src/calc.py"));
    tokio::time::advance(Duration::from_secs(6)).await;
    c.on_notification("session/update", &chunk("Second"));
    c.on_notification("session/update", &chunk(" step."));
    c.on_notification("session/update", &tool_call("t2", "Run tests"));
    assert_eq!(
        message_texts(&events(&rec)),
        ["First", "First step.", "Second", "Second step."]
    );
}

#[tokio::test(start_paused = true)]
async fn a_cut_tail_starts_at_a_word() {
    // Issue 846: a 2,000-character tail began inside a word.
    let (mut c, rec) = collector();
    let long = format!("{}{}", "x".repeat(10), " alpha".repeat(400));
    c.on_notification("session/update", &chunk(&long));
    let texts = message_texts(&events(&rec));
    let text = &texts[0];
    assert!(text.chars().count() <= 2_000);
    assert!(
        long.ends_with(text.as_str()),
        "the tail is the end of the message"
    );
    assert!(
        text.starts_with("alpha"),
        "starts inside a word: {:?}",
        &text[..12]
    );
}

#[tokio::test(start_paused = true)]
async fn a_cut_tail_starts_at_the_next_line_when_one_starts_near_the_cut() {
    let (mut c, rec) = collector();
    // 30 lines of 98 characters: the last 2,000 characters start inside a word of line 10, 40 characters before line 11; the tail
    // starts at line 11, not at the next word of line 10.
    let line = format!("{}c\n", "ab ".repeat(32));
    let long = line.repeat(30);
    c.on_notification("session/update", &chunk(&long));
    let texts = message_texts(&events(&rec));
    let text = &texts[0];
    assert_eq!(text.chars().count(), 20 * 98);
    assert!(long.ends_with(text.as_str()));
    assert!(
        text.starts_with(&line),
        "starts at a line: {:?}",
        &text[..12]
    );
}

#[tokio::test(start_paused = true)]
async fn a_tail_cut_where_a_word_starts_keeps_that_word() {
    let (mut c, rec) = collector();
    // The 2,000 characters from the end start exactly at "word".
    let long = format!("{} {}", "z".repeat(50), "word".repeat(500));
    c.on_notification("session/update", &chunk(&long));
    let texts = message_texts(&events(&rec));
    assert_eq!(texts[0], "word".repeat(500));
}

#[tokio::test(start_paused = true)]
async fn a_tail_cut_at_a_word_start_with_more_words_after_it_keeps_that_first_word() {
    // The 2,000 characters from the end start exactly at "one": the cut is already at a word, so no word is skipped.
    let (mut c, rec) = collector();
    let long = format!("{} {}", "z".repeat(50), "one two ".repeat(250));
    c.on_notification("session/update", &chunk(&long));
    let texts = message_texts(&events(&rec));
    assert_eq!(texts[0], "one two ".repeat(250));
}

#[tokio::test(start_paused = true)]
async fn a_tail_that_starts_at_a_line_keeps_the_line_s_indentation() {
    // Indented lines (code, a list) of 96 characters: the last 2,000 characters start inside "abcd" of line 9, so the tail starts at
    // line 10 with its leading spaces kept.
    let (mut c, rec) = collector();
    let line = format!("    {}x\n", "abcd ".repeat(18));
    let long = line.repeat(30);
    c.on_notification("session/update", &chunk(&long));
    let texts = message_texts(&events(&rec));
    assert_eq!(texts[0], line.repeat(20), "the line lost its start");
}

#[tokio::test(start_paused = true)]
async fn a_word_start_further_in_than_a_fourth_of_the_tail_keeps_the_plain_cut() {
    // The cut falls inside a 600-character word: no word or line starts in the first 500 characters, so the tail is not shortened.
    let (mut c, rec) = collector();
    let long = format!("{} {}", "w".repeat(2_000), "end ".repeat(350));
    c.on_notification("session/update", &chunk(&long));
    let texts = message_texts(&events(&rec));
    assert_eq!(texts[0].chars().count(), 2_000);
    assert!(texts[0].starts_with(&"w".repeat(599)));
}

#[tokio::test(start_paused = true)]
async fn a_tail_of_only_white_space_after_the_cut_keeps_the_plain_cut() {
    let (mut c, rec) = collector();
    let long = format!("{}ab{}", "q".repeat(10), " ".repeat(2_000));
    c.on_notification("session/update", &chunk(&long));
    let texts = message_texts(&events(&rec));
    assert_eq!(texts[0], " ".repeat(2_000));
}

#[tokio::test(start_paused = true)]
async fn a_message_the_timer_wrote_after_its_last_chunk_is_not_written_again_at_a_tool_call() {
    let (mut c, rec) = collector();
    c.on_notification("session/update", &chunk("One"));
    c.on_notification("session/update", &chunk(" two"));
    tokio::time::advance(Duration::from_secs(6)).await;
    c.on_notification("session/update", &chunk(" three."));
    c.on_notification("session/update", &tool_call("t1", "Run tests"));
    assert_eq!(
        message_texts(&events(&rec)),
        ["One", "One two three."],
        "the timer's line already held the whole message"
    );
}

#[tokio::test(start_paused = true)]
async fn blank_text_after_the_last_line_writes_nothing_at_a_tool_call() {
    let (mut c, rec) = collector();
    c.on_notification("session/update", &chunk(" "));
    c.on_notification("session/update", &chunk("\n"));
    c.on_notification("session/update", &tool_call("t1", "Run tests"));
    assert_eq!(message_texts(&events(&rec)), [" "]);
}

#[tokio::test(start_paused = true)]
async fn a_new_prompt_first_writes_the_message_the_last_prompt_left_unwritten() {
    // A prompt can end without its answer (a watchdog, a cancel): the next prompt writes the last words before it forgets them.
    let (mut c, rec) = collector();
    c.on_notification("session/update", &chunk("Al"));
    c.on_notification("session/update", &chunk("l done."));
    c.begin_prompt();
    c.begin_prompt();
    assert_eq!(message_texts(&events(&rec)), ["Al", "All done."]);
}

#[tokio::test(start_paused = true)]
async fn usage_in_an_update_is_kept_and_none_stays_none() {
    let (mut c, _) = collector();
    assert_eq!(c.usage(), None);
    c.on_notification(
        "session/update",
        &update(json!({"sessionUpdate": "usage_update", "usage": {"inputTokens": 5, "outputTokens": 7, "cachedReadTokens": 1, "cachedWriteTokens": 2}})),
    );
    let u = c.usage().unwrap();
    assert_eq!((u.input_tokens, u.output_tokens), (5, 7));
    assert_eq!(
        (u.cache_read_input_tokens, u.cache_write_input_tokens),
        (1, 2)
    );
}

#[tokio::test(start_paused = true)]
async fn a_permission_request_is_allowed_with_the_first_allow_once_option_and_recorded() {
    let (mut c, rec) = collector();
    let params = json!({
        "sessionId": "s1",
        "toolCall": {"toolCallId": "t9", "title": "run_commands: npm test"},
        "options": [
            {"kind": "reject_once", "name": "Reject", "optionId": "reject_once"},
            {"kind": "allow_always", "name": "Always", "optionId": "allow_always"},
            {"kind": "allow_once", "name": "Allow", "optionId": "allow_once"},
        ],
    });
    let result = c.on_request("session/request_permission", &params).unwrap();
    assert_eq!(result["outcome"]["outcome"], "selected");
    assert_eq!(result["outcome"]["optionId"], "allow_once");
    let ev = events(&rec);
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0].0, EventType::PermissionRequested);
    assert_eq!(
        ev[0].1,
        json!({"toolCallId": "t9", "allowed": true, "auto": true, "title": "run_commands: npm test"})
    );
}

#[tokio::test(start_paused = true)]
async fn without_allow_once_it_takes_allow_always() {
    let (mut c, _) = collector();
    let params = json!({
        "toolCall": {"toolCallId": "t9", "title": "x"},
        "options": [
            {"kind": "reject_once", "optionId": "reject_once"},
            {"kind": "allow_always", "optionId": "always"},
        ],
    });
    let result = c.on_request("session/request_permission", &params).unwrap();
    assert_eq!(result["outcome"]["optionId"], "always");
}

#[tokio::test(start_paused = true)]
async fn a_request_with_no_allow_option_is_answered_cancelled_never_refused_by_choice() {
    let (mut c, _) = collector();
    let params = json!({
        "toolCall": {"toolCallId": "t9", "title": "x"},
        "options": [{"kind": "reject_once", "optionId": "reject_once"}],
    });
    let result = c.on_request("session/request_permission", &params).unwrap();
    assert_eq!(result["outcome"]["outcome"], "cancelled");
}

#[tokio::test(start_paused = true)]
async fn any_other_request_is_a_method_not_found_error() {
    let (mut c, _) = collector();
    let err = c.on_request("fs/read_text_file", &json!({})).unwrap_err();
    assert_eq!(err.0, -32601);
}

#[tokio::test(start_paused = true)]
async fn a_notification_that_is_not_a_session_update_changes_nothing() {
    let (mut c, rec) = collector();
    c.on_notification("session/other", &chunk("ignored"));
    assert_eq!(c.final_message(), "");
    assert!(events(&rec).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_new_prompt_forgets_the_last_prompt_s_words_so_a_blank_reply_is_blank() {
    // The final message belongs to the last prompt: a nudge answered with no text must not borrow the first prompt's text.
    let (mut c, _) = collector();
    c.on_notification("session/update", &chunk("I made a start."));
    assert_eq!(c.final_message(), "I made a start.");
    c.begin_prompt();
    assert_eq!(c.final_message(), "");
    c.on_notification("session/update", &chunk("DONE."));
    assert_eq!(c.final_message(), "DONE.");
}

#[tokio::test(start_paused = true)]
async fn secrets_the_collector_was_told_about_never_reach_an_event() {
    let rec = EventRecorder::new("run-1", "direct");
    let mut c =
        DirectCollector::new(rec.clone()).with_secrets(vec!["s3cr3t-value-123456".to_string()]);
    c.on_notification(
        "session/update",
        &chunk("the key is s3cr3t-value-123456 ok"),
    );
    c.on_notification(
        "session/update",
        &tool_call("t1", "run echo s3cr3t-value-123456"),
    );
    let all = serde_json::to_string(&events(&rec)).unwrap();
    assert!(!all.contains("s3cr3t-value-123456"), "{all}");
    assert!(
        !c.final_message().contains("s3cr3t-value-123456"),
        "{}",
        c.final_message()
    );
}

// ---- the facts of one attempt: what Cline's own stops look like from outside ---------------------------------------

fn call(id: &str, title: &str) -> Value {
    update(
        json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": title, "kind": "execute", "status": "pending"}),
    )
}

fn finished(id: &str, status: &str) -> Value {
    update(json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": status}))
}

#[tokio::test(start_paused = true)]
async fn identical_calls_at_the_tail_are_counted_and_a_different_one_starts_the_count_again() {
    let (mut c, _) = collector();
    for i in 0..5 {
        c.on_notification("session/update", &call(&format!("t{i}"), "sleep 25; date"));
    }
    assert_eq!(c.attempt_facts().identical_tail, 5);
    assert_eq!(c.attempt_facts().tool_calls, 5);
    c.on_notification("session/update", &call("t5", "cat progress.log"));
    assert_eq!(c.attempt_facts().identical_tail, 1);
    c.on_notification("session/update", &call("t6", "cat progress.log"));
    assert_eq!(c.attempt_facts().identical_tail, 2);
    assert_eq!(c.tool_calls(), 7, "the run-wide count is not the attempt's");
}

#[tokio::test(start_paused = true)]
async fn the_kind_is_part_of_what_makes_two_calls_identical() {
    let (mut c, _) = collector();
    c.on_notification("session/update", &call("t1", "run"));
    c.on_notification(
        "session/update",
        &update(
            json!({"sessionUpdate": "tool_call", "toolCallId": "t2", "title": "run", "kind": "read", "status": "pending"}),
        ),
    );
    assert_eq!(c.attempt_facts().identical_tail, 1);
}

#[tokio::test(start_paused = true)]
async fn failed_calls_in_a_row_are_counted_and_a_completed_call_ends_the_row() {
    let (mut c, _) = collector();
    for i in 0..6 {
        let id = format!("f{i}");
        c.on_notification("session/update", &call(&id, &format!("read file {i}")));
        c.on_notification("session/update", &finished(&id, "failed"));
    }
    let f = c.attempt_facts();
    assert_eq!((f.failed_tail, f.completed, f.tool_calls), (6, 0, 6));
    c.on_notification("session/update", &call("ok", "read the right file"));
    c.on_notification("session/update", &finished("ok", "completed"));
    let f = c.attempt_facts();
    assert_eq!((f.failed_tail, f.completed), (0, 1));
}

#[tokio::test(start_paused = true)]
async fn a_call_is_resolved_once_whatever_the_engine_repeats() {
    let (mut c, _) = collector();
    c.on_notification("session/update", &call("a", "x"));
    c.on_notification("session/update", &finished("a", "in_progress"));
    c.on_notification("session/update", &finished("a", "failed"));
    c.on_notification("session/update", &finished("a", "failed"));
    c.on_notification("session/update", &finished("a", "completed"));
    let f = c.attempt_facts();
    assert_eq!(f.failed_tail, 1, "a repeated terminal update counts once");
    assert_eq!(f.completed, 0, "the first terminal status stands");
}

#[tokio::test(start_paused = true)]
async fn a_call_that_arrives_already_finished_is_counted_too() {
    let (mut c, _) = collector();
    c.on_notification(
        "session/update",
        &update(
            json!({"sessionUpdate": "tool_call", "toolCallId": "d", "title": "echo", "kind": "execute", "status": "completed"}),
        ),
    );
    c.on_notification(
        "session/update",
        &update(
            json!({"sessionUpdate": "tool_call", "toolCallId": "e", "title": "cat", "kind": "execute", "status": "failed"}),
        ),
    );
    let f = c.attempt_facts();
    assert_eq!((f.completed, f.failed_tail), (1, 1));
}

#[tokio::test(start_paused = true)]
async fn a_new_prompt_starts_the_facts_over() {
    let (mut c, _) = collector();
    for i in 0..3 {
        c.on_notification("session/update", &call(&format!("t{i}"), "same"));
        c.on_notification("session/update", &finished(&format!("t{i}"), "failed"));
    }
    c.begin_prompt();
    let f = c.attempt_facts();
    assert_eq!(
        (f.tool_calls, f.completed, f.failed_tail, f.identical_tail),
        (0, 0, 0, 0)
    );
    c.on_notification("session/update", &call("n1", "same"));
    assert_eq!(
        c.attempt_facts().identical_tail,
        1,
        "the title of the earlier attempt does not carry over"
    );
    assert_eq!(c.tool_calls(), 4, "the run-wide count keeps going");
}

#[tokio::test(start_paused = true)]
async fn titles_are_compared_before_secrets_are_hidden() {
    // Two different commands that both print the same secret must not read as one repeated command.
    let (c, _) = collector();
    // Built at run time: no secret-shaped literal sits in the source.
    let secret = ["sk-live", "0123456789"].join("-");
    let mut c = c.with_secrets(vec![secret.clone()]);
    c.on_notification("session/update", &call("a", &format!("echo {secret} | wc")));
    c.on_notification(
        "session/update",
        &call("b", &format!("echo {secret} | md5")),
    );
    assert_eq!(c.attempt_facts().identical_tail, 1);
}
