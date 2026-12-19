//! Issue 1437: a review run can start on the proposed head or on the one commit the harness made on it, which takes the reviewed run's
//! lifecycle and research records out of the work tree. The contract of `review::prompt` names both start commits, says how the engine
//! tells them apart (`git rev-parse HEAD^` prints the proposed head) and asks for the commit `git rev-parse HEAD` printed on the report's
//! first line. The header line, the one mark of a review run, stays as it was.
#![allow(clippy::unwrap_used)]

use ham_core::review::{self, FINDINGS_PATH, ReviewHeader};

const RUN: &str = "01MA2REV1EWED0000000000001";
const BASE: &str = "1111111111111111111111111111111111111111";
const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";

fn prompt() -> String {
    review::prompt(RUN, BASE, HEAD, "Look at the error paths.")
}

#[test]
fn i1437_the_contract_names_both_start_commits() {
    let p = prompt();
    // The old sentence said the checkout always starts at the proposed head, which is false for a run that reported done.
    assert!(
        !p.contains(&format!("Your checkout starts at {HEAD}.")),
        "{p}"
    );
    for words in [
        format!("Your checkout starts at {HEAD}, or, when run {RUN} reported done,"),
        format!("the one commit the harness made on it whose parent is {HEAD}"),
        "whose only change takes that run's lifecycle and research records out of the work tree"
            .to_string(),
        format!("git rev-parse HEAD^ then prints {HEAD}"),
        "harness: earlier request's records removed from the work tree".to_string(),
        format!("git show {HEAD}:<path>"),
        format!("git diff {BASE} {HEAD} -- <path>"),
    ] {
        assert!(p.contains(&words), "{words:?} is not in: {p}");
    }
}

#[test]
fn i1437_the_contract_asks_for_the_start_commit_on_the_reports_first_line() {
    let p = prompt();
    // The header line, the one mark of a review run, is unchanged: the prompt's first line names the run, B and P as before.
    let header = format!("Review of run {RUN}: base {BASE}, proposed head {HEAD}.");
    assert_eq!(review::header_line(RUN, BASE, HEAD), header);
    assert_eq!(p.lines().next(), Some(header.as_str()), "{p}");
    assert_eq!(
        review::parse_header(&p),
        Some(ReviewHeader {
            run_id: RUN.to_string(),
            base: BASE.to_string(),
            head: HEAD.to_string(),
        })
    );
    assert!(p.ends_with("\n\nLook at the error paths."), "{p}");
    // The text names no engine.
    for engine in ["Cline", "cline", "OpenCode", "opencode"] {
        assert!(!p.contains(engine), "{engine} is in: {p}");
    }
    for words in [
        "Run git rev-parse HEAD first. The first line of".to_string(),
        format!(
            "The first line of {FINDINGS_PATH} names the commit git rev-parse HEAD printed before you read anything"
        ),
        format!(
            "when it is not {HEAD}, says that it is the harness's commit on {HEAD} that took run {RUN}'s records out"
        ),
        format!("the change under review stays git diff {BASE} {HEAD}"),
    ] {
        assert!(p.contains(&words), "{words:?} is not in: {p}");
    }
    // The first line is asked for before the four headings.
    let first_line = p
        .find(&format!("The first line of {FINDINGS_PATH}"))
        .unwrap();
    let headings = p.find("under these four headings").unwrap();
    assert!(first_line < headings, "{p}");
}

#[test]
fn i1437_the_help_of_the_findings_pull_names_every_cause_of_exit_1() {
    // The causes of exit 1 that `ham pull <runId> --artifact findings` has (crates/ham/src/findings.rs, `Gap`): a report that is missing
    // or short, a start commit that is not known (`Gap::NoStart`), a change record that cannot be read (`Gap::NoChanges`) and a zip that
    // cannot be read.
    let pull = ham_core::help::command_text("pull")
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let at = pull
        .find("exits 1 for")
        .unwrap_or_else(|| panic!("the help names exit 1: {pull}"));
    let exit_1 = &pull[at..pull[at..].find(", 2 for").map_or(pull.len(), |e| at + e)];
    for cause in [
        "a report that is missing or short",
        "a start commit that is not known",
        "a change record that cannot be read",
        "a zip that cannot be read",
    ] {
        assert!(exit_1.contains(cause), "{cause:?} is not in: {exit_1}");
    }
    assert!(
        pull.contains("2 for a run that is not a review run or a word that is no run id."),
        "{pull}"
    );
}
