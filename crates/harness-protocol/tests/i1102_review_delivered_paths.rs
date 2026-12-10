//! The review round's record names the paths outside `.ham/` that differ between the head when the round began and the delivered head (protocol
//! 1.69.0): `DirectReview.deliveredChangedPathCount` and `deliveredChangedPaths`, set together, checked by `is_valid`, and said in the sentence that
//! EVIDENCE.md and the pull request carry. The label of the run does not change because of them.
// Issue 1102 of the tracker.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::direct::{DirectReview, banned_claim_word};
use harness_protocol::export::all_schemas;
use serde_json::{Value, json};

const BEFORE: &str = "a1b2c3d4e5f6a7b8c9d0a1b2c3d4e5f6a7b8c9d0";
const AFTER: &str = "b2c3d4e5f6a7b8c9d0e1b2c3d4e5f6a7b8c9d0e1";

/// A round that ran, changed the work tree and moved the head, with `extra` laid over it.
fn ran(extra: Value) -> Value {
    let mut v = json!({
        "status": "ran",
        "commitBefore": BEFORE,
        "commitAfter": AFTER,
        "changedFiles": true,
        "seconds": 61,
        "result": "completed",
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    v
}

fn record(v: Value) -> DirectReview {
    serde_json::from_value(v).unwrap()
}

fn paths(n: usize) -> Vec<String> {
    (1..=n).map(|i| format!("src/p{i:02}.txt")).collect()
}

#[test]
fn i1102_the_count_and_the_paths_ride_the_record_through_json() {
    let v = ran(json!({
        "deliveredChangedPathCount": 2,
        "deliveredChangedPaths": ["docs/notes.md", "src/app.py"],
    }));
    let r = record(v.clone());
    assert_eq!(serde_json::to_value(&r).unwrap(), v);
}

#[test]
fn i1102_a_record_without_the_members_writes_neither() {
    let v = serde_json::to_value(record(ran(json!({})))).unwrap();
    assert!(v.get("deliveredChangedPathCount").is_none(), "{v}");
    assert!(v.get("deliveredChangedPaths").is_none(), "{v}");
}

#[test]
fn i1102_a_count_with_the_paths_it_names_is_valid() {
    for (count, listed) in [(2, 2), (0, 0), (12, 12), (30, 12)] {
        let r = record(ran(json!({
            "deliveredChangedPathCount": count,
            "deliveredChangedPaths": paths(listed),
        })));
        assert!(r.is_valid(), "{count} {listed}");
    }
}

#[test]
fn i1102_the_record_refuses_members_that_do_not_fit() {
    let long = format!("src/{}", "x".repeat(157));
    assert_eq!(long.chars().count(), 161);
    let cases: Vec<(&str, Value)> = vec![
        (
            "a count without paths",
            json!({"deliveredChangedPathCount": 1}),
        ),
        (
            "paths without a count",
            json!({"deliveredChangedPaths": ["a.md"]}),
        ),
        (
            "more paths than the count",
            json!({"deliveredChangedPathCount": 1, "deliveredChangedPaths": ["a.md", "b.md"]}),
        ),
        (
            "fewer paths than a count that fits",
            json!({"deliveredChangedPathCount": 3, "deliveredChangedPaths": ["a.md", "b.md"]}),
        ),
        (
            "more paths than the record keeps",
            json!({"deliveredChangedPathCount": 13, "deliveredChangedPaths": paths(13)}),
        ),
        (
            "a path with a line break",
            json!({"deliveredChangedPathCount": 1, "deliveredChangedPaths": ["a\nb.md"]}),
        ),
        (
            "an empty path",
            json!({"deliveredChangedPathCount": 1, "deliveredChangedPaths": [""]}),
        ),
        (
            "a path longer than a line shows",
            json!({"deliveredChangedPathCount": 1, "deliveredChangedPaths": [long]}),
        ),
        (
            "a path under .ham/",
            json!({"deliveredChangedPathCount": 1, "deliveredChangedPaths": [".ham/lifecycle/LOG.md"]}),
        ),
        (
            "the folder .ham itself",
            json!({"deliveredChangedPathCount": 1, "deliveredChangedPaths": [".ham"]}),
        ),
    ];
    for (what, extra) in cases {
        assert!(!record(ran(extra)).is_valid(), "{what}");
    }
    // A name that only starts like the folder is outside it.
    let r = record(ran(json!({
        "deliveredChangedPathCount": 1,
        "deliveredChangedPaths": [".hamlet/notes.md"],
    })));
    assert!(r.is_valid());
}

#[test]
fn i1102_the_sentence_says_the_delivered_head_differs_and_names_the_paths() {
    let s = record(ran(json!({
        "deliveredChangedPathCount": 2,
        "deliveredChangedPaths": ["docs/notes.md", "src/app.py"],
    })))
    .sentence();
    assert!(
        s.contains(
            "The delivered head differs from a1b2c3d4e5f6, the head when the round began, in 2 paths outside .ham/: docs/notes.md, src/app.py."
        ),
        "{s}"
    );
    // It follows what the round did and stands before the closing sentence.
    let head = s.find("The head commit went from").unwrap();
    let delivered = s.find("The delivered head differs").unwrap();
    assert!(head < delivered, "{s}");
    assert!(
        s.ends_with("The harness made no judgment of the result."),
        "{s}"
    );
}

#[test]
fn i1102_the_sentence_counts_the_paths_it_does_not_name() {
    let s = record(ran(json!({
        "deliveredChangedPathCount": 15,
        "deliveredChangedPaths": paths(12),
    })))
    .sentence();
    assert!(
        s.contains("in 15 paths outside .ham/: src/p01.txt, src/p02.txt,"),
        "{s}"
    );
    assert!(s.contains("src/p12.txt, and 3 more."), "{s}");
}

#[test]
fn i1102_one_path_reads_in_the_singular() {
    let s = record(ran(json!({
        "deliveredChangedPathCount": 1,
        "deliveredChangedPaths": ["src/app.py"],
    })))
    .sentence();
    assert!(
        s.contains("the head when the round began, in 1 path outside .ham/: src/app.py."),
        "{s}"
    );
}

#[test]
fn i1102_a_count_of_zero_says_that_no_path_outside_ham_differs() {
    let s = record(ran(json!({
        "deliveredChangedPathCount": 0,
        "deliveredChangedPaths": [],
    })))
    .sentence();
    assert!(
        s.contains(
            "No path outside .ham/ differs between a1b2c3d4e5f6, the head when the round began, and the delivered head."
        ),
        "{s}"
    );
}

#[test]
fn i1102_the_new_sentence_claims_no_check_and_keeps_the_engine_name() {
    let r = record(ran(json!({
        "deliveredChangedPathCount": 1,
        "deliveredChangedPaths": ["src/app.py"],
    })));
    for s in [r.sentence(), r.sentence_for("OpenCode")] {
        assert_eq!(banned_claim_word(&s), None, "{s}");
        assert!(!s.contains('\n'), "{s}");
        assert!(s.contains("1 path outside .ham/"), "{s}");
    }
    assert!(r.sentence_for("OpenCode").contains("asked OpenCode once"));
}

#[test]
fn i1102_without_the_members_the_sentence_is_the_one_before() {
    let s = record(ran(json!({}))).sentence();
    assert_eq!(
        s,
        "The harness asked Cline once to review its own delivery as the maintainer who must merge it. It took 61 s. The round changed files. The head commit went from a1b2c3d4e5f6 to b2c3d4e5f6a7. The harness made no judgment of the result."
    );
}

#[test]
fn i1102_the_protocol_is_1_83_0_and_the_runtime_schema_holds_the_two_members() {
    assert_eq!(PROTOCOL_VERSION, "1.83.0");
    let docs: std::collections::BTreeMap<&str, Value> = all_schemas().into_iter().collect();
    let rt = &docs["runtime.schema.json"];
    let defs = rt
        .get("$defs")
        .or_else(|| rt.get("definitions"))
        .expect("the runtime schema has definitions");
    let props = &defs["DirectReview"]["properties"];
    assert!(props["deliveredChangedPathCount"].is_object(), "{props}");
    assert!(props["deliveredChangedPaths"].is_object(), "{props}");
}

#[test]
fn i1102_set_delivered_keeps_the_paths_outside_ham_sorted_cut_and_on_one_line() {
    let mut r = record(ran(json!({})));
    let long = format!("src/{}", "y".repeat(200));
    r.set_delivered(vec![
        "src/b.py".to_string(),
        ".ham/lifecycle/LOG.md".to_string(),
        ".ham".to_string(),
        "a\tb.md".to_string(),
        "src/b.py".to_string(),
        long,
        String::new(),
        ".hamlet/x.md".to_string(),
    ]);
    // The records under .ham/ and the empty name are left out, and a path git names twice counts once.
    assert_eq!(r.delivered_changed_path_count, Some(4));
    let cut = format!("src/{}", "y".repeat(156));
    assert_eq!(
        r.delivered_changed_paths.as_deref().unwrap(),
        &[
            ".hamlet/x.md".to_string(),
            "a?b.md".to_string(),
            "src/b.py".to_string(),
            cut
        ][..]
    );
    assert!(r.is_valid());
}

#[test]
fn i1102_set_delivered_keeps_the_first_twelve_and_counts_them_all() {
    let mut r = record(ran(json!({})));
    r.set_delivered((1..=20).rev().map(|i| format!("src/p{i:02}.txt")));
    assert_eq!(r.delivered_changed_path_count, Some(20));
    assert_eq!(
        r.delivered_changed_paths.as_deref().unwrap(),
        &paths(12)[..]
    );
    assert!(r.is_valid());
    assert!(r.sentence().contains("src/p12.txt, and 8 more."));

    let mut only_records = record(ran(json!({})));
    only_records.set_delivered(vec![".ham/test-command".to_string()]);
    assert_eq!(only_records.delivered_changed_path_count, Some(0));
    assert_eq!(
        only_records.delivered_changed_paths.as_deref(),
        Some(&[][..])
    );
    assert!(only_records.is_valid());
}
