//! The scan of the text that leaves the harness beside the code. The engine's own
//! words reach the pull request description and its comments (`push-pr`) and the zip (the packager: EVIDENCE.md as rendered, and every
//! evidence object as it will be zipped, among them `evidence/direct.json` and `evidence/test-report.json`). No commit holds them, so the
//! scan of the commits never reads them. Before anything leaves, each text is scanned with the same pinned gitleaks and the same flags as
//! the commits (`gitleaks dir` over a scratch folder that holds only the texts, one file each).
//!
//! A finding never refuses the delivery: the code passed the gate. The harness leaves the flagged text out and puts one sentence of its
//! own in its place ([`sentence`]), which names the rule, the field and the line, never the value, and says where the text stays. In a
//! text, a quoted block (the lines that start with `>`, as the engine's message is quoted) that holds a flagged line goes whole, and any
//! other flagged line goes alone; in a JSON record, each string member that the scan flags is replaced by the sentence. The result is
//! scanned again, and a text that is still flagged is replaced whole; one that the sentence alone does not clear is `StillFlagged`, an
//! error the run machine does not retry (issue 1226, F4). A scan that cannot run or whose report cannot be read is `Unavailable`, never a
//! clean scan: nothing unscanned leaves. What was left out is answered as a [`LeftOutSummary`] (issue 1226, F2).

use crate::error::DeliveryError;
use crate::files::scratch;
use crate::validator::Gitleaks;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// What a body is made of: text the harness holds, or a file it downloaded.
#[derive(Clone, Debug)]
pub enum Source {
    Bytes(Vec<u8>),
    File(PathBuf),
}

/// One text that is about to leave: the field it fills, in the words of the harness sentence, and its body.
#[derive(Clone, Debug)]
pub struct Outgoing {
    pub field: String,
    pub body: Source,
}

impl Outgoing {
    pub fn text(field: impl Into<String>, text: &str) -> Self {
        Outgoing {
            field: field.into(),
            body: Source::Bytes(text.as_bytes().to_vec()),
        }
    }
    pub fn new(field: impl Into<String>, body: Source) -> Self {
        Outgoing {
            field: field.into(),
            body,
        }
    }
}

/// One place the scan flagged in a body: the rule and the first and last line of the match.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Flag {
    pub line: u64,
    pub end_line: u64,
    pub rule_id: String,
}

/// Where the text the harness left out stays, in the words of [`sentence`], for text of the engine's messages: a quoted message, a row
/// of EVIDENCE.md (the detail is in `run.completed` too), the pull request's text and `evidence/direct.json`.
pub const KEPT: &str = "The message stays in the run's events, and the run's whole record stays in the stage's bucket.";

/// Where the text stays for every other text, which no event holds: a test step's output in `evidence/test-report.json`, a line of
/// EVIDENCE.md outside a quote or a table, another evidence object.
pub const KEPT_RECORD: &str = "The whole text stays in the run's record in the stage's bucket.";

/// Whether the texts of `field` are the engine's messages, which the run's events hold: the pull request's description and comments and
/// the plan's record `evidence/direct.json`.
fn holds_messages(field: &str) -> bool {
    field.starts_with("pull request") || field.starts_with("evidence/direct.json")
}

fn kept_for(field: &str) -> &'static str {
    if holds_messages(field) {
        KEPT
    } else {
        KEPT_RECORD
    }
}

/// The most bytes of a JSON record whose members the harness reads to leave one out; a larger flagged record is replaced whole.
pub const MAX_RECORD_BYTES: u64 = 16 * 1024 * 1024;

/// The harness sentence that stands where flagged text was left out: each place by rule, field and line (and the member of a record),
/// never the value, and where the text stays (`kept`: [`KEPT`] or [`KEPT_RECORD`]).
pub fn sentence(places: &[(String, String, u64)], kept: &str) -> String {
    let named: Vec<String> = places
        .iter()
        .map(|(rule, field, line)| format!("gitleaks rule {rule} in the {field} line {line}"))
        .collect();
    format!(
        "The harness left out text here that its secret scan flagged ({}), so it does not leave with the delivery. {kept}",
        named.join("; ")
    )
}

fn places_of(field: &str, flags: &[Flag]) -> Vec<(String, String, u64)> {
    flags
        .iter()
        .map(|f| (f.rule_id.clone(), field.to_string(), f.line))
        .collect()
}

/// Scans each body with the pinned gitleaks at `bin` in a scratch folder under `work_root`: the flags of each body, in order.
pub async fn scan(
    bin: &Path,
    work_root: &Path,
    bodies: &[&Source],
) -> Result<Vec<Vec<Flag>>, DeliveryError> {
    let mut flags: Vec<Vec<Flag>> = vec![Vec::new(); bodies.len()];
    if bodies.is_empty() {
        return Ok(flags);
    }
    std::fs::create_dir_all(work_root)?;
    let work = scratch(work_root, "outgoing-")?;
    let home = work.path().join("home");
    let dir = work.path().join("texts");
    std::fs::create_dir_all(&home)?;
    std::fs::create_dir_all(&dir)?;
    for (i, b) in bodies.iter().enumerate() {
        let to = dir.join(format!("{i}.txt"));
        match b {
            Source::Bytes(bytes) => std::fs::write(&to, bytes)?,
            Source::File(from) => {
                std::fs::copy(from, &to)?;
            }
        }
    }
    let scanner = Gitleaks {
        bin: bin.to_path_buf(),
        home,
    };
    for (f, end_line) in scanner.report_spans("dir", &[], &dir).await? {
        let index = Path::new(&f.file)
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|i| *i < bodies.len())
            .ok_or_else(|| {
                DeliveryError::unavailable(
                    "the gitleaks report names a file the scan did not write; the scan is not counted as clean",
                )
            })?;
        flags[index].push(Flag {
            line: f.line,
            end_line,
            rule_id: f.rule_id,
        });
    }
    for f in &mut flags {
        f.sort();
        f.dedup();
    }
    Ok(flags)
}

/// Lines `[from, to]` (1-based) of a text that go, with the flags they hold.
struct Span {
    from: usize,
    to: usize,
    flags: Vec<Flag>,
    table: bool,
}

fn is_quote(line: &str) -> bool {
    line.trim_start().starts_with('>')
}

/// `text` with each flagged place left out ([`sentence`] in its place): a flagged line of a quoted block takes the whole block, a
/// flagged table row is replaced by a row of the sentence, and any other flagged line goes alone.
pub fn leave_out_lines(text: &str, field: &str, flags: &[Flag]) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let n = lines.len();
    let mut spans: Vec<Span> = Vec::new();
    for f in flags {
        let start = usize::try_from(f.line)
            .unwrap_or(usize::MAX)
            .clamp(1, n.max(1));
        let end = usize::try_from(f.end_line)
            .unwrap_or(usize::MAX)
            .clamp(start, n.max(1));
        let (mut from, mut to) = (start, end);
        if lines.get(from - 1).is_some_and(|l| is_quote(l)) {
            while from > 1 && is_quote(lines[from - 2]) {
                from -= 1;
            }
        }
        if lines.get(to - 1).is_some_and(|l| is_quote(l)) {
            while to < n && is_quote(lines[to]) {
                to += 1;
            }
        }
        let table = from == to
            && lines
                .get(from - 1)
                .is_some_and(|l| l.trim_start().starts_with('|'));
        spans.push(Span {
            from,
            to,
            flags: vec![f.clone()],
            table,
        });
    }
    spans.sort_by_key(|s| (s.from, s.to));
    let mut merged: Vec<Span> = Vec::new();
    for s in spans {
        match merged.last_mut() {
            Some(m) if s.from <= m.to => {
                m.to = m.to.max(s.to);
                m.table = m.table && s.table && m.from == m.to;
                m.flags.extend(s.flags);
            }
            _ => merged.push(s),
        }
    }
    let mut out: Vec<String> = Vec::new();
    let mut i = 1;
    for s in &merged {
        while i < s.from {
            out.push(lines[i - 1].to_string());
            i += 1;
        }
        // A quote is the engine's message and a table row of EVIDENCE.md is the detail, which the run's events hold as well.
        let quoted = lines.get(s.from - 1).is_some_and(|l| is_quote(l));
        let kept = if quoted || s.table {
            KEPT
        } else {
            kept_for(field)
        };
        let said = sentence(&places_of(field, &s.flags), kept);
        out.push(if s.table {
            format!("| Left out | {said} |")
        } else {
            said
        });
        i = s.to + 1;
    }
    while i <= n {
        out.push(lines[i - 1].to_string());
        i += 1;
    }
    out.join("\n")
}

/// Every string member of `v` with its path (`summary.clineMessage`, `steps[0].outputTail`).
fn strings_of(v: &Value, path: &str, out: &mut Vec<(String, String)>) {
    match v {
        Value::String(s) => out.push((path.to_string(), s.clone())),
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                strings_of(x, &format!("{path}[{i}]"), out);
            }
        }
        Value::Object(o) => {
            for (k, x) in o {
                let p = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                strings_of(x, &p, out);
            }
        }
        _ => {}
    }
}

fn replace_at(v: &mut Value, path: &str, with: &str) {
    fn walk(v: &mut Value, here: &str, path: &str, with: &str) {
        match v {
            Value::String(s) if here == path => *s = with.to_string(),
            Value::Array(a) => {
                for (i, x) in a.iter_mut().enumerate() {
                    walk(x, &format!("{here}[{i}]"), path, with);
                }
            }
            Value::Object(o) => {
                for (k, x) in o.iter_mut() {
                    let p = if here.is_empty() {
                        k.clone()
                    } else {
                        format!("{here}.{k}")
                    };
                    walk(x, &p, path, with);
                }
            }
            _ => {}
        }
    }
    walk(v, "", path, with);
}

fn read_body(b: &Source) -> Result<Vec<u8>, DeliveryError> {
    Ok(match b {
        Source::Bytes(b) => b.clone(),
        Source::File(f) => std::fs::read(f)?,
    })
}

fn body_len(b: &Source) -> u64 {
    match b {
        Source::Bytes(b) => b.len() as u64,
        Source::File(f) => std::fs::metadata(f).map_or(u64::MAX, |m| m.len()),
    }
}

/// The body that replaces a whole text that cannot be left out in part: the sentence alone, or for a JSON record an object that holds it.
fn whole(field: &str, flags: &[Flag]) -> Vec<u8> {
    let said = sentence(&places_of(field, flags), kept_for(field));
    if field.ends_with(".json") {
        serde_json::to_vec_pretty(&serde_json::json!({ "leftOut": said })).unwrap_or_default()
    } else {
        said.into_bytes()
    }
}

/// What [`leave_out_flagged`] did to one text: the body that leaves in its place, and the places it left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftOut {
    pub body: Vec<u8>,
    pub places: Vec<(String, String, u64)>,
}

/// A JSON record with each flagged string member replaced by the sentence; `None` when the record is too large, is no JSON or its
/// members cannot be told apart, and the record is then replaced whole.
async fn leave_out_members(
    bin: &Path,
    work_root: &Path,
    field: &str,
    bytes: &[u8],
    file_flags: &[Flag],
) -> Result<Option<LeftOut>, DeliveryError> {
    if bytes.len() as u64 > MAX_RECORD_BYTES {
        return Ok(None);
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Ok(None);
    };
    let Ok(mut value) = serde_json::from_str::<Value>(text) else {
        return Ok(None);
    };
    let mut members = Vec::new();
    strings_of(&value, "", &mut members);
    let bodies: Vec<Source> = members
        .iter()
        .map(|(_, s)| Source::Bytes(s.as_bytes().to_vec()))
        .collect();
    let refs: Vec<&Source> = bodies.iter().collect();
    let flags = scan(bin, work_root, &refs).await?;
    let file_lines: Vec<&str> = text.split('\n').collect();
    let mut out = text.to_string();
    let mut textual = true;
    let mut places = Vec::new();
    for ((path, s), member_flags) in members.iter().zip(&flags) {
        if member_flags.is_empty() {
            continue;
        }
        let encoded = serde_json::to_string(s).unwrap_or_default();
        // The record's own line of the member, as the scan of the file named it; else the line within the member.
        let at: Vec<(String, String, u64)> = member_flags
            .iter()
            .map(|m| {
                let line = file_flags
                    .iter()
                    .find(|f| {
                        f.rule_id == m.rule_id
                            && usize::try_from(f.line)
                                .ok()
                                .and_then(|l| file_lines.get(l.wrapping_sub(1)))
                                .is_some_and(|l| l.contains(&encoded))
                    })
                    .map(|f| (field.to_string(), f.line))
                    .unwrap_or_else(|| (format!("{field} member {path}"), m.line));
                (m.rule_id.clone(), line.0, line.1)
            })
            .collect();
        let said = sentence(&at, kept_for(field));
        places.extend(at);
        let with = serde_json::to_string(&said).unwrap_or_default();
        if textual && out.contains(&encoded) {
            out = out.replace(&encoded, &with);
        } else {
            textual = false;
        }
        replace_at(&mut value, path, &said);
    }
    if places.is_empty() {
        return Ok(None);
    }
    let body = if textual {
        out.into_bytes()
    } else {
        serde_json::to_vec_pretty(&value).unwrap_or_default()
    };
    Ok(Some(LeftOut { body, places }))
}

/// Scans `texts` with the pinned gitleaks at `bin` (scratch folders under `work_root`) and leaves out what it flags: for each text, `None`
/// when the scan flagged nothing in it, else the body that leaves in its place ([`LeftOut`]). The bodies that change are scanned again,
/// and one still flagged is replaced whole by the sentence; a body that the sentence alone does not clear is an error, never a
/// delivery of flagged text.
pub async fn leave_out_flagged(
    bin: &Path,
    work_root: &Path,
    texts: &[Outgoing],
) -> Result<Vec<Option<LeftOut>>, DeliveryError> {
    let bodies: Vec<&Source> = texts.iter().map(|t| &t.body).collect();
    let flags = scan(bin, work_root, &bodies).await?;
    let mut out: Vec<Option<LeftOut>> = vec![None; texts.len()];
    for (i, (t, f)) in texts.iter().zip(&flags).enumerate() {
        if f.is_empty() {
            continue;
        }
        let json = t.field.ends_with(".json");
        let cleaned = if json {
            if body_len(&t.body) > MAX_RECORD_BYTES {
                None
            } else {
                let bytes = read_body(&t.body)?;
                leave_out_members(bin, work_root, &t.field, &bytes, f).await?
            }
        } else {
            let bytes = read_body(&t.body)?;
            let text = String::from_utf8_lossy(&bytes);
            Some(LeftOut {
                body: leave_out_lines(&text, &t.field, f).into_bytes(),
                places: places_of(&t.field, f),
            })
        };
        out[i] = Some(cleaned.unwrap_or_else(|| LeftOut {
            body: whole(&t.field, f),
            places: places_of(&t.field, f),
        }));
    }
    // Every body that changed is scanned again as it will leave; one still flagged goes whole, and the sentence alone is scanned too.
    for round in 0..2 {
        let changed: Vec<usize> = (0..texts.len()).filter(|i| out[*i].is_some()).collect();
        if changed.is_empty() {
            break;
        }
        let again: Vec<Source> = changed
            .iter()
            .filter_map(|i| out[*i].as_ref().map(|l| Source::Bytes(l.body.clone())))
            .collect();
        let refs: Vec<&Source> = again.iter().collect();
        let flags = scan(bin, work_root, &refs).await?;
        let mut clean = true;
        for (k, f) in changed.iter().zip(&flags) {
            if f.is_empty() {
                continue;
            }
            clean = false;
            if round == 1 {
                // Issue 1226 (F4): the same text and the same rules give the same flags on every try, so this error is its own kind and
                // the run machine does not retry it.
                return Err(DeliveryError::StillFlagged(format!(
                    "the secret scan still flags the {} after the harness left the flagged text out; nothing unscanned leaves",
                    texts[*k].field
                )));
            }
            if let Some(l) = out[*k].as_mut() {
                let mut places = std::mem::take(&mut l.places);
                places.extend(places_of(&texts[*k].field, f));
                l.body = whole(&texts[*k].field, f);
                l.places = places;
            }
        }
        if clean {
            break;
        }
    }
    Ok(out)
}

/// One line for the function's log that names what was left out by rule, field and line, never the value.
pub fn log_line(what: &str, run_id: &str, left: &[Option<LeftOut>]) -> Option<String> {
    let places: Vec<(String, String, u64)> = left
        .iter()
        .flatten()
        .flat_map(|l| l.places.clone())
        .collect();
    (!places.is_empty()).then(|| {
        let named: Vec<String> = places
            .iter()
            .map(|(rule, field, line)| format!("{rule} in the {field} line {line}"))
            .collect();
        format!(
            "{what}: run {run_id}: the secret scan flagged text that would leave; the harness left it out: {}",
            named.join("; ")
        )
    })
}

/// What a function left out of the texts it delivered (issue 1226, F2): the count of the places the scan flagged and the fields they
/// were in, in the order of the texts, never a value. push-pr and the packager answer it as `leftOut`, and `finalize` says it in one
/// sentence of `run.completed`, so the user learns that text was left out.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftOutSummary {
    pub count: usize,
    pub fields: Vec<String>,
}

/// The [`LeftOutSummary`] of `left`, the answer of [`leave_out_flagged`] for `texts`; `None` when nothing was left out.
pub fn summary(texts: &[Outgoing], left: &[Option<LeftOut>]) -> Option<LeftOutSummary> {
    let mut s = LeftOutSummary::default();
    for (t, l) in texts.iter().zip(left) {
        let Some(l) = l else { continue };
        s.count += l.places.len().max(1);
        if !s.fields.contains(&t.field) {
            s.fields.push(t.field.clone());
        }
    }
    (s.count > 0).then_some(s)
}
