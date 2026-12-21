//! Review groups (issue 1349): `ham review <runId> [--spec FILE]` starts one review run per lane of a review spec and, when repeated, the
//! skeptic of each lane that delivered; `ham review <runId> --findings` gathers their records into one list. This module is the pure side: the
//! spec and its digest, the group and the Idempotency-Key of each slot, the prompts and the group line they carry, membership read from a
//! stored prompt, the records a report holds, the quotation check, the slot states, the reasons a review is incomplete, and the text and the
//! JSON of both forms. The calls are `ham::review_group`'s.
//!
//! A review group is a composition of the client over routes that exist: each slot is an ordinary zip-only review start (`crate::review`)
//! with a fixed key, so a repeat of the same inputs gets the run the stage made the first time, and a run belongs to a slot only when its
//! stored prompt says so (its header and the group line that follows the contract). No tag is written and none is read. Nothing here calls a
//! run or a change approved: the records are evidence for the coordinator's own review.

use crate::review;
use harness_protocol::goal::GoalStatus;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The built-in spec: four lanes and the skeptic's question.
pub const BUILTIN_SPEC: &str = include_str!("../assets/review-lanes.md");

/// `schema` of the `--findings --json` object, and its `schemaVersion`.
pub const FINDINGS_SCHEMA: &str = "ham-review-group-findings";
pub const FINDINGS_SCHEMA_VERSION: u32 = 1;

/// The name of the spec section that holds the skeptic's question; it is no lane.
pub const SKEPTIC_SECTION: &str = "skeptic";

/// One lane of a spec: its name and its question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lane {
    pub name: String,
    pub question: String,
}

/// A review spec as `ham` read it: the lanes in order, the spec's own skeptic question (`None`: the built-in one) and the SHA-256 hex of the
/// file's bytes as read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    pub lanes: Vec<Lane>,
    pub skeptic: Option<String>,
    pub digest: String,
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A lane name: one word of letters, digits, `-` or `_`.
fn is_lane_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// The spec in `bytes`: each line `## <name>` opens a section whose question is the lines up to the next `## ` line. The section named
/// [`SKEPTIC_SECTION`] is the skeptic's question; the others are lanes. `Err` with the reason for a spec with no lane, an empty question, a
/// name that is not one word, a repeated name, two skeptic sections, or bytes that are not UTF-8.
pub fn parse_spec(bytes: &[u8]) -> Result<Spec, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "the spec is not UTF-8 text".to_string())?;
    let mut sections: Vec<(String, Vec<&str>)> = Vec::new();
    for line in text.lines() {
        if let Some(name) = line.strip_prefix("## ") {
            sections.push((name.trim().to_string(), Vec::new()));
        } else if line.trim_end() == "##" {
            sections.push((String::new(), Vec::new()));
        } else if let Some((_, body)) = sections.last_mut() {
            body.push(line);
        }
    }
    let mut lanes: Vec<Lane> = Vec::new();
    let mut skeptic: Option<String> = None;
    for (name, body) in sections {
        if !is_lane_name(&name) {
            return Err(format!(
                "the section `## {name}` has no lane name: a name is one word of letters, digits, - or _"
            ));
        }
        let question = body.join("\n").trim().to_string();
        if question.is_empty() {
            return Err(format!("the section `## {name}` has an empty question"));
        }
        if name == SKEPTIC_SECTION {
            if skeptic.is_some() {
                return Err(format!("the spec has two `## {SKEPTIC_SECTION}` sections"));
            }
            skeptic = Some(question);
        } else if lanes.iter().any(|l| l.name == name) {
            return Err(format!("the lane name {name} is used twice"));
        } else {
            lanes.push(Lane { name, question });
        }
    }
    if lanes.is_empty() {
        return Err(
            "the spec has no lane: write one `## <name>` line and its question for each lane"
                .into(),
        );
    }
    Ok(Spec {
        lanes,
        skeptic,
        digest: sha256_hex(bytes),
    })
}

/// The built-in spec, parsed.
pub fn builtin_spec() -> Spec {
    // The asset is part of this crate and its test parses it; a spec that did not parse would be a defect of the build.
    parse_spec(BUILTIN_SPEC.as_bytes()).unwrap_or_else(|e| panic!("the built-in review spec: {e}"))
}

/// The built-in skeptic question: the `## skeptic` section of [`BUILTIN_SPEC`], and the question of a spec that has none.
pub const BUILTIN_SKEPTIC: &str = "Treat each finding as wrong until the source at the proposed head shows it: a finding stands only when its quotation is at the line it names and the defect follows from that text.";

/// The fields framed as `followup::start_key` frames its own: each prefixed with its byte length and `:`, joined by `\n`.
pub fn frame(fields: &[&str]) -> String {
    fields
        .iter()
        .map(|f| format!("{}:{f}", f.len()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The role of a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Lane,
    Skeptic,
}

impl Role {
    pub fn word(self) -> &'static str {
        match self {
            Role::Lane => "lane",
            Role::Skeptic => "skeptic",
        }
    }
}

/// A review group: the reviewed run `R`, its base `B`, its delivered head `P`, the spec digest and the group digest over the four.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub run_id: String,
    pub base: String,
    pub head: String,
    pub spec_digest: String,
    pub digest: String,
}

impl Group {
    /// The group of a review of run `run_id` at base `base` and delivered head `head` with `spec`.
    pub fn new(run_id: &str, base: &str, head: &str, spec: &Spec) -> Self {
        let digest = sha256_hex(frame(&[run_id, base, head, &spec.digest]).as_bytes());
        Group {
            run_id: run_id.to_string(),
            base: base.to_string(),
            head: head.to_string(),
            spec_digest: spec.digest.clone(),
            digest,
        }
    }

    /// The Idempotency-Key of slot (`lane`, `role`): `rv-` and the SHA-256 hex of the framed tuple (R, B, P, spec digest, lane, role). It goes
    /// out as the header itself, so a repeat with the same request gets the run of the first start.
    pub fn key(&self, lane: &str, role: Role) -> String {
        let framed = frame(&[
            &self.run_id,
            &self.base,
            &self.head,
            &self.spec_digest,
            lane,
            role.word(),
        ]);
        format!("rv-{}", sha256_hex(framed.as_bytes()))
    }

    /// The group line of a lane: `Lane <name> of review group <digest> (spec <spec digest>)`.
    pub fn lane_line(&self, lane: &str) -> String {
        format!(
            "{LANE_START}{lane}{OF_GROUP}{}{SPEC_OPEN}{}{SPEC_CLOSE}",
            self.digest, self.spec_digest
        )
    }

    /// The group line of a skeptic: `Skeptic of lane <name> of review group <digest>`.
    pub fn skeptic_line(&self, lane: &str) -> String {
        format!("{SKEPTIC_START}{lane}{OF_GROUP}{}", self.digest)
    }

    /// The prompt of a lane: `review::prompt(R, B, P, text)` where the text is the group line, the question and the record instructions.
    pub fn lane_prompt(&self, lane: &Lane) -> String {
        let text = format!(
            "{}\n{}\n\n{}",
            self.lane_line(&lane.name),
            lane.question.trim(),
            finding_instructions(&self.head)
        );
        review::prompt(&self.run_id, &self.base, &self.head, &text)
    }

    /// The prompt of the skeptic of `lane`, whose run `lane_run` delivered `lane_head` from `lane_base`: `review::prompt(L, B_L, H_L, text)`
    /// where the text is the group line, the fixed wrapper and the skeptic question (`question`, else [`BUILTIN_SKEPTIC`]).
    pub fn skeptic_prompt(
        &self,
        lane: &str,
        lane_run: &str,
        lane_base: &str,
        lane_head: &str,
        question: Option<&str>,
    ) -> String {
        let p = &self.head;
        let question = question
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .unwrap_or(BUILTIN_SKEPTIC);
        let text = format!(
            "{}\nThe report of lane {lane} is git show {lane_head}:{findings}: read it first. The change that lane reviewed is run {r}'s, \
whose proposed head is {p}. Check every quotation of the report with git show {p}:<path> and refute each finding against the source at \
{p}. Under the Findings heading of your own report write one VERDICT line for each FINDING id of the lane, and for no other id.\n{question}\n\n{}",
            self.skeptic_line(lane),
            verdict_instructions(),
            findings = review::FINDINGS_PATH,
            r = self.run_id,
        );
        review::prompt(lane_run, lane_base, lane_head, &text)
    }
}

const LANE_START: &str = "Lane ";
const SKEPTIC_START: &str = "Skeptic of lane ";
const OF_GROUP: &str = " of review group ";
const SPEC_OPEN: &str = " (spec ";
const SPEC_CLOSE: &str = ")";

/// What a lane is told to write under its Findings heading.
fn finding_instructions(head: &str) -> String {
    format!(
        "Under the Findings heading of your report, besides any prose, write one line for each finding: the word FINDING, a space and one line \
of JSON: FINDING {{\"id\":\"F1\",\"severity\":\"high|medium|low\",\"file\":\"<path>\",\"line\":<n>,\"revision\":\"{head}\",\"quote\":\"<exact text at \
that line>\"}}. The ids are F1, F2 and on, each once; file is the path from the root of the repository; line is the first line of the quotation, \
counted from 1; revision is {head}; quote is the text of that line as git show {head}:<path> prints it, and a quotation of several lines joins \
them with \\n. Write None under the heading when there is no finding."
    )
}

/// What a skeptic is told to write under its Findings heading.
fn verdict_instructions() -> &'static str {
    "Each VERDICT line is the word VERDICT, a space and one line of JSON: VERDICT {\"id\":\"F1\",\"verdict\":\"stands|refuted|unsure\",\"reason\":\"...\"}, \
with the id of the lane's finding, one of the three words, and the reason with the lines you read. Write None under the heading when the lane \
reported no finding."
}

/// The group line a stored prompt carries, read back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupLine {
    pub lane: String,
    pub role: Role,
    pub group: String,
    /// The spec digest a lane's line names; a skeptic's line names none.
    pub spec: Option<String>,
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The group line of a stored prompt: the prompt starts with a review header (`review::parse_header`), and the first line after its first
/// blank line is a lane's or a skeptic's group line. The contract of a review run holds no blank line, so that line is the first of the text
/// the client placed after it. `None` for any other prompt.
pub fn group_line_of(prompt: &str) -> Option<GroupLine> {
    review::parse_header(prompt)?;
    let (_, rest) = prompt.split_once("\n\n")?;
    let line = rest.lines().next()?;
    if let Some(rest) = line.strip_prefix(SKEPTIC_START) {
        let (lane, group) = rest.split_once(OF_GROUP)?;
        return (is_lane_name(lane) && is_hex64(group)).then(|| GroupLine {
            lane: lane.to_string(),
            role: Role::Skeptic,
            group: group.to_string(),
            spec: None,
        });
    }
    let rest = line.strip_prefix(LANE_START)?;
    let (lane, rest) = rest.split_once(OF_GROUP)?;
    let (group, spec) = rest.strip_suffix(SPEC_CLOSE)?.split_once(SPEC_OPEN)?;
    (is_lane_name(lane) && is_hex64(group) && is_hex64(spec)).then(|| GroupLine {
        lane: lane.to_string(),
        role: Role::Lane,
        group: group.to_string(),
        spec: Some(spec.to_string()),
    })
}

/// The slot a run must fill to be a member: the run it continues, the group, the lane and the role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Want<'a> {
    /// `R` for a lane; the lane's run for a skeptic.
    pub from: &'a str,
    pub group: &'a str,
    pub lane: &'a str,
    pub role: Role,
}

/// Whether a run whose stored prompt is `prompt` and whose `continueFrom` is `continue_from` fills `want`: its header names the run it
/// continues, which is `want.from`, and its group line names this group, this lane and this role.
pub fn is_member(prompt: &str, continue_from: Option<&str>, want: &Want<'_>) -> bool {
    let (Some(header), Some(line)) = (review::parse_header(prompt), group_line_of(prompt)) else {
        return false;
    };
    continue_from == Some(want.from)
        && header.run_id == want.from
        && line.group == want.group
        && line.lane == want.lane
        && line.role == want.role
}

// ---- records ------------------------------------------------------------------------------------------------------------------------------

/// The heading of `line`, lower-cased without its marks and a trailing colon, when it is one, as CommonMark reads an ATX heading: at most three
/// leading spaces, a run of one to six `#`, then a space, a tab or the end of the line. `#[derive(..)]` or `#1349` is no heading, and neither is a
/// line indented by four spaces (a code line) or a run of seven marks.
fn heading_of(line: &str) -> Option<String> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let after = &line[indent..];
    let marks = after.len() - after.trim_start_matches('#').len();
    if !(1..=6).contains(&marks) {
        return None;
    }
    let rest = &after[marks..];
    if !(rest.trim().is_empty() || rest.starts_with([' ', '\t'])) {
        return None;
    }
    Some(rest.trim().trim_end_matches(':').trim().to_lowercase())
}

/// The headings of `report` outside fenced code blocks (opened by ``` or ~~~), by [`heading_of`].
fn headings_outside_fences(report: &str) -> Vec<(usize, String)> {
    let fence_of = |l: &str| -> Option<&'static str> {
        let t = l.trim_start();
        ["```", "~~~"].into_iter().find(|f| t.starts_with(f))
    };
    let mut fence: Option<&'static str> = None;
    let mut out = Vec::new();
    for (i, line) in report.lines().enumerate() {
        match (fence, fence_of(line)) {
            (None, Some(f)) => fence = Some(f),
            (Some(open), Some(f)) if f == open => fence = None,
            (None, None) => {
                if let Some(h) = heading_of(line) {
                    out.push((i, h));
                }
            }
            _ => {}
        }
    }
    out
}

/// The headings of [`review::HEADINGS`] a group report has and lacks, read by the same rule as its records ([`findings_section`]), so a
/// Findings heading the records reader does not see is a missing heading, never a section read as empty.
pub fn headings_in(report: &str) -> (Vec<&'static str>, Vec<&'static str>) {
    let found = headings_outside_fences(report);
    review::HEADINGS
        .iter()
        .partition(|h| found.iter().any(|(_, f)| *f == h.to_lowercase()))
}

/// The lines of `report` under its Findings heading: from the heading line (one to six `#`, any case, a trailing colon) up to the next heading
/// line. A heading line is at most three spaces and a run of one to six `#` followed by a space, a tab or the end of the line (CommonMark ATX,
/// [`heading_of`]), so `#[derive(..)]` or `#1349` in the prose stays inside the section. A line inside a fenced code block (opened by ``` or ~~~) is no heading, so a quoted script's `#`
/// comment keeps the records after it.
fn findings_section(report: &str) -> Vec<&str> {
    let lines: Vec<&str> = report.lines().collect();
    let headings = headings_outside_fences(report);
    let mut out = Vec::new();
    for (k, (at, h)) in headings.iter().enumerate() {
        if h == "findings" {
            let end = headings.get(k + 1).map_or(lines.len(), |(next, _)| *next);
            out.extend_from_slice(&lines[at + 1..end]);
        }
    }
    out
}

/// One FINDING record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub id: String,
    pub severity: String,
    pub file: String,
    pub line: u64,
    pub revision: String,
    pub quote: String,
}

/// The records of one kind a report holds, and the lines of that kind that could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Records<T> {
    pub items: Vec<T>,
    pub bad: Vec<String>,
}

impl<T> Records<T> {
    fn new() -> Self {
        Records {
            items: Vec::new(),
            bad: Vec::new(),
        }
    }
}

const FINDING_WORD: &str = "FINDING";
const VERDICT_WORD: &str = "VERDICT";

/// The lines of the Findings section that start with `word`, each with the JSON after it.
fn record_lines<'a>(report: &'a str, word: &str) -> Vec<(&'a str, &'a str)> {
    findings_section(report)
        .into_iter()
        .filter_map(|l| {
            let t = l.trim();
            let rest = t.strip_prefix(word)?;
            (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| (t, rest.trim()))
        })
        .collect()
}

fn str_of(v: &Value, k: &str) -> Option<String> {
    v.get(k)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// The FINDING records under the Findings heading of `report`. A record needs a string id, a severity of `high`, `medium` or `low`, a file,
/// a line of 1 or more, a revision and a non-empty quotation; any other FINDING line is a bad one.
pub fn findings_of(report: &str) -> Records<Finding> {
    let mut r = Records::new();
    for (line, json) in record_lines(report, FINDING_WORD) {
        let item = serde_json::from_str::<Value>(json).ok().and_then(|v| {
            let severity = str_of(&v, "severity")?;
            let line = v.get("line").and_then(Value::as_u64).filter(|n| *n >= 1)?;
            matches!(severity.as_str(), "high" | "medium" | "low").then_some(())?;
            Some(Finding {
                id: str_of(&v, "id")?,
                severity,
                file: str_of(&v, "file")?,
                line,
                revision: str_of(&v, "revision")?,
                quote: str_of(&v, "quote")?,
            })
        });
        match item {
            Some(f) => r.items.push(f),
            None => r.bad.push(line.to_string()),
        }
    }
    r
}

/// The ids two or more findings share, each once, in the order of their first use.
pub fn duplicate_ids(items: &[Finding]) -> Vec<String> {
    let mut seen: Vec<&str> = Vec::new();
    let mut twice: Vec<String> = Vec::new();
    for f in items {
        if seen.contains(&f.id.as_str()) {
            if !twice.contains(&f.id) {
                twice.push(f.id.clone());
            }
        } else {
            seen.push(&f.id);
        }
    }
    twice
}

/// A skeptic's word for one finding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerdictWord {
    Stands,
    Refuted,
    Unsure,
}

impl VerdictWord {
    pub fn word(self) -> &'static str {
        match self {
            VerdictWord::Stands => "stands",
            VerdictWord::Refuted => "refuted",
            VerdictWord::Unsure => "unsure",
        }
    }
    fn of(word: &str) -> Option<Self> {
        match word {
            "stands" => Some(VerdictWord::Stands),
            "refuted" => Some(VerdictWord::Refuted),
            "unsure" => Some(VerdictWord::Unsure),
            _ => None,
        }
    }
}

/// One VERDICT record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub id: String,
    pub verdict: VerdictWord,
    pub reason: String,
}

/// The VERDICT records under the Findings heading of `report`: an id, one of the three words and a reason (which may be empty).
pub fn verdicts_of(report: &str) -> Records<Verdict> {
    let mut r = Records::new();
    for (line, json) in record_lines(report, VERDICT_WORD) {
        let item = serde_json::from_str::<Value>(json).ok().and_then(|v| {
            Some(Verdict {
                id: str_of(&v, "id")?,
                verdict: VerdictWord::of(v.get("verdict").and_then(Value::as_str)?)?,
                reason: v
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            })
        });
        match item {
            Some(x) => r.items.push(x),
            None => r.bad.push(line.to_string()),
        }
    }
    r
}

// ---- the quotation check -----------------------------------------------------------------------------------------------------------------

/// Where a quotation stands in the reviewed source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Quote {
    /// At the line the finding names.
    AtLine,
    /// At another line (1-based), the first where it stands.
    OtherLine(u64),
    /// Nowhere in the file.
    NotFound,
    /// The source could not be compared, and why.
    Unavailable(String),
}

impl Quote {
    /// The words of the text form.
    pub fn words(&self) -> String {
        match self {
            Quote::AtLine => "found at the named line".into(),
            Quote::OtherLine(n) => format!("found at another line ({n})"),
            Quote::NotFound => "not found".into(),
            Quote::Unavailable(why) => format!("unavailable ({why})"),
        }
    }

    /// The member of the JSON form.
    pub fn json(&self) -> Value {
        match self {
            Quote::AtLine => json!({"mark": "at-line"}),
            Quote::OtherLine(n) => json!({"mark": "other-line", "line": n}),
            Quote::NotFound => json!({"mark": "not-found"}),
            Quote::Unavailable(why) => json!({"mark": "unavailable", "why": why}),
        }
    }
}

/// Where `quote` (lines joined by `\n`) stands in `file`: at `line` (1-based), at another line, or nowhere. Lines compare without their
/// trailing blanks and carriage return; an empty quotation is found nowhere.
pub fn check_quote(file: &str, line: u64, quote: &str) -> Quote {
    let want: Vec<&str> = quote.split('\n').map(str::trim_end).collect();
    if want.iter().all(|l| l.is_empty()) {
        return Quote::NotFound;
    }
    let have: Vec<&str> = file.lines().map(str::trim_end).collect();
    // A start whose end would pass the largest index is no match (a worker may name any line number).
    let at = |start: usize| {
        start
            .checked_add(want.len())
            .is_some_and(|end| have.get(start..end) == Some(want.as_slice()))
    };
    let named = usize::try_from(line.saturating_sub(1)).unwrap_or(usize::MAX);
    if line >= 1 && at(named) {
        return Quote::AtLine;
    }
    match (0..have.len()).find(|i| at(*i)) {
        Some(i) => Quote::OtherLine(u64::try_from(i).unwrap_or(u64::MAX).saturating_add(1)),
        None => Quote::NotFound,
    }
}

/// A path a finding may name: relative, `/`-separated, with no empty, `.` or `..` part, no backslash and no control character.
pub fn safe_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

// ---- slots, states and reasons -------------------------------------------------------------------------------------------------------------

/// The state of a slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SlotState {
    /// No run fills the slot, and it is due: a lane, or the skeptic of a lane that delivered.
    NotStarted,
    /// A skeptic whose lane has not delivered, or a run the stage holds.
    Waiting,
    /// A skeptic whose lane can never deliver: the lane ended without delivering, or is ambiguous (`ambiguous`). It is no reason of an
    /// incomplete list, because the lane's own reason names the cause.
    NotDue {
        ambiguous: bool,
    },
    Working,
    Delivered,
    /// The run ended without delivering, with its status (or the stage's reason).
    Ended(String),
    /// Two or more runs fill the slot: their ids.
    Ambiguous(Vec<String>),
}

impl SlotState {
    /// The words of the roster.
    pub fn word(&self) -> String {
        match self {
            SlotState::NotStarted => "not started".into(),
            SlotState::Waiting => "waiting".into(),
            SlotState::NotDue { ambiguous: false } => "not due (lane ended)".into(),
            SlotState::NotDue { ambiguous: true } => "not due (lane ambiguous)".into(),
            SlotState::Working => "working".into(),
            SlotState::Delivered => "delivered".into(),
            SlotState::Ended(why) => format!("ended without delivering ({why})"),
            SlotState::Ambiguous(ids) => format!("ambiguous ({})", ids.join(", ")),
        }
    }

    fn key(&self) -> &'static str {
        match self {
            SlotState::NotStarted => "not-started",
            SlotState::Waiting => "waiting",
            SlotState::NotDue { .. } => "not-due",
            SlotState::Working => "working",
            SlotState::Delivered => "delivered",
            SlotState::Ended(_) => "ended",
            SlotState::Ambiguous(_) => "ambiguous",
        }
    }
}

/// The state of a run with `status`; `held` says the stage holds it before its start (its start condition is still set).
pub fn state_of(status: GoalStatus, held: bool) -> SlotState {
    match status {
        GoalStatus::Active if held => SlotState::Waiting,
        GoalStatus::Active => SlotState::Working,
        s if s.is_delivered() => SlotState::Delivered,
        s => SlotState::Ended(
            serde_json::to_value(s)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_else(|| format!("{s:?}")),
        ),
    }
}

/// A slot by its role and lane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotName {
    pub role: Role,
    pub lane: String,
}

impl SlotName {
    /// `lane <name>` or `skeptic of lane <name>`.
    pub fn words(&self) -> String {
        match self.role {
            Role::Lane => format!("lane {}", self.lane),
            Role::Skeptic => format!("skeptic of lane {}", self.lane),
        }
    }
}

/// One slot of the roster.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub name: SlotName,
    /// The run that fills it, when exactly one does.
    pub run_id: Option<String>,
    pub state: SlotState,
}

impl Slot {
    /// `<role> <lane> <run id or -> <state>`.
    pub fn line(&self) -> String {
        format!(
            "{} {} {} {}",
            self.name.role.word(),
            self.name.lane,
            self.run_id.as_deref().unwrap_or("-"),
            self.state.word()
        )
    }

    pub fn json(&self) -> Value {
        let mut v = json!({"role": self.name.role.word(), "lane": self.name.lane, "runId": self.run_id,
                           "state": self.state.key()});
        match &self.state {
            SlotState::Ended(why) => v["status"] = json!(why),
            SlotState::Ambiguous(ids) => v["runIds"] = json!(ids),
            _ => {}
        }
        v
    }
}

/// Why a review is incomplete. Each names its slot or run; a worker's text in it is made safe for the terminal by [`Gap::sentence`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Gap {
    /// The slot is not started, waiting, working, ended without delivering, or ambiguous.
    Slot(SlotName, SlotState),
    /// The delivered run (the id) has no `review/FINDINGS.md`.
    NoReport(SlotName, String),
    /// The report lacks these headings.
    Headings(SlotName, String, Vec<&'static str>),
    /// The run changed these paths outside `review/` and `.ham/`.
    Outside(SlotName, String, Vec<String>),
    /// The change record cannot be read or is partial, and why.
    NoChanges(SlotName, String, String),
    /// A FINDING or VERDICT line cannot be read: the line.
    BadRecord(SlotName, String, String),
    /// Two findings of a lane share this id.
    DuplicateId(String, String),
    /// A finding of a lane has no verdict.
    NoVerdict(String, String),
    /// A finding of a lane has this many verdicts.
    ManyVerdicts(String, String, usize),
    /// A skeptic of a lane gave a verdict whose id names no finding of the lane.
    StrayVerdict(String, String),
    /// The zip of a run (the id) cannot be read, and why.
    NoZip(String, String),
}

impl Gap {
    /// The one sentence of the reason.
    pub fn sentence(&self) -> String {
        let safe = crate::sanitize::sanitize_line;
        match self {
            Gap::Slot(s, state) => format!("{} is {}", s.words(), state.word()),
            Gap::NoReport(s, run) => format!(
                "{} (run {run}) delivered no {}",
                s.words(),
                review::FINDINGS_PATH
            ),
            Gap::Headings(s, run, missing) => format!(
                "the report of {} (run {run}) lacks the heading{} {}",
                s.words(),
                if missing.len() == 1 { "" } else { "s" },
                missing.join(", ")
            ),
            Gap::Outside(s, run, paths) => format!(
                "{} (run {run}) changed paths outside {} and {}: {}",
                s.words(),
                review::FINDINGS_DIR,
                review::RECORDS_DIR,
                safe(&paths.join(", "))
            ),
            Gap::NoChanges(s, run, why) => format!(
                "the change record of {} (run {run}) cannot be read ({})",
                s.words(),
                safe(why)
            ),
            Gap::BadRecord(s, run, line) => format!(
                "a record of {} (run {run}) cannot be read: {}",
                s.words(),
                safe(&clip(line, 200))
            ),
            Gap::DuplicateId(lane, id) => {
                format!("two findings of lane {lane} share the id {}", safe(id))
            }
            Gap::NoVerdict(lane, id) => format!("{} of lane {lane} has no verdict", safe(id)),
            Gap::ManyVerdicts(lane, id, n) => {
                format!("{} of lane {lane} has {n} verdicts", safe(id))
            }
            Gap::StrayVerdict(lane, id) => {
                format!("verdict for no finding {} in lane {lane}", safe(id))
            }
            Gap::NoZip(run, why) => format!("the zip of run {run} cannot be read: {}", safe(why)),
        }
    }
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut s: String = text.chars().take(max).collect();
    s.push('…');
    s
}

/// The last line of an incomplete review: `INCOMPLETE: ` and every reason, joined by `; `.
pub fn incomplete_line(gaps: &[Gap]) -> String {
    let reasons: Vec<String> = gaps.iter().map(Gap::sentence).collect();
    format!("INCOMPLETE: {}", reasons.join("; "))
}

/// The last line of a complete review.
pub fn complete_line(group: &str, findings: usize, lanes: usize) -> String {
    format!(
        "review group {group}: {findings} finding{} from {lanes} lane{}; every lane and skeptic delivered",
        if findings == 1 { "" } else { "s" },
        if lanes == 1 { "" } else { "s" }
    )
}

// ---- the findings list ---------------------------------------------------------------------------------------------------------------------

/// A delivered lane or skeptic and its report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Delivered {
    pub name: SlotName,
    pub run_id: String,
    pub report: String,
}

/// One finding of the list: its lane, the record, where its quotation stands and the skeptic's verdict (`None`: none, or more than one).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub lane: String,
    pub finding: Finding,
    pub quote: Quote,
    pub verdict: Option<Verdict>,
}

/// Where the quotation of `f` stands; `source(path)` is the text of `path` at the proposed head, or why it cannot be compared.
fn quote_of(group: &Group, f: &Finding, source: &dyn Fn(&str) -> Result<String, String>) -> Quote {
    if f.revision != group.head {
        Quote::Unavailable(format!(
            "the revision is not the proposed head {}",
            group.head
        ))
    } else if !safe_path(&f.file) {
        Quote::Unavailable("the path is not a safe relative path".into())
    } else {
        match source(&f.file) {
            Ok(text) => check_quote(&text, f.line, &f.quote),
            Err(why) => Quote::Unavailable(why),
        }
    }
}

/// The rows of every lane in the order of `lanes`, with the reasons the records give: bad lines, shared ids, findings without one verdict.
pub fn assemble(
    group: &Group,
    lanes: &[String],
    delivered: &[Delivered],
    source: &dyn Fn(&str) -> Result<String, String>,
) -> (Vec<Row>, Vec<Gap>) {
    let mut rows = Vec::new();
    let mut gaps = Vec::new();
    let of = |lane: &str, role: Role| {
        delivered
            .iter()
            .find(|d| d.name.lane == lane && d.name.role == role)
    };
    for lane in lanes {
        let Some(report) = of(lane, Role::Lane) else {
            continue;
        };
        let found = findings_of(&report.report);
        for line in &found.bad {
            gaps.push(Gap::BadRecord(
                report.name.clone(),
                report.run_id.clone(),
                line.clone(),
            ));
        }
        for id in duplicate_ids(&found.items) {
            gaps.push(Gap::DuplicateId(lane.clone(), id));
        }
        let verdicts = match of(lane, Role::Skeptic) {
            Some(sk) => {
                let v = verdicts_of(&sk.report);
                for line in &v.bad {
                    gaps.push(Gap::BadRecord(
                        sk.name.clone(),
                        sk.run_id.clone(),
                        line.clone(),
                    ));
                }
                v.items
            }
            None => Vec::new(),
        };
        for f in &found.items {
            let mine: Vec<&Verdict> = verdicts.iter().filter(|v| v.id == f.id).collect();
            let verdict = match mine.as_slice() {
                [one] => Some((*one).clone()),
                [] => {
                    gaps.push(Gap::NoVerdict(lane.clone(), f.id.clone()));
                    None
                }
                many => {
                    gaps.push(Gap::ManyVerdicts(lane.clone(), f.id.clone(), many.len()));
                    None
                }
            };
            let quote = quote_of(group, f, source);
            rows.push(Row {
                lane: lane.clone(),
                finding: f.clone(),
                quote,
                verdict,
            });
        }
        // A verdict whose id names no finding of the lane: a finding the list could not read, or one the skeptic made up.
        let mut strays: Vec<&str> = Vec::new();
        for v in &verdicts {
            if !found.items.iter().any(|f| f.id == v.id) && !strays.contains(&v.id.as_str()) {
                strays.push(&v.id);
                gaps.push(Gap::StrayVerdict(lane.clone(), v.id.clone()));
            }
        }
    }
    (rows, gaps)
}

/// The text block of one row: a head line, the quotation, where it stands and the verdict. The worker's text is made safe for the terminal.
pub fn row_lines(row: &Row) -> Vec<String> {
    let f = &row.finding;
    let safe = crate::sanitize::sanitize_line;
    let mut out = vec![format!(
        "lane {} {} {} {}:{} at {}",
        row.lane,
        safe(&f.id),
        f.severity,
        safe(&f.file),
        f.line,
        safe(&f.revision)
    )];
    for (i, l) in crate::sanitize::sanitize(&f.quote).split('\n').enumerate() {
        let lead = if i == 0 { "  quote: " } else { "         " };
        out.push(format!("{lead}{}", safe(l)));
    }
    out.push(format!("  quotation: {}", safe(&row.quote.words())));
    out.push(match &row.verdict {
        Some(v) if v.reason.trim().is_empty() => format!("  verdict: {}", v.verdict.word()),
        Some(v) => format!("  verdict: {}: {}", v.verdict.word(), safe(&v.reason)),
        None => "  verdict: none".into(),
    });
    out
}

fn row_json(row: &Row) -> Value {
    let f = &row.finding;
    json!({"lane": row.lane, "id": f.id, "severity": f.severity, "file": f.file, "line": f.line, "revision": f.revision,
           "quote": f.quote, "quotation": row.quote.json(),
           "verdict": row.verdict.as_ref().map(|v| v.verdict.word()),
           "reason": row.verdict.as_ref().map(|v| v.reason.clone())})
}

/// The `--json` object of the start form: the group and every slot. The findings form's object holds the same members.
pub fn start_json(group: &Group, slots: &[Slot]) -> Value {
    json!({"groupDigest": group.digest, "specDigest": group.spec_digest, "reviewedRunId": group.run_id,
           "baseSha": group.base, "proposedHeadSha": group.head,
           "slots": slots.iter().map(Slot::json).collect::<Vec<_>>()})
}

/// The text of the findings form: one block per row, the roster, the note and the last line.
pub fn findings_text(
    group: &Group,
    lanes: usize,
    slots: &[Slot],
    rows: &[Row],
    gaps: &[Gap],
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for r in rows {
        out.extend(row_lines(r));
    }
    out.extend(slots.iter().map(Slot::line));
    out.push(review::NOT_APPROVAL.to_string());
    out.push(if gaps.is_empty() {
        complete_line(&group.digest, rows.len(), lanes)
    } else {
        incomplete_line(gaps)
    });
    out
}

/// The `--json` object of the findings form (schema [`FINDINGS_SCHEMA`]).
pub fn findings_json(group: &Group, slots: &[Slot], rows: &[Row], gaps: &[Gap]) -> Value {
    let mut v = start_json(group, slots);
    v["schema"] = json!(FINDINGS_SCHEMA);
    v["schemaVersion"] = json!(FINDINGS_SCHEMA_VERSION);
    v["findings"] = json!(rows.iter().map(row_json).collect::<Vec<_>>());
    v["incomplete"] = json!(!gaps.is_empty());
    v["reasons"] = json!(gaps.iter().map(Gap::sentence).collect::<Vec<_>>());
    v["note"] = json!(review::NOT_APPROVAL);
    v
}

/// The sentence of a 422 `idempotency-key-reused` on a slot's start: the group was started with other inputs.
pub const KEY_REUSED: &str = "this review group was started with other rules, skills or settings, so nothing more was started; restore them, or change the spec to start a new group";
