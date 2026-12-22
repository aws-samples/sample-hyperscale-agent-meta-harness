//! Issue 1470: plain `ham watch <run> --once` prints the next step that `--once --json` carries: when the detail of the run's
//! `run.completed` holds the worker's `Next: ham ...` sentence, the line after the status line is that sentence alone, as the `detail` of
//! `--json` holds it, and a run without one prints no such line. The goal-loop card of a stalled run started with files `ham` uploaded leads
//! with `ham continue` and the same `--attach`: in a line-mode follow whose brake arrives before the run is stalled, on the first card
//! printed and in the view of the end, and on the run screen of the terminal app, from the run's summary (`uploads`). Each test has its
//! own stand-in control plane.
#![allow(clippy::unwrap_used)]

use ham::api::{Api, Retry};
use ham::http::{ControlPlane, Response, TransportError};
use ham::watch::{WatchOptions, exit_of, watch_once};
use harness_protocol::envelope::Envelope;
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::event_shard;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const RUN: &str = "01MC5V0P7G2AM9F6H1J8K3WXYZ";
const FIRST: &str = "The harness ended the run: Cline made no progress in 30 tool calls in a row: no file changed and no new text appeared.";
const UPLOAD_LINE: &str =
    "ham continue 01MC5V0P7G2AM9F6H1J8K3WXYZ '<what Cline should do next>' --attach '<file>'";

fn resume_sentence() -> String {
    format!("Next: ham resume {RUN}.")
}

fn upload_sentence() -> String {
    format!(
        "Next: ham continue {RUN} '<prompt>' with the same --attach continues it and uploads the files again."
    )
}

fn event(n: u32, ty: &str, agent: bool, value: Value) -> Value {
    let mut v = json!({
        "schemaVersion": 1, "eventId": format!("01MC5V0P7G2AM9F6H1J8{n:06}"), "runId": RUN, "seq": n, "ts": "2026-12-20T10:00:00Z",
        "type": ty, "authority": if agent { "agent" } else { "harness" }, "payload": {"kind": "inline", "value": value}
    });
    if agent {
        v["agentId"] = json!("direct");
    }
    v
}

/// The run's start and the brake of `rule` with `text`, while the run is still active.
fn braked(rule: &str, text: &str) -> Vec<Value> {
    vec![
        event(
            1,
            "session.started",
            false,
            json!({"agentId": "direct", "engine": "cline", "modelId": "m"}),
        ),
        event(
            2,
            "goal.status",
            false,
            json!({"status": "active", "phase": "green"}),
        ),
        event(
            3,
            "turn.progress",
            true,
            json!({"turn": 1, "kind": "goal-loop", "phase": "brake", "rule": rule, "text": text, "filesChanged": 2}),
        ),
    ]
}

/// The harness's end of a stalled run whose `run.completed` detail is `detail`.
fn stalled(detail: &str) -> Vec<Value> {
    vec![
        event(
            4,
            "goal.status",
            false,
            json!({"status": "stalled", "phase": "delivering"}),
        ),
        event(
            5,
            "run.completed",
            false,
            json!({"status": "stalled", "outcome": "stopped_other",
                   "label": "Cline stopped: the harness ended the run (no progress)", "detail": detail}),
        ),
    ]
}

/// The run's detail, with `uploads` in its summary when given.
fn detail(uploads: Option<u32>) -> Value {
    let mut summary = json!({"runId": RUN, "status": "stalled", "phase": "delivering", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-20T09:59:00Z", "ownerPrincipalArn": "arn:aws:sts::111111111111:assumed-role/Dev/me"});
    if let Some(n) = uploads {
        summary["uploads"] = json!(n);
    }
    json!({"summary": summary, "objective": "Write one file", "tokensUsed": 0, "costUsd": 0.0})
}

/// A stand-in control plane for one run: its detail, and its events by shard. The events after the first `early` of `events` are
/// answered only from the `later`th read of the harness shard on, so a follow sees the brake before the run's end.
struct Plane {
    detail: Value,
    /// The detail answered once the later events are shown; `None` keeps `detail`.
    later_detail: Option<Value>,
    events: Vec<Value>,
    early: usize,
    later: usize,
    shard0_reads: AtomicUsize,
    run_reads: AtomicUsize,
    calls: Mutex<Vec<String>>,
}

impl Plane {
    fn new(detail: Value, events: Vec<Value>) -> Arc<Self> {
        let early = events.len();
        Self::staged(detail, events, early, 0)
    }

    fn staged(detail: Value, events: Vec<Value>, early: usize, later: usize) -> Arc<Self> {
        Arc::new(Self {
            detail,
            later_detail: None,
            events,
            early,
            later,
            shard0_reads: AtomicUsize::new(0),
            run_reads: AtomicUsize::new(0),
            calls: Mutex::new(Vec::new()),
        })
    }

    fn reply(status: u16, body: &Value) -> Result<Response, TransportError> {
        Ok(Response {
            status,
            headers: BTreeMap::new(),
            body: serde_json::to_vec(body).unwrap(),
        })
    }
}

impl ControlPlane for Plane {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.calls.lock().unwrap().push(format!("{method} {path}"));
        let (route, query) = path.split_once('?').unwrap_or((path, ""));
        if method == "GET" && route == format!("/v1/runs/{RUN}") {
            self.run_reads.fetch_add(1, Ordering::SeqCst);
            let later = self.shard0_reads.load(Ordering::SeqCst) >= self.later;
            return Self::reply(
                200,
                match (&self.later_detail, later) {
                    (Some(d), true) => d,
                    _ => &self.detail,
                },
            );
        }
        if method == "GET" && route == format!("/v1/runs/{RUN}/events") {
            let q: BTreeMap<&str, &str> = query
                .split('&')
                .filter_map(|kv| kv.split_once('='))
                .collect();
            let shard: u8 = q["shard"].parse().unwrap();
            let after = q.get("after").copied();
            let shown = if shard == 0 {
                let n = self.shard0_reads.fetch_add(1, Ordering::SeqCst) + 1;
                if n >= self.later {
                    self.events.len()
                } else {
                    self.early
                }
            } else if self.shard0_reads.load(Ordering::SeqCst) >= self.later {
                self.events.len()
            } else {
                self.early
            };
            let mut mine: Vec<Value> = self.events[..shown]
                .iter()
                .filter(|e| {
                    let env: Envelope = serde_json::from_value((*e).clone()).unwrap();
                    event_shard(env.authority, env.agent_id.as_deref()) == shard
                })
                .filter(|e| after.is_none_or(|a| e["eventId"].as_str().unwrap() > a))
                .cloned()
                .collect();
            mine.sort_by(|a, b| a["eventId"].as_str().cmp(&b["eventId"].as_str()));
            return Self::reply(200, &json!({"events": mine}));
        }
        Self::reply(404, &json!({"code": "not-found", "message": path}))
    }

    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        unreachable!("these watches download nothing")
    }
}

fn api(plane: &Arc<Plane>) -> Api<Plane> {
    Api::new(plane.clone()).with_retry(Retry {
        attempts: 1,
        base: Duration::from_millis(1),
    })
}

/// `ham watch <run> --once` in text and in JSON, with the code of the run's status.
async fn once(plane: &Arc<Plane>) -> (Vec<String>, Value, i32) {
    let mut out = Vec::new();
    let view = watch_once(&api(plane), RUN, false, &mut out).await.unwrap();
    let text: Vec<String> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    let mut out = Vec::new();
    watch_once(&api(plane), RUN, true, &mut out).await.unwrap();
    let line: Value = serde_json::from_str(String::from_utf8(out).unwrap().trim()).unwrap();
    (text, line, exit_of(&view))
}

#[tokio::test]
async fn i1470_plain_once_of_a_stalled_run_prints_its_next_step_after_the_status_line() {
    for sentence in [resume_sentence(), upload_sentence()] {
        let text = format!("{FIRST} {sentence} CPU idle.");
        let mut events = braked("round-no-progress", &text);
        events.extend(stalled(&text));
        let plane = Plane::new(detail(None), events);
        let (lines, json, code) = once(&plane).await;
        assert!(
            lines[0].starts_with(&format!("run {RUN} stalled ")),
            "{lines:#?}"
        );
        assert_eq!(lines.get(1), Some(&sentence), "{lines:#?}");
        let detail = json["run"]["detail"].as_str().unwrap();
        assert!(detail.contains(&lines[1]), "{detail} / {}", lines[1]);
        assert!(!lines.iter().any(|l| l.contains("CPU idle")), "{lines:#?}");
        assert_eq!(code, ham_core::exit::exit_code(Some(GoalStatus::Stalled)));
    }
}

/// Guard, green on the base too: a run whose detail holds no next step prints its status line alone, and --json is unchanged.
#[tokio::test]
async fn i1470_plain_once_of_a_run_without_a_next_step_prints_no_such_line() {
    let text = "The harness ended the run: 5 rounds in a row changed no file.";
    let mut events = braked("no-progress", text);
    events.extend(stalled(text));
    let plane = Plane::new(detail(None), events);
    let (lines, json, code) = once(&plane).await;
    assert_eq!(lines.len(), 1, "{lines:#?}");
    assert!(
        lines[0].starts_with(&format!("run {RUN} stalled ")),
        "{lines:#?}"
    );
    assert!(!lines.iter().any(|l| l.contains("Next: ")), "{lines:#?}");
    assert_eq!(json["run"]["detail"], json!(text));
    assert_eq!(code, ham_core::exit::exit_code(Some(GoalStatus::Stalled)));
}

/// The upload lines of a card: no `ham resume`, and the one `ham continue ... --attach` command.
fn leads_with_continue(lines: &[String], what: &str) {
    let text = lines.join("\n");
    assert!(!text.contains("ham resume"), "{what}:\n{text}");
    let commands: Vec<&str> = lines
        .iter()
        .map(|l| l.trim())
        .filter(|l| l.starts_with("ham continue "))
        .collect();
    assert_eq!(commands, [UPLOAD_LINE], "{what}:\n{text}");
}

#[tokio::test]
async fn i1470_a_line_mode_follow_of_a_run_with_uploads_prints_the_upload_card_first() {
    // The brake (rule no-progress, no Next sentence) arrives while the run is still active; the stalled end comes on a later read.
    let text = "The harness ended the run: 5 rounds in a row changed no file.";
    let mut events = braked("no-progress", text);
    let early = events.len();
    events.extend(stalled(text));
    let plane = Plane::staged(detail(Some(1)), events, early, 4);
    let opts = WatchOptions {
        interval: Duration::from_millis(20),
        json: false,
        download_dir: None,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let done = ham::watch::watch_settled(
        &api(&plane),
        RUN,
        &opts,
        Duration::from_millis(500),
        &mut out,
        &mut err,
    )
    .await
    .unwrap();
    let out = String::from_utf8(out).unwrap();
    println!("{out}\n{}", String::from_utf8_lossy(&err));
    let lines: Vec<&str> = out.lines().collect();
    let head = lines
        .iter()
        .position(|l| *l == "Goal loop stopped by the harness:")
        .unwrap_or_else(|| panic!("no card:\n{out}"));
    // The card was printed while the run was still active: a status line of an active run comes before it.
    assert!(
        lines[..head]
            .iter()
            .any(|l| l.starts_with(&format!("run {RUN} active "))),
        "{out}"
    );
    let card: Vec<String> = lines[head + 1..]
        .iter()
        .take_while(|l| l.starts_with("  "))
        .map(|l| l.to_string())
        .collect();
    leads_with_continue(&card, "the first card");
    assert_eq!(
        out.matches("Goal loop stopped by the harness:").count(),
        1,
        "{out}"
    );
    // The view of the end says the same.
    let end = done.view.goal_brake.as_ref().unwrap();
    assert!(end.uploaded);
    leads_with_continue(&end.lines(RUN, 76), "the end");
    assert_eq!(done.view.status, Some(GoalStatus::Stalled));
}

/// Guard, green on the base too: the same follow of a run without uploads prints the base card, with `ham resume` first.
#[tokio::test]
async fn i1470_a_line_mode_follow_of_a_run_without_uploads_keeps_the_resume_card() {
    let text = "The harness ended the run: 5 rounds in a row changed no file.";
    let mut events = braked("no-progress", text);
    let early = events.len();
    events.extend(stalled(text));
    let plane = Plane::staged(detail(None), events, early, 4);
    let opts = WatchOptions {
        interval: Duration::from_millis(20),
        json: false,
        download_dir: None,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    ham::watch::watch_settled(
        &api(&plane),
        RUN,
        &opts,
        Duration::from_millis(500),
        &mut out,
        &mut err,
    )
    .await
    .unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains(&format!("  ham resume {RUN}")), "{out}");
    assert!(!out.contains("--attach '<file>'"), "{out}");
}

// ---- the run screen of the terminal app -----------------------------------------------------------------------------------------------

fn screen(app: &ham::tui::App) -> String {
    let (w, h) = (160u16, 60u16);
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..h {
        let mut line = String::new();
        let mut x = 0;
        while x < w {
            let sym = buf[(x, y)].symbol();
            line.push_str(sym);
            x += (ratatui::text::Span::raw(sym).width() as u16).max(1);
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

fn pages(events: &[Value]) -> ham::tui::Msg {
    let mut by_shard: BTreeMap<u8, Vec<Envelope>> = BTreeMap::new();
    for e in events {
        let env: Envelope = serde_json::from_value(e.clone()).unwrap();
        by_shard
            .entry(event_shard(env.authority, env.agent_id.as_deref()))
            .or_default()
            .push(env);
    }
    ham::tui::Msg::Pages(Ok(by_shard
        .into_iter()
        .map(|(s, events)| {
            let next_after = events.last().map(|e| e.event_id.clone());
            (
                s,
                harness_protocol::api::v1::EventsPage { events, next_after },
            )
        })
        .collect()))
}

fn detail_msg(uploads: Option<u32>) -> ham::tui::Msg {
    ham::tui::Msg::Detail(Ok(Box::new(
        serde_json::from_value(detail(uploads)).unwrap(),
    )))
}

#[test]
fn i1470_the_run_screen_card_of_a_stalled_run_with_uploads_leads_with_ham_continue() {
    let text = "The harness ended the run: 5 rounds in a row changed no file.";
    let mut events = braked("no-progress", text);
    events.extend(stalled(text));
    // The detail after the events (`Msg::Detail`) and before them (the view built again on new events).
    for detail_first in [false, true] {
        let mut app =
            ham::tui::App::new_direct("n".into(), None, ham::tui::DirectSettings::default());
        app.open_run(RUN);
        if detail_first {
            app.update(detail_msg(Some(1)));
            app.update(pages(&events));
        } else {
            app.update(pages(&events));
            app.update(detail_msg(Some(1)));
        }
        let s = screen(&app);
        assert!(s.contains("--attach '<file>'"), "{detail_first}:\n{s}");
        assert!(!s.contains("ham resume"), "{detail_first}:\n{s}");
        let card = app.view().unwrap().goal_brake.unwrap();
        assert!(card.uploaded, "{detail_first}");
    }
    // Guard, green on the base too: without uploads the card keeps `ham resume`.
    let mut app = ham::tui::App::new_direct("n".into(), None, ham::tui::DirectSettings::default());
    app.open_run(RUN);
    app.update(pages(&events));
    app.update(detail_msg(None));
    let s = screen(&app);
    assert!(s.contains(&format!("ham resume {RUN}")), "{s}");
}

/// Plain --once of a run whose detail holds a `Next: ham ...` sentence only inside the engine's quoted words prints no such line: the
/// line is the harness's next step, never the agent's text.
#[tokio::test]
async fn i1470_plain_once_prints_no_next_line_from_the_engines_quoted_words() {
    let text = format!(
        "The harness ended the run: Cline ended 2 rounds in a row with the same last line. Rule: blocked-twice. Its words: \"BLOCKED: {}\"",
        resume_sentence()
    );
    let mut events = braked("blocked-twice", &text);
    events.extend(stalled(&text));
    let plane = Plane::new(detail(None), events);
    let (lines, json, _) = once(&plane).await;
    assert!(!lines.iter().any(|l| l.starts_with("Next: ")), "{lines:#?}");
    assert_eq!(json["run"]["detail"], json!(text));
}

/// The read of the run for the card, made when the brake arrives, does not stand for the read of the reason: when the run stalls in its
/// delivery the follow reads the run again, so the status line and the card carry the reason the summary stores then.
#[tokio::test]
async fn i1470_the_early_read_for_the_card_does_not_stop_the_read_of_the_reason() {
    let text = "The harness ended the run: 5 rounds in a row changed no file.";
    let mut events = braked("no-progress", text);
    let early = events.len();
    events.extend(stalled(text));
    let mut first = detail(Some(1));
    first["summary"]["statusReason"] = json!("no_progress: the goal loop is stopping");
    let mut then = detail(Some(1));
    then["summary"]["statusReason"] =
        json!("provider_error: the model provider stopped the run before Cline finished");
    let plane = Arc::new(Plane {
        later_detail: Some(then),
        ..Arc::into_inner(Plane::staged(first, events, early, 4)).unwrap()
    });
    let opts = WatchOptions {
        interval: Duration::from_millis(20),
        json: false,
        download_dir: None,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let done = ham::watch::watch_settled(
        &api(&plane),
        RUN,
        &opts,
        Duration::from_millis(500),
        &mut out,
        &mut err,
    )
    .await
    .unwrap();
    let out = String::from_utf8(out).unwrap();
    let stalled_lines: Vec<&str> = out
        .lines()
        .filter(|l| l.starts_with(&format!("run {RUN} stalled ")))
        .collect();
    assert!(!stalled_lines.is_empty(), "{out}");
    for l in &stalled_lines {
        assert!(
            l.contains("provider stopped it"),
            "the reason of the stall: {l}\n{out}"
        );
    }
    assert!(out.contains("Goal loop stopped by the harness:"), "{out}");
    assert!(out.contains("--attach '<file>'"), "{out}");
    assert!(
        done.view
            .status_reason
            .as_deref()
            .is_some_and(|r| r.starts_with("provider_error:")),
        "{:?}",
        done.view.status_reason
    );
}

/// The read for the card fills the reason the loop has none of yet: the view of a run that is not yet due for the reason read shows the
/// reason that read found.
#[tokio::test]
async fn i1470_the_early_read_for_the_card_fills_a_reason_the_follow_has_none_of() {
    let text = "The harness ended the run: 5 rounds in a row changed no file.";
    // The run never stalls in its delivery in this follow (it ends cleared), so no reason read is ever due.
    let mut events = braked("no-progress", text);
    events.push(event(
        4,
        "goal.status",
        false,
        json!({"status": "cleared", "phase": "delivering"}),
    ));
    let mut d = detail(Some(1));
    d["summary"]["statusReason"] = json!("no_progress: the goal loop stopped it");
    let plane = Plane::staged(d, events, 3, 4);
    let opts = WatchOptions {
        interval: Duration::from_millis(20),
        json: true,
        download_dir: None,
    };
    let (mut out, mut err) = (Vec::new(), Vec::new());
    ham::watch::watch_settled(
        &api(&plane),
        RUN,
        &opts,
        Duration::from_millis(300),
        &mut out,
        &mut err,
    )
    .await
    .unwrap();
    let out = String::from_utf8(out).unwrap();
    let first: Value = serde_json::from_str(out.lines().next().unwrap()).unwrap();
    assert_eq!(first["run"]["status"], "active", "{out}");
    assert_eq!(
        first["run"]["statusReason"],
        json!("no_progress: the goal loop stopped it"),
        "{out}"
    );
}
