//! Review runs (issue 1209): `ham continue <runId> --review` starts a follow-up of a delivered run that only reads the change and writes its
//! findings, and `ham pull <runId> --artifact findings` returns them with a record bound to the reviewed commits. Here: the parse of both
//! forms, the refusals of the parse, and the help that names them. The start and the pull themselves are tested in `ham`.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};

const RUN: &str = "01K6A0000000000000000000R1";

fn argv(args: &[&str]) -> Result<Vec<String>, String> {
    parse(args)
        .map(|inv| inv.to_argv())
        .map_err(|e| e.to_string())
}

#[test]
fn i1209_continue_with_review_parses_and_its_argv_reads_back() {
    for args in [
        vec!["continue", RUN, "--review"],
        vec!["continue", RUN, "--review", "look at the error paths"],
        vec![
            "continue",
            RUN,
            "look at the error paths",
            "--review",
            "--s3-only",
        ],
        vec![
            "continue",
            RUN,
            "--review",
            "--test-command",
            "tests.txt",
            "--model",
            "sonnet",
        ],
    ] {
        let inv = parse(&args).unwrap_or_else(|e| panic!("{args:?}: {e}"));
        let Command::Continue(d, _) = &inv.command else {
            panic!("{args:?}: not a follow-up: {:?}", inv.command)
        };
        assert_eq!(d.continue_from.as_deref(), Some(RUN), "{args:?}");
        let back = inv.to_argv();
        assert!(back.iter().any(|w| w == "--review"), "{args:?}: {back:?}");
        assert_eq!(parse(&back).unwrap(), inv, "{args:?}: {back:?}");
    }
    // Without the option a follow-up is the follow-up it always was.
    let plain = argv(&["continue", RUN, "go on"]).unwrap();
    assert!(!plain.iter().any(|w| w == "--review"), "{plain:?}");
}

#[test]
fn i1209_review_with_a_repository_target_is_refused_in_one_sentence() {
    let e = argv(&["continue", RUN, "--review", "--repo", "cc:x"]).unwrap_err();
    assert!(e.starts_with("usage: "), "{e}");
    assert!(
        e.contains("--review") && e.contains("--repo") && e.contains("never pushes"),
        "{e}"
    );
    assert!(
        e.contains("zip"),
        "the refusal says where the findings go: {e}"
    );
    let e = argv(&["continue", RUN, "--repo", "cc:x", "--review"]).unwrap_err();
    assert!(e.contains("never pushes"), "{e}");
}

#[test]
fn i1209_review_on_a_new_run_and_review_twice_are_refused() {
    let e = argv(&["Look at it", "--s3-only", "--direct", "--review"]).unwrap_err();
    assert!(e.starts_with("usage: "), "{e}");
    assert!(
        e.contains("--review") && e.contains("ham continue <runId>"),
        "{e}"
    );
    let e = argv(&["continue", RUN, "--review", "--review"]).unwrap_err();
    assert!(e.contains("--review is given twice"), "{e}");
}

#[test]
fn i1209_pull_takes_the_findings_artifact_alone() {
    assert_eq!(
        argv(&["pull", RUN, "--artifact", "findings"]).unwrap(),
        ["pull", RUN, "--artifact", "findings"].map(str::to_string)
    );
    let e = argv(&["pull", RUN, "--artifact", "findings", "--snapshot"]).unwrap_err();
    assert!(e.contains("--snapshot or --artifact"), "{e}");
    let e = argv(&["pull", RUN, "--artifact", "nothing"]).unwrap_err();
    assert!(
        e.contains("findings"),
        "the refusal names the new word: {e}"
    );
    // The selectors that existed before read as they did.
    for a in ["zip", "partial", "evidence"] {
        assert!(argv(&["pull", RUN, "--artifact", a]).is_ok(), "{a}");
    }
}

#[test]
fn i1209_the_help_names_both_forms_and_keeps_the_pinned_usage() {
    let flat = |name: &str| {
        ham_core::help::command_text(name)
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let pull = flat("pull");
    assert!(
        pull.contains("ham pull <runId> --artifact findings"),
        "{pull}"
    );
    assert!(
        pull.contains(
            "ham pull <runId> [--artifact zip|partial|evidence | --snapshot | --read-back <n> | --before-refusal <notice id>]"
        ),
        "{pull}"
    );
    let cont = flat("continue");
    assert!(
        cont.contains("ham continue <runId> --review [<text>] [options]"),
        "{cont}"
    );
    assert!(cont.contains("--review"), "{cont}");
    assert_eq!(
        ham_core::registry::subcommand("pull").unwrap().usage,
        "<runId> [--artifact zip|partial|evidence | --snapshot | --read-back <n>]"
    );
}

#[test]
fn i1209_the_preview_of_a_typed_review_names_the_two_commits_and_a_zip_alone() {
    // The chat box hands `continue <runId> --review` to a child `ham continue` like any follow-up; its preview says what that child does.
    use ham_core::command::TargetArg;
    let inv = parse(&["continue", RUN, "--review"]).unwrap();
    for known in [None, Some(TargetArg::Repo("cc:calc".parse().unwrap()))] {
        let text = ham_core::router::continue_preview_text(&inv, known.as_ref()).unwrap();
        assert!(text.contains("review run"), "{text}");
        assert!(
            text.contains("base") && text.contains("delivered head"),
            "{text}"
        );
        assert!(text.contains("zip"), "{text}");
        assert!(
            !text.contains("editor") && !text.contains("cc:calc"),
            "a review needs no text and never goes to the run's repository: {text}"
        );
    }
}
