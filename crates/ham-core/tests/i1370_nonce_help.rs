//! Issue 1370: a script that lost the answer to a start learns from `ham --help` how to resend it safely. The top help has an
//! `Environment:` section, between `Settings:` and `Exit codes:`, whose one row is `HAMH_IDEMPOTENCY_NONCE`: a value of your own (1 to 64
//! visible ASCII characters) in place of the random one of each start, and one sentence that resending a start that got no clear answer
//! with the same value is safe, because the stage returns the run it made and starts no second one.
#![allow(clippy::unwrap_used)]

use ham_core::help;

/// The text with every run of white space as one space: the texts wrap, and a sentence may break at a line end.
fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The lines of the section that starts with `heading`, up to the next heading (a line that starts in column 0).
fn section<'a>(t: &'a str, heading: &str) -> Vec<&'a str> {
    let lines: Vec<&str> = t.lines().collect();
    let at = lines
        .iter()
        .position(|l| *l == heading)
        .unwrap_or_else(|| panic!("no {heading:?} heading in:\n{t}"));
    lines[at + 1..]
        .iter()
        .take_while(|l| l.is_empty() || l.starts_with(' '))
        .copied()
        .collect()
}

#[test]
fn i1370_the_top_help_lists_the_nonce_in_an_environment_section() {
    let t = help::top_text();
    let headings: Vec<&str> = t
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with(' '))
        .collect();
    let at = |h: &str| {
        headings
            .iter()
            .position(|x| *x == h)
            .unwrap_or_else(|| panic!("no {h:?} heading in:\n{t}"))
    };
    let env = at("Environment:");
    assert_eq!(
        env,
        at("Settings:") + 1,
        "Environment follows Settings:\n{t}"
    );
    assert_eq!(
        at("Exit codes:"),
        env + 1,
        "Exit codes follow Environment:\n{t}"
    );

    let rows = section(&t, "Environment:");
    let first = rows.iter().find(|l| !l.trim().is_empty()).unwrap();
    assert!(
        first.starts_with("  HAMH_IDEMPOTENCY_NONCE "),
        "the row is the variable's:\n{t}"
    );
    // Only this variable in this section: every other non-empty line is a wrapped line of its description.
    let labels = rows
        .iter()
        .filter(|l| l.starts_with("  ") && !l.starts_with("   "))
        .count();
    assert_eq!(labels, 1, "one row:\n{t}");
    let row = squash(&rows.join(" "));
    for needle in [
        "1 to 64 visible ASCII characters",
        "Idempotency-Key",
        "Resending a start that got no clear answer with the same value is safe",
        "returns that run and starts no second one",
    ] {
        assert!(row.contains(needle), "{needle:?} is not in the row: {row}");
    }
    // The two starts that are another request each time they are sent, so the same value gives another key.
    for flag in ["--every", "--ref"] {
        assert!(
            row.contains(flag),
            "the row names the limit of {flag}: {row}"
        );
    }
}

/// The sentence of a safe resend, as the help prints it and as the user guide repeats it.
const RESEND_SAFE: &str = "Resending a start that got no clear answer with the same value is safe: if the stage made the run, it returns that run and starts no second one.";

#[test]
fn i1370_the_user_guide_says_what_the_help_says_about_a_resend() {
    let guide = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/user-guide.md"
    ))
    .unwrap();
    assert!(
        squash(&help::top_text()).contains(RESEND_SAFE),
        "the help carries the sentence"
    );
    assert!(
        guide.contains("#### Resending a start that got no answer"),
        "the guide has the section"
    );
    assert!(
        squash(&guide).contains(RESEND_SAFE),
        "the guide carries the sentence"
    );
    // The Troubleshooting table quotes the line a start prints when its outcome is uncertain.
    assert!(
        guide
            .lines()
            .any(|l| l.starts_with("| `ham: ") && l.contains("HAMH_IDEMPOTENCY_NONCE=<value>")),
        "a Troubleshooting row quotes the line"
    );
}

/// The guide's section on a resend names the two starts it cannot repeat, by their flags (a fact of the code, not a wording).
#[test]
fn i1370_the_guide_section_names_the_starts_a_resend_cannot_repeat() {
    let guide = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/user-guide.md"
    ))
    .unwrap();
    let section: String = guide
        .split("#### Resending a start that got no answer")
        .nth(1)
        .expect("the section")
        .split("\n#")
        .next()
        .unwrap()
        .to_string();
    for flag in ["`--every`", "`--ref`"] {
        assert!(
            section.contains(flag),
            "the section names {flag}:\n{section}"
        );
    }
}

/// Issue 1370: the help's row says what `unrepeatable_flag` decides (`--every` without `--start-at`, not every `--every`), and that a new
/// start takes a new value: only a resend of the same start uses the same one.
#[test]
fn i1370_the_help_row_names_every_without_start_at_and_a_new_value_for_a_new_start() {
    let row = squash(&section(&help::top_text(), "Environment:").join(" "));
    for needle in [
        "--every without --start-at",
        "A new start takes a new value",
    ] {
        assert!(row.contains(needle), "{needle:?} is not in the row: {row}");
    }
}

/// Issue 1370: the guide's section says that a new start takes a new value, and that a resend whose `--start-at` or `--until` time has
/// passed is refused by the client (`--start-at <time> has passed; give a later time`), so the run is looked for with `ham runs`.
#[test]
fn i1370_the_guide_section_says_a_new_value_and_a_passed_time() {
    let guide = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/user-guide.md"
    ))
    .unwrap();
    let section = squash(
        guide
            .split("#### Resending a start that got no answer")
            .nth(1)
            .expect("the section")
            .split("\n#")
            .next()
            .unwrap(),
    );
    for needle in [
        "A new start takes a new value",
        "has passed; give a later time",
        "`--every` without `--start-at`",
    ] {
        assert!(
            section.contains(needle),
            "{needle:?} is not in the section: {section}"
        );
    }
}
