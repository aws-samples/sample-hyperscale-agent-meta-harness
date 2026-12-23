//! Issue 1257: the words of a `next` message the stage stored before the first session of a run it holds (a run that waits to start:
//! `epoch` absent, session number 0) say that the run has not started and that the engine gets the text with its first prompt; every other
//! message keeps its words, and so does a message with no session on a run that is not held (`status_line_for`: `ham say` on a live run
//! before its session reported itself, `i1123_say_message.rs`). The help of `ham say`, `--next` and `--now` names the held run.
#![allow(clippy::unwrap_used)]

use ham_core::help::command_text;
use ham_core::messages::{held_status_line, status_line_for};
use harness_protocol::messages::{MessageMode, MessageState, MessageView};

fn view(state: MessageState, mode: MessageMode, epoch: Option<&str>, epoch_no: u32) -> MessageView {
    MessageView {
        acting_principal_arn: None,
        check: None,
        message_id: "01M5A2R7K3C9XJ4D8E6FQ0WT1N".into(),
        seq: 1,
        mode,
        state,
        text: "Delete the stale fixture first.".into(),
        epoch: epoch.map(str::to_string),
        epoch_no,
        reason: None,
        detail: None,
        delivered_turn: None,
        confirms: None,
        superseded_by: None,
        accepted_at: "2026-12-09T14:40:00Z".into(),
        updated_at: "2026-12-09T14:40:00Z".into(),
        history: Vec::new(),
        fetch_stage: None,
    }
}

#[test]
fn i1257_a_next_message_with_no_session_waits_for_the_run_to_start_and_its_first_prompt() {
    let m = view(MessageState::Pending, MessageMode::Next, None, 0);
    assert_eq!(
        held_status_line(Some("cline"), &m, 0),
        "waiting for the run to start: one waiting message goes out with Cline's first prompt, the others after its turns"
    );
    assert_eq!(
        held_status_line(Some("opencode"), &m, 0),
        "waiting for the run to start: one waiting message goes out with OpenCode's first prompt, the others after its turns"
    );
    assert_eq!(
        held_status_line(None, &m, 0),
        held_status_line(Some("cline"), &m, 0)
    );
}

#[test]
fn i1257_a_message_with_a_session_keeps_its_words() {
    let m = view(MessageState::Pending, MessageMode::Next, Some("sess-1"), 1);
    assert_eq!(
        held_status_line(Some("cline"), &m, 1),
        "waiting for Cline to finish its turn"
    );
    // A message with no session on a run that is not held keeps the words of a turn end.
    let m = view(MessageState::Pending, MessageMode::Next, None, 0);
    assert_eq!(
        status_line_for(Some("cline"), &m, 0),
        "waiting for Cline to finish its turn"
    );
    for state in [
        MessageState::Dispatching,
        MessageState::Withdrawn,
        MessageState::Rejected,
    ] {
        let before = view(state, MessageMode::Next, None, 0);
        assert_eq!(
            held_status_line(Some("cline"), &before, 0),
            status_line_for(Some("cline"), &before, 0),
            "{state:?}"
        );
    }
    let now = view(MessageState::Pending, MessageMode::Now, None, 0);
    assert_eq!(
        held_status_line(Some("cline"), &now, 0),
        "waiting to interrupt Cline"
    );
}

#[test]
fn i1257_the_help_of_say_names_the_held_run() {
    let help = command_text("say")
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        help.contains(
            "A run that waits to start (--after or --start-at) takes --next: the coding agent gets the text with its first prompt."
        ),
        "{help}"
    );
    assert!(
        help.contains(
            "On a run that waits to start, it queues the text for the run's first prompt."
        ),
        "{help}"
    );
    assert!(
        help.contains("A run that waits to start has no turn to interrupt; use --next."),
        "{help}"
    );
}
