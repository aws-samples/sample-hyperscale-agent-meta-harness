//! Issue 1400: `--allow-attached-secrets` in the terminal app and against a stage of an older release. The Options box takes the flag as
//! the command line does and its list of what it takes names it. A stage that predates the member `allowAttachedSecrets` (protocol 1.90.0)
//! refuses the whole request: its strict request type answers `400 bad-request` with the fixed phrase "the body has a member this API does
//! not know (line 1, column N)". `ham` finds the member at that place in the body it sent and says in one sentence that the stage predates
//! the option and names `ham update`. The request is not sent again without the member: such a stage has no scan of the attached files.
//!
//! The older stage here reads the body as the stage would: it parses the bytes with the strict request type after the member's name is
//! replaced by a name of the same length that the type does not know.
#![allow(clippy::unwrap_used)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::api::{Api, ApiError, predates_allow_attached_secrets_words};
use ham::http::{ControlPlane, Response, TransportError};
use ham::start::start_direct;
use ham::tui::{App, DirectSettings, Effect, Screen};
use ham_core::command::{Command, DirectArgs, parse};
use ham_core::config::parse_config;
use ham_core::request::{DirectInputs, resolve_run_settings};
use harness_protocol::api::v1::StartDirectRunRequest;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const RUN: &str = "01K6A0000000000000000000T5";
const FLAG: &str = "--allow-attached-secrets";
const MEMBER: &str = "\"allowAttachedSecrets\"";
/// A name of the same length that the request type does not know: the stand-in for "a member this stage does not know yet".
const UNKNOWN: &str = "\"allowAttachedSecretZ\"";
const PHRASE: &str = "the body has a member this API does not know";
/// The default model, which the form opens on.
const OPUS: &str = "us.anthropic.claude-opus-5-5";

struct Stage {
    calls: Mutex<Vec<Vec<u8>>>,
}

impl Stage {
    fn older() -> Arc<Stage> {
        Arc::new(Stage {
            calls: Mutex::new(Vec::new()),
        })
    }

    fn bodies(&self) -> Vec<Value> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|b| serde_json::from_slice(b).unwrap())
            .collect()
    }

    fn as_the_older_type_reads_it(body: &[u8]) -> (u16, String) {
        let text = String::from_utf8(body.to_vec())
            .unwrap()
            .replace(MEMBER, UNKNOWN);
        match serde_json::from_str::<StartDirectRunRequest>(&text) {
            Ok(_) => (201, json!({"runId": RUN, "status": "active"}).to_string()),
            Err(e) => {
                assert!(
                    e.to_string()
                        .starts_with("unknown field `allowAttachedSecretZ`"),
                    "the stand-in refuses the one member only: {e}"
                );
                (
                    400,
                    json!({
                        "code": "bad-request",
                        "message": format!("StartDirectRunRequest: {PHRASE} (line {}, column {})", e.line(), e.column()),
                    })
                    .to_string(),
                )
            }
        }
    }
}

impl ControlPlane for Stage {
    async fn call(
        &self,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let (status, answer) = Stage::as_the_older_type_reads_it(&body);
        self.calls.lock().unwrap().push(body);
        Ok(Response {
            status,
            headers: BTreeMap::new(),
            body: answer.into_bytes(),
        })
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

/// The request `ham` builds for a start with `extra`, through the one function that resolves a run.
fn request(extra: &[&str]) -> StartDirectRunRequest {
    let mut words = vec![
        "Add percent_change(a, b) with tests",
        "--s3-only",
        "--direct",
    ];
    words.extend_from_slice(extra);
    let Command::StartDirect(args) = parse(&words)
        .unwrap_or_else(|e| panic!("TRIGGER: {words:?} is refused: {e}"))
        .command
    else {
        panic!("not a start");
    };
    let cfg = parse_config("configVersion = 1\n").unwrap();
    let run = resolve_run_settings(&cfg, &|_| None, &args, false).unwrap();
    run.request(DirectInputs::default()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1400_a_stage_that_predates_the_member_names_ham_update_and_is_not_asked_again() {
    let stage = Stage::older();
    let api = Api::new(stage.clone());
    let e = start_direct(&api, &request(&[FLAG]), "n1")
        .await
        .unwrap_err();
    let bodies = stage.bodies();
    assert_eq!(
        bodies[0]["allowAttachedSecrets"],
        json!(true),
        "TRIGGER PRESENT: the request carried the member: {}",
        bodies[0]
    );
    assert_eq!(
        bodies.len(),
        1,
        "the request is not sent again without the member"
    );
    assert!(
        matches!(&e, ApiError::Http { status: 400, error } if error.code == "stage-predates-allow-attached-secrets"),
        "{e:?}"
    );
    let shown = e.to_string();
    assert!(
        shown.contains(&predates_allow_attached_secrets_words()),
        "{shown}"
    );
    assert!(
        !shown.contains("allowAttachedSecrets"),
        "the member's name is no word for the user: {shown}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1400_a_start_without_the_flag_starts_on_a_stage_that_predates_the_member() {
    let stage = Stage::older();
    let api = Api::new(stage.clone());
    let started = start_direct(&api, &request(&[]), "n1").await.unwrap();
    assert_eq!(started.run_id, RUN);
    assert!(stage.bodies()[0].get("allowAttachedSecrets").is_none());
}

#[test]
fn i1400_the_words_name_the_option_and_ham_update() {
    let words = predates_allow_attached_secrets_words();
    assert!(words.contains(FLAG), "{words}");
    assert!(words.contains("ham update"), "{words}");
    assert_eq!(words.matches(". ").count(), 0, "one sentence: {words}");
}

// ---- the Options box ---------------------------------------------------------------------------------------------------------------

fn press(app: &mut App, c: KeyCode) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(c, KeyModifiers::NONE))
}

fn type_text(app: &mut App, text: &str) {
    for ch in text.chars() {
        assert!(
            press(app, KeyCode::Char(ch)).is_empty(),
            "typing {ch:?} caused effects"
        );
    }
}

fn ctrl_s(app: &mut App) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
}

fn draw(app: &App, w: u16, h: u16) -> String {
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

/// The composer with the prompt `build x`, target `--s3-only`, and the focus on the Options box.
fn at_options() -> App {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    press(&mut app, KeyCode::Char('n'));
    assert_eq!(app.screen(), Screen::Composer);
    type_text(&mut app, "build x");
    press(&mut app, KeyCode::Tab); // Target
    press(&mut app, KeyCode::Right);
    press(&mut app, KeyCode::Right); // --s3-only
    press(&mut app, KeyCode::Tab); // Repository
    press(&mut app, KeyCode::Tab); // Base ref
    press(&mut app, KeyCode::Tab); // Options
    app
}

fn from_argv(options: &[&str]) -> DirectArgs {
    let mut argv: Vec<String> = ["--prompt", "build x", "--s3-only"]
        .iter()
        .map(ToString::to_string)
        .collect();
    argv.extend(options.iter().map(ToString::to_string));
    argv.extend(["--direct", "--model", OPUS].map(ToString::to_string));
    match parse(&argv)
        .unwrap_or_else(|e| panic!("TRIGGER: {argv:?} is refused: {e}"))
        .command
    {
        Command::StartDirect(args) => args,
        other => panic!("not a start: {other:?}"),
    }
}

#[test]
fn i1400_the_options_box_takes_the_flag_as_the_command_line_does() {
    let options = ["--attach", "notes.md", FLAG];
    let mut app = at_options();
    type_text(&mut app, &options.join(" "));
    let effects = ctrl_s(&mut app);
    let [Effect::SubmitDirect { args, .. }] = effects.as_slice() else {
        panic!(
            "TRIGGER: the box refused the flag; got {effects:?}; the screen is:\n{}",
            draw(&app, 200, 40)
        );
    };
    assert_eq!(args.clone(), from_argv(&options));
}

#[test]
fn i1400_a_stray_word_in_the_options_box_lists_the_flag() {
    let mut app = at_options();
    type_text(&mut app, "stray");
    assert!(ctrl_s(&mut app).is_empty());
    let text = draw(&app, 400, 40);
    assert!(text.contains(FLAG), "{FLAG} missing:\n{text}");
}
