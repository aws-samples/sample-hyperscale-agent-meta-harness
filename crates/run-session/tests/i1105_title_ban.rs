//! Issue 1105: a leading line of the prompt that holds only the ban of the docs (`Write no AGENTS.md docs.`, the guide's own example) is
//! left out of the pull request title, so the title names the work. A line that says more than the ban keeps its place.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::DirectOutcome;
use run_session::ops::{Op, handle};
use run_session::text::title;
use serde_json::{Value, json};
use support::fakes::*;

#[test]
fn i1105_a_first_line_that_holds_only_the_ban_is_left_out_of_the_title() {
    let prompt = "Write no AGENTS.md docs.\nRemove out-of-scope files and pin component gate\n\nDetails follow.";
    assert_eq!(
        title(prompt),
        "ham: Remove out-of-scope files and pin component gate"
    );
}

#[test]
fn i1105_every_form_of_the_ban_on_a_line_of_its_own_is_left_out() {
    for ban in [
        "Write no AGENTS.md docs.",
        "write no agents.md",
        "Do not write any AGENTS.md files.",
        "Don't create an AGENTS.md file!",
        "Never add the root AGENTS.md.",
        "Please generate no AGENTS.md documentation.",
        "No AGENTS.md.",
        "Without AGENTS.md docs",
        "# Write no AGENTS.md docs.",
    ] {
        let prompt = format!("{ban}\n\n  Fix the parser  \n");
        assert_eq!(title(&prompt), "ham: Fix the parser", "{ban}");
    }
}

#[test]
fn i1105_several_ban_lines_at_the_start_are_all_left_out() {
    let prompt = "Write no AGENTS.md docs.\nNo AGENTS.md files.\n\n# Fix the parser\n";
    assert_eq!(title(prompt), "ham: Fix the parser");
}

#[test]
fn i1105_a_line_that_says_more_than_the_ban_stays_the_title() {
    for line in [
        "Fix the parser and write no AGENTS.md.",
        "Write no AGENTS.md docs; create documentation.",
        "Write no AGENTS.md docs, then fix the parser.",
        "Write the AGENTS.md docs.",
        "The repository has no AGENTS.md yet.",
        "Write no README.md docs.",
    ] {
        let prompt = format!("{line}\nsecond line");
        assert_eq!(title(&prompt), format!("ham: {line}"), "{line}");
    }
}

#[test]
fn i1105_a_ban_on_a_later_line_does_not_change_the_title() {
    let prompt = "Fix the parser\nWrite no AGENTS.md docs.\n";
    assert_eq!(title(prompt), "ham: Fix the parser");
}

#[test]
fn i1105_a_prompt_that_holds_only_the_ban_keeps_it_as_the_title() {
    assert_eq!(
        title("\n Write no AGENTS.md docs. \n\n"),
        "ham: Write no AGENTS.md docs."
    );
    assert_eq!(title("  \n\n"), "ham: direct run");
}

// The pull request the plan builds takes the same title.
#[tokio::test]
async fn i1105_the_pull_request_of_a_run_whose_prompt_starts_with_the_ban_names_the_work() {
    let mem = Mem::default();
    mem.seed(
        repo_target(),
        "Write no AGENTS.md docs.\nAdd percent_change(a, b) with tests",
        MODEL,
    );
    mem.put_bundle();
    mem.put_summary(&summary(
        DirectOutcome::ReportedDone,
        Some("I added percent_change."),
        true,
    ));
    let op: Op = serde_json::from_value(
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
        "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .unwrap();
    let p: Value = handle(&mem.deps(), &op).await.unwrap();
    assert_eq!(
        p["pushPr"]["title"],
        "ham: Add percent_change(a, b) with tests"
    );
}
