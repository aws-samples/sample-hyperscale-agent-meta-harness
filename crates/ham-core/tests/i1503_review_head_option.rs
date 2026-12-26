//! Issue 1503: `ham continue <runId> --review --head <commit>` reviews a later commit of the run's own repository. The option goes only with
//! `--review`, takes a full 40-character commit id and refuses a short id, a branch name and an address in words of their own, before
//! anything is sent. The command line round-trips, the preview names the commit, and the help lists the option.

#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse, value_positions};

const RUN: &str = "01MA2REV1EWED0000000000001";
const SHA: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";

fn line(extra: &[&str]) -> Vec<String> {
    ["continue", RUN]
        .iter()
        .chain(extra)
        .map(|s| s.to_string())
        .collect()
}

fn usage(argv: &[String]) -> String {
    let e = parse(argv).unwrap_err().to_string();
    assert!(e.starts_with("usage: "), "{e}");
    e
}

#[test]
fn i1503_the_option_takes_a_full_commit_and_the_line_round_trips() {
    let argv = line(&["--review", "--head", SHA, "Look at the merge."]);
    let inv = parse(&argv).unwrap_or_else(|e| panic!("{e}"));
    assert!(
        matches!(&inv.command, Command::Continue(d, None) if d.review),
        "{inv:?}"
    );
    let back = inv.to_argv();
    let at = back.iter().position(|a| a == "--head").unwrap();
    assert_eq!(back[at + 1], SHA, "{back:?}");
    assert_eq!(parse(&back).unwrap(), inv, "{back:?}");
    // Upper case is the same commit, as for --base <branch>@<commit>.
    let upper = parse(&line(&[
        "--review",
        "--head",
        &SHA.to_uppercase(),
        "Look at the merge.",
    ]))
    .unwrap();
    assert_eq!(upper, inv);
    // The commit is the option's value wherever it stands, never a flag of its own.
    assert_eq!(
        value_positions(&["continue", RUN, "--review", "--head", "--json"]),
        [false, false, false, false, true]
    );
}

#[test]
fn i1503_a_short_id_is_refused_in_its_own_words() {
    for short in [&SHA[..12], &SHA[..7], &SHA[..39]] {
        let e = usage(&line(&["--review", "--head", short]));
        assert!(
            e.contains(&format!("--head {short}")) && e.contains("short commit id"),
            "{e}"
        );
        assert!(
            e.contains("40-character") && e.contains("git rev-parse"),
            "{e}"
        );
    }
}

#[test]
fn i1503_a_branch_name_or_an_address_is_refused_in_its_own_words() {
    let long = format!("{SHA}00");
    for word in [
        "main",
        "harness/01MA2REV1EWED0000000000001",
        "HEAD",
        "https://git-codecommit.us-west-2.amazonaws.com/v1/repos/other",
        "cc:other",
        long.as_str(),
    ] {
        let e = usage(&line(&["--review", "--head", word]));
        assert!(
            e.contains(&format!("--head {word}")) && e.contains("no commit id"),
            "{e}"
        );
        assert!(e.contains("not a branch"), "{e}");
        assert!(!e.contains("short commit id"), "{e}");
    }
}

#[test]
fn i1503_the_option_goes_only_with_a_review_and_only_once() {
    let e = usage(&line(&["--head", SHA, "add the docs"]));
    assert!(e.contains("--head") && e.contains("--review"), "{e}");
    let new: Vec<String> = ["Add a function", "--s3-only", "--direct", "--head", SHA]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let e = usage(&new);
    assert!(
        e.contains("--head") && e.contains("ham continue <runId> --review"),
        "{e}"
    );
    let e = usage(&line(&["--review", "--head", SHA, "--head", SHA]));
    assert!(e.contains("--head is given twice"), "{e}");
    let e = usage(&line(&["--review", "--head", SHA, "--every", "day"]));
    assert!(e.contains("--head") && e.contains("--every"), "{e}");
}

/// What stays: a review never takes a base of its own or a repository to write to, with the option as without it.
#[test]
fn i1503_the_option_brings_no_base_and_no_repository_of_its_own() {
    let e = usage(&line(&["--review", "--base", "main"]));
    assert!(e.contains("--base is not an option of continue"), "{e}");
    let e = usage(&line(&["--review", "--repo", "cc:hamh-e2e-app"]));
    assert!(e.contains("never pushes"), "{e}");
}

#[test]
fn i1503_the_preview_and_the_help_name_the_commit() {
    let inv = parse(&line(&["--review", "--head", SHA])).unwrap_or_else(|e| panic!("{e}"));
    let text = ham_core::router::continue_preview_text(&inv, None).unwrap();
    assert!(
        text.contains(&format!(
            "bound to the base of its change record and commit {SHA}"
        )),
        "{text}"
    );
    assert!(!text.contains("and its delivered head"), "{text}");
    // Without the option the preview is the one of before.
    let plain = parse(&line(&["--review"])).unwrap();
    let text = ham_core::router::continue_preview_text(&plain, None).unwrap();
    assert!(
        text.contains("bound to the base of its change record and its delivered head."),
        "{text}"
    );
    let help = ham_core::help::command_text("continue").unwrap();
    assert!(
        help.contains("ham continue <runId> --review --head <commit> [<text>] [options]"),
        "{help}"
    );
    assert!(help.contains("--head <commit>  "), "{help}");
    // The help wraps its lines.
    let words = help.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        words.contains(
            "which must be the newest commit of the run's branch harness/<runId> when the review starts"
        ),
        "{help}"
    );
}

/// The report names what was reviewed, and what a later commit settled is no finding. A review of the delivered head asks for neither.
#[test]
fn i1503_the_contract_of_a_later_commit_asks_the_report_for_base_and_head() {
    let (base, delivered) = ("1".repeat(40), "2".repeat(40));
    let p = ham_core::review::prompt_of(RUN, &base, &delivered, SHA, "");
    for words in [
        format!("The second line of review/FINDINGS.md reads: Reviewed: base {base}, head {SHA}."),
        format!("what a commit after {delivered} settled is no finding"),
    ] {
        assert!(p.contains(&words), "{words}: {p}");
    }
    let plain = ham_core::review::prompt(RUN, &base, SHA, "");
    assert!(!plain.contains("The second line of"), "{plain}");
    assert!(!plain.contains("later commit"), "{plain}");
}

/// A review of a later commit is told by the branch and the commit it is pinned to. A retry of a blocked one names the blocked run as the run
/// it continues, and is the same review.
#[test]
fn i1503_a_retried_review_is_named_like_the_first() {
    let detail = |from: &str, pin: Option<&str>| {
        let mut summary = serde_json::json!({"runId": "01MA2REV1EWED0000000000003", "status": "active", "phase": "planning",
            "createdAt": "2026-12-23T00:00:00Z", "target": {"mode": "s3-only"}, "continueFrom": from,
            "ownerPrincipalArn": "arn:aws:iam::111122223333:role/someone"});
        if let Some(sha) = pin {
            summary["baseRef"] = format!("harness/{RUN}").into();
            summary["requiredBaseSha"] = sha.into();
        }
        let base = "1".repeat(40);
        let detail = serde_json::json!({"summary": summary, "tokensUsed": 0, "costUsd": 0.0,
            "objective": format!("Review of run {RUN}: base {base}, proposed head {SHA}.\nThe contract.")});
        serde_json::from_value(detail).unwrap()
    };
    let told = |d| ham_core::review::later_review(&d).map(|r| r.head);
    let blocked = "01MA2REV1EWED0000000000002";
    assert_eq!(told(detail(RUN, Some(SHA))).as_deref(), Some(SHA));
    assert_eq!(told(detail(blocked, Some(SHA))).as_deref(), Some(SHA));
    assert_eq!(told(detail(RUN, Some(&"2".repeat(40)))), None);
    assert_eq!(told(detail(RUN, None)), None);
}
