//! Issue 1277: a documentation run ended two index entries of a docs `AGENTS.md` with a date-time stamp, because the stamp rule of the default
//! rules (`## Dated rules`, bullet 1) named no kind of line, and it added the documents check's marker for plain facts to each entry so that the
//! check let the dated lines pass. The default rules now say which lines a stamp goes on (rule lines: a `must`, `never` or `always` line) and which
//! get none (an index entry, a description, a list of child folders or files); they leave the stamp out where the repository's own rules forbid
//! dated text, the one exception to `## Precedence`; and a short section `## Checks`, between `## Dated rules` and `## Commit identity`, says never
//! to add a marker that makes a check pass a line it refused, keeps a documented marker to its own case, and asks the engine to rewrite or leave out
//! a refused sentence and to name the check and the sentence in its last message. The lifecycle pack and its client copy say neither rule; the pack
//! excuses only a false positive. The user guide's table has the scope of the stamp and a row for the new section.
#![allow(clippy::unwrap_used)]

use ham_core::rules::{self, DEFAULT_RULES, DEFAULT_RULES_NAME};
use std::path::{Path, PathBuf};

/// The bytes of the owner's approved opening text (`tests/rules.rs`, `APPROVED_LEN`), which no new text may enter.
const APPROVED_LEN: usize = 2_022;

/// Bullet 1 of `## Dated rules`: what a rule is, and the lines that get no stamp.
const RULE_LINES: &str = "A rule is a line that says what must, should or never be done (an instruction such as a `must`, `never` or `always` line): an index entry, a description or a list of child folders or files is no rule and gets no stamp.";

/// Bullet 1 of `## Dated rules`: the one exception to `## Precedence`.
const FORBIDDEN_DATES: &str = "Where the repository's own rules forbid dated text (say, a date-refusing check), this rule yields to them: leave the stamp out and say so in your last message.";

/// The section that forbids a marker which silences a check.
const CHECKS_HEADING: &str = "## Checks";
const NEVER_SILENCE: &str =
    "Never add a marker, comment or setting whose job is to make a check pass a line it refused.";
const DOCUMENTED_CASE: &str = "A marker the repository documents for a case (a false positive, a plain fact) is for that case only.";
const REFUSED_SENTENCE: &str = "When a check refuses a sentence, rewrite the sentence so it passes or leave it out, and say in your last message which check refused which sentence.";

/// The review of issue 1277: the Checks section says that the environment section's rule for a scanner's false positive still applies.
const SCANNER_RULE: &str = "The environment section's rule for a scanner's false positive still applies: excuse it in the form the repository already uses.";

/// The review of issue 1277: bullet 1 of `## Dated rules` gives one example of how a repository forbids dated text.
const FORBID_EXAMPLE: &str = "(say, a date-refusing check)";

/// The suppression bullet of the environment section, which stays byte for byte: the new section agrees with it.
const SUPPRESSION_START: &str = "- A scanner or linter suppression comment (`nosec`, `nosemgrep`, `noqa`, `eslint-disable`, `#[allow]`) uses the form the repository already uses.";

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The lines of the section `heading`, up to the next `## ` heading, without trailing blank lines.
fn section(heading: &str) -> Vec<&'static str> {
    let mut lines = DEFAULT_RULES
        .lines()
        .skip_while(|l| l.trim() != heading)
        .skip(1)
        .take_while(|l| !l.starts_with("## "))
        .collect::<Vec<_>>();
    while lines.first().is_some_and(|l| l.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    lines
}

fn bullets(heading: &str) -> Vec<&'static str> {
    section(heading)
        .into_iter()
        .filter(|l| l.starts_with("- "))
        .collect()
}

fn holds_a_date(text: &str) -> bool {
    text.as_bytes().windows(10).any(|w| {
        w[..4].iter().all(u8::is_ascii_digit)
            && w[4] == b'-'
            && w[5..7].iter().all(u8::is_ascii_digit)
            && w[7] == b'-'
            && w[8..].iter().all(u8::is_ascii_digit)
    })
}

fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Every file of `lifecycle/pack/` (hidden folders included) joined, with each run of white space made one space.
fn pack_text() -> String {
    fn walk(dir: &Path, out: &mut Vec<String>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                walk(&p, out);
            } else {
                out.push(std::fs::read_to_string(&p).unwrap());
            }
        }
    }
    let mut files = Vec::new();
    walk(&repo().join("lifecycle/pack"), &mut files);
    assert!(files.len() >= 8, "the pack: {} files", files.len());
    flat(&files.join("\n"))
}

#[test]
fn i1277_bullet_one_of_dated_rules_limits_the_stamp_to_rule_lines() {
    let dated = bullets("## Dated rules");
    assert_eq!(dated.len(), 3, "three requests: {dated:?}");
    let first = dated[0];
    assert!(
        first.starts_with("- End each rule you write or change in AGENTS.md"),
        "bullet 1 keeps its opening words: {first}"
    );
    assert!(
        first.contains(RULE_LINES),
        "bullet 1 says which lines are rules: {first}"
    );
    for needle in [
        "`must`",
        "`never`",
        "`always`",
        "an index entry",
        "a description",
        "a list of child folders or files",
        "gets no stamp",
    ] {
        assert!(first.contains(needle), "{needle:?} in bullet 1: {first}");
    }
    // The stamp's format, what it records and where the time comes from stay where they were.
    for needle in [
        "`YYYY-MM-DD HH:MM TZ`",
        "for when it was added or last confirmed by the user.",
        "Take the time from `date`.",
        "Here `date` prints UTC; use the zone the user's rules name.",
    ] {
        assert!(first.contains(needle), "{needle:?} in bullet 1: {first}");
    }
}

#[test]
fn i1277_the_stamp_is_left_out_where_the_repository_forbids_dated_text() {
    let dated = bullets("## Dated rules");
    assert!(
        dated.first().is_some_and(|b| b.contains(FORBIDDEN_DATES)),
        "bullet 1 leaves the stamp out where the repository forbids dated text: {dated:?}"
    );
    for needle in [
        "forbid dated text",
        "leave the stamp out",
        "say so in your last message",
    ] {
        assert!(FORBIDDEN_DATES.contains(needle), "{needle:?}");
    }
    assert_eq!(DEFAULT_RULES.matches(FORBIDDEN_DATES).count(), 1);
}

#[test]
fn i1277_a_checks_section_forbids_a_marker_that_silences_a_check_and_names_the_refused_sentence() {
    let lines = section(CHECKS_HEADING);
    assert!(
        !lines.is_empty(),
        "the default rules have a section {CHECKS_HEADING}"
    );
    let rules_of_section = bullets(CHECKS_HEADING);
    assert!(
        (1..=2).contains(&rules_of_section.len()),
        "one or two rules: {lines:?}"
    );
    assert_eq!(
        lines.iter().filter(|l| !l.trim().is_empty()).count(),
        rules_of_section.len(),
        "every rule is one line: {lines:?}"
    );
    let text = lines.join("\n");
    for sentence in [NEVER_SILENCE, DOCUMENTED_CASE, REFUSED_SENTENCE] {
        assert!(text.contains(sentence), "{sentence:?} in:\n{text}");
        assert_eq!(
            DEFAULT_RULES.matches(sentence).count(),
            1,
            "said once: {sentence:?}"
        );
    }
    // Place: after the approved text, between Dated rules and Commit identity; one section of that name.
    let at = |h: &str| {
        DEFAULT_RULES
            .find(&format!("\n{h}\n"))
            .unwrap_or_else(|| panic!("no {h:?} in the default rules"))
    };
    let checks = at(CHECKS_HEADING);
    assert!(
        checks >= APPROVED_LEN,
        "inside the approved bytes: {checks}"
    );
    assert!(at("## Dated rules") < checks && checks < at("## Commit identity"));
    assert_eq!(
        DEFAULT_RULES
            .matches(&format!("\n{CHECKS_HEADING}\n"))
            .count(),
        1
    );
    // Plain and general: ASCII, no date, no claim word, no engine, no checker or marker syntax of this repository.
    assert!(text.is_ascii(), "plain ASCII");
    assert!(!holds_a_date(&text), "a date in:\n{text}");
    assert_eq!(harness_protocol::direct::banned_claim_word(&text), None);
    for word in [
        "Cline",
        "OpenCode",
        "Pi ",
        "Kiro",
        "docs-check",
        "narration",
        "check_docs",
        "<!--",
        "`",
    ] {
        assert!(!text.contains(word), "names {word:?}:\n{text}");
    }
    // It agrees with the suppression bullet of the environment section, which is still there, once.
    assert_eq!(DEFAULT_RULES.matches(SUPPRESSION_START).count(), 1);
    // The file stays valid with the section and without it.
    rules::validate_rule(DEFAULT_RULES_NAME, DEFAULT_RULES).unwrap();
    let whole = format!("{CHECKS_HEADING}\n\n{text}\n\n");
    assert!(DEFAULT_RULES.contains(&whole), "the section is one block");
    rules::validate_rule(DEFAULT_RULES_NAME, &DEFAULT_RULES.replace(&whole, "")).unwrap();
}

#[test]
fn d1277fix_the_checks_section_keeps_the_scanner_rule_and_the_dated_rules_give_an_example() {
    let checks = section(CHECKS_HEADING).join("\n");
    assert!(
        checks.contains(SCANNER_RULE),
        "the Checks section points to the scanner rule:\n{checks}"
    );
    assert_eq!(DEFAULT_RULES.matches(SCANNER_RULE).count(), 1);
    let dated = bullets("## Dated rules");
    assert!(
        dated.first().is_some_and(|b| b.contains(FORBID_EXAMPLE)),
        "bullet 1 gives one example of a repository that forbids dated text: {dated:?}"
    );
    // The example belongs to the exception: it follows "forbid dated text" and comes before "this rule yields to them".
    let first = dated[0];
    let (forbid, example, yields) = (
        first.find("forbid dated text").unwrap(),
        first.find(FORBID_EXAMPLE).unwrap(),
        first.find("this rule yields to them").unwrap(),
    );
    assert!(forbid < example && example < yields, "{first}");
}

#[test]
fn i1277_the_pack_and_its_client_copy_hold_neither_rule_and_excuse_only_a_false_positive() {
    let pack = pack_text();
    let copy = flat(
        &std::fs::read_to_string(repo().join("crates/ham-core/assets/lifecycle-rules.md")).unwrap(),
    );
    for sentence in [
        RULE_LINES,
        FORBIDDEN_DATES,
        NEVER_SILENCE,
        DOCUMENTED_CASE,
        REFUSED_SENTENCE,
    ] {
        assert_eq!(
            DEFAULT_RULES.matches(sentence).count(),
            1,
            "the default rules say it once: {sentence:?}"
        );
        assert!(!pack.contains(sentence), "the pack says {sentence:?}");
        assert!(
            !copy.contains(sentence),
            "the client copy says {sentence:?}"
        );
    }
    for text in [&pack, &copy] {
        assert!(!text.contains("YYYY-MM-DD HH:MM TZ") && !text.contains("re-stamp"));
    }
    // The pack's only excuse is a false positive: every "excuse" it writes is followed by those words.
    let excuses: Vec<&str> = pack
        .match_indices("excuse")
        .map(|(i, _)| &pack[i..])
        .collect();
    assert!(!excuses.is_empty(), "the pack names its excuse");
    for at in excuses {
        assert!(
            at.starts_with("excuse a false positive"),
            "the pack excuses something else: {}",
            at.get(..80).unwrap_or(at)
        );
    }
}

#[test]
fn i1277_the_user_guide_says_what_a_stamp_covers_and_lists_the_checks_rule() {
    let guide = std::fs::read_to_string(repo().join("docs/user-guide.md")).unwrap();
    let (_, table) = guide
        .split_once("### What the default rules ask for\n")
        .expect("the user guide's section on the default rules");
    let table = table.split("\n### ").next().unwrap();
    let rows: Vec<&str> = table.lines().filter(|l| l.starts_with("| ")).collect();
    let find = |start: &str| {
        rows.iter()
            .position(|l| l.starts_with(start))
            .unwrap_or_else(|| panic!("no row {start:?} in the table:\n{table}"))
    };
    let dated = rows[find("| Dated rules | Put a stamp of the form")];
    for needle in [
        "The session sets no time zone",
        "`must`",
        "`never`",
        "`always`",
        "index entry",
        "description",
        "list of child folders or files",
        "forbid dated text",
        "last message",
    ] {
        assert!(dated.contains(needle), "{needle:?} in the row: {dated}");
    }
    let checks = find("| Checks |");
    assert!(
        find("| Dated rules |") < checks && checks < find("| Commit identity |"),
        "the row sits between Dated rules and Commit identity"
    );
    for needle in ["marker", "false positive", "last message"] {
        assert!(
            rows[checks].contains(needle),
            "{needle:?} in the row: {}",
            rows[checks]
        );
    }
}

/// The exception to `## Precedence` is named as one, by the name of that section of the default rules; no text calls the stamp rule the only
/// rule that gives way to a repository's (the suppression bullet of the environment section also follows a repository's own document).
#[test]
fn i1277_the_guide_and_the_crate_doc_name_the_stamp_exception_by_the_precedence_section() {
    assert!(
        DEFAULT_RULES.contains("\n## Precedence\n"),
        "the default rules have a Precedence section"
    );
    let guide = std::fs::read_to_string(repo().join("docs/user-guide.md")).unwrap();
    let row = guide
        .lines()
        .find(|l| l.starts_with("| Dated rules |"))
        .expect("the guide's Dated rules row");
    assert!(
        row.contains("Precedence"),
        "the row names the section it departs from: {row}"
    );
    assert!(
        !row.contains("the one rule of the file"),
        "no text calls the stamp rule the only exception: {row}"
    );
}

/// The crate doc states the size of the environment section ("it measures N"); N is the section's length as `tests/rules.rs` cuts it (the bytes after
/// its heading). A statement of that size must be true of the file it describes; a doc that drops the statement passes.
#[test]
fn i1277_the_crate_doc_states_the_true_size_of_the_environment_section() {
    let (_, section) = DEFAULT_RULES
        .split_once("\n## Environment of the cloud session\n")
        .expect("the default rules have an environment section");
    let crate_doc = std::fs::read_to_string(repo().join("crates/ham-core/AGENTS.md")).unwrap();
    for (at, _) in crate_doc.match_indices("; it measures ") {
        let rest = &crate_doc[at + "; it measures ".len()..];
        let digits: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == ',')
            .collect();
        let stated: usize = digits.replace(',', "").parse().unwrap();
        assert_eq!(
            stated,
            section.len(),
            "crates/ham-core/AGENTS.md says the environment section measures {digits}"
        );
    }
}
