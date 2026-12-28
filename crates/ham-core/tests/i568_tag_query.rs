//! The held runs of the core cases are 1:{a,b,x,y}, 2:{a,x}, 3:{b,c,d}, 4:{a,b,c} and 5:{} (no tags), run 1 the newest.

#![allow(clippy::unwrap_used)]

use ham_core::runfilter::{RunRow, RunsFilter};
use ham_core::tagexplore::{
    Held, Mode, Shape, Sort, Table, TagIndex, TagQuery, query_note, remove_plan,
};
use ham_core::tagexplore::{Synonyms, View};
use harness_protocol::api::v1::RunSummary;
use harness_protocol::common::parse_utc_unix;
use proptest::prelude::*;
use serde_json::json;

/// The overlay's note of a view with these picks, all of them asked for.
fn note_text(view: &View, picks: &[String]) -> String {
    let table = Table {
        view: view.clone(),
        hidden: 0,
        shape: Shape::default(),
    };
    query_note(&table, &TagQuery::picks_only(picks.to_vec()))
}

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
const ARN: &str = "arn:aws:sts::111122223333:assumed-role/Admin/tester";

/// `topic:<v>` for a short name.
fn t(v: &str) -> String {
    format!("topic:{v}")
}

fn ts(list: &[&str]) -> Vec<String> {
    list.iter().map(|v| t(v)).collect()
}

fn q(picks: &[&str], exclusions: &[&str], mode: Mode) -> TagQuery {
    TagQuery::new(ts(picks), ts(exclusions), mode)
}

/// The five held runs, run 1 the newest (an hour apart, run 1 an hour before `NOW`).
fn five() -> Vec<Held> {
    [
        ("1", &["a", "b", "x", "y"][..]),
        ("2", &["a", "x"][..]),
        ("3", &["b", "c", "d"][..]),
        ("4", &["a", "b", "c"][..]),
        ("5", &[][..]),
    ]
    .iter()
    .enumerate()
    .map(|(n, (id, tags))| Held {
        run_id: (*id).to_string(),
        created_at: format!("2026-10-20T{:02}:00:00Z", 11 - n),
        tags: ts(tags),
    })
    .collect()
}

fn index() -> TagIndex {
    TagIndex::build(&five())
}

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(ToString::to_string).collect()
}

fn hide() -> Shape {
    Shape {
        sort: Sort::Runs,
        hide_once: true,
    }
}

/// The rows of a table as (tag, runs).
fn rows_of(index: &TagIndex, query: &TagQuery, shape: Shape, find: &str) -> Vec<(String, usize)> {
    index
        .table_with(query, shape, find, NOW, &Synonyms::new())
        .view
        .rows
        .iter()
        .map(|r| (r.tag.clone(), r.runs))
        .collect()
}

fn pairs(list: &[(&str, usize)]) -> Vec<(String, usize)> {
    list.iter().map(|(v, n)| (t(v), *n)).collect()
}

/// The five runs as rows of the Runs screen: s3-only runs whose index entry carries the tags.
fn run_rows() -> Vec<RunRow> {
    five()
        .into_iter()
        .map(|h| {
            let s: RunSummary = serde_json::from_value(json!({
                "runId": h.run_id, "status": "complete", "phase": "delivering", "target": {"mode": "s3-only"},
                "createdAt": h.created_at, "ownerPrincipalArn": ARN
            }))
            .unwrap();
            RunRow::from_summary(&s).with_index(None, None, None, None, Some(h.tags.as_slice()))
        })
        .collect()
}

fn filter_ids(f: &RunsFilter, rows: &[RunRow]) -> Vec<String> {
    f.visible(rows)
        .into_iter()
        .map(|i| rows[i].run_id.clone())
        .collect()
}

fn h(id: &str, at: &str, tags: &[&str]) -> Held {
    Held {
        run_id: id.into(),
        created_at: at.into(),
        tags: tags.iter().map(ToString::to_string).collect(),
    }
}

#[test]
fn i568_any_with_an_absent_pick() {
    let index = index();
    // Any of a and a tag no held run has: the absent pick adds nothing.
    let any = q(&["a", "gone"], &[], Mode::Any);
    assert_eq!(index.matching_query(&any), ids(&["1", "2", "4"]));
    // The absent pick stays on screen at 0, after the present pick (the picked rows in today's order).
    assert_eq!(
        rows_of(&index, &any, Shape::default(), "")[..2],
        pairs(&[("a", 3), ("gone", 0)])[..]
    );
    // In All the absent pick still empties the result (today).
    assert!(
        index
            .matching_query(&q(&["a", "gone"], &[], Mode::All))
            .is_empty()
    );
    // A query whose picks are all absent matches no run, in either mode: it is not the same as no pick.
    for mode in [Mode::All, Mode::Any] {
        let only = q(&["gone"], &[], mode);
        assert!(index.matching_query(&only).is_empty(), "{mode:?}");
        assert_eq!(
            index
                .table_with(&only, Shape::default(), "", NOW, &Synonyms::new())
                .view
                .matched,
            0
        );
    }
    // No pick and -x: every run without x, the run without tags included, in either mode.
    for mode in [Mode::All, Mode::Any] {
        assert_eq!(
            index.matching_query(&q(&[], &["x"], mode)),
            ids(&["3", "4", "5"]),
            "{mode:?}"
        );
    }
    // An exclusion no held run has changes nothing; it shows at 0.
    let lost = q(&[], &["gone"], Mode::All);
    assert_eq!(index.matching_query(&lost), ids(&["1", "2", "3", "4", "5"]));
    assert!(rows_of(&index, &lost, Shape::default(), "").contains(&(t("gone"), 0)));
}

#[test]
fn i568_overlapping_exclusions_count_before_the_veto() {
    let index = index();
    let query = q(&["a", "b"], &["x", "y"], Mode::Any);
    // P is runs 1 to 4; x and y both take run 1 out and x takes run 2: runs 3 and 4 match, each once.
    assert_eq!(index.matching_query(&query), ids(&["3", "4"]));
    let table = index.table_with(&query, Shape::default(), "", NOW, &Synonyms::new());
    assert_eq!(table.view.matched, 2);
    // Picked rows first, then excluded rows, each in today's order; an excluded tag counts the runs of P that hold it (x 2, y 1: both
    // count run 1), the other tags count inside the result (a only on run 4, b on runs 3 and 4).
    assert_eq!(
        rows_of(&index, &query, Shape::default(), ""),
        pairs(&[("b", 2), ("a", 1), ("x", 2), ("y", 1), ("c", 2), ("d", 1)])
    );
    assert_eq!(table.view.tag_count, 6);
    // An excluded tag's age reads from the runs it counts (run 1, an hour old); a picked tag's from the result (a: run 4, four hours).
    let last = |tag: &str| {
        table
            .view
            .rows
            .iter()
            .find(|r| r.tag == t(tag))
            .unwrap()
            .last
            .clone()
    };
    assert_eq!(
        (last("x"), last("y"), last("a")),
        ("1h".into(), "1h".into(), "4h".into())
    );
}

#[test]
fn i568_hiding_counts_before_the_find() {
    let index = index();
    let query = q(&["a", "b"], &["x", "y"], Mode::Any);
    // Hiding takes d (one run) out of the ordinary rows; the picked a and the excluded y are never hidden although each counts one run.
    let table = index.table_with(&query, hide(), "", NOW, &Synonyms::new());
    assert_eq!(
        rows_of(&index, &query, hide(), ""),
        pairs(&[("b", 2), ("a", 1), ("x", 2), ("y", 1), ("c", 2)])
    );
    assert_eq!((table.view.tag_count, table.hidden), (5, 1));
    // The find (`:c`: every kind word holds a c) then cuts only the other rows and changes no count: c is shown, and the picked a and b
    // and the excluded x and y stay.
    let found = index.table_with(&query, hide(), ":c", NOW, &Synonyms::new());
    assert_eq!(
        rows_of(&index, &query, hide(), ":c"),
        pairs(&[("b", 2), ("a", 1), ("x", 2), ("y", 1), ("c", 2)])
    );
    assert_eq!(
        (found.view.tag_count, found.hidden, found.view.matched),
        (5, 1, 2)
    );
    // The note says how many were hidden, at its end.
    assert_eq!(
        query_note(&found, &query),
        "2 of 5 runs match (any of +topic:a +topic:b) -topic:x -topic:y \u{b7} 5 tags \u{b7} 1 used once hidden"
    );
    let picks = q(&["a"], &[], Mode::All);
    assert!(
        query_note(
            &index.table_with(&picks, hide(), "", NOW, &Synonyms::new()),
            &picks
        )
        .ends_with(" \u{b7} 3 tags \u{b7} 2 used once hidden")
    );
    // Hiding that hides nothing still says so; hiding off says nothing.
    let veto = q(&[], &["a", "b"], Mode::All);
    let none_hidden = index.table_with(&veto, hide(), "", NOW, &Synonyms::new());
    assert_eq!(none_hidden.hidden, 0);
    assert_eq!(
        query_note(&none_hidden, &veto),
        "1 of 5 runs match -topic:a -topic:b \u{b7} 2 tags \u{b7} 0 used once hidden"
    );
    let off = index.table_with(&veto, Shape::default(), "", NOW, &Synonyms::new());
    assert!(!query_note(&off, &veto).contains("hidden"));
}

#[test]
fn d568qfix_the_find_never_cuts_picked_or_excluded_rows() {
    // Issue 568: as at the base, a picked tag is never cut by the find, and neither is an excluded
    // one; the find cuts only the other rows, and the counts are taken before it.
    let index = index();
    let query = q(&["a", "b"], &["x", "y"], Mode::Any);
    assert_eq!(
        rows_of(&index, &query, Shape::default(), "zzz"),
        pairs(&[("b", 2), ("a", 1), ("x", 2), ("y", 1)])
    );
    assert_eq!(
        rows_of(&index, &query, Shape::default(), "^topic:c"),
        pairs(&[("b", 2), ("a", 1), ("x", 2), ("y", 1), ("c", 2)])
    );
    let found = index.table_with(&query, Shape::default(), "zzz", NOW, &Synonyms::new());
    assert_eq!((found.view.tag_count, found.view.matched), (6, 2));
    // With hiding on the signed rows stay too, and the counts are those before the find.
    let hidden = index.table_with(&query, hide(), "zzz", NOW, &Synonyms::new());
    assert_eq!(
        (hidden.view.rows.len(), hidden.view.tag_count, hidden.hidden),
        (4, 5, 1)
    );
    // Absent picks and exclusions stay too, at 0.
    let absent = q(&["a", "gone"], &["y", "old"], Mode::All);
    assert_eq!(
        rows_of(&index, &absent, Shape::default(), "zzz"),
        pairs(&[("a", 0), ("gone", 0), ("old", 0), ("y", 0)])
    );
    // The picks alone, as today's `view`: the pick stays, the find cuts the rest.
    let picks = ts(&["a"]);
    let tags: Vec<String> = view_with(&index, &picks, "zzz", NOW, &Synonyms::new())
        .rows
        .iter()
        .map(|r| r.tag.clone())
        .collect();
    assert_eq!(tags, ts(&["a"]));
}

#[test]
fn i568_sort_moves_only_unsigned_rows() {
    // A pick on every run (tech:pk), an excluded tag on one run (tech:ex) and an absent exclusion (tech:gone). The other tags tell the three
    // orders apart: big on three runs; zed, alpha and also on two (zed's newest run is the newest of the three; alpha and also tie in runs
    // and newest run, so the tag text breaks it); new1 on the newest run only; odd on a run whose time cannot be read (the oldest).
    let held = vec![
        h("r1", "2026-10-20T11:00:00Z", &["tech:pk", "topic:new1"]),
        h(
            "r2",
            "2026-10-20T10:00:00Z",
            &["tech:pk", "topic:big", "topic:zed"],
        ),
        h(
            "r3",
            "2026-10-20T09:00:00Z",
            &["tech:pk", "topic:big", "topic:alpha", "topic:also"],
        ),
        h(
            "r4",
            "2026-10-20T08:00:00Z",
            &[
                "tech:pk",
                "topic:big",
                "topic:alpha",
                "topic:also",
                "topic:zed",
            ],
        ),
        h("r5", "2026-10-20T07:00:00Z", &["tech:pk", "tech:ex"]),
        h("r6", "not a time", &["tech:pk", "topic:odd"]),
    ];
    let index = TagIndex::build(&held);
    let query = TagQuery::new(
        vec!["tech:pk".into()],
        vec!["tech:ex".into(), "tech:gone".into()],
        Mode::All,
    );
    let shape = |sort: Sort| Shape {
        sort,
        hide_once: false,
    };
    let order = |sort: Sort| -> Vec<String> {
        index
            .table_with(&query, shape(sort), "", NOW, &Synonyms::new())
            .view
            .rows
            .iter()
            .map(|r| r.tag.clone())
            .collect()
    };
    let want = |rest: &[&str]| -> Vec<String> {
        ["tech:pk", "tech:ex", "tech:gone"]
            .iter()
            .chain(rest.iter())
            .map(ToString::to_string)
            .collect()
    };
    assert_eq!(
        order(Sort::Runs),
        want(&[
            "topic:big",
            "topic:zed",
            "topic:alpha",
            "topic:also",
            "topic:new1",
            "topic:odd"
        ])
    );
    assert_eq!(
        order(Sort::Newest),
        want(&[
            "topic:new1",
            "topic:big",
            "topic:zed",
            "topic:alpha",
            "topic:also",
            "topic:odd"
        ])
    );
    assert_eq!(
        order(Sort::Name),
        want(&[
            "topic:alpha",
            "topic:also",
            "topic:big",
            "topic:new1",
            "topic:odd",
            "topic:zed"
        ])
    );
    // `s` cycles runs, newest, name; runs is the default.
    assert_eq!(Sort::default(), Sort::Runs);
    assert_eq!(Shape::default(), shape(Sort::Runs));
    assert_eq!(Sort::Runs.next(), Sort::Newest);
    assert_eq!(Sort::Newest.next(), Sort::Name);
    assert_eq!(Sort::Name.next(), Sort::Runs);
    // The overlay note names an order other than runs; hiding comes after it.
    let note = |s: Shape| {
        query_note(
            &index.table_with(&query, s, "", NOW, &Synonyms::new()),
            &query,
        )
    };
    assert!(
        !note(shape(Sort::Runs)).contains(" by "),
        "{}",
        note(shape(Sort::Runs))
    );
    assert!(note(shape(Sort::Newest)).ends_with(" \u{b7} by newest"));
    assert!(note(shape(Sort::Name)).ends_with(" \u{b7} by name"));
    let both = Shape {
        sort: Sort::Name,
        hide_once: true,
    };
    assert!(
        note(both).ends_with(" \u{b7} by name \u{b7} 2 used once hidden"),
        "{}",
        note(both)
    );
}

#[test]
fn i568_query_agrees_in_index_and_filter() {
    let index = index();
    let rows = run_rows();
    let subsets = |items: &[&'static str]| -> Vec<Vec<&'static str>> {
        (0..1u32 << items.len())
            .map(|m| {
                items
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| m & (1 << i) != 0)
                    .map(|(_, v)| *v)
                    .collect()
            })
            .collect()
    };
    let mut checked = 0;
    // Present and absent picks, present and absent exclusions, a tag in both lists, both modes, no pick.
    for picks in subsets(&["a", "c", "gone", "x"]) {
        for exclusions in subsets(&["x", "d", "lost", "a"]) {
            for mode in [Mode::All, Mode::Any] {
                let query = q(&picks, &exclusions, mode);
                let mut f = RunsFilter::new();
                f.set_query(query.clone());
                let from_index = index.matching_query(&query);
                assert_eq!(
                    from_index,
                    filter_ids(&f, &rows),
                    "{picks:?} {exclusions:?} {mode:?}"
                );
                assert_eq!(
                    index
                        .table_with(&query, Shape::default(), "", NOW, &Synonyms::new())
                        .view
                        .matched,
                    from_index.len()
                );
                checked += 1;
            }
        }
    }
    assert_eq!(checked, 512);
    // A query of picks alone: All, no exclusion.
    assert_eq!(
        index.matching_query(&TagQuery::picks_only(ts(&["a", "b"]).to_vec())),
        ids(&["1", "4"])
    );
    assert_eq!(
        index.matching_query(&TagQuery::picks_only(Vec::new())),
        ids(&["1", "2", "3", "4", "5"])
    );
}

#[test]
fn i568_exclusion_only_narrows_and_esc_resets() {
    let rows = run_rows();
    let mut f = RunsFilter::new();
    f.set_query(q(&[], &["x"], Mode::All));
    assert!(f.is_narrowed(), "an exclusion narrows the list");
    assert!(f.query().picks().is_empty(), "tags() gives the picks only");
    assert_eq!(f.query().exclusions(), ts(&["x"]));
    assert_eq!(filter_ids(&f, &rows), ids(&["3", "4", "5"]));
    // The mode alone narrows nothing.
    f.set_query(q(&[], &[], Mode::Any));
    assert!(!f.is_narrowed());
    assert_eq!(filter_ids(&f, &rows).len(), 5);
    // Esc (`clear`) takes the words, the scope, the picks and the exclusions, and sets the mode back to All.
    f.set_query(q(&["a", "b"], &["x"], Mode::Any));
    f.set_text("1");
    f.toggle_scope(Some(&rows[0]));
    assert!(f.is_narrowed());
    f = RunsFilter::default();
    assert!(!f.is_narrowed());
    assert_eq!(f.query(), &TagQuery::default());
    assert_eq!(f.query().mode(), Mode::All);
    assert_eq!(filter_ids(&f, &rows).len(), 5);
}

#[test]
fn i568_summary_groups_any_with_words_scope_and_exclusions() {
    let mut f = RunsFilter::new();
    f.set_query(q(&["a", "b"], &["c"], Mode::All));
    assert_eq!(
        f.summary(12, 212),
        "12 of 212 runs match +topic:a +topic:b -topic:c"
    );
    f.set_query(q(&["a", "b"], &["c"], Mode::Any));
    assert_eq!(
        f.summary(15, 212),
        "15 of 212 runs match (any of +topic:a +topic:b) -topic:c"
    );
    // One pick reads the same in both modes.
    f.set_query(q(&["a"], &["c"], Mode::Any));
    assert_eq!(f.summary(3, 212), "3 of 212 runs match +topic:a -topic:c");
    // Exclusions only, and the zero-match text.
    f.set_query(q(&[], &["c"], Mode::All));
    assert_eq!(f.summary(0, 212), "no run matches -topic:c (212 runs)");
    assert_eq!(f.summary(200, 212), "200 of 212 runs match -topic:c");
    // With words: quoted first, then the query.
    f.set_query(q(&["a"], &["c"], Mode::All));
    f.set_text("calc");
    assert_eq!(
        f.summary(10, 300),
        "10 of 300 runs match \"calc\" +topic:a -topic:c"
    );
    // With the scope and Any.
    let s: RunSummary = serde_json::from_value(json!({
        "runId": "A", "status": "active", "phase": "planning", "target": {"mode": "repo", "repo": "cc:calc"},
        "createdAt": "2026-10-16T08:00:00Z", "ownerPrincipalArn": ARN
    }))
    .unwrap();
    f.toggle_scope(Some(&RunRow::from_summary(&s)));
    f.set_text("x y");
    f.set_query(q(&["a", "b"], &["c"], Mode::Any));
    assert_eq!(
        f.summary(4, 300),
        "4 of 300 runs in cc:calc match \"x y\" (any of +topic:a +topic:b) -topic:c"
    );
    assert_eq!(
        f.summary(0, 300),
        "no run in cc:calc matches \"x y\" (any of +topic:a +topic:b) -topic:c (300 runs)"
    );
    // The overlay note writes the query the same way.
    let index = index();
    let query = q(&["a", "b"], &["x", "y"], Mode::Any);
    assert_eq!(
        query_note(
            &index.table_with(&query, Shape::default(), "", NOW, &Synonyms::new()),
            &query
        ),
        "2 of 5 runs match (any of +topic:a +topic:b) -topic:x -topic:y \u{b7} 6 tags"
    );
    let four = TagIndex::build(&five()[..4]);
    let veto = q(&[], &["a", "b"], Mode::All);
    assert_eq!(
        query_note(
            &four.table_with(&veto, Shape::default(), "", NOW, &Synonyms::new()),
            &veto
        ),
        "no run matches -topic:a -topic:b (4 runs)"
    );
    // In Any the overlay shows the mode next to the note where the query words do not: before the first pick and with one pick.
    let bare = q(&[], &[], Mode::Any);
    assert_eq!(
        query_note(
            &index.table_with(&bare, Shape::default(), "", NOW, &Synonyms::new()),
            &bare
        ),
        "5 runs \u{b7} 6 tags \u{b7} 1 has no tags \u{b7} any"
    );
    let one = q(&["a"], &[], Mode::Any);
    assert_eq!(
        query_note(
            &index.table_with(&one, Shape::default(), "", NOW, &Synonyms::new()),
            &one
        ),
        "3 of 5 runs match +topic:a \u{b7} 5 tags \u{b7} any"
    );
    // With no pick and no exclusion, in All, the note reads as today, and `query_note` keeps its text.
    let none = TagQuery::default();
    let table = index.table_with(&none, Shape::default(), "", NOW, &Synonyms::new());
    assert_eq!(
        query_note(&table, &none),
        "5 runs \u{b7} 6 tags \u{b7} 1 has no tags"
    );
    assert_eq!(note_text(&table.view, &[]), query_note(&table, &none));
}

#[test]
fn i568_a_query_of_picks_replaces_the_whole_query() {
    let rows = run_rows();
    let mut f = RunsFilter::new();
    f.set_query(q(&["a", "b"], &["x"], Mode::Any));
    f.set_query(TagQuery::picks_only(ts(&["c"])));
    assert_eq!(f.query(), &q(&["c"], &[], Mode::All));
    assert_eq!(f.query().picks(), ts(&["c"]));
    assert_eq!(filter_ids(&f, &rows), ids(&["3", "4"]));
    // A query of an empty list: no pick, no exclusion, All.
    f.set_query(q(&["a"], &["x"], Mode::Any));
    f.set_query(TagQuery::picks_only(Vec::new()));
    assert_eq!(f.query(), &TagQuery::default());
    assert!(!f.is_narrowed());
    assert_eq!(filter_ids(&f, &rows).len(), 5);
    // A pick named twice counts once (today).
    f.set_query(TagQuery::picks_only(ts(&["a", "a"])));
    assert_eq!(f.query().picks(), ts(&["a"]));
}

#[test]
fn i568_both_lists_means_excluded() {
    // Each list keeps input order and each tag once; a tag in both lists is excluded only.
    let query = q(&["b", "a", "b", "c"], &["y", "a", "y"], Mode::All);
    assert_eq!(query.picks(), ts(&["b", "c"]));
    assert_eq!(query.exclusions(), ts(&["y", "a"]));
    let index = index();
    assert_eq!(index.matching_query(&query), ids(&["3"]));
    let mut f = RunsFilter::new();
    f.set_query(query.clone());
    assert_eq!(filter_ids(&f, &run_rows()), ids(&["3"]));
    assert_eq!(f.query().picks(), ts(&["b", "c"]));
    // The table shows the tag once, with the exclusions, after the picks.
    let table = index.table_with(&query, Shape::default(), "", NOW, &Synonyms::new());
    let at = |tag: &str| table.view.rows.iter().filter(|r| r.tag == t(tag)).count();
    assert_eq!(at("a"), 1);
    let pos = |tag: &str| {
        table
            .view
            .rows
            .iter()
            .position(|r| r.tag == t(tag))
            .unwrap()
    };
    assert!(pos("b") < pos("y") && pos("c") < pos("a"));
    // Space on an excluded tag picks it and drops the exclusion; x on a picked tag excludes it and drops the pick; each again clears it.
    let mut k = query.clone();
    k.toggle_pick(&t("a"));
    assert_eq!(
        (k.picks(), k.exclusions()),
        (&ts(&["b", "c", "a"])[..], &ts(&["y"])[..])
    );
    k.toggle_exclusion(&t("b"));
    assert_eq!(
        (k.picks(), k.exclusions()),
        (&ts(&["c", "a"])[..], &ts(&["y", "b"])[..])
    );
    k.toggle_exclusion(&t("b"));
    k.toggle_pick(&t("a"));
    assert_eq!(
        (k.picks(), k.exclusions()),
        (&ts(&["c"])[..], &ts(&["y"])[..])
    );
    // `o` toggles the mode.
    k.toggle_mode();
    assert_eq!(k.mode(), Mode::Any);
    k.toggle_mode();
    assert_eq!(k.mode(), Mode::All);
    // A removal that succeeded takes the tag out of both lists (`forget`).
    let mut gone = q(&["a", "b"], &["x"], Mode::Any);
    gone.forget(&t("x"));
    gone.forget(&t("a"));
    assert_eq!(gone, q(&["b"], &[], Mode::Any));
    assert!(!gone.is_empty() && TagQuery::default().is_empty());
    // `d` plans on every held run that holds the tag, whatever the query.
    assert_eq!(remove_plan(&t("a"), &five()), ids(&["1", "2", "4"]));
}

// ---- the table against a plain recount ----------------------------------------------------------------------------------------------

const TAGS: [&str; 6] = [
    "topic:a",
    "topic:b",
    "topic:c",
    "tech:a",
    "tech:go",
    "project:p",
];
const TIMES: [&str; 5] = [
    "2026-10-20T11:00:00Z",
    "2026-10-20T10:00:00Z",
    "2026-10-19T10:00:00Z",
    "2026-10-01T10:00:00Z",
    "not a time",
];

/// What [`recount`] finds: the rows as (tag, runs, last), `matched`, `tag_count`, `hidden` and the ids of M.
struct Recount {
    rows: Vec<(String, usize, String)>,
    matched: usize,
    tag_count: usize,
    hidden: usize,
    ids: Vec<String>,
}

fn recount(rows: &[Held], q: &TagQuery, shape: Shape, find: &str) -> Recount {
    let mut seen = std::collections::HashSet::new();
    let rows: Vec<&Held> = rows
        .iter()
        .filter(|r| seen.insert(r.run_id.clone()))
        .collect();
    let has = |r: &Held, t: &str| r.tags.iter().any(|x| x == t);
    let meets = |r: &Held| {
        q.picks().is_empty()
            || match q.mode() {
                Mode::All => q.picks().iter().all(|p| has(r, p)),
                Mode::Any => q.picks().iter().any(|p| has(r, p)),
            }
    };
    let p: Vec<&Held> = rows.iter().copied().filter(|r| meets(r)).collect();
    let m: Vec<&Held> = p
        .iter()
        .copied()
        .filter(|r| !q.exclusions().iter().any(|x| has(r, x)))
        .collect();
    let mut all: Vec<String> = rows.iter().flat_map(|r| r.tags.clone()).collect();
    all.extend(q.picks().iter().cloned());
    all.extend(q.exclusions().iter().cloned());
    all.sort();
    all.dedup();
    let words: Vec<String> = find.split_whitespace().map(str::to_lowercase).collect();
    let find_ok = |t: &str| {
        words.iter().all(|w| match w.strip_prefix('^') {
            Some(rest) => t.starts_with(rest),
            None => t.contains(w.as_str()),
        })
    };
    let (mut tag_count, mut hidden) = (0, 0);
    // (group, runs, newest, tag, last)
    let mut out: Vec<(u8, usize, Option<i64>, String, String)> = Vec::new();
    for t in &all {
        let group = if q.picks().contains(t) {
            0
        } else if q.exclusions().contains(t) {
            1
        } else {
            2
        };
        let counted: Vec<&Held> = if group == 1 { &p } else { &m }
            .iter()
            .copied()
            .filter(|r| has(r, t))
            .collect();
        if group == 2 && counted.is_empty() {
            continue;
        }
        if group == 2 && shape.hide_once && counted.len() == 1 {
            hidden += 1;
            continue;
        }
        tag_count += 1;
        if group == 2 && !find_ok(t) {
            continue;
        }
        let newest = counted.iter().map(|r| parse_utc_unix(&r.created_at)).max();
        let last = match newest {
            None => String::new(),
            Some(None) => "-".to_string(),
            Some(Some(at)) => ham_core::tagexplore::age(parse_utc_unix(NOW), Some(at)),
        };
        out.push((group, counted.len(), newest.flatten(), t.clone(), last));
    }
    out.sort_by(|a, b| {
        let by_runs = || b.1.cmp(&a.1).then(b.2.cmp(&a.2)).then(a.3.cmp(&b.3));
        a.0.cmp(&b.0).then_with(|| match (a.0, shape.sort) {
            (0 | 1, _) | (_, Sort::Runs) => by_runs(),
            (_, Sort::Newest) => b.2.cmp(&a.2).then(b.1.cmp(&a.1)).then(a.3.cmp(&b.3)),
            (_, Sort::Name) => a.3.as_bytes().cmp(b.3.as_bytes()),
        })
    });
    Recount {
        rows: out.into_iter().map(|(_, n, _, t, l)| (t, n, l)).collect(),
        matched: m.len(),
        tag_count,
        hidden,
        ids: m.iter().map(|r| r.run_id.clone()).collect(),
    }
}

fn arb_held() -> impl Strategy<Value = Vec<Held>> {
    proptest::collection::vec(
        (
            0u8..8,
            0usize..TIMES.len(),
            proptest::collection::vec(0usize..TAGS.len(), 0..5),
        ),
        0..14,
    )
    .prop_map(|rows| {
        rows.into_iter()
            .map(|(id, at, tags)| Held {
                run_id: format!("r{id}"),
                created_at: TIMES[at].to_string(),
                tags: tags.into_iter().map(|t| TAGS[t].to_string()).collect(),
            })
            .collect()
    })
}

fn arb_tags() -> impl Strategy<Value = Vec<String>> {
    proptest::collection::vec(
        prop_oneof![
            (0usize..TAGS.len()).prop_map(|i| TAGS[i].to_string()),
            Just("topic:gone".to_string()),
        ],
        0..3,
    )
}

proptest! {
    #[test]
    fn i568_the_table_equals_a_plain_recount(
        rows in arb_held(),
        picks in arb_tags(),
        exclusions in arb_tags(),
        any in any::<bool>(),
        sort in 0u8..3,
        hide_once in any::<bool>(),
        find in proptest::sample::select(vec!["", "topic", "^tech", "a", "go", "p a", "zzz", "^"]),
    ) {
        let query = TagQuery::new(picks, exclusions, if any { Mode::Any } else { Mode::All });
        let shape = Shape { sort: [Sort::Runs, Sort::Newest, Sort::Name][usize::from(sort)], hide_once };
        let index = TagIndex::build(&rows);
        let got = index.table_with(&query, shape, find, NOW, &Synonyms::new());
        let want = recount(&rows, &query, shape, find);
        let got_rows: Vec<(String, usize, String)> =
            got.view.rows.iter().map(|r| (r.tag.clone(), r.runs, r.last.clone())).collect();
        prop_assert_eq!(got_rows, want.rows);
        prop_assert_eq!(
            (got.view.matched, got.view.tag_count, got.hidden),
            (want.matched, want.tag_count, want.hidden)
        );
        prop_assert_eq!(index.matching_query(&query), want.ids);
    }
}
