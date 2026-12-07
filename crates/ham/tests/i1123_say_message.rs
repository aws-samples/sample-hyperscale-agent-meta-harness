//! Issue 1123: the command line could not send a message to an active run. `ham say <runId> <text>` only answered an open question and,
//! with none, said "run X is not waiting for you" (the app's chat could send the message). `ham say <runId> <text> --next` now sends the text
//! as a message for after the current turn, and `--now` sends it as an interrupt. A plain `ham say` stays the answer to an open question: a
//! repeated answer after its question closed, and a say after `ham finish`, are refused with exit 1 and send nothing, as before. When the
//! run's session record offers messages, that refusal names the switches. A message is refused, and nothing is sent, while a question is
//! open, on a run that has ended and after a close that ends the run; a refusal of the message route is never turned into an answer.
//!
//! The binary runs against the local `/v1` API, which runs the real control-api handler and the real message ledger.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::api::Api;
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham_core::input::outcome_phrase;
use harness_protocol::direct::PROGRESS_INPUT_CLOSED;
use harness_protocol::envelope::EventType;
use harness_protocol::messages::{MessageMode, MessageState};
use home::{ham, home, new_run, text};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use support::Fake;

/// The sentence a plain `ham say` adds when the session takes both kinds of message.
const BOTH: &str =
    "To send the text as a message, add --next (after the current turn) or --now (an interrupt).";

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(
            &fake.endpoint,
            Signer::new(support::REGION, support::creds()),
        )
        .unwrap(),
    ))
}

/// A run whose direct agent works and takes messages, as a run on an image that takes them does.
async fn working(fake: &Fake, label: &str) -> String {
    let run = new_run(fake, label).await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    fake.mem.enable_messages(&run);
    run
}

/// The session's capability record of the first engine fixture, with the harness controls `controls`.
fn capabilities(controls: &[&str]) -> Value {
    let path = format!(
        "{}/../ham-core/tests/fixtures/capability/first-engine.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    v["harness"]["controls"] = json!(controls);
    v
}

/// A working run whose session record offers both kinds of message, as a session on a current image says.
async fn offering(fake: &Fake, label: &str) -> String {
    let run = working(fake, label).await;
    fake.mem.agent(
        &run,
        "direct",
        EventType::SessionCapabilities,
        capabilities(&["message.next", "message.now"]),
    );
    run
}

async fn stored(fake: &Fake, run: &str) -> usize {
    api(fake).list_messages(run).await.unwrap().messages.len()
}

fn sends(fake: &Fake, run: &str, route: &str) -> usize {
    fake.mem.posts(&format!("/v1/runs/{run}/{route}")).len()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1123_say_next_with_no_open_question_sends_a_message_for_after_the_turn() {
    let fake = Fake::start().await;
    let run = working(&fake, "i1123-next").await;
    let h = home(&fake, "i1123-next");
    let o = ham(&h, &["say", &run, "Use pytest fixtures.", "--next"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let page = api(&fake).list_messages(&run).await.unwrap();
    assert_eq!(page.messages.len(), 1, "one message is stored");
    let m = &page.messages[0];
    assert_eq!(
        (m.text.as_str(), m.mode, m.state),
        (
            "Use pytest fixtures.",
            MessageMode::Next,
            MessageState::Pending
        )
    );
    assert_eq!(
        text(&o.stdout).trim(),
        format!(
            "message {} for run {run} is pending: waiting for Cline to finish its turn",
            m.message_id
        )
    );
    assert_eq!(
        sends(&fake, &run, "input"),
        0,
        "nothing is sent as an answer"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1123_say_now_sends_an_interrupt_and_json_names_the_message() {
    let fake = Fake::start().await;
    let run = working(&fake, "i1123-now").await;
    let h = home(&fake, "i1123-now");
    let o = ham(
        &h,
        &[
            "say",
            &run,
            "Stop and read the README first.",
            "--now",
            "--json",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let page = api(&fake).list_messages(&run).await.unwrap();
    assert_eq!(page.messages.len(), 1);
    let m = &page.messages[0];
    assert_eq!(m.mode, MessageMode::Now);
    let line: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    assert_eq!(
        line,
        json!({"runId": run, "messageId": m.message_id, "mode": "now", "state": "pending", "outcome": "accepted"})
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1123_plain_say_with_no_open_question_sends_nothing_and_names_the_switches() {
    let fake = Fake::start().await;
    let run = offering(&fake, "i1123-plain").await;
    let h = home(&fake, "i1123-plain");
    let o = ham(&h, &["say", &run, "Use pytest fixtures."]).await;
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        text(&o.stderr).trim(),
        format!("ham: run {run} is not waiting for you. Cline has not asked it a question. {BOTH}")
    );
    assert_eq!(stored(&fake, &run).await, 0);
    assert_eq!(
        sends(&fake, &run, "messages"),
        0,
        "a plain say sends no message"
    );
    assert_eq!(sends(&fake, &run, "input"), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1123_an_open_question_is_still_answered_and_no_message_is_sent() {
    let fake = Fake::start().await;
    fake.mem.inner.lock().unwrap().auto_ack_input = true;
    let run = working(&fake, "i1123-asked").await;
    fake.mem.needs_input(&run, "engine_stop");
    let h = home(&fake, "i1123-asked");
    let o = ham(&h, &["say", &run, "Run the sleeps in the background."]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert!(sends(&fake, &run, "input") > 0, "the answer is sent");
    assert_eq!(stored(&fake, &run).await, 0);
}

/// The check's case (b): the guide's own example. After `ham finish` the run takes no further turn, so a plain say keeps the old sentence
/// (with no switch named) and a message is refused.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1123_say_after_finish_is_refused_and_sends_nothing() {
    let fake = Fake::start().await;
    fake.mem.inner.lock().unwrap().auto_ack_input = true;
    let run = offering(&fake, "i1123-finish").await;
    fake.mem.needs_input(&run, "engine_stop");
    let h = home(&fake, "i1123-finish");
    let o = ham(&h, &["finish", &run]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let o = ham(&h, &["say", &run, "again"]).await;
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        text(&o.stderr).trim(),
        format!(
            "ham: run {run} is not waiting for you. Its last question was answered with finish."
        )
    );
    for flag in ["--next", "--now"] {
        let o = ham(&h, &["say", &run, "again", flag]).await;
        assert_eq!(o.status.code(), Some(1), "{flag}");
        assert_eq!(
            text(&o.stderr).trim(),
            format!(
                "ham: run {run} takes no further turn: its last question was answered with finish; the message was not sent"
            ),
            "{flag}"
        );
    }
    assert_eq!(sends(&fake, &run, "messages"), 0);
    assert_eq!(stored(&fake, &run).await, 0);
}

/// The check's case (a): the same answer sent again after Cline took it (a script that retries after "queued, not acknowledged yet").
/// The second one is refused as before and nothing reaches Cline twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1123_a_retried_answer_after_its_question_closed_is_not_sent_again() {
    let fake = Fake::start().await;
    fake.mem.inner.lock().unwrap().auto_ack_input = true;
    let run = offering(&fake, "i1123-retry").await;
    fake.mem.needs_input(&run, "engine_stop");
    let h = home(&fake, "i1123-retry");
    let answer = "Run the sleeps in the background.";
    let o = ham(&h, &["say", &run, answer]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert_eq!(
        text(&o.stdout).trim(),
        "Cline took your message (same session)."
    );
    let o = ham(&h, &["say", &run, answer]).await;
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        text(&o.stderr).trim(),
        format!(
            "ham: run {run} is not waiting for you. Its last question was answered with a message. {BOTH}"
        )
    );
    assert_eq!(sends(&fake, &run, "input"), 1, "the answer went once");
    assert_eq!(sends(&fake, &run, "messages"), 0);
    assert_eq!(stored(&fake, &run).await, 0);
}

/// Every close that ends the run is a close after which no turn follows: a message is refused and a plain say names no switch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1123_a_close_that_ends_the_run_refuses_a_message() {
    let fake = Fake::start().await;
    for how in ["finish", "deadline", "cancelled", "ended"] {
        let label = format!("i1123-close-{how}");
        let run = offering(&fake, &label).await;
        let q = fake.mem.needs_input(&run, "engine_stop");
        fake.mem
            .input_event(&run, PROGRESS_INPUT_CLOSED, &q, json!({"how": how}));
        let h = home(&fake, &label);
        let phrase = outcome_phrase(how);
        let o = ham(&h, &["say", &run, "one more thing", "--next"]).await;
        assert_eq!(o.status.code(), Some(1), "{how}");
        assert_eq!(
            text(&o.stderr).trim(),
            format!(
                "ham: run {run} takes no further turn: its last question was {phrase}; the message was not sent"
            ),
            "{how}"
        );
        let o = ham(&h, &["say", &run, "one more thing"]).await;
        assert_eq!(o.status.code(), Some(1), "{how}");
        assert_eq!(
            text(&o.stderr).trim(),
            format!("ham: run {run} is not waiting for you. Its last question was {phrase}."),
            "{how}"
        );
        assert_eq!(sends(&fake, &run, "messages"), 0, "{how}");
    }
}

/// A question that closed when nobody answered in time does not end the run: the run goes on, and a message goes to it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1123_a_message_after_an_expired_question_is_sent() {
    let fake = Fake::start().await;
    let run = offering(&fake, "i1123-expired").await;
    let q = fake.mem.needs_input(&run, "engine_stop");
    fake.mem
        .input_event(&run, PROGRESS_INPUT_CLOSED, &q, json!({"how": "expired"}));
    let h = home(&fake, "i1123-expired");
    let o = ham(&h, &["say", &run, "carry on with the tests"]).await;
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        text(&o.stderr).trim(),
        format!(
            "ham: run {run} is not waiting for you. Its last question was closed when nobody answered in time. {BOTH}"
        )
    );
    let o = ham(&h, &["say", &run, "carry on with the tests", "--next"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert_eq!(stored(&fake, &run).await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1123_now_with_an_open_question_is_refused_and_sends_nothing() {
    let fake = Fake::start().await;
    let run = working(&fake, "i1123-now-asked").await;
    fake.mem.needs_input(&run, "engine_stop");
    let h = home(&fake, "i1123-now-asked");
    let o = ham(&h, &["say", &run, "Stop.", "--now"]).await;
    assert_eq!(o.status.code(), Some(1));
    let err = text(&o.stderr);
    assert!(
        err.contains("is waiting for your answer to a question; without --now, ham say answers it"),
        "{err}"
    );
    assert_eq!(sends(&fake, &run, "input"), 0);
    assert_eq!(stored(&fake, &run).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1123_next_with_an_open_question_is_refused_and_sends_nothing() {
    let fake = Fake::start().await;
    let run = working(&fake, "i1123-next-asked").await;
    fake.mem.needs_input(&run, "engine_stop");
    let h = home(&fake, "i1123-next-asked");
    let o = ham(&h, &["say", &run, "Use pytest fixtures.", "--next"]).await;
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        text(&o.stderr).trim(),
        "ham: Cline is waiting for your answer to a question; without --next, ham say answers it"
    );
    assert_eq!(sends(&fake, &run, "input"), 0);
    assert_eq!(sends(&fake, &run, "messages"), 0);
}

/// A question that opens between the client's read of the run and its send: the service answers 409 `question-open`, and the message is
/// refused with the question's id; the text is not sent as an answer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1123_a_question_that_opens_before_the_message_arrives_refuses_it() {
    let fake = Fake::start().await;
    let run = working(&fake, "i1123-race").await;
    fake.faults
        .question_before_message
        .store(1, Ordering::SeqCst);
    let h = home(&fake, "i1123-race");
    let o = ham(&h, &["say", &run, "Use pytest fixtures.", "--next"]).await;
    assert_eq!(o.status.code(), Some(1));
    let err = text(&o.stderr);
    assert!(
        err.starts_with(&format!("ham: run {run} did not take the message: ")),
        "{err}"
    );
    assert!(
        err.contains("Cline is waiting for your answer to a question (request "),
        "{err}"
    );
    assert!(
        err.trim_end()
            .ends_with("Without --next, ham say answers it."),
        "{err}"
    );
    assert_eq!(
        sends(&fake, &run, "input"),
        0,
        "no answer is sent in its place"
    );
    assert_eq!(stored(&fake, &run).await, 0);
}

/// A send whose answer never comes back: the service may have stored the message, so the refusal names its id and says that sending
/// the text again makes a second message.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1123_a_message_whose_answer_is_lost_names_its_id() {
    let fake = Fake::start().await;
    let run = working(&fake, "i1123-lost").await;
    fake.faults
        .message_drop_after_commit
        .store(50, Ordering::SeqCst);
    let h = home(&fake, "i1123-lost");
    let o = ham(&h, &["say", &run, "Use pytest fixtures.", "--next"]).await;
    assert_eq!(o.status.code(), Some(1));
    let err = text(&o.stderr);
    let page = api(&fake).list_messages(&run).await.unwrap();
    assert_eq!(page.messages.len(), 1, "the service stored it");
    let id = &page.messages[0].message_id;
    assert!(
        err.starts_with(&format!(
            "ham: it is not known whether run {run} stored message {id} ("
        )),
        "{err}"
    );
    assert!(
        err.trim_end()
            .ends_with("); sending the text again makes a second message"),
        "{err}"
    );
    assert_eq!(sends(&fake, &run, "input"), 0);
}

/// A run whose events cannot be read: the message is not sent, and the text is not sent as an answer in its place.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1123_a_message_to_a_run_that_cannot_be_read_is_not_sent() {
    let fake = Fake::start().await;
    let run = working(&fake, "i1123-unread").await;
    fake.faults.events_503.store(50, Ordering::SeqCst);
    let h = home(&fake, "i1123-unread");
    let o = ham(&h, &["say", &run, "Use pytest fixtures.", "--next"]).await;
    assert_eq!(o.status.code(), Some(1));
    let err = text(&o.stderr);
    assert!(
        err.starts_with(&format!("ham: reading run {run}: ")),
        "{err}"
    );
    assert!(
        err.trim_end().ends_with("; the message was not sent"),
        "{err}"
    );
    fake.faults.events_503.store(0, Ordering::SeqCst);
    assert_eq!(sends(&fake, &run, "messages"), 0);
    assert_eq!(sends(&fake, &run, "input"), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1123_now_is_refused_when_the_session_takes_no_interrupt() {
    let fake = Fake::start().await;
    let run = working(&fake, "i1123-no-now").await;
    fake.mem.agent(
        &run,
        "direct",
        EventType::SessionCapabilities,
        capabilities(&["message.next"]),
    );
    let h = home(&fake, "i1123-no-now");
    let o = ham(&h, &["say", &run, "Stop.", "--now"]).await;
    assert_eq!(o.status.code(), Some(1));
    assert!(
        text(&o.stderr).contains("this session does not take --now, an interrupt"),
        "{}",
        text(&o.stderr)
    );
    assert_eq!(stored(&fake, &run).await, 0);
    // A plain say names only the switch the session takes.
    let o = ham(&h, &["say", &run, "Stop."]).await;
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        text(&o.stderr).trim(),
        format!(
            "ham: run {run} is not waiting for you. Cline has not asked it a question. To send the text as a message after the current turn, add --next."
        )
    );
    // With --next the same text goes as a message for after the turn.
    let o = ham(&h, &["say", &run, "Stop.", "--next"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let page = api(&fake).list_messages(&run).await.unwrap();
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.messages[0].mode, MessageMode::Next);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1123_now_on_a_run_that_has_ended_is_refused_and_say_keeps_its_sentence() {
    let fake = Fake::start().await;
    let run = offering(&fake, "i1123-ended").await;
    fake.mem.block_direct_run(
        &run,
        "bundle validation failed: buildspec buildspec.yml",
        None,
    );
    let h = home(&fake, "i1123-ended");
    let o = ham(&h, &["say", &run, "Stop.", "--now"]).await;
    assert_eq!(o.status.code(), Some(1));
    assert!(
        text(&o.stderr).contains(&format!(
            "run {run} has ended: there is no turn to interrupt"
        )),
        "{}",
        text(&o.stderr)
    );
    let o = ham(&h, &["say", &run, "Stop.", "--next"]).await;
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        text(&o.stderr).trim(),
        format!("ham: run {run} has ended: no turn follows to take the message")
    );
    let o = ham(&h, &["say", &run, "hello"]).await;
    assert_eq!(o.status.code(), Some(1));
    // An ended run names no switch, also when its session took messages.
    assert_eq!(
        text(&o.stderr).trim(),
        format!("ham: run {run} is not waiting for you. Cline has not asked it a question.")
    );
    assert_eq!(stored(&fake, &run).await, 0);
}

/// A session record that is known but offers no message (no `message.next`): a plain `ham say` with no open question keeps the
/// sentence and names no switch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1123_a_known_session_that_offers_no_message_names_no_switch() {
    let fake = Fake::start().await;
    let run = working(&fake, "i1123-known-none").await;
    fake.mem.agent(
        &run,
        "direct",
        EventType::SessionCapabilities,
        capabilities(&[]),
    );
    let h = home(&fake, "i1123-known-none");
    let o = ham(&h, &["say", &run, "hello"]).await;
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        text(&o.stderr).trim(),
        format!("ham: run {run} is not waiting for you. Cline has not asked it a question.")
    );
    assert_eq!(stored(&fake, &run).await, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1123_a_session_that_takes_no_message_keeps_the_old_sentence() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "i1123-old").await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    let h = home(&fake, "i1123-old");
    let o = ham(&h, &["say", &run, "hello"]).await;
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(
        text(&o.stderr).trim(),
        format!("ham: run {run} is not waiting for you. Cline has not asked it a question.")
    );
    assert_eq!(stored(&fake, &run).await, 0);
    // A message to it is refused with the service's reason, and the text is not sent as an answer in its place.
    let o = ham(&h, &["say", &run, "hello", "--next"]).await;
    assert_eq!(o.status.code(), Some(1));
    let err = text(&o.stderr);
    assert!(
        err.starts_with(&format!("ham: run {run} did not take the message: ")),
        "{err}"
    );
    assert!(err.contains("(no-message-control)"), "{err}");
    assert_eq!(sends(&fake, &run, "input"), 0);
}
