//! Issue 1357: the one reason for the refused `--read` repositories (`refused_for_read`) stays within the bound at which run-session
//! cuts the Run item's blocked reason (`BLOCKED_REASON_CHARS` of `crates/run-session/src/finalize.rs`, 1,000 characters). A list that would pass it names whole repositories and ends with `and N more`, so the run list
//! and the status views never end a repository's sentence in the middle.
#![allow(clippy::unwrap_used)]

use ham_core::allowlist::{READ_REFUSAL_CHARS, not_on_allowlist, refused_for_read};
use harness_protocol::target::RepoTarget;

fn why(n: usize) -> String {
    let t: RepoTarget = format!("cc:hamh-e2e-read-repository-{n:02}")
        .parse()
        .unwrap();
    not_on_allowlist(&t)
}

#[test]
fn i1357_ten_refused_reads_give_whole_repositories_and_the_count_of_the_rest_within_the_bound() {
    let whys: Vec<String> = (1..=10).map(why).collect();
    let whole = format!(
        "refused for --read: {}",
        whys.iter()
            .map(|w| w.strip_prefix("refused: ").unwrap())
            .collect::<Vec<_>>()
            .join(" | ")
    );
    assert!(
        whole.chars().count() > READ_REFUSAL_CHARS,
        "the case passes the bound: {}",
        whole.len()
    );
    let r = refused_for_read(&whys);
    assert!(
        r.chars().count() <= READ_REFUSAL_CHARS,
        "TRIGGER PRESENT: {} characters, over {READ_REFUSAL_CHARS}: {r}",
        r.chars().count()
    );
    let rest = r.strip_prefix("refused for --read: ").unwrap();
    let parts: Vec<&str> = rest.split(" | ").collect();
    let (last, named) = parts.split_last().unwrap();
    let more: usize = last
        .strip_prefix("and ")
        .and_then(|s| s.strip_suffix(" more"))
        .unwrap_or_else(|| panic!("ends with `and N more`: {r}"))
        .parse()
        .unwrap();
    assert!(!named.is_empty(), "{r}");
    assert_eq!(named.len() + more, 10, "{r}");
    for (i, p) in named.iter().enumerate() {
        assert_eq!(
            *p,
            whys[i].strip_prefix("refused: ").unwrap(),
            "whole repositories in order: {r}"
        );
    }
}

#[test]
fn i1357_reads_within_the_bound_keep_every_repository_and_no_count() {
    let whys: Vec<String> = (1..=3).map(why).collect();
    let r = refused_for_read(&whys);
    assert!(!r.contains(" more"), "{r}");
    assert_eq!(r.matches("is not on the allowlist").count(), 3, "{r}");
}

/// The bound is run-session's: read from its source.
#[test]
fn i1357_the_bound_is_the_cut_of_the_blocked_reason() {
    let src = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../run-session/src/finalize.rs"
    ))
    .unwrap();
    let want = "const BLOCKED_REASON_CHARS: usize = 1_000;";
    assert!(
        src.contains(want),
        "run-session cuts at another bound than {want}"
    );
    assert_eq!(READ_REFUSAL_CHARS, 1_000);
}
