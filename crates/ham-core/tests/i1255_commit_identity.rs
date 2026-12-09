//! Issue 1255: runs made product commits as an identity the coding agent typed itself (`git -c user.name=... -c user.email=... commit`),
//! beside the agent identity the harness writes into the checkout's git settings and the engine's home (`crates/agentd/src/workspace.rs`,
//! `set_repo_identity` and `write_global_identity`). Nothing told the engine to keep that identity. The default rules now have a section
//! `## Commit identity` with one rule: commit with the identity the session's git already has and never set another for the repository's
//! own commits, while a test may give a scratch repository it creates its own identity. The section sits after the approved first bytes
//! (`tests/rules.rs`) and between `## Dated rules` and `## Delivery`, and the user guide's table of the default rules has its row.
#![allow(clippy::unwrap_used)]

use ham_core::rules::DEFAULT_RULES;
use std::path::PathBuf;

const HEADING: &str = "## Commit identity";

/// The bytes of the owner's approved opening text (`tests/rules.rs`, `APPROVED_LEN`), which no new section may enter.
const APPROVED_LEN: usize = 2_022;

/// The lines of the section `heading`, up to the next `## ` heading, without trailing blank lines.
fn section(heading: &str) -> Vec<&'static str> {
    let mut lines = DEFAULT_RULES
        .lines()
        .skip_while(|l| l.trim() != heading)
        .skip(1)
        .take_while(|l| !l.starts_with("## "))
        .collect::<Vec<_>>();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    lines
}

#[test]
fn i1255_the_default_rules_ask_to_commit_with_the_sessions_identity_and_set_no_other() {
    let lines = section(HEADING);
    assert!(
        !lines.is_empty(),
        "the default rules have a section {HEADING}"
    );
    let bullets: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| l.starts_with("- "))
        .collect();
    assert_eq!(bullets.len(), 1, "one rule: {lines:?}");
    assert_eq!(
        lines.iter().filter(|l| !l.trim().is_empty()).count(),
        1,
        "the rule is one line, like every rule of the file: {lines:?}"
    );
    let rule = bullets[0];
    assert!(
        rule.chars().count() <= 420,
        "{} characters: {rule}",
        rule.chars().count()
    );
    for needle in [
        "git config user.name",
        "-c user.name=",
        "-c user.email=",
        "GIT_AUTHOR_",
        "GIT_COMMITTER_",
        "scratch repository",
    ] {
        assert!(rule.contains(needle), "{needle:?} in: {rule}");
    }
    // The exception is for a repository the test itself creates, not for the repository's own commits.
    let lower = rule.to_lowercase();
    assert!(
        lower.contains("test") && lower.contains("creates"),
        "a test may give a scratch repository it creates its own identity: {rule}"
    );
    // The harness sets the identity; the rule does not name its value.
    for value in ["ham agent", "agent@harness.invalid"] {
        assert!(
            !rule.contains(value),
            "the rule names the value {value:?}: {rule}"
        );
    }
}

#[test]
fn i1255_the_section_follows_the_approved_text_and_dated_rules_and_precedes_delivery() {
    let at = |h: &str| {
        DEFAULT_RULES
            .find(&format!("\n{h}\n"))
            .unwrap_or_else(|| panic!("no {h:?} in the default rules"))
    };
    let identity = at(HEADING);
    assert!(
        identity >= APPROVED_LEN,
        "the section starts at byte {identity}, inside the approved first {APPROVED_LEN} bytes"
    );
    assert!(
        at("## Dated rules") < identity,
        "the section comes after ## Dated rules"
    );
    assert!(
        identity < at("## Delivery"),
        "the section comes before ## Delivery"
    );
    assert_eq!(
        DEFAULT_RULES.matches(&format!("\n{HEADING}\n")).count(),
        1,
        "one section of that name"
    );
}

#[test]
fn i1255_the_user_guide_lists_the_commit_identity_rule_between_dated_rules_and_delivery() {
    let guide = std::fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/user-guide.md"),
    )
    .unwrap();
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
    let identity = find("| Commit identity |");
    assert!(
        find("| Dated rules |") < identity && identity < find("| Delivery |"),
        "the row sits between Dated rules and Delivery"
    );
    // The row has its two cells, the second one not empty; its wording is the guide's to change.
    let cells: Vec<&str> = rows[identity]
        .trim()
        .trim_matches('|')
        .split(" | ")
        .map(str::trim)
        .collect();
    assert!(
        cells.len() == 2 && !cells[1].is_empty(),
        "the row has the section and what it asks: {}",
        rows[identity]
    );
}
