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

/// Issue 1410: the sentence after the last quoted message, while the stage's `AGENTD_GOAL_MESSAGE_ANSWERS` is on. It asks for one line per
/// message in the engine's last message; at the run's end [`dispositions`] reads those lines, and the goal module tells the user of a
/// message with none or with a `NOT DONE` line.
pub const ANSWER_RULE: &str = "Before you end, do what each message asks. In your last message, after the checks of the goal, write one line \
for each message: `Message <N>: <what you did>`, or `NOT DONE: message <N> - <why>; <what someone must do>`.";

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
    /// Issue 1410: the number the user was told for this message in the module's note ("your message N"), counted over every message
    /// the module heard, stop messages and earlier sessions' messages included. The goal numbers its messages by their place in the
    /// goal; a note to the user names this number. 0: not told (a test's message).
    pub told: usize,
}

impl Heard {
    /// A message that was delivered.
    pub fn delivered(text: &str) -> Self {
        Self {
            text: text.to_string(),
            unconfirmed: false,
            told: 0,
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
    goal_with_heard(goal, &heard, false)
}

/// As [`goal_with_messages`], for messages that carry what is known of their delivery: a message whose delivery is not confirmed is
/// quoted under [`UNCONFIRMED_LABEL`] (issue 1163). With `answer` (issue 1410) the block ends with [`ANSWER_RULE`] after the last
/// message, and its length counts in the room the block keeps, so no message is cut for it; without, the block is as before.
pub fn goal_with_heard(goal: &str, messages: &[Heard], answer: bool) -> String {
    if messages.is_empty() {
        return goal.to_string();
    }
    let rule = if answer {
        format!("{ANSWER_RULE}\n")
    } else {
        String::new()
    };
    let reserve = 2
        + MESSAGES_HEAD.len()
        + 1
        + left_out(1).len().max(left_out(messages.len()).len())
        + rule.len();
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
    out.push_str(&rule);
    out
}

/// Whether `text` alone fits in the block, so the goal prompts quote it (the words of the run's record say so).
pub fn fits(text: &str) -> bool {
    fits_with(text, false)
}

/// As [`fits`], for the block with the answer rule (`answer`, issue 1410) or without it.
pub fn fits_with(text: &str, answer: bool) -> bool {
    goal_with_heard("", &[Heard::delivered(text)], answer).contains(text)
}

/// Issue 1410: what the engine's last messages say of one message of the goal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Disposition {
    /// A line `Message <N>: <text>`.
    Acted,
    /// A line `NOT DONE: message <N> - <reason>`, with the reason up to the end of the line.
    NotActed(String),
    /// No line for the message.
    Missing,
}

/// The line without its leading spaces and list, table, quote and emphasis marks (`-`, `*`, `+`, `|`, `>`, `` ` ``, `1.`).
fn unmarked(line: &str) -> &str {
    let mut s = line.trim_start();
    loop {
        let before = s;
        for mark in ['-', '*', '+', '|', '>', '`', '_'] {
            if let Some(rest) = s.strip_prefix(mark) {
                s = rest.trim_start();
            }
        }
        let digits = s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if digits > 0
            && let Some(rest) = s[digits..].strip_prefix('.')
            && rest.starts_with(char::is_whitespace)
        {
            s = rest.trim_start();
        }
        if s.len() == before.len() {
            return s;
        }
    }
}

/// `s` without `word` at its start, in any case.
fn strip_word<'a>(s: &'a str, word: &str) -> Option<&'a str> {
    let head = s.get(..word.len())?;
    head.eq_ignore_ascii_case(word).then(|| &s[word.len()..])
}

/// After `message`: one or more spaces, an optional `#`, and a whole number (no digit right after it), then the rest.
fn number_after(s: &str) -> Option<(usize, &str)> {
    let rest = s.strip_prefix(char::is_whitespace)?.trim_start();
    let rest = rest.strip_prefix('#').unwrap_or(rest);
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let n = rest[..digits].parse::<usize>().ok()?;
    Some((n, &rest[digits..]))
}

/// One line as a disposition: the goal's number of the message and what the line says of it. The marks that close a line (`` ` ``, `*`, `_`,
/// `|`), the emphasis around the colon (`**Message 1:**`, `**NOT DONE:**`) and the marks that close `Message <N>` or `NOT DONE` before
/// its colon (`**Message 1**:`, `` `Message 1`: ``, `**NOT DONE**:`) are no part of its text. After the number of a NOT DONE line a
/// hyphen, an en dash, an em dash or a colon parts it from the reason.
fn line_disposition(line: &str) -> Option<(usize, Disposition)> {
    let closing = |c: char| c.is_whitespace() || matches!(c, '|' | '`' | '*' | '_');
    let s = unmarked(line).trim_end_matches(closing);
    if let Some(rest) = strip_word(s, "NOT DONE") {
        // The marks around the two words (`**NOT DONE:**`, `**NOT DONE**:`, `` `NOT DONE`: ``) are no part of the line.
        let rest = rest
            .trim_start_matches(['*', '`', '_'])
            .strip_prefix(':')?
            .trim_start_matches(closing);
        let (n, rest) = number_after(strip_word(rest, "message")?)?;
        let reason = rest
            .trim_start()
            .strip_prefix(['-', '\u{2013}', '\u{2014}', ':'])?
            .trim();
        return Some((n, Disposition::NotActed(reason.to_string())));
    }
    let (n, rest) = number_after(strip_word(s, "message")?)?;
    let text = rest
        .trim_start_matches(['*', '`', '_'])
        .strip_prefix(':')?
        .trim_start_matches(closing);
    (!text.is_empty()).then_some((n, Disposition::Acted))
}

/// Issue 1410: for each of `count` messages of the goal (the goal's numbers, 1 to `count`), what the lines of `texts` say of it (the
/// engine's last message, and the one before the review round when that round ran: newest first). Only lines count, never a mention: after
/// optional leading spaces and list, table, quote and emphasis marks, `Message <N>: <text>` with text after the colon is
/// [`Disposition::Acted`], and `NOT DONE: message <N> - <reason>` (any case, an optional `#` before N, a hyphen, an en dash, an em dash or
/// a colon after N) is [`Disposition::NotActed`] with the reason. N is a whole number. The goal's own quoted lines are no disposition
/// (`Message 2:` with nothing after it, `Message 2 is not quoted here ...`, `(end of message 2)`). Within one text a NotActed line wins
/// over an Acted line for the same message; across the texts the newest text with a line for the message decides, so a message the
/// review round made the engine do is Acted.
pub fn dispositions(count: usize, texts: &[&str]) -> Vec<Disposition> {
    let mut out = vec![Disposition::Missing; count];
    for text in texts {
        let mut this = vec![Disposition::Missing; count];
        for line in text.lines() {
            let Some((n, d)) = line_disposition(line) else {
                continue;
            };
            let Some(slot) = n.checked_sub(1).and_then(|i| this.get_mut(i)) else {
                continue;
            };
            match (&*slot, &d) {
                (Disposition::NotActed(_), _) => {}
                (_, Disposition::NotActed(_)) | (Disposition::Missing, _) => *slot = d,
                _ => {}
            }
        }
        for (slot, d) in out.iter_mut().zip(this) {
            if *slot == Disposition::Missing {
                *slot = d;
            }
        }
    }
    out
}
