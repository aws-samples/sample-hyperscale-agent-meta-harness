//! The synonym call: the prompt, the Converse request, the reply parser and the judge.
//!
//! When a tag is first written for an owner, the utility model writes [`PER_TAG`] short search phrases for it, so the tag explorer's find
//! line can match the tag by what it means (`tagexplore::find_matches_with`). One call carries every tag of a run that has no entry yet,
//! as JSON data under request-local ids (`t1`, `t2`, ...): the model never sees a run, a prompt or an owner. Its reply is untrusted text.
//! [`judge_reply`] checks the whole reply first, as `runtag::judge` does (the stop reason, the size, control, invisible or credential-shaped
//! text: a reply that fails is refused as a whole and keeps nothing), then reads each asked tag's list: a phrase is kept when it is
//! lowercase printable ASCII letters, digits, hyphens and single spaces, at most `tagexplore::MAX_TAG_LEN` bytes, not the tag or its value,
//! and not a repeat. An id the request did not ask is ignored. A tag is stored only with exactly [`PER_TAG`] distinct valid phrases
//! ([`Judged::complete`]), so a short answer never seals the tag's entry and a later call can fill it.
//!
//! Everything here is pure. The call and the writes belong to `run-session` (`tag_synonyms`); the item is `runtag::dynamo::synonyms_put`.

use super::MAX_EFFECTIVE;
use crate::tagexplore::MAX_TAG_LEN;
use crate::utility::{GuardReason, guard_chars};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

/// The version of the prompt, written to the item with the synonyms (`synVer`).
pub const PROMPT_VERSION: &str = "ts-1";
/// The stop sequence: the model's closing tag ends the call.
pub const STOP: &str = "</synonyms>";
/// The phrases a tag keeps: exactly this many, or none is stored.
pub const PER_TAG: usize = 4;
/// The tokens one phrase may take in the reply: the prompt asks for 1 to 3 words of at most 40 characters, about 10 tokens, and the
/// quotes and the comma around it take 2.
const TOKENS_PER_PHRASE: u32 = 12;
/// The tokens of one tag's frame in the reply: its id, the colon, the brackets and the comma.
const TOKENS_PER_TAG: u32 = 8;
/// The tokens of the reply's own frame: the opening element, the braces and the line breaks.
const TOKENS_FRAME: u32 = 16;
/// The most tokens the model may write, derived from the most tags one call carries: [`PER_TAG`] (4) phrases for each of
/// `runtag::MAX_EFFECTIVE` (19) tags is 76 phrases; 76 x 12 + 19 x 8 + 16 = 912 + 152 + 16 = 1,080 tokens. A reply cut at this limit
/// ends with `max_tokens` and is refused as a whole.
pub const MAX_TOKENS: u32 = PER_TAG as u32 * MAX_EFFECTIVE as u32 * TOKENS_PER_PHRASE
    + MAX_EFFECTIVE as u32 * TOKENS_PER_TAG
    + TOKENS_FRAME;
/// The most bytes a reply may have; a longer one is refused before anything is read. 76 phrases of [`MAX_TAG_LEN`] bytes with their
/// quotes is under 10 KB, so a good reply is always far below it.
pub const MAX_REPLY_BYTES: usize = 16 * 1024;
/// The most phrases one tag's list may hold in a reply; a longer list refuses the whole reply.
pub const MAX_REPLY_PHRASES: usize = 12;
/// The most ids a reply may hold; more refuses the whole reply.
pub const MAX_REPLY_IDS: usize = 2 * MAX_EFFECTIVE;
/// The last line of the user turn.
pub const ASK: &str = "Write the synonyms of the tags above.";
/// The characters of the user turn around the object: `<tags>\n`, `\n</tags>\n\n` and [`ASK`].
const FRAME_CHARS: usize = "<tags>\n".len() + "\n</tags>\n\n".len() + ASK.len();
/// The most characters one entry of the object takes: the id (`"t19":`, 6), the quotes and the comma (3), and the tag with every
/// character escaped as six (`\u003c`), which only a tag that is no tag of the grammar would need.
const ENTRY_CHARS: usize = 6 + 3 + 6 * MAX_TAG_LEN;
/// The most characters of the user turn: [`MAX_EFFECTIVE`] entries, the braces and the frame. `UtilityPurpose::TagSynonyms` caps the
/// input at this.
pub const MAX_USER_TEXT_CHARS: usize = MAX_EFFECTIVE * ENTRY_CHARS + 2 + FRAME_CHARS;

const SYSTEM: &str = include_str!("../../assets/tag-synonyms-system.txt");

/// The system text of prompt `ts-1`, byte for byte (the asset file without its one trailing newline).
pub fn system_text() -> &'static str {
    SYSTEM.strip_suffix('\n').unwrap_or(SYSTEM)
}

/// The request-local id of the tag at `index` (0-based): `t1`, `t2`, ...
pub fn id_of(index: usize) -> String {
    format!("t{}", index + 1)
}

/// One tag as a JSON string with `<`, `>` and `&` escaped too, so no tag can close the element it travels in.
fn json_text(tag: &str) -> String {
    Value::String(tag.to_string())
        .to_string()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
}

/// The user turn: the tags as one JSON object from id to tag, in the order given, inside `<tags>`, then the ask.
pub fn user_text(tags: &[String]) -> String {
    let entries: Vec<String> = tags
        .iter()
        .enumerate()
        .map(|(i, tag)| format!("\"{}\":{}", id_of(i), json_text(tag)))
        .collect();
    format!("<tags>\n{{{}}}\n</tags>\n\n{ASK}", entries.join(","))
}

/// The Converse request body. `extra_fields` is the catalog row's `additionalModelRequestFields` (thinking off); `Null` leaves the
/// member out. No sampling field, no assistant turn, no tool: the last message is the user's.
pub fn request(extra_fields: &Value, tags: &[String]) -> Value {
    let mut body = json!({
        "system": [{"text": system_text()}],
        "messages": [{"role": "user", "content": [{"text": user_text(tags)}]}],
        "inferenceConfig": {"maxTokens": MAX_TOKENS, "stopSequences": [STOP]},
    });
    if !extra_fields.is_null() {
        body["additionalModelRequestFields"] = extra_fields.clone();
    }
    body
}

/// Why a reply, or one phrase of it, was refused: the code of the log line's counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reason {
    /// The reply ended at its token limit.
    StopMaxTokens,
    /// The model refused.
    StopRefusal,
    /// The service filtered the reply.
    StopContentFiltered,
    /// The model ended its turn without the closing tag.
    StopEndTurn,
    /// Any other stop reason.
    StopOther,
    /// The reply is over [`MAX_REPLY_BYTES`].
    RawShape,
    /// A control or bidirectional character anywhere in the reply.
    ControlChars,
    /// An invisible character anywhere in the reply.
    InvisibleChars,
    /// A credential shape anywhere in the reply.
    CredentialShape,
    /// The reply holds no text.
    NoText,
    /// No `<synonyms>` element, or one that is not an object of string lists.
    BadJson,
    /// More ids, or more phrases for one id, than a reply may hold.
    TooMany,
    /// An id the request did not ask (the phrases are ignored).
    UnknownId,
    /// An empty phrase.
    Empty,
    /// A phrase over `tagexplore::MAX_TAG_LEN` bytes.
    TooLong,
    /// A character other than lowercase ASCII letters, digits, hyphens and spaces.
    BadChar,
    /// A space at either end, or two in a row.
    BadSpace,
    /// The tag itself, or its value (with hyphens or spaces).
    SameAsTag,
    /// A phrase the tag already kept.
    Repeat,
}

impl Reason {
    /// The code of a log line: lower-case words joined by underscores.
    pub fn as_str(&self) -> &'static str {
        match self {
            Reason::StopMaxTokens => "stop_max_tokens",
            Reason::StopRefusal => "stop_refusal",
            Reason::StopContentFiltered => "stop_content_filtered",
            Reason::StopEndTurn => "stop_end_turn",
            Reason::StopOther => "stop_other",
            Reason::RawShape => "raw_shape",
            Reason::ControlChars => "control_chars",
            Reason::InvisibleChars => "invisible_chars",
            Reason::CredentialShape => "credential_shape",
            Reason::NoText => "no_text",
            Reason::BadJson => "bad_json",
            Reason::TooMany => "too_many",
            Reason::UnknownId => "unknown_id",
            Reason::Empty => "empty",
            Reason::TooLong => "too_long",
            Reason::BadChar => "bad_char",
            Reason::BadSpace => "bad_space",
            Reason::SameAsTag => "same_as_tag",
            Reason::Repeat => "repeat",
        }
    }
}

fn stop_reason(stop: &str) -> Reason {
    match stop {
        "max_tokens" => Reason::StopMaxTokens,
        "refusal" => Reason::StopRefusal,
        "content_filtered" | "guardrail_intervened" => Reason::StopContentFiltered,
        "end_turn" => Reason::StopEndTurn,
        _ => Reason::StopOther,
    }
}

fn guard_reason(g: GuardReason) -> Reason {
    match g {
        GuardReason::ControlChars => Reason::ControlChars,
        GuardReason::InvisibleChars => Reason::InvisibleChars,
        GuardReason::CredentialShape => Reason::CredentialShape,
        // `guard_chars` has no word rule; the arm keeps the match total.
        GuardReason::LongToken => Reason::RawShape,
    }
}

/// The lists of the last `<synonyms>` element of a reply, by id, in the reply's order: text before it is skipped, a closing tag (the stop
/// sequence normally cuts it) ends the element, an empty element is an empty object. Text that is not a JSON object of string lists, more
/// than [`MAX_REPLY_IDS`] ids or more than [`MAX_REPLY_PHRASES`] phrases in a list, or no element at all, refuses the whole reply.
pub fn parse_reply(text: &str) -> Result<Vec<(String, Vec<String>)>, Reason> {
    if text.trim().is_empty() {
        return Err(Reason::NoText);
    }
    let open = "<synonyms>";
    let Some(at) = text.rfind(open) else {
        return Err(Reason::BadJson);
    };
    let body = text[at + open.len()..]
        .split(STOP)
        .next()
        .unwrap_or("")
        .trim();
    if body.is_empty() {
        return Ok(Vec::new());
    }
    let object: Map<String, Value> = serde_json::from_str(body).map_err(|_| Reason::BadJson)?;
    if object.len() > MAX_REPLY_IDS {
        return Err(Reason::TooMany);
    }
    let mut out = Vec::with_capacity(object.len());
    for (id, list) in object {
        let Value::Array(items) = list else {
            return Err(Reason::BadJson);
        };
        if items.len() > MAX_REPLY_PHRASES {
            return Err(Reason::TooMany);
        }
        let phrases = items
            .into_iter()
            .map(|item| match item {
                Value::String(s) => Ok(s),
                _ => Err(Reason::BadJson),
            })
            .collect::<Result<Vec<String>, Reason>>()?;
        out.push((id, phrases));
    }
    Ok(out)
}

/// The checks on the whole raw text of a reply, in this order: the stop reason (only `stop_sequence` ends a good reply), the size
/// ([`MAX_REPLY_BYTES`]), [`guard_chars`] (control and bidirectional characters, invisible characters, a credential shape; the reply is
/// refused and never cleaned), then [`parse_reply`].
pub fn read_reply(stop: &str, text: &str) -> Result<Vec<(String, Vec<String>)>, Reason> {
    if stop != "stop_sequence" {
        return Err(stop_reason(stop));
    }
    if text.len() > MAX_REPLY_BYTES {
        return Err(Reason::RawShape);
    }
    guard_chars(text).map_err(guard_reason)?;
    parse_reply(text)
}

/// Why one phrase cannot be a synonym of `tag`, or `None` when it can.
fn phrase_problem(tag: &str, phrase: &str) -> Option<Reason> {
    if phrase.is_empty() {
        return Some(Reason::Empty);
    }
    if phrase.len() > MAX_TAG_LEN {
        return Some(Reason::TooLong);
    }
    // The tag itself first: it holds a colon, which the character rule would name instead.
    let value = tag.split_once(':').map_or(tag, |(_, v)| v);
    let hyphened = phrase.replace(' ', "-");
    if phrase == tag || hyphened == value {
        return Some(Reason::SameAsTag);
    }
    if !phrase
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b' ')
    {
        return Some(Reason::BadChar);
    }
    if phrase.starts_with(' ') || phrase.ends_with(' ') || phrase.contains("  ") {
        return Some(Reason::BadSpace);
    }
    None
}

/// What the judge made of a reply: per asked tag (in the request's order, each once) the valid phrases it kept, at most [`PER_TAG`],
/// and a reason for every phrase or reply it refused.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Judged {
    pub synonyms: Vec<(String, Vec<String>)>,
    pub rejects: Vec<Reason>,
}

impl Judged {
    /// The tags that may be stored: those with exactly [`PER_TAG`] distinct valid phrases, in the request's order.
    pub fn complete(&self) -> Vec<(String, Vec<String>)> {
        self.synonyms
            .iter()
            .filter(|(_, phrases)| phrases.len() == PER_TAG)
            .cloned()
            .collect()
    }
}

/// Judges the reply of a live call for the `tags` the request asked (the list [`request`] was built from, in its order). The whole reply
/// is checked first ([`read_reply`]); a reply that fails keeps nothing and gives its reason alone. Then each list of an asked id keeps
/// its valid phrases in order, each once, up to [`PER_TAG`]; an id the request did not ask is ignored (and counted as
/// [`Reason::UnknownId`]).
pub fn judge_reply(stop: &str, text: &str, tags: &[String]) -> Judged {
    let lists = match read_reply(stop, text) {
        Ok(lists) => lists,
        Err(reason) => {
            return Judged {
                synonyms: Vec::new(),
                rejects: vec![reason],
            };
        }
    };
    let mut out = Judged::default();
    let mut by_id: Vec<Option<Vec<String>>> = vec![None; tags.len()];
    for (id, phrases) in lists {
        let index = id
            .strip_prefix('t')
            .filter(|n| !n.starts_with('0'))
            .and_then(|n| n.parse::<usize>().ok())
            .and_then(|n| n.checked_sub(1))
            .filter(|i| *i < tags.len());
        match index {
            Some(i) if by_id[i].is_none() => by_id[i] = Some(phrases),
            _ => out.rejects.push(Reason::UnknownId),
        }
    }
    for (tag, phrases) in tags.iter().zip(by_id) {
        let Some(phrases) = phrases else { continue };
        let mut kept: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for phrase in phrases {
            if kept.len() >= PER_TAG {
                break;
            }
            if let Some(reason) = phrase_problem(tag, &phrase) {
                out.rejects.push(reason);
                continue;
            }
            if !seen.insert(phrase.replace(' ', "-")) {
                out.rejects.push(Reason::Repeat);
                continue;
            }
            kept.push(phrase);
        }
        out.synonyms.push((tag.clone(), kept));
    }
    out
}
