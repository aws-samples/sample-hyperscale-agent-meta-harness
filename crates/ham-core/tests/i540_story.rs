//! Issue 540: the story check of `ham_core::story`. A story for a run is Markdown with the headings Goal, Acceptance criteria, Test criteria,
//! Edge cases and Must not change. The check says, for each of them, whether it is present with at least one list item under it, absent, or
//! present but empty. Acceptance criteria, test criteria and edge cases are the three required parts; a missing goal or "must not change" is
//! a suggestion. The check is advice: no model, no network, no clock, and the same text gives the same report.
#![allow(clippy::unwrap_used)]

use ham_core::story::{ADVICE_NOTE, Part, REQUIRED, State, check};

/// A small story with a goal, three acceptance criteria and two test criteria, and no edge cases.
const NO_EDGE_CASES: &str = "\
# Export a report as CSV

## Goal

- A user can download the monthly report as a CSV file.

## Acceptance criteria

- The export has one header line and one line per row of the report.
- A value that holds a comma is quoted.
- The file name is `report-<month>.csv`.

## Test criteria

- A unit test exports a report of 3 rows and compares the file byte for byte.
- A test exports a value with a comma and reads it back with a CSV reader.

## Must not change

- The JSON export keeps its fields and their order.
";

/// The same story with two edge cases: every part present.
fn complete() -> String {
    format!(
        "{NO_EDGE_CASES}\n## Edge cases\n\n- An empty report exports the header line only.\n- A month with no data gives a clear message, not an empty file.\n"
    )
}

#[test]
fn i540_a_story_without_edge_cases_reports_them_missing_and_the_other_two_present() {
    let r = check(NO_EDGE_CASES);
    assert_eq!(r.state(Part::EdgeCases), State::Missing);
    assert_eq!(
        r.state(Part::AcceptanceCriteria),
        State::Present { items: 3 }
    );
    assert_eq!(r.state(Part::TestCriteria), State::Present { items: 2 });
    assert_eq!(r.state(Part::Goal), State::Present { items: 1 });
    assert_eq!(r.state(Part::MustNotChange), State::Present { items: 1 });
    assert_eq!(r.required_present(), 2);
    let text = r.text();
    assert!(text.contains("Edge cases: missing."), "{text}");
    assert!(
        text.contains("Acceptance criteria: present, 3 items."),
        "{text}"
    );
    assert!(text.contains("Test criteria: present, 2 items."), "{text}");
    assert!(text.contains("2 of 3 required parts present"), "{text}");
    // The advice names the heading to add and gives an example item.
    let edge = text.lines().find(|l| l.starts_with("Edge cases:")).unwrap();
    assert!(
        edge.contains("Add the heading") && edge.contains("for example"),
        "{edge}"
    );
}

#[test]
fn i540_a_heading_with_no_item_is_empty() {
    let story = "## Acceptance criteria\n\n- One.\n\n## Test criteria\n\nWe test it well.\n\n## Edge cases\n\n## Notes\n\n- A note, not an edge case.\n";
    let r = check(story);
    // Prose is not an item, and items under a heading that is not a part do not count for the part above it.
    assert_eq!(r.state(Part::TestCriteria), State::Empty);
    assert_eq!(r.state(Part::EdgeCases), State::Empty);
    assert_eq!(
        r.state(Part::AcceptanceCriteria),
        State::Present { items: 1 }
    );
    assert_eq!(r.required_present(), 1);
    let text = r.text();
    assert!(text.contains("Test criteria: empty."), "{text}");
    assert!(text.contains("Edge cases: empty."), "{text}");
    assert!(text.contains("1 of 3 required parts present"), "{text}");
}

#[test]
fn i540_three_present_reads_3_of_3() {
    let r = check(&complete());
    assert_eq!(r.required_present(), REQUIRED);
    assert_eq!(REQUIRED, 3);
    assert_eq!(r.state(Part::EdgeCases), State::Present { items: 2 });
    assert!(
        r.text().contains("3 of 3 required parts present"),
        "{}",
        r.text()
    );
}

#[test]
fn i540_heading_case_and_level_do_not_matter() {
    let story =
        "# ACCEPTANCE CRITERIA\n- a\n### edge cases:\n* b\n## Test Criteria ##\n1. c\n2) d\n";
    let r = check(story);
    assert_eq!(
        r.state(Part::AcceptanceCriteria),
        State::Present { items: 1 }
    );
    assert_eq!(r.state(Part::EdgeCases), State::Present { items: 1 });
    assert_eq!(r.state(Part::TestCriteria), State::Present { items: 2 });
    assert_eq!(r.required_present(), 3);
    // A heading of level 4, a heading without a blank after its marks and a heading inside a fenced block are no part headings.
    let story =
        "#### Edge cases\n- a\n##Test criteria\n- b\n```\n## Acceptance criteria\n- c\n```\n";
    let r = check(story);
    assert_eq!(r.state(Part::EdgeCases), State::Missing);
    assert_eq!(r.state(Part::TestCriteria), State::Missing);
    assert_eq!(r.state(Part::AcceptanceCriteria), State::Missing);
    // A sub-heading inside a part keeps its items in the part.
    let r = check("## Edge cases\n### Inputs\n- An empty file.\n");
    assert_eq!(r.state(Part::EdgeCases), State::Present { items: 1 });
}

#[test]
fn i540_the_same_story_gives_the_same_bytes_twice() {
    for story in [NO_EDGE_CASES.to_string(), complete(), String::new()] {
        assert_eq!(check(&story).text(), check(&story).text());
        assert_eq!(
            check(&story).json().to_string(),
            check(&story).json().to_string()
        );
    }
    // Line ends do not change the report.
    assert_eq!(
        check(NO_EDGE_CASES).text(),
        check(&NO_EDGE_CASES.replace('\n', "\r\n")).text()
    );
}

#[test]
fn i540_the_json_names_each_parts_state() {
    let v = check(NO_EDGE_CASES).json();
    let parts = v["parts"].as_array().unwrap();
    let names: Vec<&str> = parts.iter().map(|p| p["part"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        [
            "goal",
            "acceptanceCriteria",
            "testCriteria",
            "edgeCases",
            "mustNotChange"
        ]
    );
    let of = |name: &str| parts.iter().find(|p| p["part"] == name).unwrap().clone();
    assert_eq!(of("edgeCases")["state"], "missing");
    assert_eq!(of("edgeCases")["items"], 0);
    assert_eq!(of("edgeCases")["required"], true);
    assert_eq!(of("edgeCases")["heading"], "Edge cases");
    assert_eq!(of("acceptanceCriteria")["state"], "present");
    assert_eq!(of("acceptanceCriteria")["items"], 3);
    assert_eq!(of("goal")["required"], false);
    assert_eq!(v["required"], 3);
    assert_eq!(v["requiredPresent"], 2);
    let v = check("## Edge cases\n").json();
    let parts = v["parts"].as_array().unwrap();
    assert_eq!(parts[3]["state"], "empty");
}

#[test]
fn i540_a_missing_goal_or_must_not_change_is_a_suggestion_only() {
    let story = "## Acceptance criteria\n- a\n## Test criteria\n- b\n## Edge cases\n- c\n";
    let r = check(story);
    assert_eq!(r.state(Part::Goal), State::Missing);
    assert_eq!(r.state(Part::MustNotChange), State::Missing);
    assert_eq!(r.required_present(), 3);
    let text = r.text();
    assert!(text.contains("3 of 3 required parts present"), "{text}");
    assert!(text.contains("Goal: missing (a suggestion)."), "{text}");
    assert!(
        text.contains("Must not change: missing (a suggestion)."),
        "{text}"
    );
    assert!(!Part::Goal.required() && !Part::MustNotChange.required());
    assert!(
        Part::AcceptanceCriteria.required()
            && Part::TestCriteria.required()
            && Part::EdgeCases.required()
    );
}

#[test]
fn i540_the_report_says_it_is_advice_and_nothing_about_the_code() {
    for story in [NO_EDGE_CASES.to_string(), complete()] {
        let text = check(&story).text();
        assert!(text.ends_with(&format!("{ADVICE_NOTE}\n")), "{text}");
    }
    assert!(
        ADVICE_NOTE.contains("never blocks a start"),
        "{ADVICE_NOTE}"
    );
    assert!(ADVICE_NOTE.contains("no outcome label"), "{ADVICE_NOTE}");
    assert!(
        ADVICE_NOTE.contains("nothing about whether the code is right"),
        "{ADVICE_NOTE}"
    );
}

// ---- the command form: ham lifecycle story <file> ---------------------------------------------------------------------------

#[test]
fn i540_lifecycle_story_takes_one_file_and_round_trips() {
    use ham_core::command::{Command, LIFECYCLE_FORMS, LifecycleCommand, parse};
    let inv = parse(&["lifecycle", "story", "story.md"]).unwrap();
    assert_eq!(
        inv.command,
        Command::Lifecycle(LifecycleCommand::Story {
            file: "story.md".into()
        })
    );
    assert_eq!(parse(&inv.to_argv()).unwrap(), inv);
    let inv = parse(&["--json", "lifecycle", "story", "story.md"]).unwrap();
    assert!(inv.json);
    assert_eq!(parse(&inv.to_argv()).unwrap(), inv);
    assert!(
        LIFECYCLE_FORMS.contains("ham lifecycle story <file>"),
        "{LIFECYCLE_FORMS}"
    );
    for bad in [
        vec!["lifecycle", "story"],
        vec!["lifecycle", "story", ""],
        vec!["lifecycle", "story", "a.md", "b.md"],
        vec!["lifecycle", "story", "a.md", "--kiro"],
    ] {
        let e = parse(&bad).unwrap_err().to_string();
        assert!(e.starts_with("usage: "), "{bad:?}: {e}");
        assert!(e.contains("lifecycle story"), "{bad:?}: {e}");
    }
}

#[test]
fn i540_lifecycle_story_reads_only_and_never_starts_a_run() {
    use ham_core::command::parse;
    use ham_core::registry::{EffectClass, Effects, class_of, effects_of};
    let c = parse(&["lifecycle", "story", "story.md"]).unwrap().command;
    assert_eq!(effects_of(&c), Effects::NONE);
    assert_eq!(class_of(&c), EffectClass::ReadOnly);
    assert!(!c.writes_config_folder());
}

#[test]
fn i540_the_help_of_lifecycle_names_the_story_form() {
    let t = ham_core::help::command_text("lifecycle").unwrap();
    assert!(t.contains("ham lifecycle story <file>"), "{t}");
    assert!(t.contains("ham lifecycle init <dir> [--kiro]"), "{t}");
    assert!(t.to_lowercase().contains("advice"), "{t}");
}

#[test]
fn i540_the_chat_help_of_lifecycle_names_the_story_form() {
    // `/help lifecycle` in the message box prints the registry's usage: it must name both forms the parser takes.
    let t = ham_core::registry::command_help("lifecycle").unwrap();
    assert!(t.contains("story <file>"), "{t}");
    assert!(t.contains("init <dir> [--kiro]"), "{t}");
    assert!(
        ham_core::registry::help_text().contains("/lifecycle init <dir> [--kiro] | story <file>")
    );
}
