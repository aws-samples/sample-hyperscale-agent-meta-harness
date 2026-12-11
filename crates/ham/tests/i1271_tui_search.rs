//! Issue 1271 point 1: the open box (Ctrl-O, `/open`) searches every backend. With two stand-in backends behind one `Backends`, the job of the
//! box asks `GET /v1/search` of each at once, the hits are merged newest run first and each row names its backend; a backend that fails or
//! stops at its time limit is named on a note line of its own and the other backend's hits stay; Enter on a hit of the second backend reads
//! that run there. A client with one backend sends one search and draws what it always drew.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chatfx;

use chatfx::{Clock, screen as shot, type_text};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::api::Api;
use ham::backends::{Backends, BoxBuild, BuildFailure};
use ham::http::{ControlPlane, Response, TransportError};
use ham::tui::ext::Job;
use ham::tui::{App, DirectSettings, Effect, Msg, OwnerLookup};
use ham_core::backends::BackendDef;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const W1: &str = "01M9A0000000000000000000W1";
const W2: &str = "01M9A0000000000000000000W2";
const S1: &str = "01M9A0000000000000000000S1";
const S2: &str = "01M9A0000000000000000000S2";

type Log = Arc<Mutex<Vec<String>>>;
type Handler = dyn Fn(&str, &str) -> (u16, serde_json::Value) + Send + Sync;

/// One stand-in stage: answers by a function of the method and the path, after `delay`, and records every call.
struct Stage {
    handler: Arc<Handler>,
    log: Log,
    delay: Duration,
}

impl ControlPlane for Stage {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.log.lock().unwrap().push(format!("{method} {path}"));
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        let (status, body) = (self.handler)(method, path);
        if status == 0 {
            return Err(TransportError::Network("connection refused".into()));
        }
        let mut headers = BTreeMap::new();
        headers.insert("x-hamh-backend-version".to_string(), "5.62".to_string());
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
        Ok(Response::default())
    }
}

fn hit(id: &str, at: &str, snippet: &str) -> serde_json::Value {
    serde_json::json!({"runId": id, "createdAt": at, "field": "chat", "snippet": snippet,
        "seq": 1, "offset": 0, "open": format!("open-{id}"), "coverage": "full"})
}

fn answer(hits: Vec<serde_json::Value>, partial: bool) -> serde_json::Value {
    serde_json::json!({"hits": hits, "searched": 9, "partial": partial, "more": false, "partialCoverage": 0})
}

/// A stage that holds `runs` and answers the search with `search`.
fn stage(
    runs: &'static [&'static str],
    search: (u16, serde_json::Value),
) -> impl Fn(&str, &str) -> (u16, serde_json::Value) + Send + Sync + 'static {
    move |_m, p| {
        if p.starts_with("/v1/search") {
            return search.clone();
        }
        if let Some(rest) = p.strip_prefix("/v1/runs/") {
            let id = rest.split(['/', '?']).next().unwrap_or_default();
            if runs.contains(&id) {
                return (
                    200,
                    serde_json::json!({"runId": id, "status": "complete", "phase": "green",
                        "target": {"mode": "s3-only"}, "createdAt": "2026-12-09T10:00:00Z",
                        "ownerPrincipalArn": "arn:aws:sts::111122223333:assumed-role/A/b",
                        "chunks": [], "events": [], "runs": []}),
                );
            }
        }
        if p.starts_with("/v1/runs") && !p.starts_with("/v1/runs/") {
            return (200, serde_json::json!({"runs": []}));
        }
        (
            404,
            serde_json::json!({"code": "not-found", "message": "no such run"}),
        )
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

struct Two {
    plane: Arc<Backends<Stage>>,
    work: Log,
    spare: Log,
}

async fn two(work: Stage, spare: Stage) -> Two {
    let (wl, sl) = (Arc::clone(&work.log), Arc::clone(&spare.log));
    let mut planes: BTreeMap<String, Result<Stage, BuildFailure>> = BTreeMap::new();
    planes.insert("work".into(), Ok(work));
    planes.insert("spare".into(), Ok(spare));
    let planes = Arc::new(Mutex::new(planes));
    let factory = move |d: BackendDef| -> BoxBuild<Stage> {
        let r = planes.lock().unwrap().remove(&d.alias).unwrap_or_else(|| {
            Err(BuildFailure {
                text: format!("no plane for {}", d.alias),
                credentials: false,
            })
        });
        Box::pin(async move { r })
    };
    let plane = Arc::new(
        Backends::connect(
            vec![def("work"), def("spare")],
            Some("work".into()),
            factory,
        )
        .await
        .unwrap(),
    );
    Two {
        plane,
        work: wl,
        spare: sl,
    }
}

fn plane_of(
    f: impl Fn(&str, &str) -> (u16, serde_json::Value) + Send + Sync + 'static,
    delay: Duration,
) -> Stage {
    Stage {
        handler: Arc::new(f),
        log: Arc::default(),
        delay,
    }
}

const WORK_RUNS: &[&str] = &[W1, W2];
const SPARE_RUNS: &[&str] = &[S1, S2];

fn work_hits() -> (u16, serde_json::Value) {
    (
        200,
        answer(
            vec![
                hit(W2, "2026-12-09T10:00:08Z", "the percent helper of work"),
                hit(W1, "2026-12-09T10:00:02Z", "an older percent of work"),
            ],
            false,
        ),
    )
}

fn spare_hits(partial: bool) -> (u16, serde_json::Value) {
    (
        200,
        answer(
            vec![
                hit(S2, "2026-12-09T10:00:06Z", "the percent voucher of spare"),
                hit(S1, "2026-12-09T10:00:04Z", "a percent total of spare"),
            ],
            partial,
        ),
    )
}

fn refused() -> (u16, serde_json::Value) {
    (0, serde_json::Value::Null)
}

/// The app on the Runs screen of the client `plane` holds, with the box open on `words`.
fn open_box<P: ControlPlane + 'static>(plane: &Arc<P>, words: &str) -> (App, Clock) {
    let mut app = App::new_direct(
        "nonce-1".into(),
        None,
        DirectSettings {
            no_rules: true,
            ..DirectSettings::default()
        },
    );
    let owner = Arc::clone(plane);
    app.set_backends(OwnerLookup(Arc::new(move |id| owner.backend_of(id))), None);
    app.update(Msg::Runs(Ok(Vec::new())));
    app.update(Msg::Backends(plane.backend_view()));
    let mut clock = Clock::new();
    let at = clock.after(300);
    app.handle_key_at(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL), at);
    type_text(&mut app, &mut clock, words);
    (app, clock)
}

/// The search the box asks once the words have rested.
fn search_job(app: &mut App) -> Job {
    for _ in 0..4 {
        for e in app.tick() {
            if let Effect::Ext(job @ Job::Search { .. }) = e {
                return job;
            }
        }
    }
    panic!("the box asked no search");
}

/// Opens the box, asks its search through `plane` as the event loop does, and lays the answer.
async fn searched<P: ControlPlane + 'static>(plane: &Arc<P>) -> (App, Clock) {
    let (mut app, clock) = open_box(plane, "percent");
    let job = search_job(&mut app);
    let done = ham::tui::ext::perform(&Api::new(Arc::clone(plane)), job).await;
    app.update(Msg::Ext(done));
    (app, clock)
}

fn line_of<'a>(text: &'a str, id: &str) -> &'a str {
    text.lines().find(|l| l.contains(id)).unwrap_or_default()
}

fn lines_with<'a>(text: &'a str, words: &str) -> Vec<&'a str> {
    text.lines().filter(|l| l.contains(words)).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_tui_search_finds_runs_of_both_backends_newest_first_each_naming_its_backend() {
    let t = two(
        plane_of(stage(WORK_RUNS, work_hits()), Duration::ZERO),
        plane_of(stage(SPARE_RUNS, spare_hits(false)), Duration::ZERO),
    )
    .await;
    let (app, _) = searched(&t.plane).await;
    let text = shot(&app, 120, 30);
    for id in [W1, W2, S1, S2] {
        assert!(text.contains(id), "{id} is a hit: {text}");
    }
    let at = |id| text.find(id).unwrap();
    assert!(
        at(W2) < at(S2) && at(S2) < at(S1) && at(S1) < at(W1),
        "newest run first across the backends: {text}"
    );
    for (id, alias) in [(W2, "work"), (W1, "work"), (S2, "spare"), (S1, "spare")] {
        assert!(
            line_of(&text, id).contains(alias),
            "{id} names {alias}: {text}"
        );
    }
    assert!(text.contains("the percent voucher of spare"), "{text}");
    let searches = |l: &Log| {
        l.lock()
            .unwrap()
            .iter()
            .filter(|c| c.starts_with("GET /v1/search"))
            .count()
    };
    assert_eq!((searches(&t.work), searches(&t.spare)), (1, 1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_tui_search_a_backend_that_fails_gets_one_line_and_the_other_backends_hits_stay() {
    // The second backend fails: the first one's hits stay, and one line names the second.
    let t = two(
        plane_of(stage(WORK_RUNS, work_hits()), Duration::ZERO),
        plane_of(stage(SPARE_RUNS, refused()), Duration::ZERO),
    )
    .await;
    let (app, _) = searched(&t.plane).await;
    let text = shot(&app, 120, 30);
    assert!(text.contains(W1) && text.contains(W2), "{text}");
    let notes = lines_with(&text, "spare: not searched");
    assert_eq!(notes.len(), 1, "{text}");
    assert!(notes[0].contains("connection refused"), "{text}");
    assert!(
        !text.contains("the search of conversations failed"),
        "{text}"
    );
    // The default backend fails: the other backend's hits stay all the same.
    let t = two(
        plane_of(stage(WORK_RUNS, refused()), Duration::ZERO),
        plane_of(stage(SPARE_RUNS, spare_hits(false)), Duration::ZERO),
    )
    .await;
    let (app, _) = searched(&t.plane).await;
    let text = shot(&app, 120, 30);
    assert!(text.contains(S1) && text.contains(S2), "{text}");
    assert_eq!(lines_with(&text, "work: not searched").len(), 1, "{text}");
}

#[tokio::test(start_paused = true)]
async fn i1271_tui_search_a_backend_that_does_not_answer_is_named_after_its_deadline() {
    let t = two(
        plane_of(stage(WORK_RUNS, work_hits()), Duration::ZERO),
        plane_of(
            stage(SPARE_RUNS, spare_hits(false)),
            Duration::from_secs(3600),
        ),
    )
    .await;
    let started = tokio::time::Instant::now();
    let (app, _) = searched(&t.plane).await;
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "{:?}",
        started.elapsed()
    );
    let text = shot(&app, 120, 30);
    assert!(text.contains(W2), "{text}");
    let notes = lines_with(&text, "spare: not searched");
    assert_eq!(notes.len(), 1, "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_tui_search_partial_of_one_backend_names_that_backend() {
    let t = two(
        plane_of(stage(WORK_RUNS, work_hits()), Duration::ZERO),
        plane_of(stage(SPARE_RUNS, spare_hits(true)), Duration::ZERO),
    )
    .await;
    let (app, _) = searched(&t.plane).await;
    let text = shot(&app, 140, 30);
    let notes = lines_with(&text, "the search stopped at its time limit");
    assert_eq!(notes.len(), 1, "{text}");
    assert!(
        notes[0].contains("spare") && !notes[0].contains("work"),
        "{text}"
    );
    assert!(text.contains(W2) && text.contains(S2), "{text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_tui_search_enter_on_a_hit_of_the_second_backend_reads_that_run_there() {
    let t = two(
        plane_of(stage(WORK_RUNS, work_hits()), Duration::ZERO),
        plane_of(stage(SPARE_RUNS, spare_hits(false)), Duration::ZERO),
    )
    .await;
    let (mut app, mut clock) = searched(&t.plane).await;
    // The rows, newest first: W2, S2, S1, W1. Two steps down mark S1, a run of `spare`.
    for _ in 0..2 {
        let at = clock.after(300);
        app.handle_key_at(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE), at);
    }
    let at = clock.after(300);
    let effects = app.handle_key_at(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE), at);
    assert_eq!(app.focused_run(), Some(S1), "{effects:?}");
    let job = effects
        .into_iter()
        .find_map(|e| match e {
            Effect::Ext(job @ Job::Transcript { .. }) => Some(job),
            _ => None,
        })
        .expect("the transcript is asked from the match");
    let Job::Transcript { query, .. } = &job else {
        unreachable!()
    };
    assert_eq!(query.after.as_deref(), Some(format!("open-{S1}").as_str()));
    let _ = ham::tui::ext::perform(&Api::new(Arc::clone(&t.plane)), job).await;
    let about = |l: &Log| {
        l.lock()
            .unwrap()
            .iter()
            .filter(|c| c.contains(&format!("/v1/runs/{S1}/transcript")))
            .count()
    };
    assert_eq!(about(&t.spare), 1, "{:?}", t.spare.lock().unwrap());
    assert_eq!(about(&t.work), 0, "{:?}", t.work.lock().unwrap());
}

/// A client with one backend: a plane that knows no backends, as before issue 1271.
struct One(Stage);

impl ControlPlane for One {
    async fn call(
        &self,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.0.call(method, path, headers, body).await
    }

    async fn fetch(
        &self,
        url: &str,
        range: Option<(u64, u64)>,
        if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        self.0.fetch(url, range, if_match).await
    }
}

/// The rows of the box without its frame and the blanks at the ends.
fn box_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| {
            l.trim_matches(|c: char| c == '│' || c.is_whitespace())
                .to_string()
        })
        .filter(|l| !l.is_empty())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_tui_search_one_backend_searches_with_one_call_and_draws_the_rows_of_before() {
    let stage = plane_of(
        stage(
            WORK_RUNS,
            (
                200,
                answer(
                    vec![
                        hit(W2, "2026-12-09T10:00:08Z", "the percent helper of work"),
                        hit(W1, "2026-12-09T10:00:02Z", "an older percent of work"),
                    ],
                    true,
                ),
            ),
        ),
        Duration::ZERO,
    );
    let log = Arc::clone(&stage.log);
    let plane = Arc::new(One(stage));
    let (app, _) = searched(&plane).await;
    assert_eq!(
        *log.lock().unwrap(),
        ["GET /v1/search?q=percent&limit=20"],
        "one call, the query of before"
    );
    let lines = box_lines(&shot(&app, 100, 30));
    let at = lines
        .iter()
        .position(|l| l == "other runs")
        .unwrap_or_else(|| panic!("{}", lines.join("\n")));
    assert_eq!(
        lines[at..at + 6],
        [
            "other runs".to_string(),
            format!("> {W2}"),
            "the percent helper of work".to_string(),
            W1.to_string(),
            "an older percent of work".to_string(),
            "the search stopped at its time limit: older runs were not searched".to_string(),
        ],
        "{}",
        lines.join("\n")
    );
}

fn response(v: (u16, serde_json::Value)) -> ham_core::runsearch::SearchResponse {
    serde_json::from_value(v.1).unwrap()
}

#[test]
fn i1271_tui_search_the_pure_merge_on_fixed_answers() {
    use ham::tui::search_merge::{merge, not_searched};
    let mut spare = response(spare_hits(true));
    spare.more = true;
    spare.next = Some("next-of-spare".into());
    let merged = merge(vec![
        ("work".into(), Ok(response(work_hits()))),
        ("spare".into(), Ok(spare)),
        (
            "lab".into(),
            Err("timed out: lab: no answer in 15 s".into()),
        ),
    ]);
    let got: Vec<(String, String)> = merged
        .hits
        .iter()
        .map(|f| (f.hit.run_id.clone(), f.backend.clone().unwrap()))
        .collect();
    let want: Vec<(String, String)> = [(W2, "work"), (S2, "spare"), (S1, "spare"), (W1, "work")]
        .iter()
        .map(|(i, a)| ((*i).to_string(), (*a).to_string()))
        .collect();
    assert_eq!(got, want, "newest run first, each with its backend");
    assert_eq!(
        merged.notes,
        [
            not_searched("lab", "timed out: lab: no answer in 15 s"),
            "the search stopped at its time limit on spare: older runs there were not searched"
                .to_string(),
        ]
    );
    assert_eq!(
        merged.notes[0],
        "lab: not searched: timed out: lab: no answer in 15 s"
    );
    let q = ham_core::runsearch::SearchQuery {
        q: "percent".into(),
        since: None,
        limit: Some(20),
        after: None,
    };
    let next = merged.continued(&q);
    assert_eq!(next.len(), 1, "only spare has more");
    assert_eq!(next[0].0, "spare");
    assert_eq!(
        next[0].1.path(),
        "/v1/search?q=percent&limit=20&after=next-of-spare"
    );
    // Every backend failed: no hit, one line each.
    let none = merge(vec![
        ("work".into(), Err("network: connection refused".into())),
        ("spare".into(), Err("network: connection refused".into())),
    ]);
    assert!(none.hits.is_empty());
    assert_eq!(none.notes.len(), 2);
}
