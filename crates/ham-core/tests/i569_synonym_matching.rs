//! Issue 569: the find line of the tag explorer accepts a tag when each word occurs in the tag or in
//! any one of its synonyms (folded; a word with `^` must begin the tag or that synonym). With no synonym the tag decides, a picked tag
//! is never cut, the synonyms are looked up only for tags the held rows hold, and a tag that passes only through a synonym names it.
#![allow(clippy::unwrap_used)]

use ham_core::runtag::grammar::key_of;
use ham_core::tagexplore::{Held, Synonyms, TagIndex, find_matches_with, matched_by_meaning};
use ham_core::tagexplore::{Shape, TagQuery, View};

fn view_with(
    index: &TagIndex,
    picks: &[String],
    find: &str,
    now: &str,
    synonyms: &Synonyms,
) -> View {
    index
        .table_with(
            &TagQuery::picks_only(picks.to_vec()),
            Shape::default(),
            find,
            now,
            synonyms,
        )
        .view
}

const NOW: &str = "2026-10-20T12:00:00Z";

fn s(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

fn held(id: &str, tags: &[&str]) -> Held {
    Held {
        run_id: id.to_string(),
        created_at: "2026-10-20T11:00:00Z".to_string(),
        tags: s(tags),
    }
}

fn dictionary(entries: &[(&str, &[&str])]) -> Synonyms {
    entries
        .iter()
        .map(|(tag, syn)| (key_of(tag), s(syn)))
        .collect()
}

fn shown(index: &TagIndex, picks: &[&str], find: &str, syn: &Synonyms) -> Vec<String> {
    view_with(index, &s(picks), find, NOW, syn)
        .rows
        .into_iter()
        .map(|r| r.tag)
        .collect()
}

const LOG: &[&str] = &[
    "logfile reading",
    "error parsing",
    "log analysis",
    "parse errors",
];

#[test]
fn i569_each_word_may_come_from_the_tag_or_any_one_synonym() {
    let tag = "topic:log-parsing";
    // A word of the tag and a word of a synonym together.
    assert!(find_matches_with(tag, &s(LOG), "parsing errors"));
    assert!(find_matches_with(tag, &s(LOG), "logfile"));
    assert!(find_matches_with(tag, &s(LOG), "LOGFILE analysis"));
    // A word in neither is refused, whatever the others say.
    assert!(!find_matches_with(tag, &s(LOG), "logfile billing"));
    // Without synonyms the rule is the label rule.
    assert!(!find_matches_with(tag, &[], "logfile"));
}

#[test]
fn i569_a_caret_word_must_begin_the_tag_or_that_synonym() {
    let tag = "topic:log-parsing";
    assert!(find_matches_with(tag, &s(LOG), "^logfile"));
    assert!(find_matches_with(tag, &s(LOG), "^parse"));
    // `errors` is inside "parse errors" but does not begin it, nor any other synonym or the tag.
    assert!(!find_matches_with(tag, &s(LOG), "^errors"));
    assert!(find_matches_with(tag, &s(LOG), "errors"));
    assert!(find_matches_with(tag, &s(LOG), "^topic"));
}

#[test]
fn i569_find_matches_keeps_its_behaviour() {
    assert!(find_matches_with("topic:log-parsing", &[], "log"));
    assert!(!find_matches_with("topic:log-parsing", &[], "logfile"));
    assert!(!find_matches_with(
        "topic:log-parsing",
        &[],
        "parsing errors"
    ));
    assert!(find_matches_with("topic:log-parsing", &[], "^topic log"));
    assert!(!find_matches_with("topic:log-parsing", &[], "^log"));
    assert!(find_matches_with("topic:log-parsing", &[], ""));
}

#[test]
fn i569_view_matches_by_meaning_and_never_cuts_a_pick() {
    let rows = [
        held(
            "01J00000000000000000000001",
            &["topic:log-parsing", "tech:rust"],
        ),
        held(
            "01J00000000000000000000002",
            &["topic:billing-export", "tech:rust"],
        ),
    ];
    let index = TagIndex::build(&rows);
    let syn = dictionary(&[
        ("topic:log-parsing", LOG),
        (
            "topic:billing-export",
            &[
                "invoice csv",
                "payment report",
                "billing data",
                "invoice export",
            ],
        ),
    ]);
    assert_eq!(
        shown(&index, &[], "logfile", &syn),
        s(&["topic:log-parsing"])
    );
    assert_eq!(
        shown(&index, &[], "invoice", &syn),
        s(&["topic:billing-export"])
    );
    // Label-only matching is the view with no dictionary.
    assert!(shown(&index, &[], "logfile", &Synonyms::new()).is_empty());
    // A picked tag is never cut by the find, by meaning or not.
    let picked = shown(&index, &["tech:rust"], "invoice", &syn);
    assert!(picked.contains(&"tech:rust".to_string()), "{picked:?}");
    assert!(
        picked.contains(&"topic:billing-export".to_string()),
        "{picked:?}"
    );
    assert!(
        !picked.contains(&"topic:log-parsing".to_string()),
        "{picked:?}"
    );
}

#[test]
fn i569_a_dictionary_entry_never_makes_a_row() {
    // A tag removed from every run stays in the dictionary; it is never shown again, and an entry under a key no held tag has adds nothing.
    let rows = [held("01J00000000000000000000003", &["tech:rust"])];
    let index = TagIndex::build(&rows);
    let syn = dictionary(&[
        ("topic:log-parsing", LOG),
        (
            "tech:rust",
            &[
                "systems language",
                "cargo crate",
                "rustlang code",
                "borrow checker",
            ],
        ),
    ]);
    assert!(shown(&index, &[], "logfile", &syn).is_empty());
    assert_eq!(shown(&index, &[], "", &syn), s(&["tech:rust"]));
    assert_eq!(shown(&index, &[], "borrow", &syn), s(&["tech:rust"]));
}

#[test]
fn i569_a_synonym_only_match_names_the_synonym() {
    let tag = "topic:log-parsing";
    assert_eq!(
        matched_by_meaning(tag, &s(LOG), "logfile").as_deref(),
        Some("logfile reading")
    );
    assert_eq!(
        matched_by_meaning(tag, &s(LOG), "parsing errors").as_deref(),
        Some("parse errors"),
        "the first synonym that holds a word the tag lacks"
    );
    // A tag that passes on its own label is no match by meaning.
    assert_eq!(matched_by_meaning(tag, &s(LOG), "log"), None);
    // Nor is a tag that does not pass at all, or an empty find.
    assert_eq!(matched_by_meaning(tag, &s(LOG), "billing"), None);
    assert_eq!(matched_by_meaning(tag, &s(LOG), ""), None);
}
