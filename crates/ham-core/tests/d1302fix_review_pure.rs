//! The review of issue 1302, the pure rules that the client added after it, tested directly: `one_stage_read` compares a list a read
//! cut short only from the oldest id of each such list, and `aliases_by_run` gives the aliases of every run of a listing from one grouping,
//! with the answers of `aliases_of_run`. These functions are new, so this file does not build at the base; the red evidence of the same
//! behaviour through the API the base had is `d1302fix_review_core.rs` (red record 26).
#![allow(clippy::unwrap_used)]

use ham_core::backends::{aliases_by_run, aliases_of_run, one_stage, one_stage_read};
use std::collections::BTreeSet;

fn ids(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

/// A run started between two reads of the newest page pushes the oldest row of the first page off the second: the first holds an older run
/// the second lacks. For lists that a read cut short (a page with more after it) only the ids at or above the oldest id of each cut list are
/// compared, so the two pages are one stage. Two stages that hold one id, and of which each lists an older run the other lacks inside that
/// part, stay two; whole lists are compared whole, as [`one_stage`] compares them.
#[test]
fn d1302fix_one_stage_compares_only_the_ids_both_lists_reach() {
    let first = ids(&["R1", "R2", "R3", "R4"]);
    let second = ids(&["R2", "R3", "R4", "R5"]);
    assert!(one_stage_read(&first, false, &second, false));
    assert!(one_stage_read(&second, false, &first, false));
    // A newest page beside every page of the other alias.
    assert!(one_stage_read(
        &ids(&["R3", "R4", "R5"]),
        false,
        &first,
        true
    ));
    // Whole lists keep the rule of before: the older run only one of them lists makes two stages.
    assert!(!one_stage_read(&first, true, &second, true));
    assert_eq!(
        one_stage(&first, &second),
        one_stage_read(&first, true, &second, true)
    );
    assert!(!one_stage_read(
        &ids(&["R2", "R7"]),
        false,
        &ids(&["R5", "R7"]),
        false
    ));
    assert!(!one_stage_read(
        &ids(&["R1", "R3", "R7"]),
        false,
        &ids(&["R2", "R5", "R7"]),
        false
    ));
    assert!(!one_stage_read(&ids(&["R1"]), false, &ids(&["R2"]), false));
    assert!(!one_stage_read(&ids(&[]), false, &ids(&["R2"]), true));
}

/// The aliases of every run of a listing come from one grouping of the backends (`aliases_by_run`), with the answers of `aliases_of_run`
/// for each run: one backend, every alias of one stage in config order, and no entry for an id that two stages hold.
#[test]
fn d1302fix_the_aliases_of_a_listing_are_grouped_once_and_match_the_aliases_of_each_run() {
    let l: Vec<(String, BTreeSet<String>)> = [
        ("work", ids(&["R1", "R2"])),
        ("other", ids(&["R5", "R9"])),
        ("spare", ids(&["R1", "R2"])),
        ("lab", ids(&["R3", "R9"])),
    ]
    .into_iter()
    .map(|(a, i)| (a.to_string(), i))
    .collect();
    let all = aliases_by_run(&l);
    for id in ["R1", "R2", "R3", "R5", "R9", "R0"] {
        assert_eq!(all.get(id).cloned(), aliases_of_run(&l, id), "{id}");
    }
    assert_eq!(all["R1"], ["work", "spare"]);
    assert!(!all.contains_key("R9"), "two stages: ambiguous");
}
