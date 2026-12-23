//! Issue 1490, the last texts of AWS data review: `ham doctor` and the refusal of a start promise the switch to `aws_review` only for the modes
//! `ham` switches from (`ham_core::sharing::SWITCH_FROM`), and the question of the New run form can be read whole at 80x24 with two backends, also
//! when it is asked again and when `ham` cannot check the mode.
#![allow(clippy::unwrap_used)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::api::Api;
use ham::backends::{Backends, BoxBuild};
use ham::doctor::{Check, sharing_check_of};
use ham::http::{ControlPlane, Response, TransportError};
use ham::tui::{App, DirectSettings, Effect, Msg, SharingAsk, attach_backends};
use ham_core::backends::BackendDef;
use ham_core::command::{Command, DirectArgs, parse};
use ham_core::models::SharingRefusal;
use ham_core::sharing::{Read, SWITCH_FROM, Shown, Survey, ask_again_text, ask_text, plan};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::sync::Arc;

const FABLE: &str = "global.anthropic.claude-fable-5-2";
const OWNER: &str = "aws bedrock put-account-data-retention --region us-east-1 --mode aws_review";

fn doctor_line(mode: &str) -> Check {
    let r = Response {
        status: 200,
        body: format!(r#"{{"mode":"{mode}"}}"#).into_bytes(),
        ..Response::default()
    };
    sharing_check_of("us-east-1", true, Ok(&r))
}

#[test]
fn i1490d_doctor_promises_the_switch_only_for_a_mode_ham_switches_from() {
    for mode in ["none", "a_later_mode"] {
        let c = doctor_line(mode);
        assert!(c.warn, "{mode}: {}", c.detail);
        assert!(
            !c.detail.contains("ham switches it"),
            "{mode}: ham leaves this mode alone, so no switch is promised: {}",
            c.detail
        );
        assert!(c.detail.contains("ham leaves it"), "{mode}: {}", c.detail);
        assert!(c.detail.contains(OWNER), "{mode}: {}", c.detail);
        assert!(
            !c.detail.contains("PutAccountDataRetention"),
            "{mode}: {}",
            c.detail
        );
    }
    for mode in SWITCH_FROM {
        let c = doctor_line(mode);
        assert!(c.warn && c.detail.contains("ham switches it to aws_review"));
        assert!(c.detail.contains(OWNER), "{mode}: {}", c.detail);
    }
}

#[test]
fn i1490d_the_refusal_names_the_modes_ham_switches_from() {
    let text = SharingRefusal {
        id: FABLE.into(),
        name: "Claude Fable 5.2".into(),
    }
    .to_string();
    assert!(
        text.contains("ham switches the account's Bedrock data retention mode from default or inherit to aws_review"),
        "{text}"
    );
    assert!(
        !text.contains("when the mode does not let the model run"),
        "{text}"
    );
}

/// A backend that is never called: the form only needs two of them.
struct Silent;

impl ControlPlane for Silent {
    async fn call(
        &self,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        Err(TransportError::Refused("not used".into()))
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

fn def(alias: &str) -> BackendDef {
    BackendDef {
        alias: alias.into(),
        api_endpoint: Some(format!("https://{alias}.example/direct")),
        region: None,
        aws_profile: Some(alias.into()),
        customer_content: false,
    }
}

fn args() -> DirectArgs {
    let words = [
        "--prompt",
        "build x",
        "--s3-only",
        "--no-rules",
        "--direct",
        "--model",
        FABLE,
    ];
    match parse(&words).unwrap().command {
        Command::StartDirect(a) => a,
        other => panic!("not a start: {other:?}"),
    }
}

fn survey(read: Read) -> Survey {
    Survey {
        region: "us-east-1".into(),
        caller_arn: Some("arn:aws:sts::111122223333:assumed-role/Dev/someone".into()),
        stage_account: Some("111122223333".into()),
        read,
    }
}

/// The New run form (or, with `prompt_view`, the prompt view) of a client with two backends, with `question` on it.
async fn asked(question: &str, s: &Survey, prompt_view: bool) -> App {
    let build = |_: BackendDef| -> BoxBuild<Silent> { Box::pin(async { Ok(Silent) }) };
    let plane = Backends::connect(vec![def("work"), def("spare")], Some("work".into()), build)
        .await
        .unwrap();
    let api = Api::new(Arc::new(plane));
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    app.set_new_run_layout(if prompt_view {
        ham_core::config::NewRunLayout::Prompt
    } else {
        ham_core::config::NewRunLayout::Form
    });
    attach_backends(&mut app, api.plane(), Some("work".into()));
    app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
    app.update(Msg::SharingAsk(Box::new(SharingAsk {
        args: args(),
        nonce: "n-0".into(),
        backend: Some("work".into()),
        model: "Claude Fable 5.2".into(),
        id: FABLE.into(),
        question: question.into(),
        shown: Shown::of(s),
    })));
    app
}

fn rows(app: &App) -> Vec<String> {
    let (w, h) = (80u16, 24u16);
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    (0..h)
        .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect())
        .collect()
}

/// The rows of text inside the question's box.
fn question_rows(app: &App) -> Vec<String> {
    rows(app)
        .into_iter()
        .skip_while(|r| !r.contains("AWS data review: y agrees"))
        .skip(1)
        .take_while(|r| r.starts_with('│'))
        .map(|r| r.trim_matches('│').trim().to_string())
        .collect()
}

fn press(app: &mut App, code: KeyCode) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(code, KeyModifiers::NONE))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1490d_the_whole_question_is_reachable_at_80x24_with_two_backends() {
    let switch = survey(Read::Mode("default".into()));
    let denied = survey(Read::Denied);
    let name = "Claude Fable 5.2";
    let cases = [
        (
            "asked again",
            ask_again_text(name, FABLE, &switch, &plan(&switch)),
            &switch,
        ),
        (
            "cannot check",
            ask_text(name, FABLE, &denied, &plan(&denied)),
            &denied,
        ),
        (
            "cannot check, asked again",
            ask_again_text(name, FABLE, &denied, &plan(&denied)),
            &denied,
        ),
        (
            "asked first",
            ask_text(name, FABLE, &switch, &plan(&switch)),
            &switch,
        ),
    ];
    for prompt_view in [false, true] {
        for (case, question, s) in &cases {
            let mut app = asked(question, s, prompt_view).await;
            let mut seen = question_rows(&app);
            assert!(!seen.is_empty(), "{case}:\n{}", rows(&app).join("\n"));
            // Down moves one row at a time; a question that fits does not move.
            for _ in 0..12 {
                assert!(press(&mut app, KeyCode::Down).is_empty());
                let now = question_rows(&app);
                if let Some(last) = now.last().filter(|l| Some(*l) != seen.last()) {
                    seen.push(last.clone());
                }
            }
            let words = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
            assert_eq!(
                words(&seen.join(" ")),
                words(question),
                "{case}, prompt view {prompt_view}: the question cannot be read to its end:\n{}",
                rows(&app).join("\n")
            );
            // The keys are on the screen at the end too, and Up and the page keys bring the first row back.
            let end = rows(&app).join("\n");
            assert!(end.contains("y agree") && end.contains("Esc"), "{end}");
            press(&mut app, KeyCode::PageUp);
            press(&mut app, KeyCode::PageUp);
            assert!(
                question.starts_with(question_rows(&app)[0].as_str()),
                "{case}: {:?}",
                question_rows(&app)
            );
        }
    }
}
