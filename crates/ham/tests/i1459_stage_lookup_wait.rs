//! Issue 1459: a call that is safe to repeat keeps trying while every try fails its lookup of the stage address, up to the window of
//! `api_endpoint_lookup_wait_seconds` from the first try (default 120 s), then ends with words that count the lookups and the time. Today's
//! five tries (waits 0.5, 1, 2 and 4 s) are a floor, a try that may have reached the stage ends the window, a spent window gives the next call
//! of the same Api today's tries only, and one line on standard error says once that the command waits. Every plane here is a stand-in on a
//! paused clock: the host `stage-host.example` is never looked up.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, ApiError, LookupNotice, Retry};
use ham::backends::{Backends, BoxBuild, BuildFailure};
use ham::http::{ControlPlane, Response, TransportError};
use ham::tui::{App, DirectSettings, Msg};
use ham_core::backends::BackendDef;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::Instant;

const HOST: &str = "stage-host.example";
const RUN: &str = "01K6A0000000000000000000L9";

type Answer = dyn Fn(&str, usize, Duration) -> Result<Response, TransportError> + Send + Sync;

/// A stand-in stage: answers each call by a function of the method, the number of the call (from 1) and the time since the plane was made,
/// and records the method and the time of every call.
struct Plane {
    start: Instant,
    calls: Mutex<Vec<(String, Duration)>>,
    answer: Box<Answer>,
}

impl Plane {
    fn new(
        answer: impl Fn(&str, usize, Duration) -> Result<Response, TransportError>
        + Send
        + Sync
        + 'static,
    ) -> Arc<Plane> {
        Arc::new(Plane {
            start: Instant::now(),
            calls: Mutex::new(Vec::new()),
            answer: Box::new(answer),
        })
    }

    fn count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    fn times(&self) -> Vec<f64> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|(_, t)| t.as_secs_f64())
            .collect()
    }

    fn methods(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|(m, _)| m.clone())
            .collect()
    }

    fn reset(&self) {
        self.calls.lock().unwrap().clear();
    }
}

impl ControlPlane for Plane {
    async fn call(
        &self,
        method: &str,
        _path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let at = self.start.elapsed();
        let n = {
            let mut calls = self.calls.lock().unwrap();
            calls.push((method.to_string(), at));
            calls.len()
        };
        (self.answer)(method, n, at)
    }

    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        Err(TransportError::Refused("not used".into()))
    }
}

/// The stand-in behind the set of backends: the factory owns this handle, the test keeps the plane to read its calls.
struct Shared(Arc<Plane>);

impl ControlPlane for Shared {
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

fn unresolved() -> Result<Response, TransportError> {
    Err(TransportError::Unresolved(HOST.into()))
}

fn status(code: u16, body: &str) -> Result<Response, TransportError> {
    Ok(Response {
        status: code,
        headers: BTreeMap::new(),
        body: body.as_bytes().to_vec(),
    })
}

fn unavailable() -> Result<Response, TransportError> {
    status(
        503,
        r#"{"code": "unavailable", "message": "the stage is busy"}"#,
    )
}

fn detail() -> Result<Response, TransportError> {
    status(
        200,
        &format!(
            r#"{{"summary": {{"runId": "{RUN}", "status": "active", "phase": "planning", "target": {{"mode": "s3-only"}},
            "createdAt": "2026-12-19T10:00:00Z", "ownerPrincipalArn": "arn:aws:sts::1:assumed-role/A/b"}},
            "tokensUsed": 0, "costUsd": 0.0}}"#
        ),
    )
}

type Lines = Arc<Mutex<Vec<String>>>;

/// A [`LookupNotice`] whose sink collects the lines it says.
fn notice() -> (Arc<LookupNotice>, Lines) {
    let lines: Lines = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&lines);
    (
        LookupNotice::new(move |line: &str| sink.lock().unwrap().push(line.to_string())),
        lines,
    )
}

/// An Api on `plane` with a window of `wait` and a collecting notice.
fn api_with<P: ControlPlane>(plane: Arc<P>, wait: Duration) -> (Api<P>, Lines) {
    let (n, lines) = notice();
    (
        Api::new(plane).with_lookup_wait(wait).with_lookup_notice(n),
        lines,
    )
}

fn secs(s: u64) -> Duration {
    Duration::from_secs(s)
}

/// The times of the tries of a host that never resolves, with `Retry::default()` and a 120 s window: 0, 0.5, 1.5, 3.5, 7.5, then every 4 s
/// to 119.5, then 120.0: 34 in all.
fn never_resolving_times() -> Vec<f64> {
    let mut t = vec![0.0, 0.5, 1.5, 3.5, 7.5];
    let mut at = 7.5;
    while at + 4.0 <= 119.5 {
        at += 4.0;
        t.push(at);
    }
    t.push(120.0);
    assert_eq!(t.len(), 34);
    t
}

fn hint(lookups: u32, over: &str) -> String {
    format!(
        "the stage address does not resolve ({HOST}): {lookups} lookups failed over {over} s. The stage may have been removed or replaced. Run `./setup.sh --status` to see the current endpoint, or `ham config set api_endpoint <url>` to set it."
    )
}

fn line(n: u64) -> String {
    format!(
        "ham: the stage address does not resolve yet ({HOST}); trying again for up to {n} s (api_endpoint_lookup_wait_seconds). Ctrl-C to stop."
    )
}

fn said(lines: &Lines) -> Vec<String> {
    lines.lock().unwrap().clone()
}

#[tokio::test(start_paused = true)]
async fn i1459_a_lookup_that_recovers_at_85_s_gets_the_answer_and_no_hint() {
    let plane = Plane::new(|_, _, at| {
        if at < secs(85) {
            unresolved()
        } else {
            detail()
        }
    });
    let (api, _lines) = api_with(Arc::clone(&plane), secs(120));
    let got = api.get_run(RUN).await;
    let detail = got.unwrap_or_else(|e| panic!("the answer, not {e}"));
    assert_eq!(detail.summary.run_id, RUN);
    assert_eq!(plane.count(), 25, "{:?}", plane.times());
    assert_eq!(plane.times().last().copied(), Some(87.5));
}

#[tokio::test(start_paused = true)]
async fn i1459_lookups_that_never_resolve_end_at_the_deadline_with_the_count_and_time() {
    let plane = Plane::new(|_, _, _| unresolved());
    let (api, lines) = api_with(Arc::clone(&plane), secs(120));
    let e = api.get_run(RUN).await.unwrap_err();
    assert_eq!(plane.count(), 34, "{:?}", plane.times());
    assert_eq!(plane.times(), never_resolving_times());
    assert_eq!(
        e.to_string(),
        "the stage address does not resolve (stage-host.example): 34 lookups failed over 120.0 s. The stage may have been removed or replaced. Run `./setup.sh --status` to see the current endpoint, or `ham config set api_endpoint <url>` to set it."
    );
    assert!(
        e.is_retryable(),
        "an outer loop treats it as a failed lookup"
    );
    assert!(matches!(
        &e,
        ApiError::Transport(TransportError::UnresolvedAfter { lookups: 34, .. })
    ));
    assert_eq!(said(&lines), vec![line(120)]);
}

#[tokio::test(start_paused = true)]
async fn i1459_setting_0_keeps_todays_5_tries() {
    let plane = Plane::new(|_, _, _| unresolved());
    let (api, lines) = api_with(Arc::clone(&plane), Duration::ZERO);
    let e = api.get_run(RUN).await.unwrap_err();
    assert_eq!(plane.times(), vec![0.0, 0.5, 1.5, 3.5, 7.5]);
    assert_eq!(e.to_string(), hint(5, "7.5"));
    assert!(e.to_string().contains("5 lookups failed over 7.5 s"), "{e}");
    assert!(said(&lines).is_empty(), "no line said");
}

#[tokio::test(start_paused = true)]
async fn i1459_a_wait_within_todays_waits_adds_no_try_and_no_line() {
    let plane = Plane::new(|_, _, _| unresolved());
    let (api, lines) = api_with(Arc::clone(&plane), secs(7));
    let e = api.get_run(RUN).await.unwrap_err();
    assert_eq!(plane.times(), vec![0.0, 0.5, 1.5, 3.5, 7.5]);
    assert_eq!(e.to_string(), hint(5, "7.5"));
    assert!(said(&lines).is_empty(), "no line said");
}

#[tokio::test(start_paused = true)]
async fn i1459_a_post_whose_earlier_try_connected_gets_no_window() {
    type First = fn() -> Result<Response, TransportError>;
    let cases: [(&str, First); 3] = [
        ("503", unavailable),
        ("network", || {
            Err(TransportError::Network("connection reset by peer".into()))
        }),
        ("timeout", || {
            Err(TransportError::Timeout(format!(
                "POST https://{HOST}/direct/v1/runs/{RUN}/cancel"
            )))
        }),
    ];
    for (what, first) in cases {
        let plane = Plane::new(move |_, n, _| if n == 1 { first() } else { unresolved() });
        let (api, lines) = api_with(Arc::clone(&plane), secs(120));
        let e = api.cancel_run(RUN).await.unwrap_err();
        assert_eq!(plane.count(), 5, "{what}: {:?}", plane.times());
        assert!(plane.methods().iter().all(|m| m == "POST"), "{what}");
        assert_eq!(plane.times(), vec![0.0, 0.5, 1.5, 3.5, 7.5], "{what}");
        assert!(said(&lines).is_empty(), "{what}: no line said");
        if what == "503" {
            assert_eq!(e.to_string(), hint(4, "7.5"), "{what}");
            assert!(e.to_string().contains("4 lookups failed over 7.5 s"), "{e}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn i1459_an_answer_inside_the_window_ends_it_on_todays_policy() {
    let plane = Plane::new(|_, n, _| if n <= 10 { unresolved() } else { unavailable() });
    let (api, _lines) = api_with(Arc::clone(&plane), secs(120));
    let e = api.get_run(RUN).await.unwrap_err();
    assert_eq!(plane.count(), 11, "{:?}", plane.times());
    assert_eq!(e.status(), Some(503), "{e}");
}

#[tokio::test(start_paused = true)]
async fn i1459_other_errors_keep_todays_policy() {
    let plane = Plane::new(|_, _, _| unavailable());
    let (api, lines) = api_with(Arc::clone(&plane), secs(120));
    let e = api.get_run(RUN).await.unwrap_err();
    assert_eq!(plane.times(), vec![0.0, 0.5, 1.5, 3.5, 7.5]);
    assert_eq!(e.status(), Some(503), "{e}");
    assert!(said(&lines).is_empty());

    let plane = Plane::new(|_, _, _| {
        Err(TransportError::Network(
            "connection reset by peer".to_string(),
        ))
    });
    let (api, lines) = api_with(Arc::clone(&plane), secs(120));
    let e = api.get_run(RUN).await.unwrap_err().to_string();
    assert_eq!(plane.times(), vec![0.0, 0.5, 1.5, 3.5, 7.5]);
    assert!(e.starts_with("network:"), "{e}");
    assert!(!e.contains("lookups failed"), "{e}");
    assert!(!e.contains("removed or replaced"), "{e}");
    assert!(said(&lines).is_empty());
}

#[tokio::test(start_paused = true)]
async fn i1459_the_stderr_line_is_said_once() {
    let plane = Plane::new(|_, _, _| unresolved());
    let (api, lines) = api_with(Arc::clone(&plane), secs(10));
    assert!(api.get_run(RUN).await.is_err());
    assert!(api.get_run(RUN).await.is_err());
    assert_eq!(
        said(&lines),
        vec![
            "ham: the stage address does not resolve yet (stage-host.example); trying again for up to 10 s (api_endpoint_lookup_wait_seconds). Ctrl-C to stop."
                .to_string()
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn i1459_after_a_spent_window_the_next_call_makes_todays_tries() {
    let plane = Plane::new(|_, _, _| unresolved());
    let (api, _lines) = api_with(Arc::clone(&plane), secs(120));
    let first = api.get_run(RUN).await.unwrap_err();
    assert_eq!(first.to_string(), hint(34, "120.0"));
    plane.reset();
    let second = api.clone().get_run(RUN).await.unwrap_err();
    assert_eq!(second.to_string(), hint(5, "7.5"));
    assert_eq!(plane.count(), 5);
}

#[tokio::test(start_paused = true)]
async fn i1459_an_answer_restores_the_window() {
    // 0: no lookup resolves; 1: the stage answers.
    let mode = Arc::new(AtomicU8::new(0));
    let m = Arc::clone(&mode);
    let plane = Plane::new(move |_, _, _| {
        if m.load(Ordering::SeqCst) == 0 {
            unresolved()
        } else {
            detail()
        }
    });
    let (api, _lines) = api_with(Arc::clone(&plane), secs(120));
    let first = api.get_run(RUN).await.unwrap_err();
    assert_eq!(first.to_string(), hint(34, "120.0"));
    mode.store(1, Ordering::SeqCst);
    assert!(api.get_run(RUN).await.is_ok());
    mode.store(0, Ordering::SeqCst);
    plane.reset();
    let third = api.get_run(RUN).await.unwrap_err();
    assert_eq!(plane.count(), 34);
    assert_eq!(third.to_string(), hint(34, "120.0"));
}

#[tokio::test(start_paused = true)]
async fn i1459_a_call_with_its_own_retry_gets_no_window() {
    let plane = Plane::new(|_, _, _| unresolved());
    let (api, lines) = api_with(Arc::clone(&plane), secs(120));
    let own = api.with_retry(Retry {
        attempts: 2,
        base: Duration::from_millis(200),
    });
    let e = own.get_run(RUN).await.unwrap_err();
    assert_eq!(plane.count(), 2);
    assert_eq!(e.to_string(), hint(2, "0.2"));
    assert!(said(&lines).is_empty());
}

#[tokio::test(start_paused = true)]
async fn i1459_one_backend_of_the_cli_carries_the_same_window() {
    let plane = Plane::new(|_, _, _| unresolved());
    let slot = Arc::new(Mutex::new(Some(Arc::clone(&plane))));
    let factory = move |_d: BackendDef| -> BoxBuild<Shared> {
        let r = slot
            .lock()
            .unwrap()
            .take()
            .map(Shared)
            .ok_or_else(|| BuildFailure {
                text: "built once".to_string(),
                credentials: false,
            });
        Box::pin(async move { r })
    };
    let def = BackendDef {
        alias: "default".into(),
        api_endpoint: Some(format!("https://{HOST}/direct")),
        region: None,
        aws_profile: Some("default".into()),
        customer_content: false,
    };
    let backends = Backends::connect(vec![def], None, factory).await.unwrap();
    let (api, lines) = api_with(Arc::new(backends), secs(120));
    let e = api.get_run(RUN).await.unwrap_err();
    assert_eq!(plane.count(), 34, "{:?}", plane.times());
    assert_eq!(plane.times(), never_resolving_times());
    assert_eq!(e.to_string(), hint(34, "120.0"));
    assert_eq!(said(&lines), vec![line(120)]);
}

#[tokio::test(start_paused = true)]
async fn i1459_event_reads_get_the_window_too() {
    let plane = Plane::new(|_, _, _| unresolved());
    let (api, _lines) = api_with(Arc::clone(&plane), secs(120));
    let e = api.events_all(RUN, 0).await.unwrap_err();
    assert_eq!(plane.count(), 34, "{:?}", plane.times());
    assert_eq!(plane.times(), never_resolving_times());
    assert_eq!(e.to_string(), hint(34, "120.0"));
}

#[tokio::test(start_paused = true)]
async fn i1459_one_try_keeps_the_words_of_before() {
    // A guard: green on the base too.
    let plane = Plane::new(|_, _, _| unresolved());
    let api = Api::new(Arc::clone(&plane)).with_retry(Retry {
        attempts: 1,
        base: Duration::from_millis(500),
    });
    let e = api.get_run(RUN).await.unwrap_err();
    assert_eq!(plane.count(), 1);
    assert!(
        matches!(&e, ApiError::Transport(TransportError::Unresolved(h)) if h == HOST),
        "{e:?}"
    );
    assert_eq!(
        e.to_string(),
        "the stage address does not resolve (stage-host.example). The stage may have been removed or replaced. Run `./setup.sh --status` to see the current endpoint, or `ham config set api_endpoint <url>` to set it."
    );
}

fn screen(app: &App, w: u16, h: u16) -> Vec<String> {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..h)
        .map(|y| {
            (0..w)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect()
}

#[test]
fn i1459_the_runs_screen_note_shows_the_count_and_both_ways_forward() {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    let e = ApiError::Transport(TransportError::UnresolvedAfter {
        host: "ham-stage-gone.invalid".into(),
        lookups: 5,
        over: Duration::from_millis(7_500),
    });
    app.update(Msg::RunsRead(Err(e.to_string())));
    let rows = screen(&app, 80, 24);
    let first = rows
        .iter()
        .position(|r| r.starts_with("cannot list runs:"))
        .unwrap_or_else(|| panic!("no note in: {rows:#?}"));
    let note = &rows[first..rows.len() - 1];
    assert!(
        (2..=4).contains(&note.len()),
        "the words take two to four rows: {note:#?}"
    );
    let joined = note.join(" ");
    for want in ["lookups failed over", "`ham config set api_endpoint <url>`"] {
        assert!(joined.contains(want), "{want:?} missing from: {note:#?}");
    }
    assert!(rows.last().unwrap().contains("q quit"), "{rows:#?}");
}

#[test]
fn i1459_the_user_guide_row_names_the_wait_and_its_setting() {
    let guide = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/user-guide.md"
    ))
    .unwrap();
    let rows: Vec<&str> = guide
        .lines()
        .filter(|l| l.starts_with("| `the stage address does not resolve (<host>)"))
        .collect();
    assert_eq!(rows.len(), 1, "one troubleshooting row: {rows:#?}");
    let row = rows[0];
    assert!(row.contains("api_endpoint_lookup_wait_seconds"), "{row}");
    let default = ham_core::config::DEFAULT_LOOKUP_WAIT_S;
    assert!(
        row.contains(&format!("(default {default})")),
        "the default {default}: {row}"
    );
    // The waits of today's policy, from `Retry::default()`: 0.5, 1, 2 and 4 s, and the step of the window, the longest of them.
    let r = Retry::default();
    let waits: Vec<String> = (0..r.attempts - 1)
        .map(|i| {
            let s = (r.base * 2u32.pow(i)).as_secs_f64();
            format!("{s}")
        })
        .collect();
    let (last, before) = waits.split_last().unwrap();
    let listed = format!("{} and {last} s", before.join(", "));
    assert_eq!(listed, "0.5, 1, 2 and 4 s");
    assert!(row.contains(&listed), "{listed:?}: {row}");
    assert!(row.contains(&format!("every {last} s")), "the step: {row}");
    assert!(row.contains("lookups failed over"), "{row}");
    assert!(row.contains("Ctrl-C"), "{row}");
    assert!(
        row.contains("ham config set api_endpoint_lookup_wait_seconds 0"),
        "{row}"
    );
}

/// Issue 1459 (review note 2 of the line): the window steps by the larger of the policy's longest wait and 500 ms, so an Api with a policy of
/// its own whose longest wait is under 500 ms (`with_retry` first, the window set after it) waits at least 500 ms between the tries of the
/// window: two tries of its own (0 and 0.1 s), then every 0.5 s to 2.6 s, and the last try when the 3 s window ends.
#[tokio::test(start_paused = true)]
async fn i1459_a_custom_retry_steps_the_window_by_at_least_500_ms_floor() {
    let plane = Plane::new(|_, _, _| unresolved());
    let api = Api::new(Arc::clone(&plane))
        .with_retry(Retry {
            attempts: 2,
            base: Duration::from_millis(100),
        })
        .with_lookup_wait(secs(3));
    let e = api.get_run(RUN).await.unwrap_err();
    let times = plane.times();
    assert_eq!(
        times,
        [0.0, 0.1, 0.6, 1.1, 1.6, 2.1, 2.6, 3.0],
        "the tries of the window are 500 ms apart: {times:?}"
    );
    let window: Vec<f64> = times.windows(2).skip(1).map(|w| w[1] - w[0]).collect();
    assert!(
        window[..window.len() - 1]
            .iter()
            .all(|gap| *gap >= 0.5 - 1e-9),
        "every step of the window but the last, which the window's end cuts, is 500 ms at least: {window:?}"
    );
    assert_eq!(e.to_string(), hint(8, "3.0"));
}
