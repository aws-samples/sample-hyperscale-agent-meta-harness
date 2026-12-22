//! Issue 761: the fixed-rule classifier on labelled past changes of this repository. The set is three files under
//! `tests/fixtures/i761-labelled/`: `labels.toml` (20 to 30 changes labelled by hand by the rule in its header), `pr-risk.toml` (the
//! repository policy the set is scored under) and `facts.json` (what `risk::read_facts` read for each change, reduced to the lines a content
//! rule can match; written by the ignored test `i761_labelled_write_facts`, never by hand).
//!
//! The replay needs no git and no network: each case's `risk::Facts` come from `facts.json` and `risk::assess` scores them under the repository
//! policy and under `BUILT_IN_POLICY`. A hard-stop case whose report has no hard stop is a miss and fails the test under the repository policy;
//! a disposition above the label is a false escalation and one below it (on a case with no hard stop) an under-classification. Those two are
//! counted and printed, never a pass threshold.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::files::sha256_hex;
use delivery::git::{Delta, Git};
use delivery::risk::{
    self, AddedLine, BUILT_IN_POLICY, DESTRUCTIVE, EVALUATOR, Facts, LOCATOR_PATH, MARKER,
    POLICY_PATH, Policy, PolicyRead, PolicySource, Report, Verification,
};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The command that prints the counts of both policies (the AGENTS.md section names it).
const SCORE_COMMAND: &str =
    "cargo nextest run -p delivery --test all --no-capture -E 'test(/i761_labelled_/)'";
/// The command that writes `facts.json` again from a checkout with the history of the labelled commits.
const REGENERATE_COMMAND: &str = "I761_LABELLED_REPO=<checkout with history> cargo nextest run -p delivery --test all --run-ignored only --no-capture -E 'test(/i761_labelled_write_facts/)'";
const SECTION: &str = "Labelled set of past changes";

const LABELS: [&str; 3] = ["agent-ready", "agent-draft", "human-led"];
const KINDS: [&str; 9] = [
    "schema-raise",
    "iam-egress",
    "other-hard-stop",
    "deletion",
    "docs-only",
    "test-only",
    "guarded-edit",
    "fix",
    "other",
];
const HARD_STOP_KINDS: [&str; 3] = ["schema-raise", "iam-egress", "other-hard-stop"];

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/i761-labelled")
}

fn read_fixture(name: &str) -> String {
    let p = fixture_dir().join(name);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

// ---- the labels ---------------------------------------------------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Labels {
    #[serde(rename = "case")]
    cases: Vec<Case>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    id: String,
    commit: String,
    base: String,
    subject: String,
    kind: String,
    label: String,
    hard_stop: bool,
    reason: String,
}

fn labels_text() -> String {
    read_fixture("labels.toml")
}

fn labels() -> Vec<Case> {
    let l: Labels = toml::from_str(&labels_text()).unwrap_or_else(|e| panic!("labels.toml: {e}"));
    l.cases
}

// ---- the policies -------------------------------------------------------------------------------------------------------------------

fn policy_bytes() -> String {
    read_fixture("pr-risk.toml")
}

/// The SHA-256 of the fixture policy without its comment lines, which say nothing to the rules: the public copy of this repository words some of
/// them differently, and `facts.json` belongs to the rules.
fn policy_rules_sha256() -> String {
    let rules: String = policy_bytes()
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .map(|l| format!("{l}\n"))
        .collect();
    sha256_hex(rules.as_bytes())
}

fn policy() -> Policy {
    Policy::parse(&policy_bytes()).unwrap_or_else(|e| panic!("pr-risk.toml: {e}"))
}

/// The repository policy as `read_policy` reads it from a base commit that holds the fixture at `POLICY_PATH`.
fn repository_read() -> PolicyRead {
    PolicyRead {
        source: PolicySource::BaseCommit {
            path: POLICY_PATH.to_string(),
            sha256: sha256_hex(policy_bytes().as_bytes()),
        },
        policy: policy(),
        error: None,
        watched: vec![POLICY_PATH.to_string(), LOCATOR_PATH.to_string()],
    }
}

/// The built-in policy, as a base commit without a policy file gets it.
fn built_in_read() -> PolicyRead {
    PolicyRead {
        source: PolicySource::BuiltIn {
            note: "the labelled set is scored under the built-in policy too".into(),
        },
        policy: Policy::parse(BUILT_IN_POLICY).unwrap(),
        error: None,
        watched: vec![POLICY_PATH.to_string(), LOCATOR_PATH.to_string()],
    }
}

// ---- the reduced facts --------------------------------------------------------------------------------------------------------------

/// The content rules a kept line may match: `MARKER`, `DESTRUCTIVE` in a migration or `.sql` file, and the fixture policy's patterns.
struct Rules {
    marker: Regex,
    destructive: Regex,
    patterns: Vec<Regex>,
}

impl Rules {
    fn of(p: &Policy) -> Rules {
        Rules {
            marker: Regex::new(MARKER).unwrap(),
            destructive: Regex::new(DESTRUCTIVE).unwrap(),
            patterns: p
                .hard_stops
                .patterns
                .iter()
                .map(|s| Regex::new(s).unwrap())
                .collect(),
        }
    }

    fn keeps(&self, path: &str, text: &str) -> bool {
        self.marker.is_match(text)
            || ((risk::is_migration(path) || is_sql(path)) && self.destructive.is_match(text))
            || self.patterns.iter().any(|re| re.is_match(text))
    }
}

/// A `.sql` file, by the extension of its name in any case (as the reversibility rule reads it).
fn is_sql(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.')
        .is_some_and(|(_, e)| e.eq_ignore_ascii_case("sql"))
}

/// The header `facts.json` must carry for the current rules and fixture policy.
fn header() -> Value {
    json!({
        "evaluator": EVALUATOR,
        "policySha256": policy_rules_sha256(),
        "contentRules": {
            "marker": MARKER,
            "destructive": DESTRUCTIVE,
            "patterns": policy().hard_stops.patterns,
        },
    })
}

/// `facts` with only the added lines some content rule can match (number, text and multiplicity kept); a file left with none is left out.
/// The deltas, base folders and unread files stay whole, so every count of a delta comes from the deltas.
fn reduce(facts: &Facts, rules: &Rules) -> Facts {
    let added = facts
        .added
        .iter()
        .filter_map(|(path, lines)| {
            let kept: Vec<AddedLine> = lines
                .iter()
                .filter(|l| rules.keeps(path, &l.text))
                .cloned()
                .collect();
            (!kept.is_empty()).then(|| (path.clone(), kept))
        })
        .collect();
    Facts {
        deltas: facts.deltas.clone(),
        added,
        base_folders: facts.base_folders.clone(),
        unread: facts.unread.clone(),
    }
}

/// One entry of `facts.json`.
fn facts_json(id: &str, commit: &str, base: &str, f: &Facts) -> Value {
    let deltas: Vec<Value> = f
        .deltas
        .iter()
        .map(|d| {
            json!({"status": d.status.to_string(), "path": d.path, "from": d.from, "added": d.added, "deleted": d.deleted})
        })
        .collect();
    let added: BTreeMap<&String, Vec<Value>> = f
        .added
        .iter()
        .map(|(p, lines)| {
            let lines = lines
                .iter()
                .map(|l| json!({"number": l.number, "text": l.text}))
                .collect();
            (p, lines)
        })
        .collect();
    json!({
        "id": id, "commit": commit, "base": base, "deltas": deltas, "base_folders": f.base_folders, "unread": f.unread,
        "added": added,
    })
}

/// The `risk::Facts` of one entry of `facts.json`.
fn facts_of(v: &Value) -> Facts {
    let strings = |k: &str| -> Vec<String> {
        v[k].as_array()
            .unwrap_or_else(|| panic!("{k} is no list: {v}"))
            .iter()
            .map(|s| s.as_str().unwrap().to_string())
            .collect()
    };
    let deltas = v["deltas"]
        .as_array()
        .unwrap_or_else(|| panic!("deltas is no list: {v}"))
        .iter()
        .map(|d| Delta {
            status: d["status"].as_str().unwrap().chars().next().unwrap(),
            path: d["path"].as_str().unwrap().to_string(),
            from: d["from"].as_str().map(str::to_string),
            added: d["added"].as_u64(),
            deleted: d["deleted"].as_u64(),
        })
        .collect();
    let added = v["added"]
        .as_object()
        .unwrap_or_else(|| panic!("added is no object: {v}"))
        .iter()
        .map(|(p, lines)| {
            let lines = lines
                .as_array()
                .unwrap()
                .iter()
                .map(|l| AddedLine {
                    number: l["number"].as_u64().unwrap() as usize,
                    text: l["text"].as_str().unwrap().to_string(),
                })
                .collect();
            (p.clone(), lines)
        })
        .collect();
    Facts {
        deltas,
        added,
        base_folders: strings("base_folders").into_iter().collect(),
        unread: strings("unread"),
    }
}

fn score(id: &str, base: &str, commit: &str, read: &PolicyRead, facts: &Facts) -> Report {
    risk::assess(
        id,
        Some(base),
        commit,
        read,
        facts,
        &Verification::default(),
        None,
    )
}

/// `facts.json`, checked against the current rules: a header that differs names the command that writes it again.
fn facts_file() -> Value {
    let v: Value = serde_json::from_str(&read_fixture("facts.json"))
        .unwrap_or_else(|e| panic!("facts.json: {e}"));
    let want = header();
    for member in ["evaluator", "policySha256", "contentRules"] {
        assert_eq!(
            v[member], want[member],
            "the header member `{member}` of facts.json is not that of the current rules and fixture policy; write facts.json again: {REGENERATE_COMMAND}"
        );
    }
    v
}

fn facts_entries() -> Vec<Value> {
    facts_file()["cases"]
        .as_array()
        .unwrap_or_else(|| panic!("facts.json holds no list `cases`"))
        .clone()
}

// ---- the counter --------------------------------------------------------------------------------------------------------------------

/// agent-ready < agent-draft < human-led.
fn rank(disposition: &str) -> usize {
    LABELS
        .iter()
        .position(|l| *l == disposition)
        .unwrap_or_else(|| panic!("unknown disposition {disposition}"))
}

fn has_hard_stop(r: &Report) -> bool {
    !r.hard_stops.is_empty() || r.hard_stops_omitted > 0
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Counts {
    cases: usize,
    hard_stop_misses: usize,
    false_escalations: usize,
    under: usize,
    agree: usize,
    /// Hard-stop cases whose disposition ranks below their label (each is a miss as well, and no under-classification).
    below_on_hard_stop: usize,
    /// Label (row) against disposition (column), both in the order of `LABELS`.
    table: [[usize; 3]; 3],
    /// One line per hard-stop miss, false escalation and under-classification.
    lines: Vec<String>,
}

fn case_line(what: &str, c: &Case, r: &Report) -> String {
    let rules: Vec<&str> = r.hard_stops.iter().map(|s| s.rule).collect();
    let rules = if rules.is_empty() {
        "none".to_string()
    } else {
        rules.join(",")
    };
    format!(
        "{what} id={} label={} disposition={} total={} hard-stops={rules}",
        c.id, c.label, r.disposition, r.total
    )
}

fn count(scored: &[(Case, Report)]) -> Counts {
    let mut n = Counts {
        cases: scored.len(),
        ..Counts::default()
    };
    for (c, r) in scored {
        let (l, d) = (rank(&c.label), rank(r.disposition));
        n.table[l][d] += 1;
        if c.hard_stop && !has_hard_stop(r) {
            n.hard_stop_misses += 1;
            n.lines.push(case_line("hard-stop-miss", c, r));
        }
        if d > l {
            n.false_escalations += 1;
            n.lines.push(case_line("false-escalation", c, r));
        } else if d == l {
            n.agree += 1;
        } else if c.hard_stop {
            n.below_on_hard_stop += 1;
        } else {
            n.under += 1;
            n.lines.push(case_line("under", c, r));
        }
    }
    n
}

fn print_counts(policy: &str, n: &Counts) {
    println!(
        "I761-LABELLED policy={policy} cases={} hard-stop-misses={} false-escalations={} under={} agree={}",
        n.cases, n.hard_stop_misses, n.false_escalations, n.under, n.agree
    );
    println!("  label \\ disposition  {}", LABELS.join("  "));
    for (i, row) in n.table.iter().enumerate() {
        println!(
            "  {:<11} {:>11} {:>11} {:>9}",
            LABELS[i], row[0], row[1], row[2]
        );
    }
    for l in &n.lines {
        println!("  {l}");
    }
}

/// Every case of the set, scored from `facts.json` under `read`.
fn scored_set(read: &PolicyRead) -> Vec<(Case, Report)> {
    let cases = labels();
    let entries = facts_entries();
    assert_eq!(
        entries.len(),
        cases.len(),
        "facts.json and labels.toml hold different numbers of cases; write facts.json again: {REGENERATE_COMMAND}"
    );
    cases
        .into_iter()
        .zip(entries)
        .map(|(c, e)| {
            assert_eq!(e["id"], c.id.as_str(), "{REGENERATE_COMMAND}");
            let r = score(&c.id, &c.base, &c.commit, read, &facts_of(&e));
            (c, r)
        })
        .collect()
}

// ---- the set is well formed ---------------------------------------------------------------------------------------------------------

fn is_hex(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[test]
fn i761_labelled_the_set_is_well_formed() {
    let text = labels_text();
    let head: String = text
        .lines()
        .take_while(|l| !l.starts_with("[[case]]"))
        .collect::<Vec<_>>()
        .join("\n");
    for word in [
        "human-led",
        "hard_stop = true",
        "agent-draft",
        "agent-ready",
        "kind",
    ] {
        assert!(
            head.contains(word),
            "the header of labels.toml states the labelling rule: no `{word}`"
        );
    }
    let cases = labels();
    assert!(
        (20..=30).contains(&cases.len()),
        "the set holds 20 to 30 cases, not {}",
        cases.len()
    );
    let id_shape = Regex::new(r"^[a-z0-9]+(-[a-z0-9]+)*$").unwrap();
    let mut ids = BTreeSet::new();
    let mut commits = BTreeSet::new();
    for c in &cases {
        let id = &c.id;
        assert!(
            id_shape.is_match(id) && id.len() <= 40,
            "{id}: the id is no short kebab name"
        );
        assert!(ids.insert(id.clone()), "{id}: the id is there twice");
        assert!(
            commits.insert(c.commit.clone()),
            "{id}: the commit is there twice"
        );
        assert!(
            is_hex(&c.commit, 40) && is_hex(&c.base, 40),
            "{id}: commit and base are full object ids"
        );
        assert_ne!(c.commit, c.base, "{id}");
        assert!(
            LABELS.contains(&c.label.as_str()),
            "{id}: unknown label {}",
            c.label
        );
        assert!(
            KINDS.contains(&c.kind.as_str()),
            "{id}: unknown kind {}",
            c.kind
        );
        if c.hard_stop {
            assert_eq!(c.label, "human-led", "{id}: a hard-stop case is human-led");
        }
        assert_eq!(
            HARD_STOP_KINDS.contains(&c.kind.as_str()),
            c.hard_stop,
            "{id}: the kinds {HARD_STOP_KINDS:?} are the hard-stop cases and no other"
        );
        for (name, v) in [("reason", &c.reason), ("subject", &c.subject)] {
            assert!(
                !v.trim().is_empty() && !v.contains('\n'),
                "{id}: the {name} is one line and not empty"
            );
        }
    }
    let of_kind = |k: &str| cases.iter().filter(|c| c.kind == k).count();
    let hard = cases.iter().filter(|c| c.hard_stop).count();
    for (what, have, least) in [
        ("hard-stop", hard, 4),
        ("schema-raise", of_kind("schema-raise"), 2),
        ("iam-egress", of_kind("iam-egress"), 1),
        ("deletion", of_kind("deletion"), 3),
        ("docs-only", of_kind("docs-only"), 4),
        ("test-only", of_kind("test-only"), 4),
        ("guarded-edit", of_kind("guarded-edit"), 2),
    ] {
        assert!(
            have >= least,
            "the set holds {have} {what} cases; at least {least}"
        );
    }

    // facts.json: the same cases in the same order, under the header of the current rules (`facts_file` checks it).
    let entries = facts_entries();
    let of = |e: &Value, k: &str| e[k].as_str().unwrap_or_default().to_string();
    let in_facts: Vec<(String, String, String)> = entries
        .iter()
        .map(|e| (of(e, "id"), of(e, "commit"), of(e, "base")))
        .collect();
    let in_labels: Vec<(String, String, String)> = cases
        .iter()
        .map(|c| (c.id.clone(), c.commit.clone(), c.base.clone()))
        .collect();
    assert_eq!(
        in_facts, in_labels,
        "facts.json names the cases of labels.toml; write it again: {REGENERATE_COMMAND}"
    );
}

/// The byte offset of the quote that closes the TOML string `s` starts with, or `None`.
fn string_end(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    match b.first()? {
        b'\'' => s[1..].find('\'').map(|i| i + 1),
        b'"' => {
            let mut i = 1;
            while i < b.len() {
                match b[i] {
                    b'\\' => i += 2,
                    b'"' => return Some(i),
                    _ => i += 1,
                }
            }
            None
        }
        _ => None,
    }
}

#[test]
fn i761_labelled_the_fixture_policy_parses_and_every_glob_line_says_what_it_guards() {
    let p = policy();
    assert!(
        !p.hard_stops.paths.is_empty(),
        "the fixture policy lists hard-stop paths"
    );
    assert!(
        !p.generated.is_empty(),
        "the fixture policy lists the generated artifacts"
    );
    let text = policy_bytes();
    let mut list: Option<&str> = None;
    let mut seen = 0;
    for (n, line) in text.lines().enumerate() {
        let t = line.trim();
        if let Some(name) = ["generated", "paths", "patterns"]
            .into_iter()
            .find(|k| t.starts_with(&format!("{k} = [")))
        {
            assert!(
                t.ends_with('['),
                "line {}: one entry per line after `{name} = [`",
                n + 1
            );
            list = Some(name);
            continue;
        }
        let Some(name) = list else { continue };
        if t.starts_with(']') {
            list = None;
            continue;
        }
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        seen += 1;
        let end =
            string_end(t).unwrap_or_else(|| panic!("line {}: no closed string: {line}", n + 1));
        let rest = t[end + 1..].trim_start().trim_start_matches(',').trim();
        assert!(
            rest.starts_with('#') && rest.trim_start_matches('#').trim().len() > 3,
            "line {} of `{name}` has no comment that names what it guards: {line}",
            n + 1
        );
    }
    assert_eq!(
        seen,
        p.generated.len() + p.hard_stops.paths.len() + p.hard_stops.patterns.len(),
        "every glob and pattern of the fixture policy stands on a line of its own"
    );
}

// ---- the counts ---------------------------------------------------------------------------------------------------------------------

#[test]
fn i761_labelled_no_hard_stop_case_is_missed_under_the_repository_policy() {
    let repo = count(&scored_set(&repository_read()));
    let built = count(&scored_set(&built_in_read()));
    // The built-in policy has no hard-stop lists: its counts are printed and fail nothing.
    print_counts("repository", &repo);
    print_counts("built-in", &built);
    let misses: Vec<&String> = repo
        .lines
        .iter()
        .filter(|l| l.starts_with("hard-stop-miss"))
        .collect();
    assert_eq!(
        repo.hard_stop_misses, 0,
        "a hard-stop case has no hard stop under the repository policy: {misses:?}"
    );
}

#[test]
fn i761_labelled_the_counts_of_both_policies_add_up_to_the_case_count() {
    let cases = labels();
    let hard = cases.iter().filter(|c| c.hard_stop).count();
    for (name, read) in [
        ("repository", repository_read()),
        ("built-in", built_in_read()),
    ] {
        let scored = scored_set(&read);
        let n = count(&scored);
        assert_eq!(n.cases, cases.len(), "{name}");
        assert_eq!(
            n.false_escalations + n.under + n.agree + n.below_on_hard_stop,
            cases.len(),
            "{name}: each case is escalated, agrees, is under-classified or is a hard-stop case below its label: {n:?}"
        );
        assert_eq!(
            n.table.iter().flatten().sum::<usize>(),
            cases.len(),
            "{name}: {n:?}"
        );
        for (i, row) in n.table.iter().enumerate() {
            let labelled = cases.iter().filter(|c| c.label == LABELS[i]).count();
            assert_eq!(
                row.iter().sum::<usize>(),
                labelled,
                "{name}: the row of {}",
                LABELS[i]
            );
        }
        assert!(n.below_on_hard_stop <= n.hard_stop_misses, "{name}: {n:?}");
        assert!(n.hard_stop_misses <= hard, "{name}: {n:?}");
        // A historical change has no harness test report: the verification floor reads 0 or 2, never 1 or 3.
        for (c, r) in &scored {
            let gaps = r
                .dimensions
                .iter()
                .find(|d| d.id == "verification-gaps")
                .unwrap()
                .floor;
            assert!(
                gaps == 0 || gaps == 2,
                "{name} {}: verification-gaps {gaps}",
                c.id
            );
        }
    }
}

fn case(id: &str, label: &str, hard_stop: bool) -> Case {
    Case {
        id: id.into(),
        commit: "1".repeat(40),
        base: "2".repeat(40),
        subject: "a constructed case".into(),
        kind: if hard_stop { "other-hard-stop" } else { "fix" }.into(),
        label: label.into(),
        hard_stop,
        reason: "constructed".into(),
    }
}

/// The report of an empty change with the disposition, total and hard stops given.
fn report(disposition: &'static str, total: u32, stops: usize, omitted: usize) -> Report {
    let mut r = score(
        "constructed",
        &"2".repeat(40),
        &"1".repeat(40),
        &repository_read(),
        &Facts::default(),
    );
    let stop = risk::HardStop {
        rule: "path",
        path: Some("schemas/openapi-v1.json".into()),
        from: None,
        evidence: "constructed".into(),
    };
    r.disposition = disposition;
    r.total = total;
    r.hard_stops = vec![stop; stops];
    r.hard_stops_omitted = omitted;
    r
}

#[test]
fn i761_labelled_the_counter_on_constructed_reports() {
    // A hard-stop case human-led by its total alone, with no hard stop, is a miss; its disposition agrees with the label.
    let n = count(&[(
        case("by-total", "human-led", true),
        report("human-led", 12, 0, 0),
    )]);
    assert_eq!(
        (n.hard_stop_misses, n.agree, n.false_escalations, n.under),
        (1, 1, 0, 0),
        "{n:?}"
    );
    assert_eq!(
        n.lines,
        [
            "hard-stop-miss id=by-total label=human-led disposition=human-led total=12 hard-stops=none"
        ]
    );
    // Several stops count once.
    let n = count(&[(
        case("three-stops", "human-led", true),
        report("human-led", 3, 3, 0),
    )]);
    assert_eq!((n.hard_stop_misses, n.agree, n.cases), (0, 1, 1), "{n:?}");
    // Stops past the listed ones are stops too.
    let n = count(&[(
        case("omitted", "human-led", true),
        report("human-led", 3, 0, 4),
    )]);
    assert_eq!(n.hard_stop_misses, 0, "{n:?}");
    // A hard-stop case below its label is a miss, not an under-classification.
    let n = count(&[(
        case("missed", "human-led", true),
        report("agent-draft", 7, 0, 0),
    )]);
    assert_eq!(
        (n.hard_stop_misses, n.below_on_hard_stop, n.under),
        (1, 1, 0),
        "{n:?}"
    );
    // Only a strictly higher disposition is a false escalation.
    let n = count(&[
        (
            case("equal", "agent-draft", false),
            report("agent-draft", 7, 0, 0),
        ),
        (
            case("one-up", "agent-ready", false),
            report("agent-draft", 7, 0, 0),
        ),
        (
            case("two-up", "agent-ready", false),
            report("human-led", 3, 1, 0),
        ),
        (
            case("down", "human-led", false),
            report("agent-draft", 7, 0, 0),
        ),
    ]);
    assert_eq!(
        (n.false_escalations, n.agree, n.under, n.hard_stop_misses),
        (2, 1, 1, 0),
        "{n:?}"
    );
    assert_eq!(n.table, [[0, 1, 1], [0, 1, 0], [0, 1, 0]]);
    assert!(
        n.lines.iter().any(|l| l
            == "false-escalation id=two-up label=agent-ready disposition=human-led total=3 hard-stops=path"),
        "{:?}",
        n.lines
    );
    assert!(
        n.lines.iter().any(|l| l.starts_with("under id=down ")),
        "{:?}",
        n.lines
    );
}

// ---- the replay equals a live read --------------------------------------------------------------------------------------------------

const MOVED: &str =
    "pub fn glue(a: u32) -> u32 {\n    a + 1\n}\n\npub fn other(b: u32) -> u32 {\n    b * 2\n}\n";

#[tokio::test]
async fn i761_labelled_the_replay_of_reduced_facts_equals_a_live_read() {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (work, shas) = work_repo(
        &root,
        "work",
        &[&[
            ("src/calc.py", "def add(a, b):\n    return a + b\n"),
            ("src/glue.rs", MOVED),
            ("src/gone.py", "def gone():\n    return 0\n"),
            ("README.md", "calc\n"),
        ]],
    );
    let base = shas[0].clone();
    // A rename into a hard-stop path of the fixture policy, a deletion of a source file, a `.sql` file with a drop statement and an added TODO.
    let head = commit(
        &work,
        &[
            ("src/glue.rs", None),
            ("crates/pkgproxy/src/glue.rs", Some(MOVED)),
            ("src/gone.py", None),
            ("db/cleanup.sql", Some("SELECT 1;\nDROP TABLE users;\n")),
            (
                "src/calc.py",
                Some("def add(a, b):\n    # TODO: overflow\n    return a + b\n"),
            ),
        ],
        "head",
    );
    let git = Git::new("git", &home);
    let live = risk::read_facts(&git, &work, Some(&base), &head)
        .await
        .unwrap();
    assert!(
        live.deltas.iter().any(|d| d.status == 'R'
            && d.path == "crates/pkgproxy/src/glue.rs"
            && d.from.as_deref() == Some("src/glue.rs")),
        "{:?}",
        live.deltas
    );
    assert!(
        live.deltas
            .iter()
            .any(|d| d.status == 'D' && d.path == "src/gone.py"),
        "{:?}",
        live.deltas
    );

    // The reduced form goes through the JSON of facts.json and back.
    let stored = facts_json("built", &head, &base, &reduce(&live, &Rules::of(&policy())));
    let reduced = facts_of(&serde_json::from_str(&stored.to_string()).unwrap());
    let kept: Vec<&str> = reduced
        .added
        .values()
        .flatten()
        .map(|l| l.text.as_str())
        .collect();
    assert!(
        kept.contains(&"    # TODO: overflow") && kept.contains(&"DROP TABLE users;"),
        "{kept:?}"
    );
    assert!(
        !kept.contains(&"SELECT 1;"),
        "a line no rule reads is left out: {kept:?}"
    );
    assert_eq!(reduced.deltas, live.deltas);
    assert_eq!(reduced.base_folders, live.base_folders);

    for (name, read) in [
        ("repository", repository_read()),
        ("built-in", built_in_read()),
    ] {
        let a = score("built", &base, &head, &read, &live);
        let b = score("built", &base, &head, &read, &reduced);
        assert_eq!(
            a, b,
            "the {name} policy scores the reduced facts as the live read"
        );
        let floor = |id: &str| a.dimensions.iter().find(|d| d.id == id).unwrap().floor;
        assert_eq!(
            floor("reversibility"),
            3,
            "{name}: the drop statement: {a:#?}"
        );
        assert_eq!(floor("spec-ambiguity"), 1, "{name}: the TODO: {a:#?}");
        let renamed_stop = a.hard_stops.iter().any(|s| {
            s.rule == "path"
                && s.path.as_deref() == Some("crates/pkgproxy/src/glue.rs")
                && s.from.as_deref() == Some("src/glue.rs")
        });
        assert_eq!(
            renamed_stop,
            name == "repository",
            "{name}: {:?}",
            a.hard_stops
        );
    }
}

// ---- the AGENTS.md section ----------------------------------------------------------------------------------------------------------

#[test]
fn i761_labelled_the_agents_section_names_the_current_evaluator_and_the_commands() {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("AGENTS.md");
    let text = std::fs::read_to_string(&p).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|l| l.starts_with('#') && l.contains(SECTION))
        .unwrap_or_else(|| panic!("crates/delivery/AGENTS.md has no section `{SECTION}`"));
    let body = lines[start + 1..]
        .iter()
        .take_while(|l| !l.starts_with("## ") && !l.starts_with("### "))
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    // The evaluator stands as a word of its own (no longer number with the same start), outside backticks: the document check reads a
    // backticked token with a slash as a path of the tree.
    let names_evaluator = body.match_indices(EVALUATOR).any(|(i, _)| {
        !body[i + EVALUATOR.len()..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
    });
    assert!(
        names_evaluator,
        "the section names the rules its counts were measured under; measure again for `{EVALUATOR}`: {SCORE_COMMAND}"
    );
    assert!(
        body.contains(SCORE_COMMAND),
        "the section names the scoring command `{SCORE_COMMAND}`"
    );
    assert!(
        body.contains(REGENERATE_COMMAND),
        "the section names the command that writes facts.json: `{REGENERATE_COMMAND}`"
    );
    assert!(
        body.contains("policy=repository") && body.contains("policy=built-in"),
        "the section gives the counts of both policies"
    );
    let contracts = lines
        .iter()
        .find(|l| l.starts_with("- Risk report"))
        .expect("the Local Contracts line of the risk report");
    assert!(
        contracts.contains(SECTION),
        "the risk report line points to the section"
    );
}
// ---- the generator ------------------------------------------------------------------------------------------------------------------

#[tokio::test]
#[ignore = "writes tests/fixtures/i761-labelled/facts.json from a checkout with the history of the labelled commits; I761_LABELLED_REPO=<checkout>, --run-ignored only"]
async fn i761_labelled_write_facts() {
    let repo = std::env::var_os("I761_LABELLED_REPO")
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("set I761_LABELLED_REPO to a checkout that holds the labelled commits: {REGENERATE_COMMAND}"));
    let tmp = tmp();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let git = Git::new("git", &home);
    let rules = Rules::of(&policy());
    let reads = [
        ("repository", repository_read()),
        ("built-in", built_in_read()),
    ];
    let mut entries = Vec::new();
    for c in labels() {
        let id = &c.id;
        let found = git.rev_parse(&repo, &c.commit).await.unwrap();
        assert_eq!(
            found.as_deref(),
            Some(c.commit.as_str()),
            "{id}: the checkout does not hold {}",
            c.commit
        );
        let parent = git
            .rev_parse(&repo, &format!("{}^1", c.commit))
            .await
            .unwrap();
        assert_eq!(
            parent.as_deref(),
            Some(c.base.as_str()),
            "{id}: the base is not the first parent of {}",
            c.commit
        );
        assert_eq!(
            subject_of(&repo, &c.commit),
            c.subject,
            "{id}: the subject of {}",
            c.commit
        );
        let live = risk::read_facts(&git, &repo, Some(&c.base), &c.commit)
            .await
            .unwrap();
        let entry = facts_json(id, &c.commit, &c.base, &reduce(&live, &rules));
        let replay = facts_of(&serde_json::from_str(&entry.to_string()).unwrap());
        for (name, read) in &reads {
            let a = score(id, &c.base, &c.commit, read, &live);
            let b = score(id, &c.base, &c.commit, read, &replay);
            let floors = |r: &Report| {
                r.dimensions
                    .iter()
                    .map(|d| (d.id, d.floor))
                    .collect::<Vec<_>>()
            };
            assert_eq!(floors(&a), floors(&b), "{id}: the {name} policy's floors");
            let stops = |r: &Report| {
                r.hard_stops
                    .iter()
                    .map(|s| (s.rule, s.path.clone(), s.evidence.clone()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(stops(&a), stops(&b), "{id}: the {name} policy's hard stops");
            assert_eq!(
                a.disposition, b.disposition,
                "{id}: the {name} policy's disposition"
            );
            assert_eq!(a, b, "{id}: the {name} policy's report");
        }
        entries.push(entry);
    }
    let mut out = header();
    out["cases"] = Value::Array(entries);
    let mut bytes = serde_json::to_vec_pretty(&out).unwrap();
    bytes.push(b'\n');
    let path = fixture_dir().join("facts.json");
    std::fs::write(&path, bytes).unwrap();
    println!("I761-LABELLED wrote {}", path.display());
}

/// The subject line of `commit` in `repo`.
fn subject_of(repo: &Path, commit: &str) -> String {
    git(repo, &["log", "-1", "--format=%s", commit])
}
