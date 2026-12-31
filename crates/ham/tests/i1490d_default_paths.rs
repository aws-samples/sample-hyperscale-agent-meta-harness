//! Issue 1490: every way `ham` names the model of a run that names none gives the same id. The start and the check of a start (the compiled `ham`
//! against the stand-in stage, the real control-api handler), `ham models --server`, `ham doctor` and the New run form of the terminal app: Claude
//! Opus 5.6 with the agreement to AWS data review, Claude Opus 5.5 without it. The line that names the setting is said on a terminal alone, and work
//! that exists keeps its model: a follow-up runs on the engine and the model of the run it continues.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chatfx;
#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::api::Api;
use ham::http::{ControlPlane, Response, TransportError};
use ham::tui::ext::{Done, Job, perform_with_env};
use ham::tui::{App, DirectSettings, Effect, Msg};
use ham_core::config::{Config, parse_config};
use ham_core::models::ModelList;
use harness_protocol::common::Engine;
use harness_protocol::store::s3;
use home::{Home, ham, ham_env, home, text};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::process::Output;
use std::sync::{Arc, Mutex};
use support::Fake;

const OPUS: &str = "us.anthropic.claude-opus-5-5";
const OPUS_56: &str = "us.anthropic.claude-opus-5-6";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const GLM: &str = "us.zai.glm-5.3";
const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
const LINE: &str = "This run uses Claude Opus 5.5. With AWS data review on, runs without a model use Claude Opus 5.6: ham config set run.provider_sharing on";

fn write(h: &Home, extra: &str) {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(h.config.join("ham/config.toml"))
        .unwrap();
    writeln!(f, "{extra}").unwrap();
}

fn said(o: &Output) -> String {
    format!(
        "exit {:?}\n{}\n{}",
        o.status.code(),
        text(&o.stdout),
        text(&o.stderr)
    )
}

fn run_of(o: &Output) -> String {
    let line: Value = serde_json::from_str(text(&o.stdout).lines().next().unwrap_or_default())
        .unwrap_or_else(|_| panic!("{}", said(o)));
    line["runId"]
        .as_str()
        .unwrap_or_else(|| panic!("{}", said(o)))
        .to_string()
}

fn body_of(seen: &[support::Seen]) -> Value {
    serde_json::from_slice(&seen.last().unwrap().body).unwrap()
}

const START: [&str; 5] = [
    "build x",
    "--s3-only",
    "--direct",
    "--no-rules",
    "--no-skills",
];

// ---- one id everywhere --------------------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1490d_the_start_the_check_the_models_and_doctor_name_the_same_model() {
    for (agrees, engine, want, source) in [
        (false, "cline", OPUS, "built-in default"),
        (true, "cline", OPUS_56, "default with AWS data review"),
        (false, "opencode", OPUS, "built-in default"),
        (true, "opencode", OPUS_56, "default with AWS data review"),
    ] {
        let at = format!("{engine}, agrees {agrees}");
        let fake = Fake::start_with(true).await;
        let h = home(&fake, "i1490d-same");
        write(
            &h,
            &format!(
                "default_engine = \"{engine}\"\nconfigVersion = 1\n[run]\nprovider_sharing = {agrees}"
            ),
        );
        let o = ham(&h, &[&START[..], &["--no-follow", "--json"]].concat()).await;
        let start: Value =
            serde_json::from_str(text(&o.stdout).trim()).unwrap_or_else(|_| panic!("{}", said(&o)));
        assert_eq!(start["model"], json!(want), "{at}: {}", said(&o));
        assert_eq!(start["modelSource"], json!(source), "{at}");
        let sent = body_of(&fake.mem.posts("/v1/direct/runs"));
        assert_eq!(sent["model"], json!(want), "{at}");
        assert_eq!(
            sent.get("providerSharing"),
            agrees.then_some(&json!(true)),
            "{at}"
        );
        let o = ham(&h, &[&START[..], &["--check"]].concat()).await;
        let checks = fake.mem.posts("/v1/direct/runs/check");
        assert!(!checks.is_empty(), "{at}: {}", said(&o));
        assert_eq!(
            body_of(&checks)["model"],
            json!(want),
            "{at}: the preview of the request"
        );
        let o = ham(&h, &["models", "--server", "--json"]).await;
        let v: Value =
            serde_json::from_str(text(&o.stdout).trim()).unwrap_or_else(|_| panic!("{}", said(&o)));
        assert_eq!(v["selected"], json!({"id": want, "source": source}), "{at}");
        assert_eq!(
            v["default"],
            json!(OPUS),
            "{at}: the served default is one every run may start"
        );
        let o = ham(&h, &["doctor", "--json"]).await;
        let v: Value =
            serde_json::from_str(text(&o.stdout).trim()).unwrap_or_else(|_| panic!("{}", said(&o)));
        let line = v["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "default-model");
        let line = line.unwrap_or_else(|| panic!("{at}: doctor has no default-model line: {v}"));
        assert_eq!(line["level"], json!("pass"), "{at}: {line}");
        let detail = line["detail"].as_str().unwrap();
        assert!(
            detail.contains(want) && detail.contains(source),
            "{at}: {detail}"
        );
        // Looking never starts, asks or switches anything.
        assert_eq!(fake.mem.posts("/v1/direct/runs").len(), 1, "{at}");
    }
}

/// A stage that serves `list` (`None`: the read fails) and answers a start; it keeps every start it was sent.
struct Stage {
    list: Option<ModelList>,
    starts: Mutex<Vec<Value>>,
    reads: Mutex<usize>,
}

impl ControlPlane for Stage {
    async fn call(
        &self,
        method: &str,
        _path: &str,
        _headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let (status, body) = if method == "GET" {
            *self.reads.lock().unwrap() += 1;
            match &self.list {
                Some(l) => (200, serde_json::to_vec(l).unwrap()),
                None => (403, br#"{"code":"forbidden","message":"no"}"#.to_vec()),
            }
        } else {
            self.starts
                .lock()
                .unwrap()
                .push(serde_json::from_slice(&body).unwrap());
            (
                201,
                json!({"runId": "01M5A2R7K3C9XJ4D8E6FNEWRUN", "status": "active"})
                    .to_string()
                    .into_bytes(),
            )
        };
        Ok(Response {
            status,
            headers: BTreeMap::new(),
            body,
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

fn stage(list: Option<ModelList>) -> Arc<Stage> {
    Arc::new(Stage {
        list,
        starts: Mutex::default(),
        reads: Mutex::default(),
    })
}

fn cfg(engine: &str, agrees: bool) -> Config {
    parse_config(&format!(
        "default_engine = \"{engine}\"\nconfigVersion = 1\n[run]\nprompt_help = false\nprovider_sharing = {agrees}\n"
    ))
    .unwrap()
}

/// The New run form as `ham` opens it on `list` with `cfg`: the settings applied and the stage's choices read as `cli` does.
async fn form(list: Option<ModelList>, cfg: &Config) -> App {
    let none = |_: &str| None;
    let mut app = App::new_direct(
        "nonce-1".into(),
        Some("cc:hamh-e2e-python-calc".into()),
        DirectSettings {
            no_rules: true,
            prefs: ham::config_cmd::model_prefs(&none, cfg),
            ..DirectSettings::default()
        },
    );
    app.set_default_engine(cfg.default_engine.as_deref());
    ham::cli::apply_ui_settings(&mut app, &none, cfg);
    let (models, engine) =
        ham::cli::stage_choices_for_tui(&Api::new(stage(list)), cfg, &none).await;
    app.set_stage_engine(engine);
    app.set_stage_models(models);
    app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
    app
}

fn served(cline: Option<&str>, opencode: Option<&str>) -> Option<ModelList> {
    Some(control_api::direct_models::stage_list_of(
        cline, None, opencode,
    ))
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

fn flat(app: &App, w: u16, h: u16) -> String {
    screen(app, w, h)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn typed(app: &mut App, words: &str) {
    app.handle_paste(words.to_string());
}

fn submitted(app: &mut App) -> (Option<String>, Option<bool>) {
    for c in "build x".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }
    let effects = app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    match effects.as_slice() {
        [Effect::SubmitDirect { args, .. }] => (args.model.clone(), args.provider_sharing),
        other => panic!("{other:?}\n{}", screen(app, 120, 40)),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1490d_the_form_opens_on_and_starts_the_same_model() {
    for engine in ["cline", "opencode"] {
        for (agrees, list, want) in [
            (false, served(None, None), OPUS),
            (true, served(None, None), OPUS_56),
            (
                true,
                served(Some(GLM), Some(SONNET)),
                if engine == "cline" { GLM } else { SONNET },
            ),
            (true, served(Some(OPUS), Some(OPUS)), OPUS),
            (true, None, OPUS),
            (false, None, OPUS),
        ] {
            let mut app = form(list, &cfg(engine, agrees)).await;
            let at = format!("{engine}, agrees {agrees}");
            assert_eq!(app.chosen_model(), Some(want), "{at}");
            assert_eq!(
                submitted(&mut app).0.as_deref(),
                Some(want),
                "{at}: the start is on the model shown"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1490d_the_options_box_of_the_form_is_an_agreement_too() {
    // The Options box follows the Prompt, Target, Repo and Base boxes.
    let to_options = |app: &mut App| {
        for _ in 0..4 {
            app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        }
    };
    let mut app = form(served(None, None), &cfg("cline", false)).await;
    to_options(&mut app);
    typed(&mut app, "--provider-sharing on");
    assert_eq!(
        app.chosen_model(),
        Some(OPUS_56),
        "{}",
        screen(&app, 120, 40)
    );
    let mut app = form(served(None, None), &cfg("cline", true)).await;
    to_options(&mut app);
    typed(&mut app, "--provider-sharing off");
    assert_eq!(app.chosen_model(), Some(OPUS), "{}", screen(&app, 120, 40));
}

/// The agreement taken back moves the form back: Ctrl-C empties the Options box, and a change of `run.provider_sharing` on the Settings screen
/// reaches the form that is open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1490d_the_form_follows_the_agreement_when_it_goes_and_when_the_setting_changes() {
    let mut app = form(served(None, None), &cfg("cline", false)).await;
    for _ in 0..4 {
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    }
    typed(&mut app, "--provider-sharing on");
    assert_eq!(app.chosen_model(), Some(OPUS_56));
    app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
    assert_eq!(app.chosen_model(), Some(OPUS), "{}", screen(&app, 120, 40));
    app.set_review_choice(true, Vec::new());
    assert_eq!(
        app.chosen_model(),
        Some(OPUS_56),
        "{}",
        screen(&app, 120, 40)
    );
    app.set_review_choice(false, Vec::new());
    assert_eq!(app.chosen_model(), Some(OPUS), "{}", screen(&app, 120, 40));
}

// ---- the line -----------------------------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1490d_the_form_says_the_line_beside_the_default_model_and_nowhere_else() {
    for (w, h) in [(80, 24), (120, 40)] {
        let mut app = form(served(None, None), &cfg("cline", false)).await;
        assert!(
            flat(&app, w, h).contains(LINE),
            "{w}x{h}:\n{}",
            screen(&app, w, h)
        );
        // A model picked by hand is no default: the line goes.
        for _ in 0..5 {
            app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_ne!(app.chosen_model(), Some(OPUS), "{}", screen(&app, w, h));
        assert!(
            !flat(&app, w, h).contains("With AWS data review on"),
            "{}",
            screen(&app, w, h)
        );
    }
    for (why, list, agrees) in [
        ("the run agrees", served(None, None), true),
        ("the operator chose", served(Some(OPUS), None), false),
        ("the list was not read", None, false),
    ] {
        let app = form(list, &cfg("cline", agrees)).await;
        assert!(
            !flat(&app, 120, 40).contains("With AWS data review on"),
            "{why}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1490d_a_start_whose_standard_error_is_no_terminal_says_no_line() {
    let fake = Fake::start_with(true).await;
    let h = home(&fake, "i1490d-no-tty");
    for extra in [&["--no-follow"][..], &["--no-follow", "--json"]] {
        let o = ham(&h, &[&START[..], extra].concat()).await;
        let all = said(&o);
        assert!(!all.contains("With AWS data review on"), "{all}");
    }
    assert_eq!(
        body_of(&fake.mem.posts("/v1/direct/runs"))["model"],
        json!(OPUS)
    );
}

// ---- work that exists keeps its model -----------------------------------------------------------------------------------------------------

/// A run started on `model` and `engine`, finished with a delivered head.
async fn source(fake: &Fake, h: &Home, engine: &str, model: &str) -> String {
    let o = ham(
        h,
        &[
            &START[..],
            &[
                "--engine",
                engine,
                "--model",
                model,
                "--provider-sharing",
                "on",
                "--no-follow",
                "--json",
            ],
        ]
        .concat(),
    )
    .await;
    let run = run_of(&o);
    fake.mem.finish_run(&run);
    let mut b = format!("# v2 git bundle\n{HEAD} refs/heads/harness/{run}\n\nPACK").into_bytes();
    b.extend(std::iter::repeat_n(7u8, 2000));
    fake.mem.put_object(&s3::verified_bundle_key(&run), b);
    run
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1490d_ham_continue_keeps_the_engine_and_the_model_of_the_run_it_continues() {
    for (engine, model) in [("cline", SONNET), ("cline", OPUS_56), ("opencode", SONNET)] {
        let fake = Fake::start_with(false).await;
        let h = home(&fake, "i1490d-continue");
        // The settings now name another engine and another model, and the run agrees to AWS data review.
        let other = if engine == "cline" {
            "opencode"
        } else {
            "cline"
        };
        write(
            &h,
            &format!(
                "default_engine = \"{other}\"\nconfigVersion = 1\n[run]\nprovider_sharing = true"
            ),
        );
        let run = source(&fake, &h, engine, model).await;
        let line = [
            "continue",
            run.as_str(),
            "go on",
            "--no-rules",
            "--no-skills",
            "--no-follow",
            "--json",
        ];
        let o = ham_env(&h, &line, &[("HAMH_MODEL", "opus")]).await;
        let sent = fake.mem.stored_request_of(&run_of(&o));
        assert_eq!(sent["model"], json!(model), "{engine}: {}", said(&o));
        assert_eq!(
            sent.get("engine")
                .and_then(Value::as_str)
                .unwrap_or("cline"),
            engine,
            "{model}"
        );
        let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
        assert_eq!(v["modelSource"], json!("the run it continues"));
        // The line still decides when it names a model.
        let o = ham(&h, &[&line[..], &["--model", "opus"]].concat()).await;
        assert_eq!(
            fake.mem.stored_request_of(&run_of(&o))["model"],
            json!(OPUS),
            "{}",
            said(&o)
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1490d_a_follow_up_of_an_opus_5_6_run_without_the_agreement_is_refused_and_not_moved() {
    let fake = Fake::start_with(false).await;
    let h = home(&fake, "i1490d-refused");
    let run = source(&fake, &h, "cline", OPUS_56).await;
    let before = fake.mem.posts("/v1/direct/runs").len();
    let o = ham(
        &h,
        &[
            "continue",
            &run,
            "go on",
            "--no-rules",
            "--no-skills",
            "--no-follow",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    assert!(text(&o.stderr).contains("Claude Opus 5.6 (us.anthropic.claude-opus-5-6) needs AWS data review, and the setting is off"), "{}", said(&o));
    assert_eq!(
        fake.mem.posts("/v1/direct/runs").len(),
        before,
        "nothing was sent"
    );
}

/// The `default-model` line of `ham doctor` says what a start says: a default the start refuses (an operator's choice that needs AWS data review
/// while the setting is off, a default the approved list lacks) is a WARN with the refusal, and never a PASS that names the model.
#[test]
fn i1490d_doctor_warns_of_a_default_model_that_a_start_refuses() {
    let none = |_: &str| None;
    let line = |list: Option<ModelList>, words: &str| {
        let cfg = parse_config(&format!("configVersion = 1\n[run]\n{words}\n")).unwrap();
        let c = ham::doctor::default_model_check(&list.unwrap(), &none, &cfg);
        (c.warn, c.detail)
    };
    let (warn, detail) = line(served(Some(OPUS_56), None), "provider_sharing = false");
    assert!(warn, "the start refuses it: {detail}");
    assert!(
        detail.contains("needs AWS data review, and the setting is off"),
        "{detail}"
    );
    let approved = format!("allowed_models = \"{SONNET}\"");
    let (warn, detail) = line(served(None, None), &approved);
    assert!(warn, "the start refuses it: {detail}");
    assert!(
        detail.contains("approved model list") && detail.contains("ham config set default_model"),
        "{detail}"
    );
    // What a start takes stays a PASS.
    for (list, words) in [
        (served(Some(OPUS_56), None), "provider_sharing = true"),
        (served(None, None), "provider_sharing = false"),
    ] {
        let (warn, detail) = line(list, words);
        assert!(!warn, "{detail}");
    }
}

/// A follow-up whose source run names no model on the stage says so, and one onto an engine that does not list the model says so too: the settings
/// then choose, and never in silence.
#[test]
fn i1490d_a_follow_up_that_cannot_keep_the_model_says_so() {
    let (kept, line) = ham::cli::kept_model("R1", None, Some("cline"));
    assert_eq!(kept, None);
    let line = line.unwrap();
    assert!(
        line.contains("does not say which model run R1") && line.contains("--model"),
        "{line}"
    );
    let (kept, line) = ham::cli::kept_model("R1", Some(GLM.into()), Some("opencode"));
    assert_eq!(kept, None);
    let line = line.unwrap();
    assert!(
        line.contains("GLM 5.3") && line.contains("OpenCode does not list"),
        "{line}"
    );
    assert_eq!(
        ham::cli::kept_model("R1", Some(SONNET.into()), Some("opencode")),
        (Some(SONNET.to_string()), None)
    );
}

/// The model of the start that the follow-up of the terminal app sends for a finished run whose session ran on `model`.
async fn app_follow_up(model: &str, agrees: bool) -> Result<Value, String> {
    let mut events = serde_json::to_value(chatfx::finished_events()).unwrap();
    for e in events.as_array_mut().unwrap() {
        if e["type"] == "session.started" {
            e["payload"]["value"]["modelId"] = json!(model);
        }
    }
    let mut app = chatfx::ready(serde_json::from_value(events).unwrap());
    app.set_stage_models(ham_core::models::StageModels::of_list(
        &served(None, None).unwrap(),
    ));
    let mut clock = chatfx::Clock::new();
    chatfx::send(&mut app, &mut clock, "now add the docs");
    chatfx::enter(&mut app, &mut clock, 400);
    let effects = app.update(Msg::Ext(Done::FollowUpFound {
        run_id: chatfx::RUN.into(),
        result: Ok(None),
    }));
    let job: Job = chatfx::jobs(&effects)
        .into_iter()
        .find(|j| matches!(j, Job::StartFollowUp { .. } | Job::StartRepoFollowUp { .. }))
        .unwrap_or_else(|| panic!("{effects:?}"))
        .clone();
    let root = support::scratch("i1490d-app-follow");
    std::fs::create_dir_all(root.join("ham/rules")).unwrap();
    std::fs::write(root.join("ham/rules/10-tdd.md"), "Write the test first.\n").unwrap();
    std::fs::write(
        root.join("ham/config.toml"),
        format!("configVersion = 1\n[run]\nprovider_sharing = {agrees}\n"),
    )
    .unwrap();
    let dir = root.display().to_string();
    let env = move |k: &str| matches!(k, "XDG_CONFIG_HOME" | "HOME").then(|| dir.clone());
    let plane = stage(served(None, None));
    let Done::FollowUpStarted { result, .. } =
        perform_with_env(&Api::new(plane.clone()), job, &env).await
    else {
        panic!("no start")
    };
    result?;
    assert_eq!(*plane.reads.lock().unwrap(), 0, "a follow-up reads no list");
    let starts = plane.starts.lock().unwrap();
    Ok(starts[0].clone())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1490d_the_follow_up_of_the_app_keeps_the_model_of_the_run_on_screen() {
    for (model, agrees) in [
        (SONNET, true),
        (SONNET, false),
        (GLM, true),
        (OPUS_56, true),
    ] {
        let sent = app_follow_up(model, agrees).await.unwrap();
        assert_eq!(sent["model"], json!(model), "agrees {agrees}");
    }
    let e = app_follow_up(OPUS_56, false).await.unwrap_err();
    assert!(
        e.contains("needs AWS data review, and the setting is off"),
        "{e}"
    );
    assert_eq!(Engine::DEFAULT, Engine::CLINE);
}

// ---- what of the source run is read ---------------------------------------------------------------------------------------------------------

/// `--no-carry` and `--model` on the line do not say the engine: the run is read for it, so work on OpenCode goes on there. A line that names the
/// engine too decides alone, and nothing is read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1490d_ham_continue_with_a_model_and_no_carry_keeps_the_engine_of_the_run() {
    let fake = Fake::start_with(false).await;
    let h = home(&fake, "i1490d-engine");
    let run = source(&fake, &h, "opencode", OPUS).await;
    let line = [
        "continue",
        run.as_str(),
        "go on",
        "--s3-only",
        "--no-carry",
        "--model",
        "sonnet",
        "--no-rules",
        "--no-skills",
        "--no-follow",
        "--json",
    ];
    let reads = || {
        let path = format!("/v1/runs/{run}");
        let seen = fake.mem.seen();
        seen.iter()
            .filter(|s| s.method == "GET" && s.path == path)
            .count()
    };
    for (extra, engine, read) in [
        (&[][..], "opencode", 1),
        (&["--engine", "cline"][..], "cline", 0),
    ] {
        let before = reads();
        let o = ham(&h, &[&line[..], extra].concat()).await;
        let sent = fake.mem.stored_request_of(&run_of(&o));
        let on = sent.get("engine").and_then(Value::as_str);
        assert_eq!(on.unwrap_or("cline"), engine, "{extra:?}: {}", said(&o));
        assert_eq!(sent["model"], json!(SONNET), "{extra:?}");
        assert_eq!(reads() - before, read, "{extra:?}: {}", said(&o));
    }
}

/// A list that cannot be read is no run without a model: the start stops, says that the read failed and names `--model`, which needs no such read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1490d_ham_continue_stops_when_the_model_of_the_run_cannot_be_read() {
    let fake = Fake::start_with(false).await;
    let h = home(&fake, "i1490d-unread");
    let run = source(&fake, &h, "cline", SONNET).await;
    fake.faults
        .runs_refused
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let before = fake.mem.posts("/v1/direct/runs").len();
    let line = [
        "continue",
        run.as_str(),
        "go on",
        "--no-rules",
        "--no-skills",
        "--no-follow",
    ];
    let o = ham(&h, &line).await;
    let all = said(&o);
    assert_eq!(o.status.code(), Some(1), "{all}");
    assert_eq!(fake.mem.posts("/v1/direct/runs").len(), before, "{all}");
    for want in [
        "the list of runs may not be read",
        "could not read which model",
        "Nothing was started",
        "add --model <id|alias>",
    ] {
        assert!(all.contains(want), "{want:?}: {all}");
    }
    assert!(!all.contains("does not say which model"), "{all}");
    let o = ham(&h, &[&line[..], &["--model", "sonnet", "--json"]].concat()).await;
    assert_eq!(
        fake.mem.stored_request_of(&run_of(&o))["model"],
        json!(SONNET),
        "{}",
        said(&o)
    );
}

/// What stays (green before the change too): a run whose row names no model takes the default, with the line that says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1490d_ham_continue_of_a_run_without_a_model_on_record_takes_the_default_and_says_so() {
    let fake = Fake::start_with(false).await;
    let h = home(&fake, "i1490d-no-model");
    let run = source(&fake, &h, "cline", SONNET).await;
    fake.mem.inner.lock().unwrap().index.clear();
    let line = [
        "continue",
        run.as_str(),
        "go on",
        "--no-rules",
        "--no-skills",
        "--no-follow",
        "--json",
    ];
    let o = ham(&h, &line).await;
    assert_eq!(
        fake.mem.stored_request_of(&run_of(&o))["model"],
        json!(OPUS),
        "{}",
        said(&o)
    );
    assert!(
        text(&o.stderr).contains(&format!(
            "the stage does not say which model run {run} was started with"
        )),
        "{}",
        said(&o)
    );
}

/// A stage whose run list answers `pages` pages with no row of the run, each but the last with the token of the next.
struct Pages {
    pages: usize,
    reads: Mutex<usize>,
}

impl ControlPlane for Pages {
    async fn call(
        &self,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let mut n = self.reads.lock().unwrap();
        *n += 1;
        let mut page = json!({"runs": []});
        if *n < self.pages {
            page["nextToken"] = json!(format!("t{n}"));
        }
        Ok(Response {
            status: 200,
            headers: BTreeMap::new(),
            body: page.to_string().into_bytes(),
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

/// A list that goes on after the pages `ham` reads was not read to the run: that is no answer about its model. A list read to its end is one.
#[tokio::test]
async fn i1490d_a_run_list_that_goes_on_is_not_a_run_without_a_model() {
    for (pages, want) in [(9, "Err("), (3, "Ok(None)")] {
        let api = Api::new(Arc::new(Pages {
            pages,
            reads: Mutex::default(),
        }));
        // The debug text, so that this line reads every form of the answer.
        let said = format!("{:?}", ham::sharing::continued_model(&api, "R1").await);
        assert!(said.starts_with(want), "{pages} pages: {said}");
    }
}

// ---- the settings and the offline list name the default too ---------------------------------------------------------------------------------

/// `ham config show` names this build's default and says that a stage can offer another; a model the user set is that model, with no such note.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1490d_config_show_says_that_a_stage_can_offer_another_default() {
    const NOTE: &str = "a stage can offer another default model; ham models --server names it";
    let fake = Fake::start_with(false).await;
    for (agrees, name) in [(false, "Claude Opus 5.5"), (true, "Claude Opus 5.6")] {
        let h = home(&fake, "i1490d-show");
        write(
            &h,
            &format!("configVersion = 1\n[run]\nprovider_sharing = {agrees}"),
        );
        let o = ham(&h, &["config", "show"]).await;
        let shown = text(&o.stdout);
        let row = shown
            .lines()
            .find(|l| l.starts_with("default_model "))
            .unwrap();
        assert!(row.contains(name) && row.contains(" default "), "{row}");
        assert!(shown.contains(NOTE), "{shown}");
        let o = ham(&h, &["config", "show", "--json"]).await;
        let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
        let rows = v["settings"].as_array().unwrap();
        let row = rows.iter().find(|r| r["key"] == "default_model").unwrap();
        assert_eq!(row["value"], json!(name), "{row}");
        assert_eq!(row["note"], json!(NOTE), "{row}");
        assert_eq!(rows.iter().filter(|r| r.get("note").is_some()).count(), 1);
        let o = ham_env(&h, &["config", "show"], &[("HAMH_MODEL", "sonnet")]).await;
        assert!(!text(&o.stdout).contains(NOTE), "{}", said(&o));
    }
}

/// What stays (green before the change too): with the agreement on, `ham config get default_model` names both defaults, and `ham models`, which asks
/// no stage, puts the star on Claude Opus 5.6 and names the layer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1490d_config_get_and_the_offline_list_follow_the_agreement() {
    let fake = Fake::start_with(false).await;
    for (agrees, id, source) in [
        (false, OPUS, "built-in default"),
        (true, OPUS_56, "default with AWS data review"),
    ] {
        let h = home(&fake, "i1490d-offline");
        write(
            &h,
            &format!("configVersion = 1\n[run]\nprovider_sharing = {agrees}"),
        );
        let o = ham(&h, &["config", "get", "default_model"]).await;
        assert_eq!(o.status.code(), Some(1), "{}", said(&o));
        let note = text(&o.stderr);
        assert!(
            note.contains(&format!("the built-in default is {OPUS} (Claude Opus 5.5)")),
            "{note}"
        );
        assert_eq!(
            note.contains(&format!(
                "a run that names no model uses {OPUS_56} (Claude Opus 5.6) where the stage offers it"
            )),
            agrees,
            "{note}"
        );
        let o = ham(&h, &["models"]).await;
        let table = text(&o.stdout);
        let starred: Vec<&str> = table.lines().filter(|l| l.starts_with('*')).collect();
        assert_eq!(starred.len(), 1, "{table}");
        assert!(
            starred[0].contains(&format!(" {id} "))
                && starred[0].contains(&format!("next run ({source})")),
            "{starred:?}"
        );
        let o = ham(&h, &["models", "--json"]).await;
        let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
        assert_eq!(v["selected"], json!({"id": id, "source": source}));
    }
    assert!(fake.mem.seen().is_empty(), "no stage is asked");
}

/// Issue 524: one model has a Converse id on Cline and a Mantle id on Codex. A follow-up on the other of the two keeps the model, with no word that it is
/// not listed.
#[test]
fn i524_a_follow_up_between_cline_and_codex_keeps_a_model_both_list() {
    let mantle = "aws-mantle/openai.gpt-6.2-astra";
    let converse = "us.openai.gpt-6.2-astra";
    for (id, engine) in [(converse, "codex"), (mantle, "cline")] {
        assert_eq!(
            ham::cli::kept_model("R1", Some(id.into()), Some(engine)),
            (Some(id.to_string()), None),
            "{engine}"
        );
    }
    let codex = harness_protocol::common::Engine::new("codex").unwrap();
    let kept = ham_core::models::resolve_continued(codex, converse).unwrap();
    assert_eq!(kept.model.id, mantle);
    let (kept, line) = ham::cli::kept_model("R1", Some(GLM.into()), Some("codex"));
    assert_eq!(kept, None);
    assert!(line.unwrap().contains("which Codex does not list"));
}
