//! Issue 1544: `ham pr close --older-than <days> [--repo cc:<name>] [--yes]` parses beside `ham pr <runId>`, reads back the same, and changes
//! something only with `--yes`, so the chat box asks before it closes and not before it lists.
#![allow(clippy::unwrap_used)]

use ham_core::command::parse;
use ham_core::registry::{Effects, effects_of};

#[test]
fn i1544_pr_close_parses_reads_back_and_changes_something_only_with_yes() {
    let list = [
        "pr",
        "close",
        "--older-than",
        "30",
        "--repo",
        "cc:hamh-e2e-app",
    ];
    let inv = parse(&list).unwrap();
    assert_eq!(inv.to_argv(), list);
    assert_eq!(effects_of(&inv.command), Effects::NONE);
    let close = ["pr", "close", "--older-than", "0", "--yes"];
    let inv = parse(&close).unwrap();
    assert_eq!(inv.to_argv(), close);
    assert_eq!(effects_of(&inv.command), Effects::REMOTE_MUTATION);
}

#[test]
fn i1544_a_pr_close_that_cannot_work_is_a_usage_error() {
    for args in [
        &["pr", "close"][..],
        &["pr", "close", "--yes"],
        &["pr", "close", "--older-than", "-1"],
        &["pr", "close", "--older-than", "a week"],
        &["pr", "close", "--older-than", "30", "--repo", "gh:a/b"],
        &["pr", "close", "--older-than", "30", "extra"],
    ] {
        let e = parse(args).unwrap_err().to_string();
        assert!(e.starts_with("usage: "), "{args:?}: {e}");
        assert!(!e.contains("unexpected argument \"--"), "{args:?}: {e}");
        assert!(e.contains("ham pr close"), "{args:?}: {e}");
    }
}
