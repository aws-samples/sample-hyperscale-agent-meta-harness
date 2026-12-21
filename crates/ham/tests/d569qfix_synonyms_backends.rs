//! Issue 569, review finding 1: with several backends, the tag explorer reads the tag synonyms of EVERY backend, the way the
//! run list reads every backend, and merges them by the comparison key of a tag (`runtag::grammar::key_of`). A 404 is judged per backend:
//! the sentence `api::SYNONYMS_UNSUPPORTED` shows only when every backend answers 404; when none serves and one failed, the one failure names
//! each backend; when some serve and some do not, the note names the
//! ones that do not and matching uses the ones that do. The tests go through `tui::perform` and the transport of several backends
//! (`ham::backends::Backends`) over stand-in stages that answer by path; nothing leaves the process.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::tagsfx;

use ham::api::{Api, Retry, SYNONYMS_UNSUPPORTED};
use ham::backends::{Backends, BoxBuild, BuildFailure};
use ham::http::{ControlPlane, Response, TransportError};
use ham::tui::{Effect, Msg, perform};
use ham_core::backends::BackendDef;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tagsfx::*;

type Asked = Arc<Mutex<Vec<String>>>;

/// One stand-in stage: its answer to `GET /v1/tags/synonyms` (`None`: a stage before the route, which answers 404), and the calls it got.
struct Stage {
    synonyms: Option<Value>,
    asked: Asked,
}

impl ControlPlane for Stage {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.asked.lock().unwrap().push(format!("{method} {path}"));
        let route = path.split('?').next().unwrap_or_default();
        let (status, body) = match (method, route, &self.synonyms) {
            ("GET", "/v1/tags/synonyms", Some(v)) => (200, v.clone()),
            _ => (
                404,
                json!({"code": "not-found", "message": "no such route"}),
            ),
        };
        let mut headers = BTreeMap::new();
        headers.insert("x-hamh-backend-version".to_string(), "5.74".to_string());
        Ok(Response {
            status,
            headers,
            body: body.to_string().into_bytes(),
        })
    }

    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        unreachable!("a read of synonyms fetches nothing")
    }
}

fn def(alias: &str) -> BackendDef {
    BackendDef {
        alias: alias.into(),
        api_endpoint: Some(format!("https://{alias}.example/direct")),
        region: None,
        aws_profile: Some(alias.into()),
        customer_content: false,
    }
}

/// The client's transport over the stages, in config order; the first is the default backend.
async fn api(
    stages: Vec<(&str, Option<Value>)>,
) -> (Api<Backends<Stage>>, BTreeMap<String, Asked>) {
    let mut planes: BTreeMap<String, Stage> = BTreeMap::new();
    let mut asked = BTreeMap::new();
    let defs: Vec<BackendDef> = stages.iter().map(|(a, _)| def(a)).collect();
    for (alias, synonyms) in stages {
        let log: Asked = Arc::default();
        asked.insert(alias.to_string(), Arc::clone(&log));
        planes.insert(
            alias.to_string(),
            Stage {
                synonyms,
                asked: log,
            },
        );
    }
    let planes = Arc::new(Mutex::new(planes));
    let factory = move |d: BackendDef| -> BoxBuild<Stage> {
        let r = planes.lock().unwrap().remove(&d.alias).ok_or(BuildFailure {
            text: format!("no stage for {}", d.alias),
            credentials: false,
        });
        Box::pin(async move { r })
    };
    let first = defs[0].alias.clone();
    let b = Backends::connect(defs, Some(first), factory).await.unwrap();
    let api = Api::new(Arc::new(b)).with_retry(Retry {
        attempts: 1,
        base: Duration::from_millis(1),
    });
    (api, asked)
}

const LOG: [&str; 4] = [
    "logfile reading",
    "error parsing",
    "log analysis",
    "parse errors",
];
const BILLING: [&str; 4] = [
    "invoice export",
    "billing data",
    "payment report",
    "invoice csv",
];

/// The explorer over the runs of both backends: run 1 holds `topic:log-parsing` (a tag of the default backend's runs), run 2 holds
/// `topic:billing-export`, a tag only the second backend's runs carry.
fn explorer() -> ham::tui::App {
    let runs = vec![
        s3_only(&id(1), "2026-10-20T12:03:00Z"),
        s3_only(&id(2), "2026-10-20T12:02:00Z"),
    ];
    let index = vec![
        entry(&id(1), Some(&["topic:log-parsing"])),
        entry(&id(2), Some(&["topic:billing-export"])),
    ];
    let mut app = app_with(runs, index);
    app.set_meaning_search(true);
    app
}

/// Opens the explorer, performs its read of the synonyms against `api`, hands the answer to the app and types `text` in the find line:
/// the table's rows and the note.
async fn find_after_load(api: &Api<Backends<Stage>>, text: &str) -> (Vec<(String, usize)>, String) {
    let mut app = explorer();
    let load = ch(&mut app, 't')
        .into_iter()
        .find(|e| matches!(e, Effect::LoadTagSynonyms { .. }))
        .expect("the explorer reads the synonyms when it opens");
    let msg: Msg = perform(api, &std::env::temp_dir(), load)
        .await
        .expect("a read of the synonyms gives a message");
    app.update(msg);
    ch(&mut app, '/');
    type_in(&mut app, text);
    let shown = screen_text(&app, 400, 30);
    (table(&shown), bottom_two(&shown).0)
}

fn asked_synonyms(asked: &BTreeMap<String, Asked>, alias: &str) -> usize {
    asked[alias]
        .lock()
        .unwrap()
        .iter()
        .filter(|p| p.starts_with("GET /v1/tags/synonyms"))
        .count()
}

#[tokio::test]
async fn d569qfix_a_tag_only_the_second_backend_holds_matches_by_meaning() {
    let both = || {
        vec![
            (
                "work",
                Some(json!({"synonyms": {"topic:log-parsing": LOG}})),
            ),
            (
                "spare",
                Some(json!({"synonyms": {"topic:billing-export": BILLING}})),
            ),
        ]
    };
    let (api_, asked) = api(both()).await;
    let (rows, note) = find_after_load(&api_, "invoice").await;
    assert_eq!(
        asked_synonyms(&asked, "work"),
        1,
        "the default backend is asked"
    );
    assert_eq!(
        asked_synonyms(&asked, "spare"),
        1,
        "the second backend is asked too"
    );
    assert_eq!(
        rows,
        [pair("topic:billing-export", 1)],
        "the second backend's tag matches by meaning: {note}"
    );
    assert!(
        note.contains("matched by meaning: invoice export"),
        "{note}"
    );
    assert!(!note.contains("cannot search tags by meaning"), "{note}");
    // The default backend's tag still matches through its own synonyms.
    let (api_, _) = api(both()).await;
    let (rows, _) = find_after_load(&api_, "logfile").await;
    assert_eq!(rows, [pair("topic:log-parsing", 1)]);
}

#[tokio::test]
async fn d569qfix_one_backend_404_names_the_older_one_and_the_other_serves() {
    // The default backend is the older one: it answers 404; the second serves its synonyms. (The second is named `current`: the words of
    // the older one say "newer backend", which holds the text "new".)
    let (api_, _) = api(vec![
        ("old", None),
        (
            "current",
            Some(json!({"synonyms": {"topic:billing-export": BILLING}})),
        ),
    ])
    .await;
    let (rows, note) = find_after_load(&api_, "invoice").await;
    assert_eq!(
        rows,
        [pair("topic:billing-export", 1)],
        "matching uses the backend that serves: {note}"
    );
    assert!(note.contains("cannot search tags by meaning yet"), "{note}");
    assert!(
        note.contains("old"),
        "the note names the backend that cannot: {note}"
    );
    assert!(
        !note.contains("current"),
        "the note names only the backends that cannot: {note}"
    );
    assert!(
        !note.contains(SYNONYMS_UNSUPPORTED),
        "the sentence of no backend is not the note of one: {note}"
    );
}

#[tokio::test]
async fn d569qfix_every_backend_404_gives_the_original_sentence() {
    let (api_, asked) = api(vec![("old", None), ("older", None)]).await;
    let (rows, note) = find_after_load(&api_, "log").await;
    assert_eq!(asked_synonyms(&asked, "old"), 1);
    assert_eq!(asked_synonyms(&asked, "older"), 1, "every backend is asked");
    assert_eq!(rows, [pair("topic:log-parsing", 1)], "label-only matching");
    assert_eq!(note.matches(SYNONYMS_UNSUPPORTED).count(), 1, "{note}");
    let (api_, _) = api(vec![("old", None), ("older", None)]).await;
    let (rows, _) = find_after_load(&api_, "invoice").await;
    assert!(rows.is_empty(), "no synonyms were read: {rows:?}");
}

/// Issue 569, review finding 1: the merge of the synonyms of several backends and the note of a read that some backends served.
#[test]
fn d569qfix_the_synonyms_of_several_backends_merge_by_the_comparison_key() {
    use ham::api::{merge_synonyms, partial_words};
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let got = merge_synonyms(vec![
        vec![(
            "topic:log-parsing".into(),
            s(&["logfile reading", "log analysis"]),
        )],
        vec![
            (
                "Topic:Log-Parsing".into(),
                s(&["log analysis", "parse errors"]),
            ),
            ("tech:rust".into(), s(&["cargo crate"])),
        ],
    ]);
    assert_eq!(
        got,
        vec![
            (
                "topic:log-parsing".to_string(),
                s(&["logfile reading", "log analysis", "parse errors"])
            ),
            ("tech:rust".to_string(), s(&["cargo crate"])),
        ],
        "one entry per key, the first backend's text, each phrase once"
    );
    assert_eq!(
        partial_words(&["old".into(), "older".into()], &[]),
        "the backends old, older cannot search tags by meaning yet: they need a newer backend (run ham update; ask the person who runs them if that is not you)"
    );
    // Issue 569 (review note 2 of the line): the note of one older backend is worded like the original sentence.
    assert_eq!(
        partial_words(&["old".into()], &[]),
        "the backend old cannot search tags by meaning yet: it needs a newer backend (run ham update; ask the person who runs it if that is not you)"
    );
    let words = partial_words(
        &["old".into()],
        &[("spare".into(), "HTTP 500 internal: down".into())],
    );
    assert!(
        words.starts_with("the backend old cannot search tags by meaning yet"),
        "{words}"
    );
    assert!(
        words.ends_with("; the synonyms of spare could not be read: HTTP 500 internal: down"),
        "{words}"
    );
}

#[tokio::test]
async fn d569qfix_a_failed_backend_is_named_and_the_others_serve() {
    let (api_, _) = api(vec![
        (
            "work",
            Some(json!({"synonyms": {"topic:log-parsing": LOG}})),
        ),
        ("down", Some(json!("not a dictionary"))),
    ])
    .await;
    let read = api_.tag_synonyms_of_every_backend().await.unwrap();
    assert_eq!(read.entries.len(), 1);
    let note = read.partial.unwrap().words();
    assert!(
        note.starts_with("the synonyms of down could not be read: "),
        "{note}"
    );
    // Every backend failing otherwise is one failure that names each backend, never the sentence of a stage before the route.
    let (api_, _) = api(vec![("down", Some(json!(1))), ("old", None)]).await;
    assert!(matches!(
        api_.tag_synonyms_of_every_backend().await,
        Err(ham::api::SynonymsFailure::Failed(_))
    ));
}

/// A stage that never answers: its read runs into the deadline of a read the person asked for.
struct Silent;

impl ControlPlane for Silent {
    async fn call(
        &self,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        std::future::pending().await
    }

    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        unreachable!("a read of synonyms fetches nothing")
    }
}

/// The clock is paused, so the deadline passes as soon as every task waits: a backend that does not answer in time is named with why and
/// holds up no other, the way the run list reads it.
#[tokio::test(start_paused = true)]
async fn d569qfix_a_backend_that_does_not_answer_in_time_is_named() {
    let factory = |d: BackendDef| -> BoxBuild<Silent> {
        Box::pin(async move {
            let _ = d;
            Ok(Silent)
        })
    };
    let b = Backends::connect(vec![def("slow"), def("also")], Some("slow".into()), factory)
        .await
        .unwrap();
    let api_ =
        Api::new(Arc::new(b)).with_list_deadlines(Duration::from_secs(5), Duration::from_secs(15));
    let got = api_.tag_synonyms_of_every_backend().await;
    // Issue 569 (review note 1 of the line): no backend served, so the failure names each backend with why.
    assert_eq!(
        got,
        Err(ham::api::SynonymsFailure::Failed(
            "the synonyms of slow could not be read: no answer in 15 s; the synonyms of also could not be read: no answer in 15 s"
                .into()
        ))
    );
}

/// A stage that answers every call with `status` and a JSON error body: 404 is a stage before the route, 500 a stage whose read failed.
struct Answering {
    status: u16,
}

impl ControlPlane for Answering {
    async fn call(
        &self,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let body = match self.status {
            404 => json!({"code": "not-found", "message": "no such route"}),
            _ => json!({"code": "internal", "message": "down"}),
        };
        let mut headers = BTreeMap::new();
        headers.insert("x-hamh-backend-version".to_string(), "5.74".to_string());
        Ok(Response {
            status: self.status,
            headers,
            body: body.to_string().into_bytes(),
        })
    }

    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        unreachable!("a read of synonyms fetches nothing")
    }
}

/// Issue 569 (review note 1 of the line): several backends, none of which serves synonyms: one answers 404 (a stage before the route) and
/// one 500. The one failure names both backends, in the words of a read that some backends served (`api::partial_words`), so the person
/// sees which backend is older and which one failed.
#[tokio::test]
async fn d569qfix_no_backend_serves_and_the_failure_names_each_backend() {
    let factory = |d: BackendDef| -> BoxBuild<Answering> {
        let status = if d.alias == "old" { 404 } else { 500 };
        Box::pin(async move { Ok(Answering { status }) })
    };
    let b = Backends::connect(vec![def("old"), def("down")], Some("old".into()), factory)
        .await
        .unwrap();
    let api_ = Api::new(Arc::new(b)).with_retry(Retry {
        attempts: 1,
        base: Duration::from_millis(1),
    });
    let got = api_.tag_synonyms_of_every_backend().await;
    let Err(ham::api::SynonymsFailure::Failed(words)) = got else {
        panic!("one failure for the read of every backend: {got:?}");
    };
    assert!(
        words.starts_with("the backend old cannot search tags by meaning yet"),
        "the 404 backend is named: {words}"
    );
    assert!(
        words.contains("; the synonyms of down could not be read: "),
        "the 500 backend is named: {words}"
    );
    assert!(
        !words.contains(SYNONYMS_UNSUPPORTED),
        "the sentence of a stage before the route is not the words of two backends: {words}"
    );
}

/// The section `#### The tag explorer` of the user guide, as one line of words.
fn tag_explorer_section() -> String {
    let guide = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/user-guide.md"
    ))
    .unwrap();
    let start = guide
        .find("\n#### The tag explorer\n")
        .expect("the guide has the section The tag explorer");
    let rest = &guide[start + 1..];
    let end = rest[1..].find("\n#").map_or(rest.len(), |i| i + 1);
    rest[..end].split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Issue 569 (review note 1 of the line): the user guide says what the explorer shows when no backend gave synonyms and the read of one
/// failed: a sentence of its tag-explorer section speaks of that case and says the note names the backends. The words are the guide's own;
/// what is held is that the case is there at all, beside the cases of a read that every backend refused and one that some served.
#[test]
fn d569qfix_the_guide_says_what_a_read_no_backend_served_names() {
    let section = tag_explorer_section();
    let sentences: Vec<&str> = section.split(". ").collect();
    // A sentence on a read where one backend failed and the note names backends, beside the sentence of a read that some served.
    let failed_case = sentences.iter().find(|s| {
        let s = s.to_lowercase();
        s.contains("fail")
            && s.contains("backend")
            && s.contains("names")
            && !s.contains("only some backends")
    });
    assert!(
        failed_case.is_some(),
        "the tag explorer section has no sentence on a read that no backend served while one failed: {section}"
    );
    assert!(
        section.contains("When only some backends can search tags by meaning"),
        "the case of a read that some backends served stays: {section}"
    );
}
