//! Issue 1271: the filter of the Runs screen with two backends. The list is read from every backend at once (`Api::read_runs_indexed` over
//! `ham::backends::Backends`), and the filter (`/` and words) narrows the rows the app holds, so a match in either account shows, each row
//! with its backend in the BACKEND column, and typing the words asks no backend anything.
#![allow(clippy::unwrap_used)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::api::Api;
use ham::backends::{Backends, BoxBuild, BuildFailure};
use ham::http::{ControlPlane, Response, TransportError};
use ham::tui::{App, DirectSettings, Msg, OwnerLookup, Screen};
use ham_core::backends::BackendDef;
use ham_core::runfilter::Refresh;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const W1: &str = "01M9A0000000000000000000W1";
const W2: &str = "01M9A0000000000000000000W2";
const S1: &str = "01M9A0000000000000000000S1";
const S2: &str = "01M9A0000000000000000000S2";

type Log = Arc<Mutex<Vec<String>>>;

/// One stand-in stage: its own rows for `GET /v1/runs`, and every call it was asked.
struct Stage {
    rows: serde_json::Value,
    log: Log,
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
        let mut headers = BTreeMap::new();
        headers.insert("x-hamh-backend-version".to_string(), "5.62".to_string());
        let (status, body) = if path.starts_with("/v1/runs") && !path.starts_with("/v1/runs/") {
            (200, serde_json::json!({ "runs": self.rows }))
        } else {
            (
                404,
                serde_json::json!({"code": "not-found", "message": "no such run"}),
            )
        };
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

fn row(id: &str, repo: &str, at: &str, title: &str) -> serde_json::Value {
    serde_json::json!({"runId": id, "status": "complete", "phase": "green",
        "target": {"mode": "repo", "repo": format!("cc:{repo}")}, "createdAt": at,
        "ownerPrincipalArn": "arn:aws:sts::111122223333:assumed-role/A/b", "title": title})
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

async fn two_backends(work: &Log, spare: &Log) -> Arc<Backends<Stage>> {
    let mut planes: BTreeMap<String, Result<Stage, BuildFailure>> = BTreeMap::new();
    planes.insert(
        "work".into(),
        Ok(Stage {
            rows: serde_json::json!([
                row(
                    W2,
                    "calc-service",
                    "2026-12-09T10:00:08Z",
                    "add the percent helper"
                ),
                row(W1, "web-shop", "2026-12-09T10:00:02Z", "fix the basket"),
            ]),
            log: Arc::clone(work),
        }),
    );
    planes.insert(
        "spare".into(),
        Ok(Stage {
            rows: serde_json::json!([
                row(S2, "web-shop", "2026-12-09T10:00:06Z", "pay with a voucher"),
                row(
                    S1,
                    "calc-service",
                    "2026-12-09T10:00:04Z",
                    "round the totals"
                ),
            ]),
            log: Arc::clone(spare),
        }),
    );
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
    Arc::new(
        Backends::connect(
            vec![def("work"), def("spare")],
            Some("work".into()),
            factory,
        )
        .await
        .unwrap(),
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

fn line_of<'a>(text: &'a str, id: &str) -> &'a str {
    text.lines().find(|l| l.contains(id)).unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_tui_runs_filter_shows_the_matching_rows_of_both_backends() {
    let (work, spare): (Log, Log) = (Arc::default(), Arc::default());
    let plane = two_backends(&work, &spare).await;
    let api = Api::new(Arc::clone(&plane));
    // The list as the Runs screen reads it: every backend at once, merged newest first.
    let read = api.read_runs_indexed(Refresh::Manual).await.unwrap();
    let mut app = App::new_direct(
        "nonce-1".into(),
        None,
        DirectSettings {
            no_rules: true,
            ..DirectSettings::default()
        },
    );
    let owner = Arc::clone(&plane);
    app.set_backends(
        OwnerLookup(Arc::new(move |id| owner.backend_of(id))),
        Some("work".into()),
    );
    app.update(Msg::RunsIndexed(Ok(read)));
    app.update(Msg::Backends(plane.backend_view()));
    assert_eq!(app.screen(), Screen::Runs);
    let asked = (work.lock().unwrap().len(), spare.lock().unwrap().len());
    let text = screen(&app, 140, 30);
    for id in [W1, W2, S1, S2] {
        assert!(text.contains(id), "every backend's rows are listed: {text}");
    }
    // `/` opens the filter line; the words narrow the rows held, from both backends.
    for c in "/calc".chars() {
        let effects = app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        assert!(effects.is_empty(), "{c:?} asked for {effects:?}");
    }
    let text = screen(&app, 140, 30);
    assert!(text.contains(W2) && text.contains(S1), "{text}");
    assert!(!text.contains(W1) && !text.contains(S2), "{text}");
    assert!(line_of(&text, W2).contains("work"), "{text}");
    assert!(line_of(&text, S1).contains("spare"), "{text}");
    // Newest first across the two accounts: W2 (10:00:08) above S1 (10:00:04).
    assert!(text.find(W2).unwrap() < text.find(S1).unwrap(), "{text}");
    // The words of a title match too, and the filter asked no backend for anything.
    for _ in 0.."calc".len() {
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
    }
    for c in "voucher".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    let text = screen(&app, 140, 30);
    assert!(text.contains(S2) && !text.contains(W2), "{text}");
    assert_eq!(
        (work.lock().unwrap().len(), spare.lock().unwrap().len()),
        asked,
        "the filter reads nothing: {:?} {:?}",
        work.lock().unwrap(),
        spare.lock().unwrap()
    );
}
