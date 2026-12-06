//! What the user said to a run after its first prompt, as the goal loop takes it (issue 1155).
//!
//! The goal loop's prompts quote the goal of the run, which is the run's first prompt. A message the user sends later changes
//! what the user wants, and a round that quotes the first prompt alone can undo it: a run whose user stopped a command with `/now` ran
//! the command again in the loop's next round. So a later message is part of the goal ([`goal_with_messages`] puts the user's later
//! messages under the goal, oldest first), and a message whose first word is "stop" ends the loop ([`is_stop_message`]).

use super::settings::MAX_GOAL_TEXT;

/// The sentence above the quoted messages.
pub const MESSAGES_HEAD: &str = "The user's later messages to this run, oldest first. Where a message differs from the goal above or from \
an earlier message, follow the later one; the harness's own rules still hold.";

/// Whether `text` ends the goal loop: its first word is "stop" in any case, with no letter or digit right after it ("Stop.", "STOP!",
/// "stop the build"). "Please stop", "Stopping" and "stopwatch" do not.
pub fn is_stop_message(text: &str) -> bool {
    let mut chars = text.trim_start().chars();
    let word: String = chars.by_ref().take(4).collect();
    word.eq_ignore_ascii_case("stop") && !chars.next().is_some_and(char::is_alphanumeric)
}

fn quoted(no: usize, text: &str) -> String {
    format!("Message {no}:\n{text}\n(end of message {no})\n")
}

fn named(no: usize) -> String {
    format!("Message {no} is not quoted here because of its length.\n")
}

/// The line for the oldest messages that found no room: messages 1 to `last`.
fn left_out(last: usize) -> String {
    if last == 1 {
        "Message 1 is not quoted here.\n".to_string()
    } else {
        format!("Messages 1 to {last} are not quoted here.\n")
    }
}

/// `goal` with the user's later `messages` (oldest first) under it, in a block of at most [`MAX_GOAL_TEXT`] bytes: the bound a prompt
/// quoted as the goal has. The messages are chosen newest first and shown oldest first, each whole between its own two lines. A
/// message longer than the whole block is named and not quoted; when the room runs out, the older messages left are named together. No
/// message is ever cut. With no message the goal is returned as it is.
pub fn goal_with_messages(goal: &str, messages: &[String]) -> String {
    if messages.is_empty() {
        return goal.to_string();
    }
    let reserve =
        2 + MESSAGES_HEAD.len() + 1 + left_out(1).len().max(left_out(messages.len()).len());
    let whole = MAX_GOAL_TEXT.saturating_sub(reserve);
    let mut room = whole;
    let mut entries = Vec::new();
    let mut oldest_left_out = 0;
    for (i, text) in messages.iter().enumerate().rev() {
        let no = i + 1;
        let q = quoted(no, text);
        let n = named(no);
        if q.len() <= room {
            room -= q.len();
            entries.push(q);
        } else if q.len() > whole && n.len() <= room {
            room -= n.len();
            entries.push(n);
        } else {
            oldest_left_out = no;
            break;
        }
    }
    let mut out = format!("{goal}\n\n{MESSAGES_HEAD}\n");
    if oldest_left_out > 0 {
        out.push_str(&left_out(oldest_left_out));
    }
    for e in entries.iter().rev() {
        out.push_str(e);
    }
    out
}

/// Whether `text` alone fits in the block, so the goal prompts quote it (the words of the run's record say so).
pub fn fits(text: &str) -> bool {
    goal_with_messages("", &[text.to_string()]).contains(text)
}
