//! What the user said to a run after its first prompt, as the goal loop takes it (issue 1155).
//!
//! The goal loop's prompts quote the goal of the run, which is the run's first prompt. A message the user sends later changes
//! what the user wants, and a round that quotes the first prompt alone can undo it: a run whose user stopped a command with `/now` ran
//! the command again in the loop's next round. So a later message is part of the goal ([`goal_with_messages`] puts the user's later
//! messages under the goal, oldest first), and a message whose first word is "stop" ends the loop ([`is_stop_message`]), unless its
//! second word is one of [`STOP_NOUN_WORDS`] (issue 1163).

use super::settings::MAX_GOAL_TEXT;

/// The sentence above the quoted messages.
pub const MESSAGES_HEAD: &str = "The user's later messages to this run, oldest first. Where a message differs from the goal above or from \
an earlier message, follow the later one; the harness's own rules still hold.";

/// The second words that make "stop" the first half of a common noun (issue 1163): "Stop words in the index ...", "Stop signs ...",
/// "Stop loss orders ...". A message whose first word is "stop" and whose second word is one of these, as a whole word in any case, is
/// about the noun and joins the goal; every other message whose first word is "stop" ends the loop.
pub const STOP_NOUN_WORDS: [&str; 17] = [
    "words", "word", "sign", "signs", "loss", "losses", "list", "lists", "codon", "codons", "bit",
    "bits", "band", "bands", "gap", "gaps", "motion",
];

/// Whether `text` ends the goal loop: its first word is "stop" in any case, with no letter or digit right after it ("Stop.", "STOP!",
/// "Stop?", "Stop - wrong branch", "Stop — wrong branch", "stop the build", "Stop editing the README."), the rule of release 5.55: a space,
/// a line break or any mark may follow. Issue 1163 narrows it once: when the next word, after spaces
/// or tabs on the same line, is one of [`STOP_NOUN_WORDS`] as a whole word ("Stop words in the index ...", "Stop-words"), the message
/// joins the goal. "Please stop", "Stopping" and "stopwatch" do not end the loop either.
pub fn is_stop_message(text: &str) -> bool {
    let text = text.trim_start();
    let Some(head) = text.get(..4) else {
        return false;
    };
    if !head.eq_ignore_ascii_case("stop") {
        return false;
    }
    let rest = &text[4..];
    if rest.chars().next().is_some_and(char::is_alphanumeric) {
        return false;
    }
    // "Stop-words": the hyphen joins the two halves of the noun.
    let after = rest
        .strip_prefix('-')
        .unwrap_or_else(|| rest.trim_start_matches([' ', '\t']));
    let word: String = after.chars().take_while(|c| c.is_alphanumeric()).collect();
    !STOP_NOUN_WORDS
        .iter()
        .any(|w| w.eq_ignore_ascii_case(&word))
}

/// One message of the goal, with what the harness knows of its delivery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heard {
    pub text: String,
    /// Issue 1163: a message from an earlier machine that the control plane holds as handed to that machine with no report of its
    /// delivery. The goal quotes it under its label, [`UNCONFIRMED_LABEL`], so it never reads as an instruction the engine read.
    pub unconfirmed: bool,
}

impl Heard {
    /// A message that was delivered.
    pub fn delivered(text: &str) -> Self {
        Self {
            text: text.to_string(),
            unconfirmed: false,
        }
    }
}

/// The label of a message whose delivery is not confirmed, the words the first prompt of a new session gives it.
pub const UNCONFIRMED_LABEL: &str = "(handed to an earlier session, not confirmed as delivered)";

fn quoted(no: usize, m: &Heard) -> String {
    let label = if m.unconfirmed {
        format!(" {UNCONFIRMED_LABEL}")
    } else {
        String::new()
    };
    format!("Message {no}{label}:\n{}\n(end of message {no})\n", m.text)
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
    let heard: Vec<Heard> = messages.iter().map(|t| Heard::delivered(t)).collect();
    goal_with_heard(goal, &heard)
}

/// As [`goal_with_messages`], for messages that carry what is known of their delivery: a message whose delivery is not confirmed is
/// quoted under [`UNCONFIRMED_LABEL`] (issue 1163).
pub fn goal_with_heard(goal: &str, messages: &[Heard]) -> String {
    if messages.is_empty() {
        return goal.to_string();
    }
    let reserve =
        2 + MESSAGES_HEAD.len() + 1 + left_out(1).len().max(left_out(messages.len()).len());
    let whole = MAX_GOAL_TEXT.saturating_sub(reserve);
    let mut room = whole;
    let mut entries = Vec::new();
    let mut oldest_left_out = 0;
    for (i, m) in messages.iter().enumerate().rev() {
        let no = i + 1;
        let q = quoted(no, m);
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
