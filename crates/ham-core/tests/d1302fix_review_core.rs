//! The review of issue 1302 (one stage reached under two aliases), in the pure rules, through the API the run map and the config check
//! had before the review: two list reads of one stage whose newest pages differ at their old end route a run of it to its first alias,
//! two stages that hold one id stay ambiguous, and the refusal of two tables with one address says what is refused.
#![allow(clippy::unwrap_used)]

use ham_core::backends::{Lookup, RunMap, check_backends};
use ham_core::config::parse_config;

#[test]
fn d1302fix_the_refusal_of_one_address_says_what_is_refused() {
    let text = "apiEndpoint = \"https://one.example/direct\"\nconfigVersion = 1\n\n[[backend]]\nalias = \"again\"\napiEndpoint = \"HTTPS://one.example/direct/\"\n";
    let problems = check_backends(&parse_config(text).unwrap());
    assert_eq!(
        problems,
        [
            "the backends default and again have the same apiEndpoint; give each backend its own address"
        ]
    );
}

fn order(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| (*s).to_string()).collect()
}

/// A run started between two reads of the newest page pushes the oldest row of the first page off the second: `work` read R1 to R4, then
/// `spare` read R2 to R5, and no read of either reached its last page. Only the ids at or above the oldest id of each such page are
/// compared, so R3 is the stage's run, reached through `work`. Two stages that hold one id (R7), of which one lists an older run (R5) inside
/// that part, stay ambiguous.
#[test]
fn d1302fix_two_newest_pages_read_across_a_new_run_route_to_the_first_alias() {
    let mut m = RunMap::default();
    for id in ["R1", "R2", "R3", "R4"] {
        m.learn_listed("work", id);
    }
    for id in ["R2", "R3", "R4", "R5"] {
        m.learn_listed("spare", id);
    }
    let cfg = order(&["work", "spare"]);
    assert_eq!(m.lookup_by_stage("R3", &cfg), Lookup::One("work".into()));
    assert_eq!(m.lookup_by_stage("R5", &cfg), Lookup::One("spare".into()));

    let mut two = RunMap::default();
    for (a, id) in [("work", "R2"), ("work", "R7"), ("lab", "R5"), ("lab", "R7")] {
        two.learn_listed(a, id);
    }
    assert_eq!(
        two.lookup_by_stage("R7", &order(&["work", "lab"])),
        Lookup::Ambiguous(vec!["work".into(), "lab".into()])
    );
}

/// The run map keeps one grouping of the backends between lookups (issue 1302 after its review) and makes it again when the evidence
/// changes: here both lists are whole and `spare` lists an older run (R0) that `work` lacks, so the first lookup groups them as two stages; a later list read of
/// `work` that names R0 makes them one stage, and the next lookup says so. A read that reaches the last page of a list makes that list
/// whole, so two whole lists that differ at their old end are two stages.
#[test]
fn d1302fix_the_grouping_of_the_run_map_follows_each_new_list_read() {
    let cfg = order(&["work", "spare"]);
    let mut m = RunMap::default();
    for id in ["R1", "R2"] {
        m.learn_listed("work", id);
    }
    for id in ["R0", "R1", "R2"] {
        m.learn_listed("spare", id);
    }
    m.learn_whole("work");
    m.learn_whole("spare");
    assert_eq!(m.stage_aliases("R1", &cfg), None);
    m.learn_listed("work", "R0");
    assert_eq!(m.stage_aliases("R1", &cfg), Some(order(&["work", "spare"])));
    assert_eq!(m.lookup_by_stage("R1", &cfg), Lookup::One("work".into()));

    let mut cut = RunMap::default();
    for id in ["R1", "R2", "R3", "R4"] {
        cut.learn_listed("work", id);
    }
    for id in ["R2", "R3", "R4", "R5"] {
        cut.learn_listed("spare", id);
    }
    assert_eq!(cut.lookup_by_stage("R3", &cfg), Lookup::One("work".into()));
    cut.learn_whole("work");
    cut.learn_whole("spare");
    assert_eq!(
        cut.lookup_by_stage("R3", &cfg),
        Lookup::Ambiguous(vec!["work".into(), "spare".into()])
    );
}
