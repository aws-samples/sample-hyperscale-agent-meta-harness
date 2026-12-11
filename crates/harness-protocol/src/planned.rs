//!
//! - Issue 567: the person's tags at start (`StartDirectRunRequest.tags`, `RunSummary.startTags`); [`check_start_tags`].
//! - A recurring scheduled run (`StartDirectRunRequest.schedule`, `RunSummary.schedule` and `scheduledFrom`); [`schedule_refusal`].
//! - Issue 757: the ticket key (`StartDirectRunRequest.externalRef`, `RunSummary.externalRef`, the run list's query `externalRef`);
//!   [`external_ref_refusal`] and [`external_ref_filter_refusal`]. A tag is never used for it.
//! - Issue 21: the cost totals of `GET /v1/costs` (`CostsResponse`) and the price tier and cache dollars of a `CostLine`.
//! - Issue 938: `DirectEvidence.refusedStorageWrites` and the reason word [`DISK_STOP_NOTICE_REASON`].
//!
//! Until the run that builds a feature replaces it, control-api answers a request that uses the feature with 422 and the code of
//! [`not_served`] (one sentence that names the member), and stores nothing for it. The tags at start are served: control-api
//! stores them as the person's tags of the run, and [`TAGS_NOT_SERVED`] is the answer of a stage that declared them before. The schedule is
//! served (row R43): control-api holds the first run of a series and run-session writes each next run; [`SCHEDULE_NOT_SERVED`] is the answer
//! of a stage that declared it before. The start member `externalRef` is served: control-api keeps it on the
//! Run item and the search item, and [`EXTERNAL_REF_NOT_SERVED`] stays the answer of the run list filtered by `externalRef` and of a stage
//! that declared the member before. The cost totals are served (issues 21 and 845): `GET /v1/costs` answers and every priced cost line
//! carries its tier and cache dollars, so [`COSTS_NOT_SERVED`] is the answer of a stage that declared them before. Each check here is the
//! one check of `ham` and
//! control-api for its member; control-api already runs it before the 422, so a value that breaks it is a 400 with the check's sentence.
//!
//! The crate cannot depend on `ham-core`, so [`check_start_tags`] holds its own copy of the rules of a typed tag of
//! `ham_core::runtag::grammar` (`Origin::User`) and of `ham_core::runtag::MAX_USER`; a control-api test holds the copy to those constants.
//! The credential-shape scan of a tag (`ham_core::runtag::grammar::raw_checks`, which needs ham-core's redaction) is not in the copy: `ham`
//! normalises a typed tag with `normalize_typed` before it sends it, and control-api runs that scan beside this check when it serves the member.

use crate::api::v1::{ExternalRef, Schedule};

// ---- the 422 of a feature that the stage does not serve yet -----------------------------------------------------------------------------

/// The status of the answer to a request that uses a feature this stage declares and does not serve yet.
pub const NOT_SERVED_STATUS: u16 = 422;
/// The code of a start that sets `tags`.
pub const TAGS_NOT_SERVED: &str = "tags-not-served";
/// The code of a start that sets `schedule`.
pub const SCHEDULE_NOT_SERVED: &str = "schedule-not-served";
/// The code of a start that sets `externalRef` and of the run list filtered by it.
pub const EXTERNAL_REF_NOT_SERVED: &str = "external-ref-not-served";
/// The code of `GET /v1/costs` (issue 21).
pub const COSTS_NOT_SERVED: &str = "costs-not-served";

/// What a request asks for that this stage does not serve yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotServed {
    /// `StartDirectRunRequest.tags`.
    Tags,
    /// `StartDirectRunRequest.schedule`.
    Schedule,
    /// `StartDirectRunRequest.externalRef`.
    ExternalRef,
    /// The query `externalRef` of `GET /v1/runs`.
    ExternalRefFilter,
    /// `GET /v1/costs`.
    Costs,
}

/// The code and the one sentence of the 422 for `what`.
pub fn not_served(what: NotServed) -> (&'static str, &'static str) {
    match what {
        NotServed::Tags => (
            TAGS_NOT_SERVED,
            "This stage does not serve the start member tags yet; start the run without it and add its tags with /tag.",
        ),
        NotServed::Schedule => (
            SCHEDULE_NOT_SERVED,
            "This stage does not serve the start member schedule yet; start the run without it, or hold one start with startWhen.",
        ),
        NotServed::ExternalRef => (
            EXTERNAL_REF_NOT_SERVED,
            "This stage does not serve the start member externalRef yet; start the run without it.",
        ),
        NotServed::ExternalRefFilter => (
            EXTERNAL_REF_NOT_SERVED,
            "This stage does not serve the run list filter externalRef yet; list the runs without it.",
        ),
        NotServed::Costs => (
            COSTS_NOT_SERVED,
            "This stage does not serve GET /v1/costs yet; the cost of one run is in GET /v1/runs/{runId}.",
        ),
    }
}

// ---- the 409 of an older client (root AGENTS.md: `<feature>-needs-update`) ---------------------------------------------------------------

/// The query word of `POST /v1/runs/{runId}/cancel` with which a client says it knows schedules (`schedule=1`, [`SCHEDULE_QUERY_VALUE`]).
/// An older `ham` reads a run that a schedule started as a plain run and cannot say whether its cancel ends this one start or the
/// schedule. Once the stage serves schedules, a cancel of such a run without the word is answered 409 [`SCHEDULE_NEEDS_UPDATE_CODE`] with
/// [`SCHEDULE_NEEDS_UPDATE`], and nothing is changed. control-api answers it for every `active` run that carries a schedule.
pub const SCHEDULE_QUERY: &str = "schedule";
/// The one value of [`SCHEDULE_QUERY`].
pub const SCHEDULE_QUERY_VALUE: &str = "1";
/// The code of that 409; it ends in `ham_core::update::NEEDS_UPDATE_SUFFIX`.
pub const SCHEDULE_NEEDS_UPDATE_CODE: &str = "schedule-needs-update";
/// The sentence of that 409.
pub const SCHEDULE_NEEDS_UPDATE: &str = "this run starts again on a schedule and needs a newer ham to cancel; run ham update and ask again";

/// The reason word of the question a run asks when it stops on a full or refusing disk (the `needs-input` reason of agentd's stop), and,
/// until a worker of protocol 1.84.0 or later sends [`DISK_STOP_NOTICE_REASON`], of the `notify` event of that stop too. The question keeps it.
pub const DISK_FULL_REASON: &str = "disk_full";
/// Issue 938: the reason word of the `notify` event (`turn.progress`, kind `notify`) that tells the user a run stopped on its disk: its own
/// word beside [`DISK_FULL_REASON`], which the question keeps. The notify event's reason words are plain text and no contract file lists
/// them, so the word is this constant. A later run makes the worker send it and the client read it; a client of before reads an unknown
/// reason word as a notice with the worker's sentence.
pub const DISK_STOP_NOTICE_REASON: &str = "disk_stop";

/// The most tags a start may carry: `ham_core::runtag::MAX_USER`, the most tags a person may add to one run.
pub const MAX_START_TAGS: usize = 12;
/// The kinds of a tag (`ham_core::runtag::grammar::KINDS`).
pub const TAG_KINDS: [&str; 3] = ["project", "topic", "tech"];
/// The most bytes of a raw tag (`ham_core::runtag::grammar::RAW_MAX`).
pub const TAG_RAW_MAX: usize = 64;
/// The most characters of one word of a value (`ham_core::runtag::grammar::WORD_MAX`).
pub const TAG_WORD_MAX: usize = 16;
/// The most words of a typed tag's value (the `Origin::User` limits of `ham_core::runtag::grammar`).
pub const TAG_WORDS_MAX: usize = 6;
/// The most characters of a typed tag's value.
pub const TAG_VALUE_MAX: usize = 40;
/// The most characters of a typed tag.
pub const TAG_MAX: usize = 48;
/// The words no tag value is (`ham_core::runtag::grammar::STATUS_WORDS`): a run's status comes from the run itself.
pub const TAG_STATUS_WORDS: [&str; 22] = [
    "done",
    "complete",
    "completed",
    "finished",
    "failed",
    "failure",
    "running",
    "active",
    "blocked",
    "pending",
    "wip",
    "todo",
    "in-progress",
    "merged",
    "passed",
    "passing",
    "success",
    "successful",
    "needs-input",
    "needs-you",
    "cancelled",
    "aborted",
];

/// The one check of the request's `tags`: at most [`MAX_START_TAGS`] tags, each a stored tag of the person as
/// `ham_core::runtag::grammar::check_stored` takes it (`kind:value` with a kind of [`TAG_KINDS`], lowercase ASCII letters, digits and single
/// hyphens, at most [`TAG_WORDS_MAX`] words of at most [`TAG_WORD_MAX`], a value of at most [`TAG_VALUE_MAX`] and a tag of at most
/// [`TAG_MAX`] characters, no outcome word of [`crate::direct::BANNED_CLAIM_WORDS`] as a part and no status word as the value), and no
/// tag twice. `Err` is the sentence that refuses it, with the tag it names.
pub fn check_start_tags(tags: &[String]) -> Result<(), String> {
    if tags.len() > MAX_START_TAGS {
        return Err(format!(
            "tags lists {} tags; a run takes at most {MAX_START_TAGS} tags at start",
            tags.len()
        ));
    }
    for (i, tag) in tags.iter().enumerate() {
        if let Some(rule) = tag_rule(tag) {
            return Err(format!("tags: {rule} ({tag:?})"));
        }
        if tags[..i].contains(tag) {
            return Err(format!("tags names {tag:?} twice"));
        }
    }
    Ok(())
}

/// The rule `tag` breaks, in the words of `ham_core::runtag::grammar::Reason::message`, or `None`.
fn tag_rule(tag: &str) -> Option<&'static str> {
    if tag.is_empty() || tag.len() > TAG_RAW_MAX {
        return Some("a tag is kind:value text of 1 to 64 characters");
    }
    if tag.chars().any(char::is_control) {
        return Some("a tag holds no control or escape characters");
    }
    if tag.contains("://") {
        return Some("a tag holds no web address");
    }
    let Some((kind, value)) = tag.split_once(':') else {
        return Some("a tag is kind:value, with the kind project, topic or tech");
    };
    if !TAG_KINDS.contains(&kind) {
        return Some("the kind of a tag is project, topic or tech");
    }
    if value.is_empty() {
        return Some("a tag needs a value after the kind");
    }
    for c in value.chars() {
        if !c.is_ascii() {
            return Some(
                "a tag uses English letters, digits and hyphens only; write it in English",
            );
        }
        if c.is_ascii_uppercase() {
            return Some("a tag value is lowercase");
        }
        if !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
            return Some("a tag value uses lowercase letters, digits and single hyphens only");
        }
    }
    if value.starts_with('-') || value.ends_with('-') || value.contains("--") {
        return Some("hyphens join words: a tag value has no leading, trailing or doubled hyphen");
    }
    if value.len() > TAG_VALUE_MAX {
        return Some("a tag value is too long (an automatic tag 32 characters, a typed tag 40)");
    }
    let words: Vec<&str> = value.split('-').collect();
    if words.len() > TAG_WORDS_MAX {
        return Some("a tag value has too many words (an automatic tag 3, a typed tag 6)");
    }
    if words.iter().any(|w| w.len() > TAG_WORD_MAX) {
        return Some(
            "a word of a tag is at most 16 characters, and an automatic word with a digit in it at most 6",
        );
    }
    if tag.len() > TAG_MAX {
        return Some("a tag is too long (an automatic tag 40 characters, a typed tag 48)");
    }
    if words
        .iter()
        .any(|w| crate::direct::BANNED_CLAIM_WORDS.contains(w))
    {
        return Some("a tag cannot hold the words verified, tested, gated or evaluated");
    }
    if TAG_STATUS_WORDS.contains(&value) {
        return Some("a status word such as done or blocked is not a tag");
    }
    None
}

// ---- a recurring scheduled run -----------------------------------------------------------------------------------------------------------

/// The shortest interval of a schedule: [`crate::direct::HOLD_LOOK_AGAIN_S`], the pause of a hold between two looks, so a schedule never
/// asks for a start more often than the stage's hold can look.
pub const MIN_SCHEDULE_EVERY_S: u32 = crate::direct::HOLD_LOOK_AGAIN_S as u32;
/// The longest interval of a schedule: [`crate::direct::MAX_START_AHEAD_S`] (364 days), the longest a stage holds a run, so each next
/// start of a schedule fits one hold.
pub const MAX_SCHEDULE_EVERY_S: u32 = crate::direct::MAX_START_AHEAD_S as u32;
const _: () = assert!(MIN_SCHEDULE_EVERY_S as i64 == crate::direct::HOLD_LOOK_AGAIN_S);
const _: () = assert!(MAX_SCHEDULE_EVERY_S as i64 == crate::direct::MAX_START_AHEAD_S);

/// A UTC time in the form of the Step Functions Wait state (`YYYY-MM-DDTHH:MM:SSZ`, whole seconds), as Unix seconds; the shape rule of
/// [`crate::direct::start_when_refusal`].
fn wait_time(at: &str) -> Option<i64> {
    let whole = at.len() == 20 && crate::common::is_utc_timestamp(at);
    crate::common::parse_utc_unix(at).filter(|_| whole)
}

/// The one shape check of the request's `schedule`; `Some` is the sentence that refuses it. `firstAt` and `until` are UTC times in the
/// Wait state's form, `firstAt` at most [`crate::direct::MAX_START_AHEAD_S`] after `now_epoch_s` (the stage holds a run that long at most),
/// `everyS` is [`MIN_SCHEDULE_EVERY_S`] to [`MAX_SCHEDULE_EVERY_S`], and `until` is after `firstAt`. Like the check of `startWhen` it judges
/// no state: a `firstAt` that has passed starts the first run at the stage's first look. A request that holds both `schedule` and
/// `startWhen` is refused: the schedule names its own first start.
pub fn schedule_refusal(s: &Schedule, start_when: bool, now_epoch_s: i64) -> Option<String> {
    if start_when {
        return Some(
            "schedule names its own first start (firstAt); leave startWhen out".to_string(),
        );
    }
    let form = "a UTC time in the form 2026-12-04T09:00:00Z (whole seconds, an uppercase T and Z)";
    let Some(first) = wait_time(&s.first_at) else {
        return Some(format!(
            "schedule.firstAt must be {form}; got {:?}",
            s.first_at
        ));
    };
    if first > now_epoch_s.saturating_add(crate::direct::MAX_START_AHEAD_S) {
        return Some(format!(
            "schedule.firstAt {} is more than 364 days ahead; the stage holds a run for at most 364 days",
            s.first_at
        ));
    }
    if !(MIN_SCHEDULE_EVERY_S..=MAX_SCHEDULE_EVERY_S).contains(&s.every_s) {
        return Some(format!(
            "schedule.everyS is {}; it must be {MIN_SCHEDULE_EVERY_S} to {MAX_SCHEDULE_EVERY_S} seconds",
            s.every_s
        ));
    }
    if let Some(until) = &s.until {
        match wait_time(until) {
            None => return Some(format!("schedule.until must be {form}; got {until:?}")),
            Some(end) if end <= first => {
                return Some(format!(
                    "schedule.until {until} must be after schedule.firstAt {}",
                    s.first_at
                ));
            }
            Some(_) => {}
        }
    }
    None
}

/// The most characters of `externalRef.kind`.
pub const EXTERNAL_KIND_MAX: usize = 32;
/// The most characters of `externalRef.key`.
pub const EXTERNAL_KEY_MAX: usize = 64;
/// The most bytes of `externalRef.url`.
pub const EXTERNAL_URL_MAX: usize = 512;

/// The rule of the kind: 1 to [`EXTERNAL_KIND_MAX`] lowercase ASCII letters and digits, a letter first.
fn kind_ok(kind: &str) -> bool {
    (1..=EXTERNAL_KIND_MAX).contains(&kind.len())
        && kind.starts_with(|c: char| c.is_ascii_lowercase())
        && kind
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// The rule of the key: 1 to [`EXTERNAL_KEY_MAX`] ASCII letters, digits and `. _ - # /`, a letter or a digit first.
fn key_ok(key: &str) -> bool {
    (1..=EXTERNAL_KEY_MAX).contains(&key.len())
        && key.starts_with(|c: char| c.is_ascii_alphanumeric())
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'#' | b'/'))
}

/// The one check of the request's `externalRef`; `Some` is the sentence that refuses it. `kind` is the tracker as one word
/// (1 to 32 lowercase letters and digits, a letter first: `jira`, `github`, `linear`), `key` the ticket key as the tracker writes it (1 to
/// 64 letters, digits and `. _ - # /`, a letter or a digit first: `SHOP-142`, `owner/repo#12`), and `url`, when present, the ticket's
/// canonical address: `https://`, at most 512 bytes, with a host, no user part, no query and no fragment (so no token can ride in it),
/// and no space or control character. The harness connects to no tracker: the reference is text the person gives.
pub fn external_ref_refusal(x: &ExternalRef) -> Option<String> {
    if !kind_ok(&x.kind) {
        return Some(format!(
            "externalRef.kind must be the tracker as one word, 1 to {EXTERNAL_KIND_MAX} lowercase letters and digits with a letter first; got {:?}",
            x.kind
        ));
    }
    if !key_ok(&x.key) {
        return Some(format!(
            "externalRef.key must be 1 to {EXTERNAL_KEY_MAX} letters, digits and . _ - # / with a letter or a digit first; got {:?}",
            x.key
        ));
    }
    if let Some(url) = &x.url {
        let host = url
            .strip_prefix("https://")
            .and_then(|rest| rest.split('/').next());
        let plain = url.len() <= EXTERNAL_URL_MAX
            && url.bytes().all(|b| b.is_ascii_graphic())
            && !url.contains(['?', '#'])
            && host.is_some_and(|h| !h.is_empty() && !h.contains('@'));
        if !plain {
            return Some(format!(
                "externalRef.url must be an https address of at most {EXTERNAL_URL_MAX} bytes with a host and no user part, query or fragment"
            ));
        }
    }
    None
}

/// The query member of `GET /v1/runs` that filters by the ticket key: `externalRef=<kind>:<key>` ([`EXTERNAL_REF_QUERY`]).
pub const EXTERNAL_REF_QUERY: &str = "externalRef";

/// The one check of the run list's filter `externalRef`; `Some` is the sentence that refuses it. The value is `<kind>:<key>` with the rules
/// of [`external_ref_refusal`].
pub fn external_ref_filter_refusal(value: &str) -> Option<String> {
    match value.split_once(':') {
        Some((kind, key)) if kind_ok(kind) && key_ok(key) => None,
        _ => Some(format!(
            "externalRef must be <kind>:<key>, such as jira:SHOP-142, with the rules of the start member externalRef; got {value:?}"
        )),
    }
}
