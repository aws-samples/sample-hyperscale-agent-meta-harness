//! The review of issue 1302 (one stage reached under two aliases), against in-process stand-in stages: a call about a run of such a stage
//! reaches it when the two newest pages read one after the other differ at their old end (a run started between the reads); the Runs
//! screen of the terminal app lists each run of such a stage once and names both aliases in its BACKEND column; and `ham resume --all
//! --dry-run` plans each such run once and names both aliases. Two stages stay two. Nothing leaves the process.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chatfx;

use chatfx::Clock;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::api::{Api, Retry};
use ham::backends::{Backends, BoxBuild, BuildFailure};
use ham::cli::{ExecContext, run_captured};
use ham::http::{ControlPlane, Response, TransportError};
use ham::tui::{App, DirectSettings, Msg, Screen, attach_backends};
use ham_core::backends::{BackendDef, Local};
use ham_core::command::parse;
use ham_core::config::Config;
use ham_core::runfilter::Refresh;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const ARN: &str = "arn:aws:sts::111122223333:assumed-role/A/b";

/// One stage: the pages it answers `GET /v1/runs` with, one for each list read in turn (the last one again after the end), each with
/// whether a next page follows, and every call it was asked (`<alias> <method> <path>`). Two aliases of one stage share one `Shared`.
struct Shared {
    pages: Vec<(Vec<Value>, bool)>,
    reads: usize,
    log: Vec<String>,
}

type Stage = Arc<Mutex<Shared>>;

fn stage(pages: Vec<(Vec<Value>, bool)>) -> Stage {
    Arc::new(Mutex::new(Shared {
        pages,
        reads: 0,
        log: Vec::new(),
    }))
}

/// The plane of one alias of a stage.
struct Plane {
    alias: String,
    stage: Stage,
}

fn held(s: &Shared, id: &str) -> Option<Value> {
    s.pages
        .iter()
        .flat_map(|(rows, _)| rows.iter())
        .find(|r| r["runId"] == id)
        .cloned()
}

impl ControlPlane for Plane {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let mut s = self.stage.lock().unwrap();
        s.log.push(format!("{} {method} {path}", self.alias));
        let route = path.split('?').next().unwrap_or_default().to_string();
        let parts: Vec<&str> = route.trim_start_matches("/v1/").split('/').collect();
        let missing = || (404, json!({"code": "not-found", "message": "no such run"}));
        let (status, body) = match (method, parts.as_slice()) {
            // A filtered read (`?q=<words>`) answers the rows whose id holds the words, on one page.
            ("GET", ["runs"]) if path.contains("q=") => {
                let q = path
                    .split("q=")
                    .nth(1)
                    .unwrap_or_default()
                    .split('&')
                    .next()
                    .unwrap_or_default();
                let rows: Vec<Value> = s
                    .pages
                    .iter()
                    .flat_map(|(rows, _)| rows.iter())
                    .filter(|r| r["runId"].as_str().is_some_and(|id| id.contains(q)))
                    .cloned()
                    .collect();
                (200, json!({ "runs": rows }))
            }
            ("GET", ["runs"]) => {
                let n = s.reads.min(s.pages.len() - 1);
                s.reads += 1;
                let (rows, more) = s.pages[n].clone();
                let mut page = json!({ "runs": rows });
                if more {
                    page["nextToken"] = json!(format!("page-{n}"));
                }
                (200, page)
            }
            ("GET", ["runs", id]) => match held(&s, id) {
                Some(row) => (
                    200,
                    json!({"summary": row, "tokensUsed": 0, "costUsd": 0.0}),
                ),
                None => missing(),
            },
            ("GET", ["runs", _, "events"]) => (200, json!({ "events": [] })),
            ("POST", ["runs", id, "cancel"]) if held(&s, id).is_some() => {
                (200, json!({"runId": id, "status": "active"}))
            }
            _ => missing(),
        };
        let mut headers = BTreeMap::new();
        headers.insert("x-hamh-backend-version".to_string(), "5.63".to_string());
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

fn def(alias: &str) -> BackendDef {
    BackendDef {
        alias: alias.into(),
        api_endpoint: Some(format!("https://{alias}.example/direct")),
        region: None,
        aws_profile: Some(alias.into()),
        customer_content: false,
    }
}

/// The set of backends `(alias, stage)`, in that order; two aliases that share a stage reach one stage under two addresses.
async fn plane(of: &[(&str, &Stage)]) -> Arc<Backends<Plane>> {
    let stages: BTreeMap<String, Stage> = of
        .iter()
        .map(|(a, s)| ((*a).to_string(), Arc::clone(s)))
        .collect();
    let factory = move |d: BackendDef| -> BoxBuild<Plane> {
        let r = match stages.get(&d.alias) {
            Some(s) => Ok(Plane {
                alias: d.alias.clone(),
                stage: Arc::clone(s),
            }),
            None => Err(BuildFailure {
                text: "not reachable here".into(),
                credentials: false,
            }),
        };
        Box::pin(async move { r })
    };
    let defs = of.iter().map(|(a, _)| def(a)).collect();
    Arc::new(Backends::connect(defs, None, factory).await.unwrap())
}

fn calls(s: &Stage) -> Vec<String> {
    s.lock().unwrap().log.clone()
}

fn posts(s: &Stage) -> Vec<String> {
    calls(s)
        .into_iter()
        .filter(|c| c.contains(" POST "))
        .collect()
}

const R1: &str = "01M9D0000000000000000000R1";
const R2: &str = "01M9D0000000000000000000R2";
const R3: &str = "01M9D0000000000000000000R3";
const R4: &str = "01M9D0000000000000000000R4";
const R5: &str = "01M9D0000000000000000000R5";
const R7: &str = "01M9D0000000000000000000R7";

/// Active rows of `ids`, each created at the second its id ends with.
fn rows(ids: &[&str]) -> Vec<Value> {
    ids.iter()
        .map(|id| {
            let n = id.chars().last().unwrap();
            json!({"runId": id, "status": "active", "phase": "green", "target": {"mode": "s3-only"},
                "createdAt": format!("2026-12-11T10:00:0{n}Z"), "ownerPrincipalArn": ARN})
        })
        .collect()
}

/// A busy stage under two aliases: the first newest page is R4 to R1 with a next page; a run starts (R5) before the second read, whose
/// newest page is R5 to R2. R1 is older than every run both pages name and only the first page reaches it. A cancel of R3 reaches the
/// stage through `work`; the base refused it as ambiguous (`run <id> is found in more than one backend (work, spare)`).
#[tokio::test]
async fn d1302fix_a_run_started_between_the_two_newest_pages_leaves_one_stage_one_stage() {
    let busy = stage(vec![
        (rows(&[R4, R3, R2, R1]), true),
        (rows(&[R5, R4, R3, R2]), true),
    ]);
    let b = plane(&[("work", &busy), ("spare", &busy)]).await;
    let answer = b
        .call("POST", &format!("/v1/runs/{R3}/cancel"), &[], Vec::new())
        .await;
    assert!(
        answer.as_ref().is_ok_and(|r| r.status == 200),
        "{answer:?} {:?}",
        calls(&busy)
    );
    assert_eq!(
        posts(&busy),
        [format!("work POST /v1/runs/{R3}/cancel")],
        "{:?}",
        calls(&busy)
    );

    // Guard, green on the base too: two stages whose newest pages hold one id (R7) and, inside the part both pages reach, an older run of
    // one of them only (R5 of lab) stay two: the cancel is refused and nothing that changes a run is sent.
    let work = stage(vec![(rows(&[R7, R2]), true)]);
    let lab = stage(vec![(rows(&[R7, R5]), true)]);
    let b = plane(&[("work", &work), ("lab", &lab)]).await;
    let e = b
        .call("POST", &format!("/v1/runs/{R7}/cancel"), &[], Vec::new())
        .await
        .err()
        .unwrap();
    assert!(
        matches!(e, TransportError::Local(Local::Ambiguous { .. })),
        "{e:?}"
    );
    assert!(posts(&work).is_empty() && posts(&lab).is_empty());
}

/// A filtered list read names a part of a list and says nothing about the rest, so it never makes a list whole: after the two newest pages
/// of the busy stage and a filtered read of `spare` with no page after it, a cancel of R3 still reaches the stage through `work`.
#[tokio::test]
async fn d1302fix_a_filtered_list_read_leaves_a_list_cut_short() {
    let busy = stage(vec![
        (rows(&[R4, R3, R2, R1]), true),
        (rows(&[R5, R4, R3, R2]), true),
    ]);
    let b = plane(&[("work", &busy), ("spare", &busy)]).await;
    for alias in ["work", "spare"] {
        b.call_on(Some(alias), "GET", "/v1/runs", &[], Vec::new())
            .await
            .unwrap();
    }
    let filtered = b
        .call_on(Some("spare"), "GET", "/v1/runs?q=R5", &[], Vec::new())
        .await
        .unwrap();
    assert_eq!(filtered.status, 200);
    let answer = b
        .call("POST", &format!("/v1/runs/{R3}/cancel"), &[], Vec::new())
        .await;
    assert!(
        answer.as_ref().is_ok_and(|r| r.status == 200),
        "{answer:?} {:?}",
        calls(&busy)
    );
    assert_eq!(posts(&busy), [format!("work POST /v1/runs/{R3}/cancel")]);
}

fn app() -> App {
    App::new_direct(
        "nonce-1".into(),
        None,
        DirectSettings {
            no_rules: true,
            ..DirectSettings::default()
        },
    )
}

fn screen(app: &App, w: u16, h: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    let mut out = String::new();
    for y in 0..h {
        for x in 0..w {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

fn lines_with<'a>(text: &'a str, id: &str) -> Vec<&'a str> {
    text.lines().filter(|l| l.contains(id)).collect()
}

/// The base drew every shared run twice with `?`.
#[tokio::test]
async fn d1302fix_the_runs_screen_lists_a_run_of_two_aliases_once_naming_both() {
    let shared = stage(vec![(rows(&[R4, R2]), false)]);
    let other = stage(vec![(rows(&[R3]), false)]);
    let p = plane(&[("work", &shared), ("spare", &shared), ("other", &other)]).await;
    let api = Api::new(Arc::clone(&p));
    let mut app = app();
    attach_backends(&mut app, &p, Some("work".into()));
    let read = api.read_runs_indexed(Refresh::Manual).await.unwrap();
    app.update(Msg::RunsIndexed(Ok(read)));
    app.update(Msg::Backends(p.backend_view()));
    assert_eq!(app.screen(), Screen::Runs);
    let text = screen(&app, 160, 30);
    for id in [R4, R2] {
        let lines = lines_with(&text, id);
        assert_eq!(lines.len(), 1, "{id} once: {text}");
        assert!(lines[0].contains("work,spare"), "{text}");
    }
    let lines = lines_with(&text, R3);
    assert_eq!(lines.len(), 1, "{text}");
    assert!(
        lines[0].contains("other") && !lines[0].contains('?'),
        "{text}"
    );
}

/// The timer's read of the Runs screen reads the newest page of each alias; a run that starts between the two reads leaves pages that differ
/// at their old end, and each run is still one row naming both aliases.
#[tokio::test]
async fn d1302fix_the_timer_read_of_two_aliases_of_a_busy_stage_lists_each_run_once() {
    let busy = stage(vec![
        (rows(&[R4, R3, R2, R1]), true),
        (rows(&[R5, R4, R3, R2]), true),
    ]);
    let p = plane(&[("work", &busy), ("spare", &busy)]).await;
    let api = Api::new(Arc::clone(&p));
    let mut app = app();
    attach_backends(&mut app, &p, Some("work".into()));
    let read = api.read_runs_indexed(Refresh::Timer).await.unwrap();
    app.update(Msg::RunsIndexed(Ok(read)));
    app.update(Msg::Backends(p.backend_view()));
    let text = screen(&app, 160, 30);
    for id in [R4, R3] {
        let lines = lines_with(&text, id);
        assert_eq!(lines.len(), 1, "{id} once: {text}");
        assert!(lines[0].contains("work,spare"), "{text}");
    }
}

/// The open box (`Ctrl-O`) over the held runs of two aliases of one stage: one row for each run, ending with both aliases, as the BACKEND
/// column names them. The base listed each such run twice, with no alias.
#[tokio::test]
async fn d1302fix_the_open_box_lists_a_run_of_two_aliases_once_naming_both() {
    let shared = stage(vec![(rows(&[R4, R2]), false)]);
    let p = plane(&[("work", &shared), ("spare", &shared)]).await;
    let api = Api::new(Arc::clone(&p));
    let mut app = app();
    attach_backends(&mut app, &p, Some("work".into()));
    let read = api.read_runs_indexed(Refresh::Manual).await.unwrap();
    app.update(Msg::RunsIndexed(Ok(read)));
    app.update(Msg::Backends(p.backend_view()));
    let mut clock = Clock::new();
    let at = clock.after(300);
    app.handle_key_at(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::CONTROL), at);
    let text = screen(&app, 160, 30);
    assert!(text.contains("Open anything"), "{text}");
    for id in [R4, R2] {
        let lines = lines_with(&text, id);
        assert_eq!(lines.len(), 1, "{id} once: {text}");
        assert!(lines[0].contains("work,spare"), "{text}");
    }
}

fn paused(id: &str, mode: &str, at: &str) -> Value {
    json!({"runId": id, "status": "paused", "phase": "green", "target": {"mode": "s3-only"},
        "createdAt": at, "ownerPrincipalArn": ARN, "resumeMode": mode,
        "statusReason": "total_time: the run used the total time it was given", "session": 2})
}

/// `ham resume --all --dry-run <extra>` through the set of backends `of`: the exit code and standard output.
async fn dry_run(of: &[(&str, &Stage)], extra: &[&str]) -> (i32, String) {
    let p = plane(of).await;
    let api = Api::new(p).with_retry(Retry {
        attempts: 1,
        base: Duration::from_millis(1),
    });
    let mut argv: Vec<String> = ["resume", "--all", "--dry-run"]
        .iter()
        .map(ToString::to_string)
        .collect();
    argv.extend(extra.iter().map(ToString::to_string));
    let invocation = parse(&argv).unwrap();
    let env = |_: &str| None;
    let downloads = std::env::temp_dir();
    let out = run_captured(
        &invocation,
        &ExecContext {
            api: &api,
            cfg: &Config::default(),
            downloads: &downloads,
            chunk: 16 << 20,
            env: &env,
            stdin: None,
        },
    )
    .await;
    (out.code, out.stdout_text())
}

/// The dry run over two aliases of one stage plans each of its runs once and names both aliases (`on work,spare`), and `--json` gives each
/// object `backend` (the first alias) and `aliases`; nothing is started. The base planned every such run twice, `(its backend is not
/// known)`.
#[tokio::test]
async fn d1302fix_the_resume_dry_run_plans_a_run_of_two_aliases_once_naming_both() {
    let pages = || {
        vec![(
            vec![
                paused(R4, "follow_up", "2026-12-11T10:00:04Z"),
                paused(R2, "none", "2026-12-11T10:00:02Z"),
            ],
            false,
        )]
    };
    let shared = stage(pages());
    let (code, out) = dry_run(&[("work", &shared), ("spare", &shared)], &[]).await;
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        out,
        format!(
            "run {R4} on work,spare: would start a follow-up run, a new run billed like any run\n\
             run {R2} on work,spare: skipped: nothing was delivered to continue from\n"
        )
    );
    assert!(posts(&shared).is_empty(), "a dry run starts nothing");
    let shared = stage(pages());
    let (code, out) = dry_run(&[("work", &shared), ("spare", &shared)], &["--json"]).await;
    assert_eq!(code, 0, "{out}");
    let objects: Vec<Value> = out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let reason = "nothing was delivered to continue from";
    assert_eq!(
        objects,
        [
            json!({"runId": R4, "result": "would-resume", "mode": "follow_up", "backend": "work",
                "aliases": ["work", "spare"]}),
            json!({"runId": R2, "result": "skipped", "reason": reason, "backend": "work",
                "aliases": ["work", "spare"]}),
        ],
        "{out}"
    );
    assert!(posts(&shared).is_empty(), "a dry run starts nothing");
}
