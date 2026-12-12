//! Issue 1302: the pure rule that tells one stage reached under two aliases from two stages, by the run ids each backend's list named
//! (`one_stage`, `deployments`, `aliases_of_run`), and the run map's lookup for routing a call (`RunMap::lookup_by_stage`).

use ham_core::backends::{Lookup, RunMap, aliases_of_run, deployments, one_stage};
use std::collections::BTreeSet;

fn ids(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

fn lists(of: &[(&str, &[&str])]) -> Vec<(String, BTreeSet<String>)> {
    of.iter().map(|(a, l)| ((*a).to_string(), ids(l))).collect()
}

fn order(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn i1302_one_stage_needs_a_shared_run_and_no_older_run_of_one_list_only() {
    assert!(one_stage(&ids(&["R1", "R2"]), &ids(&["R1", "R2"])));
    // A run started between the two reads is newer than every run both name.
    assert!(one_stage(&ids(&["R1", "R2"]), &ids(&["R1", "R2", "R3"])));
    // No run in common, or no runs at all: two stages, or cannot tell.
    assert!(!one_stage(&ids(&["R1"]), &ids(&["R2"])));
    assert!(!one_stage(&ids(&[]), &ids(&[])));
    // One id in common, but each holds an older run the other does not: two stages that hold one id.
    assert!(!one_stage(&ids(&["R2", "R7"]), &ids(&["R5", "R7"])));
}

#[test]
fn i1302_deployments_group_the_aliases_of_one_stage_and_keep_the_place_of_the_first() {
    let l = lists(&[
        ("work", &["R1", "R2"]),
        ("other", &["R5"]),
        ("spare", &["R1", "R2"]),
    ]);
    assert_eq!(
        deployments(&l),
        [order(&["work", "spare"]), order(&["other"])]
    );
    let two = lists(&[("work", &["R2", "R7"]), ("lab", &["R5", "R7"])]);
    assert_eq!(deployments(&two), [order(&["work"]), order(&["lab"])]);
}

#[test]
fn i1302_the_aliases_of_a_run_name_one_stage_and_never_two() {
    let l = lists(&[
        ("work", &["R1", "R2"]),
        ("spare", &["R1", "R2"]),
        ("other", &["R5"]),
    ]);
    assert_eq!(aliases_of_run(&l, "R1"), Some(order(&["work", "spare"])));
    assert_eq!(aliases_of_run(&l, "R5"), Some(order(&["other"])));
    assert_eq!(aliases_of_run(&l, "R9"), None);
    let two = lists(&[("work", &["R2", "R7"]), ("lab", &["R5", "R7"])]);
    assert_eq!(aliases_of_run(&two, "R7"), None, "two stages: ambiguous");
    assert_eq!(aliases_of_run(&two, "R2"), Some(order(&["work"])));
}

#[test]
fn i1302_the_lookup_for_a_call_names_the_first_alias_of_one_stage_and_keeps_two_stages_ambiguous() {
    let mut m = RunMap::default();
    for a in ["spare", "work"] {
        for id in ["R1", "R2"] {
            m.learn_listed(a, id);
        }
    }
    let cfg = order(&["work", "spare"]);
    assert!(m.one_stage_of(&order(&["spare", "work"])));
    assert_eq!(m.lookup_by_stage("R1", &cfg), Lookup::One("work".into()));
    // The plain lookup and the owner of a listing keep their answers of before.
    assert_eq!(
        m.lookup("R1"),
        Lookup::Ambiguous(vec!["spare".into(), "work".into()])
    );
    assert_eq!(m.backend_of("R1"), None);

    let mut two = RunMap::default();
    for (a, id) in [("work", "R2"), ("work", "R7"), ("lab", "R5"), ("lab", "R7")] {
        two.learn_listed(a, id);
    }
    assert_eq!(
        two.lookup_by_stage("R7", &order(&["work", "lab"])),
        Lookup::Ambiguous(vec!["work".into(), "lab".into()])
    );
    // An id learnt without a list read (a start, a probe) is no evidence of one stage.
    let mut bare = RunMap::default();
    bare.learn("work", "R1");
    bare.learn("spare", "R1");
    assert!(!bare.has_listed("work"));
    assert_eq!(
        bare.lookup_by_stage("R1", &cfg),
        Lookup::Ambiguous(vec!["work".into(), "spare".into()])
    );
}
