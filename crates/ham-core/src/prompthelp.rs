//! Prompt help: the pure half of the suggestion that the New run form shows before a run starts. The helper (the utility model,
//! purpose [`UtilityPurpose::PromptHelp`](crate::utility::UtilityPurpose::PromptHelp)) sees the typed prompt and nothing else, and writes a
//! clearer wording of it; a person reads the suggestion beside the typed text and chooses which of the two is sent. This module holds what
//! is asked and what may come back: whether a prompt is asked about ([`worth_asking`]), whether the helper can read it whole
//! ([`helper_can_read`]), the user turn ([`user_turn`]), the helper's fixed text ([`system_text`]) and the judge of the reply ([`judge`]).
//! The call itself is the op `help-prompt` of `run-session`; `ham` shows the answer and sends what the person chose.
//!
//! There is no rule about how short a prompt must be: every prompt is asked about. The one bound is the helper's own input,
//! [`HELPER_INPUT_MAX_CHARS`]: a prompt the helper cannot read whole gets no suggestion, because a helper that read a part must not suggest
//! a rewrite of the whole. Nothing shaped like a credential goes to the helper.
//!
//! A suggestion is the one helper text that can become a prompt, and only after a person read it and chose it (`utility`, module comment).
//! It is never applied by the service, the worker or a script.

use crate::redact::redact_tokens;
use crate::sanitize::sanitize;
use crate::utility::{self, GuardReason, UtilityReply};

/// The most characters of a prompt the helper reads. A longer prompt is not sent in part: it gets no suggestion.
pub const HELPER_INPUT_MAX_CHARS: usize = 2_000;

/// The most characters a reply may have, tags included. It follows from the one bound the helper has: a clearer wording may be longer
/// than the prompt, and at most twice the longest prompt the helper reads ([`HELPER_INPUT_MAX_CHARS`]). A longer reply is refused.
pub const SUGGESTION_MAX_CHARS: usize = 2 * HELPER_INPUT_MAX_CHARS;

/// The `maxTokens` of the request. It follows from [`SUGGESTION_MAX_CHARS`]: the longest reply at about four characters a token is
/// 1,000 tokens, and 200 more leave room for the tags and for text whose tokens are shorter. A reply cut at this bound has no closing
/// tag, so the judge refuses it and the person reads the one notice line. `tests/b668_prompthelp.rs` holds both derivations.
pub const MAX_TOKENS: u32 = 1_200;

/// The version of the helper's fixed text and of the request shape. A smoke record of the purpose names it (`promptVersion`); a change
/// of the text or of the shape raises it and needs a new record.
pub const PROMPT_VERSION: &str = "ph-1";

/// What the helper writes inside the tags when no change makes the request clearer.
pub const NONE_WORD: &str = "NONE";

const OPEN: &str = "<prompt>";
const CLOSE: &str = "</prompt>";

const SYSTEM_TEXT: &str = include_str!("../assets/prompt-help-system.txt");

/// The helper's fixed text. No file and no setting changes it.
pub fn system_text() -> &'static str {
    SYSTEM_TEXT.trim()
}

/// Whether the helper is asked about `prompt`: it is not blank, and nothing in it is shaped like a credential. Control bytes are stripped
/// before the shapes are looked for, so an escape sequence inside a key does not hide it. The length plays no part.
pub fn worth_asking(prompt: &str) -> bool {
    let clean = sanitize(prompt.trim());
    !clean.trim().is_empty() && redact_tokens(&clean) == clean
}

/// Whether the helper can read `prompt` whole: at most [`HELPER_INPUT_MAX_CHARS`] characters (characters, not bytes) between its blank ends.
pub fn helper_can_read(prompt: &str) -> bool {
    prompt.trim().chars().count() <= HELPER_INPUT_MAX_CHARS
}

/// The user turn: the prompt inside `<request>` tags, with control bytes stripped, credential shapes hidden and `&`, `<` and `>` as
/// entities, so the prompt cannot close its tag or forge a reply tag. The caller asks [`worth_asking`] and [`helper_can_read`] first: this
/// function cuts nothing.
pub fn user_turn(prompt: &str) -> String {
    format!(
        "<request>\n{}\n</request>",
        utility::escape_angle(&utility::redacted_prompt(prompt.trim()))
    )
}

/// Why a reply is no suggestion and no "nothing to add" either: a fixed set of words, so a log field stays bounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Rejected {
    /// No text, or nothing between the tags.
    Empty,
    /// More than [`SUGGESTION_MAX_CHARS`] characters.
    TooLong,
    /// A check of [`utility::guard_chars`] on the whole raw reply failed.
    Guard(GuardReason),
    /// Not exactly one `<prompt>` followed by one `</prompt>` (a reply cut at the token bound ends here).
    Untagged,
}

impl Rejected {
    /// The fixed code.
    pub fn as_str(self) -> &'static str {
        match self {
            Rejected::Empty => "empty",
            Rejected::TooLong => "too_long",
            Rejected::Guard(g) => g.as_str(),
            Rejected::Untagged => "untagged",
        }
    }
}

/// The three entities of [`user_turn`] read back, `&amp;` last, so a prompt that holds angle brackets comes back as it was typed.
fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Whether `text` is the helper's word for "nothing to add": [`NONE_WORD`] whatever its case, with or without a closing full stop.
fn says_none(text: &str) -> bool {
    text.trim()
        .trim_end_matches('.')
        .trim_end()
        .eq_ignore_ascii_case(NONE_WORD)
}

/// The same text but for its blanks.
fn same_but_blanks(a: &str, b: &str) -> bool {
    a.split_whitespace().eq(b.split_whitespace())
}

/// Reads a reply. `Ok(Some(text))` is a suggestion for `prompt`; `Ok(None)` is "nothing to add" (the helper wrote [`NONE_WORD`] or gave
/// the prompt back as it saw it); `Err` is a reply that must not be shown. The checks run on the whole raw reply before any text is taken
/// from it: empty, the length, then the character checks every helper shares ([`utility::guard_chars`]: control characters, invisible
/// characters, a credential shape: the reply must come through the redaction unchanged, as the prompt must before it is sent). Then the
/// text between the one pair of tags is taken; text outside the tags is dropped.
///
/// There is no word rule here. The helper is told to keep names, paths and commands as written, and a path, a test's name or a link is
/// often longer than the 40 characters a run name allows a word (`utility::guard_raw`).
pub fn judge(reply: &UtilityReply, prompt: &str) -> Result<Option<String>, Rejected> {
    let raw = reply.text.as_str();
    if raw.trim().is_empty() {
        return Err(Rejected::Empty);
    }
    if raw.chars().count() > SUGGESTION_MAX_CHARS {
        return Err(Rejected::TooLong);
    }
    utility::guard_chars(raw).map_err(Rejected::Guard)?;
    if raw.matches(OPEN).count() != 1 || raw.matches(CLOSE).count() != 1 {
        return Err(Rejected::Untagged);
    }
    let inner = raw
        .split_once(OPEN)
        .and_then(|(_, rest)| rest.split_once(CLOSE))
        .map(|(inner, _)| inner)
        .ok_or(Rejected::Untagged)?;
    let text = unescape(inner.trim());
    if text.trim().is_empty() {
        return Err(Rejected::Empty);
    }
    // The echo is compared with the prompt as the helper saw it: without control bytes.
    if says_none(&text) || same_but_blanks(&text, &utility::redacted_prompt(prompt.trim())) {
        return Ok(None);
    }
    Ok(Some(text))
}
