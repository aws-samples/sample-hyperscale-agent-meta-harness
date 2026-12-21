//! Issue 569: the tag explorer reads the caller's tag synonyms when it opens and when `r` reloads, never
//! on the list timer, and its find line then accepts a tag when each word occurs in the tag or in one of its synonyms. Until every page has
//! arrived, and after a failed page, it matches labels only. A 404 (a stage before the route) gives one sentence while the find line holds
//! text; `tags.meaning_search = false` reads nothing. Synonyms are looked up only for the tags the held rows hold.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::tagsfx;

use crossterm::event::KeyCode;
use ham::api::SYNONYMS_UNSUPPORTED;
use ham::tui::{Effect, Msg};
use serde_json::json;
use tagsfx::*;

const LOG: [&str; 4] = [
    "logfile reading",
    "error parsing",
    "log analysis",
    "parse errors",
];

fn world() -> ham::tui::App {
    let runs = vec![
        s3_only(&id(1), "2026-10-20T12:03:00Z"),
        s3_only(&id(2), "2026-10-20T12:02:00Z"),
    ];
    let index = vec![
        entry(&id(1), Some(&["topic:log-parsing", "tech:rust"])),
        entry(&id(2), Some(&["topic:billing-export"])),
    ];
    let mut app = app_with(runs, index);
    app.set_meaning_search(true);
    app
}

fn synonyms_effects(effects: &[Effect]) -> usize {
    effects
        .iter()
        .filter(|e| matches!(e, Effect::LoadTagSynonyms { .. }))
        .count()
}

fn the_load(effects: &[Effect]) -> u64 {
    effects
        .iter()
        .find_map(|e| match e {
            Effect::LoadTagSynonyms { load } => Some(*load),
            _ => None,
        })
        .expect("a load of the synonyms")
}

fn dictionary(entries: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
    entries
        .iter()
        .map(|(t, s)| (t.to_string(), s.iter().map(|x| x.to_string()).collect()))
        .collect()
}

fn find(app: &mut ham::tui::App, text: &str) {
    ch(app, '/');
    type_in(app, text);
}

#[test]
fn i569_the_explorer_reads_synonyms_on_open_and_r_and_never_on_the_timer() {
    let mut app = world();
    let open = ch(&mut app, 't');
    assert_eq!(synonyms_effects(&open), 1, "{open:?}");
    // The list timer reads the runs and never the synonyms.
    for _ in 0..30 {
        let tick = app.tick();
        assert_eq!(synonyms_effects(&tick), 0, "{tick:?}");
    }
    // `r` reloads both.
    let r = ch(&mut app, 'r');
    assert!(r.contains(&Effect::LoadRuns), "{r:?}");
    assert_eq!(synonyms_effects(&r), 1, "{r:?}");
}

#[test]
fn i569_no_fetch_when_meaning_search_is_off() {
    let mut app = world();
    app.set_meaning_search(false);
    let open = ch(&mut app, 't');
    assert_eq!(synonyms_effects(&open), 0, "{open:?}");
    let r = ch(&mut app, 'r');
    assert_eq!(synonyms_effects(&r), 0, "{r:?}");
    // Label-only matching: a word of a synonym finds nothing.
    find(&mut app, "logfile");
    assert!(table(&screen(&app)).is_empty());
}

#[test]
fn i569_the_find_line_matches_by_meaning_once_every_page_arrived() {
    let mut app = world();
    let load = the_load(&ch(&mut app, 't'));
    find(&mut app, "logfile");
    // Until the read arrives: label-only matching.
    assert!(table(&screen(&app)).is_empty(), "{}", screen(&app));
    app.update(Msg::TagSynonyms {
        load,
        result: Ok(dictionary(&[("topic:log-parsing", &LOG)])),
    });
    let text = screen(&app);
    assert_eq!(table(&text), [pair("topic:log-parsing", 1)], "{text}");
    // The note names the synonym the row passed through.
    let (note, _) = bottom_two(&text);
    assert!(
        note.contains("matched by meaning: logfile reading"),
        "{note}"
    );
    // A find the label passes on its own is no match by meaning.
    key(&mut app, KeyCode::Esc);
    find(&mut app, "log");
    let (note, _) = bottom_two(&screen(&app));
    assert!(!note.contains("matched by meaning"), "{note}");
}

#[test]
fn i569_a_404_gives_one_sentence_while_the_find_line_holds_text() {
    let mut app = world();
    let load = the_load(&ch(&mut app, 't'));
    app.update(Msg::TagSynonyms {
        load,
        result: Err(ham::api::SynonymsFailure::Unsupported),
    });
    // No text in the find line: no sentence.
    let (note, _) = bottom_two(&screen(&app));
    assert!(!note.contains("by meaning"), "{note}");
    find(&mut app, "log");
    let text = screen_text(&app, 300, 30);
    let (note, _) = bottom_two(&text);
    // The counts stay first, as the note always reads; the sentence follows them once.
    assert!(note.starts_with("2 runs \u{b7} 3 tags"), "{note}");
    assert!(
        note.ends_with(&format!(" \u{b7} {SYNONYMS_UNSUPPORTED}")),
        "{note}"
    );
    assert_eq!(note.matches(SYNONYMS_UNSUPPORTED).count(), 1, "{note}");
    assert!(SYNONYMS_UNSUPPORTED.starts_with("this stage cannot search tags by meaning yet"));
    assert!(SYNONYMS_UNSUPPORTED.contains("run ham update"));
    assert_eq!(
        table(&text),
        [pair("topic:log-parsing", 1)],
        "label-only matching still finds the label"
    );
}

#[test]
fn i569_a_failed_read_keeps_label_only_matching() {
    let mut app = world();
    let load = the_load(&ch(&mut app, 't'));
    app.update(Msg::TagSynonyms {
        load,
        result: Err(ham::api::SynonymsFailure::Failed(
            "HTTP 500 unscripted: second page".into(),
        )),
    });
    find(&mut app, "logfile");
    let text = screen(&app);
    assert!(table(&text).is_empty(), "{text}");
    let (note, _) = bottom_two(&text);
    assert!(
        note.contains("HTTP 500"),
        "the error as the client words it: {note}"
    );
}

#[test]
fn i569_an_older_open_or_another_stage_is_dropped() {
    let mut app = world();
    let first = the_load(&ch(&mut app, 't'));
    let second = the_load(&ch(&mut app, 'r'));
    assert_ne!(first, second);
    // The older load lands last: it is dropped.
    app.update(Msg::TagSynonyms {
        load: first,
        result: Ok(dictionary(&[("topic:log-parsing", &LOG)])),
    });
    find(&mut app, "logfile");
    assert!(table(&screen(&app)).is_empty(), "{}", screen(&app));
}

#[test]
fn i569_a_removed_tag_is_not_shown_again() {
    let mut app = world();
    let load = the_load(&ch(&mut app, 't'));
    app.update(Msg::TagSynonyms {
        load,
        result: Ok(dictionary(&[
            ("topic:log-parsing", &LOG),
            (
                "topic:gone-away",
                &["logfile export", "old tag", "removed tag", "vanished"],
            ),
        ])),
    });
    find(&mut app, "logfile");
    let text = screen(&app);
    assert_eq!(
        table(&text),
        [pair("topic:log-parsing", 1)],
        "a dictionary entry makes no row: {text}"
    );
}

#[tokio::test]
async fn i569_the_load_reads_every_page_and_a_failed_second_page_fails_it() {
    let (api, plane) = tagsfx::api();
    plane.push(
        200,
        json!({"synonyms": {"topic:log-parsing": LOG}, "nextToken": "page two"}),
    );
    plane.push(200, json!({"synonyms": {"tech:rust": ["systems language", "cargo crate", "borrow checker", "rustlang"]}}));
    let got = api.tag_synonyms().await.unwrap();
    assert_eq!(got.len(), 2);
    let paths: Vec<String> = plane.requests().into_iter().map(|r| r.1).collect();
    assert_eq!(
        paths,
        [
            "/v1/tags/synonyms",
            "/v1/tags/synonyms?nextToken=page%20two"
        ]
    );

    let (api, plane) = tagsfx::api();
    plane.push(
        200,
        json!({"synonyms": {"topic:log-parsing": LOG}, "nextToken": "t2"}),
    );
    plane.push(500, json!({"code": "internal", "message": "down"}));
    assert!(matches!(
        api.tag_synonyms().await,
        Err(ham::api::SynonymsFailure::Failed(_))
    ));

    let (api, plane) = tagsfx::api();
    plane.push(
        404,
        json!({"code": "not-found", "message": "no such route"}),
    );
    assert_eq!(
        api.tag_synonyms().await,
        Err(ham::api::SynonymsFailure::Unsupported)
    );
}
