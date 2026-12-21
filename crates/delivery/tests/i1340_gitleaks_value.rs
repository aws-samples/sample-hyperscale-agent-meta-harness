//! Issue 1340: where the flagged value is. The pinned gitleaks, run as every delivery scan runs it (git mode, `--redact`, the harness
//! rules), reports for each finding its line, its columns and the redacted match; the validator reads the match bytes of the blob
//! `commit:path` and splits them against the redacted match into prefix + value + suffix. These tests pin the convention of the columns
//! on stand-ins built at run time: a line at the start of a hunk and a later line of one, a line far from the start of the file (as at
//! line 28), two matches on one line, tabs, quotes, CRLF line ends, non-UTF-8 bytes nearby and no final newline. A finding without
//! columns, or whose match does not split exactly, is unresolved.
//!
//! The values are built at run time from parts: no key-shaped literal is committed.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::validator::{Finding, Gitleaks, Position, SecretScanner, SpanFinding, value_span};
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

/// A random-looking value next to a credential word: what `generic-api-key` flags.
fn value() -> String {
    format!("{}{}", "Zq8vR3nT6wLp", "2XyK9mBc")
}

/// A second value of the same shape, for two matches on one line.
fn second() -> String {
    format!("{}{}", "Hk4pT9xQ2mNv", "7RbL3wZc")
}

fn scanner(root: &Path) -> Gitleaks {
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    Gitleaks {
        bin: common_gitleaks_bin(),
        home,
    }
}

/// Every position of `needle` in `hay`, in order.
fn places(hay: &[u8], needle: &[u8]) -> Vec<Range<usize>> {
    (0..(hay.len() + 1).saturating_sub(needle.len()))
        .filter(|&i| hay[i..].starts_with(needle))
        .map(|i| i..i + needle.len())
        .collect()
}

/// Writes each file of `files` as raw bytes and commits them; returns the commit.
fn commit_bytes(dir: &Path, files: &[(&str, Vec<u8>)], msg: &str) -> String {
    for (path, body) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", msg]);
    git(dir, &["rev-parse", "HEAD"])
}

/// The bytes of `commit:path`, raw.
fn blob(dir: &Path, commit: &str, path: &str) -> Vec<u8> {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .args(["cat-file", "blob", &format!("{commit}:{path}")])
        .output()
        .unwrap();
    assert!(out.status.success());
    out.stdout
}

/// The findings of a scan of `base..head`, by path, each list sorted by line and column.
async fn scan(
    root: &Path,
    dir: &Path,
    base: &str,
    head: &str,
) -> BTreeMap<String, Vec<SpanFinding>> {
    let found = scanner(root)
        .scan_spans(dir, &format!("{base}..{head}"))
        .await
        .unwrap();
    let mut by_path: BTreeMap<String, Vec<SpanFinding>> = BTreeMap::new();
    for f in found {
        by_path.entry(f.finding.file.clone()).or_default().push(f);
    }
    for list in by_path.values_mut() {
        list.sort_by_key(|f| {
            let p = f.position.clone();
            (
                p.as_ref().map_or(0, |p| p.start_line),
                p.and_then(|p| p.start_column),
            )
        });
    }
    by_path
}

#[tokio::test]
async fn i1340_the_pinned_gitleaks_reports_columns_that_resolve_to_exactly_the_values_bytes() {
    let tmp = tmp();
    let root = tmp.path();
    let (v, w) = (value(), second());
    let base_lines: String = (1..=40).map(|i| format!("x{i} = {i}\n")).collect();
    let (dir, shas) = work_repo(root, "work", &[&[("far.py", base_lines.as_str())]]);
    let base = shas[0].clone();
    // Line 28 of a file whose hunk begins far from line 1, as in the issue.
    let far: String = (1..=40)
        .map(|i| match i {
            28 => format!("EC2_API = \"{v}\"\n"),
            i => format!("x{i} = {i}\n"),
        })
        .collect();
    let mut bin = vec![0xff, 0xfe, 0xc3, 0xa9];
    bin.extend_from_slice(format!(" api_key = \"{v}\" ").as_bytes());
    bin.extend_from_slice(&[0xff, b'\n']);
    let files: Vec<(&str, Vec<u8>)> = vec![
        ("far.py", far.into_bytes()),
        // The first line of a new file: the first line of its hunk.
        ("one.py", format!("api_key = \"{v}\"\n").into_bytes()),
        // A later line of a hunk: the third line of a new file.
        (
            "third.py",
            format!("a = 1\nb = 2\n  api_key = \"{v}\"\n").into_bytes(),
        ),
        // Two matches on one line.
        (
            "two.py",
            format!("api_key = \"{v}\"; secret_token = \"{w}\"\n").into_bytes(),
        ),
        // Tabs before and inside the assignment.
        ("tab.py", format!("\t\tapi_key=\t\"{v}\"\n").into_bytes()),
        // Single quotes.
        ("quote.py", format!("api_key = '{v}'\n").into_bytes()),
        // CRLF line ends.
        (
            "crlf.py",
            format!("a = 1\r\napi_key = \"{v}\"\r\nb = 2\r\n").into_bytes(),
        ),
        // Bytes that are not UTF-8 on the same line, and a multibyte character before the match.
        ("bin.py", bin),
        // No final newline.
        (
            "nofinal.py",
            format!("x = 1\napi_key = \"{v}\"").into_bytes(),
        ),
    ];
    let head = commit_bytes(&dir, &files, "plant the stand-ins");
    let found = scan(root, &dir, &base, &head).await;
    let mut expect: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (path, _) in &files {
        expect.insert(path, vec![v.as_str()]);
    }
    expect.insert("two.py", vec![v.as_str(), w.as_str()]);
    assert_eq!(
        found.keys().map(String::as_str).collect::<Vec<_>>(),
        expect.keys().copied().collect::<Vec<_>>(),
        "every stand-in is found"
    );
    for (path, values) in &expect {
        let list = &found[*path];
        assert_eq!(list.len(), values.len(), "{path}");
        let bytes = blob(&dir, &head, path);
        for (f, want) in list.iter().zip(values) {
            assert_eq!(f.finding.commit, head, "{path}");
            let pos = f
                .position
                .as_ref()
                .unwrap_or_else(|| panic!("{path}: a position"));
            let redacted = pos.redacted.as_deref().unwrap();
            assert_eq!(redacted.matches("REDACTED").count(), 1, "{path}");
            assert!(
                !redacted.contains(want),
                "{path}: the redacted match holds no value"
            );
            let at = places(&bytes, want.as_bytes());
            assert_eq!(at.len(), 1, "{path}");
            assert_eq!(
                value_span(&bytes, pos),
                Some(at[0].clone()),
                "{path}: line {} columns {:?}..{:?}",
                pos.start_line,
                pos.start_column,
                pos.end_column
            );
        }
    }
    // The finding names the line of the new file, also far from the start of the file.
    assert_eq!(found["far.py"][0].finding.line, 28);
    // Nothing a finding carries holds a value.
    let shown = format!("{found:?}");
    assert!(
        !shown.contains(&v) && !shown.contains(&w),
        "no value in a finding"
    );
}

/// The convention the test above relies on, pinned on the numbers: the first line of a hunk counts its columns from 1, a later line of
/// the same hunk from 2 (gitleaks counts over the hunk text, which holds the line break before that line), and the end column is the
/// last byte of the match, inclusive. Line numbers are those of the new file.
#[tokio::test]
async fn i1340_the_column_origin_is_one_on_the_first_line_of_a_hunk_and_two_on_a_later_line() {
    let tmp = tmp();
    let root = tmp.path();
    let v = value();
    let (dir, shas) = work_repo(root, "work", &[&[("keep.txt", "k\n")]]);
    let line = format!("  api_key = \"{v}\"");
    let files: Vec<(String, Vec<u8>)> = (1..=4u64)
        .map(|n| {
            let body: String = (1..=5u64)
                .map(|i| {
                    if i == n {
                        format!("{line}\n")
                    } else {
                        format!("n{i} = {i}\n")
                    }
                })
                .collect();
            (format!("f{n}.py"), body.into_bytes())
        })
        .collect();
    let refs: Vec<(&str, Vec<u8>)> = files.iter().map(|(p, b)| (p.as_str(), b.clone())).collect();
    let head = commit_bytes(&dir, &refs, "four files");
    let found = scan(root, &dir, &shas[0], &head).await;
    for n in 1..=4u64 {
        let f = &found[&format!("f{n}.py")][0];
        let pos = f.position.as_ref().unwrap();
        assert_eq!((pos.start_line, pos.end_line), (n, n));
        // The match begins at byte offset 2 of its line (after two spaces).
        let origin = if n == 1 { 1 } else { 2 };
        assert_eq!(pos.start_column, Some(2 + origin), "f{n}.py");
        let len = (pos.redacted.as_deref().unwrap().len() - "REDACTED".len() + v.len()) as u64;
        assert_eq!(
            pos.end_column,
            Some(2 + origin + len - 1),
            "f{n}.py: the end is inclusive"
        );
    }
}

fn pos(line: u64, start: Option<u64>, end: Option<u64>, redacted: Option<&str>) -> Position {
    Position {
        start_line: line,
        end_line: line,
        start_column: start,
        end_column: end,
        redacted: redacted.map(str::to_string),
    }
}

#[test]
fn i1340_a_finding_without_columns_or_with_an_inexact_split_is_unresolved() {
    let v = value();
    let text = format!("api_key = \"{v}\"\n");
    let bytes = text.as_bytes();
    let end = text.trim_end().len() as u64;
    let framed = "api_key = \"REDACTED\"";
    let ok = pos(1, Some(1), Some(end), Some(framed));
    assert_eq!(
        value_span(bytes, &ok),
        Some(11..11 + v.len()),
        "the exact split resolves"
    );
    // No columns, or no redacted match: nothing to read.
    for p in [
        pos(1, None, Some(end), Some(framed)),
        pos(1, Some(1), None, Some(framed)),
        pos(1, Some(1), Some(end), None),
        pos(1, Some(0), Some(end), Some(framed)),
    ] {
        assert_eq!(value_span(bytes, &p), None, "{p:?}");
    }
    // The redacted match does not frame the bytes it names: another prefix or suffix, `REDACTED` twice or not at all.
    for redacted in [
        "api_key = 'REDACTED'",
        "api_key = REDACTED\"x",
        "REDACTED = \"REDACTED\"",
        "api_key = \"other\"",
    ] {
        assert_eq!(
            value_span(bytes, &pos(1, Some(1), Some(end), Some(redacted))),
            None,
            "{redacted}"
        );
    }
    // The value would be empty.
    let empty = "api_key = \"\"\n";
    assert_eq!(
        value_span(empty.as_bytes(), &pos(1, Some(1), Some(12), Some(framed))),
        None
    );
    // Out of bounds: a line past the end, an end past the line, an end before the start, a match over several lines.
    assert_eq!(
        value_span(bytes, &pos(2, Some(1), Some(end), Some(framed))),
        None
    );
    assert_eq!(
        value_span(bytes, &pos(1, Some(5), Some(end + 40), Some(framed))),
        None
    );
    assert_eq!(
        value_span(bytes, &pos(1, Some(9), Some(3), Some(framed))),
        None
    );
    let mut multi = ok.clone();
    multi.end_line = 2;
    assert_eq!(value_span(bytes, &multi), None);
}

/// A scanner that reports no positions (every fake of the tests) keeps compiling: the default `scan_spans` calls `scan` and gives each
/// finding no position, so each is unresolved.
#[tokio::test]
async fn i1340_the_default_scan_spans_gives_no_position() {
    struct Plain;
    impl SecretScanner for Plain {
        async fn scan(
            &self,
            _repo: &Path,
            _range: &str,
        ) -> Result<Vec<Finding>, delivery::error::DeliveryError> {
            Ok(vec![Finding {
                rule_id: "generic-api-key".into(),
                file: "a.py".into(),
                line: 1,
                commit: "0".repeat(40),
            }])
        }
    }
    let got = Plain.scan_spans(Path::new("."), "HEAD").await.unwrap();
    assert_eq!(got.len(), 1);
    assert!(got[0].position.is_none());
    assert_eq!(got[0].finding.file, "a.py");
}
