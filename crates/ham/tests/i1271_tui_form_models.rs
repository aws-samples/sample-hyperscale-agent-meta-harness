//! Issue 1271 point 3: the New run form reads the models of the backend its Backend box picks. With two stand-in backends whose
//! `GET /v1/direct/models` lists differ, the first pick and each new pick read that backend's list once (`Effect::ReadStageModels`, performed by
//! the event loop), the form moves to that backend's default model and engine where nothing the user set chooses them, the Model box marks a
//! model the list lacks or whose tokens-per-minute quota is 0 in that account, and a start on such a model is refused on the form with no call.
//! A read that fails keeps the compiled-in list and names the backend. A model picked by hand stays. A client with one backend reads once, at
//! start, as before.
#![allow(clippy::unwrap_used)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::api::Api;
use ham::backends::{Backends, BoxBuild, BuildFailure};
use ham::http::{ControlPlane, Response, TransportError};
use ham::tui::{App, DirectSettings, Effect, attach_backends};
use ham_core::backends::BackendDef;
use ham_core::models::{ModelList, ModelQuota, QuotaState};
use harness_protocol::common::Engine;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const SOL: &str = "us.openai.gpt-6.2-sol";
const ASTRA6: &str = "us.openai.gpt-6-astra";
const GLM: &str = "us.zai.glm-5.3";

type Log = Arc<Mutex<Vec<String>>>;

/// One stand-in stage: its model list for `GET /v1/direct/models` (or a refusal), and every call it was asked.
struct Stage {
    models: Result<ModelList, u16>,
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
        let (status, body) = match (path, &self.models) {
            ("/v1/direct/models", Ok(list)) => (200, serde_json::to_value(list).unwrap()),
            ("/v1/direct/models", Err(status)) => (
                *status,
                serde_json::json!({"code": "forbidden", "message": "the profile may not call this stage"}),
            ),
            (p, _) if p.starts_with("/v1/runs") && !p.starts_with("/v1/runs/") => {
                (200, serde_json::json!({"runs": []}))
            }
            _ => (
                404,
                serde_json::json!({"code": "not-found", "message": "no such route"}),
            ),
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

/// The quota of `id` read as 0 in the account of `spare`.
fn zero_quota() -> ModelQuota {
    ModelQuota {
        code: "L-53A144CD".into(),
        account: "222233334444".into(),
        region: "us-east-1".into(),
        state: QuotaState::Zero,
        value: Some(0),
        reason: None,
        used: None,
    }
}

/// `work` serves the compiled-in list with Claude Sonnet 5.5 as its default.
fn work_list() -> ModelList {
    control_api::direct_models::stage_list(Some(SONNET))
}

/// `spare` serves GPT-6.2 Sol as its default, lacks GLM 5.3, and reads a quota of 0 for GPT-6 Astra.
fn spare_list() -> ModelList {
    let mut list = control_api::direct_models::stage_list(Some(SOL));
    list.models.retain(|m| m.id != GLM);
    for m in list.models.iter_mut().filter(|m| m.id == ASTRA6) {
        m.tpm_quota = Some(zero_quota());
    }
    list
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

async fn plane(stages: Vec<(&str, Result<ModelList, u16>, &Log)>) -> Arc<Backends<Stage>> {
    let defs: Vec<BackendDef> = stages.iter().map(|(a, _, _)| def(a)).collect();
    let default = stages.first().map(|(a, _, _)| (*a).to_string());
    let mut planes: BTreeMap<String, Result<Stage, BuildFailure>> = BTreeMap::new();
    for (alias, models, log) in stages {
        planes.insert(
            alias.into(),
            Ok(Stage {
                models,
                log: Arc::clone(log),
            }),
        );
    }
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
    Arc::new(Backends::connect(defs, default, factory).await.unwrap())
}

fn new_app() -> App {
    App::new_direct(
        "nonce-1".into(),
        None,
        DirectSettings {
            no_rules: true,
            ..DirectSettings::default()
        },
    )
}

fn screen(app: &App) -> String {
    let (w, h) = (220u16, 50u16);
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

fn flat(app: &App) -> String {
    screen(app).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn press(app: &mut App, c: KeyCode) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(c, KeyModifiers::NONE))
}

fn reads(effects: &[Effect]) -> Vec<String> {
    effects
        .iter()
        .filter_map(|e| match e {
            Effect::ReadStageModels { backend } => Some(backend.clone()),
            _ => None,
        })
        .collect()
}

/// Performs the reads of models among `effects` as the event loop does and lays each answer; returns the backends read, in order.
async fn drive<P: ControlPlane + 'static>(
    app: &mut App,
    api: &Api<P>,
    effects: Vec<Effect>,
) -> Vec<String> {
    let mut done = Vec::new();
    let mut queue = effects;
    while let Some(e) = queue.pop() {
        if let Effect::ReadStageModels { backend } = &e {
            done.push(backend.clone());
            if let Some(msg) = ham::tui::perform(api, Path::new("."), e).await {
                queue.extend(app.update(msg));
            }
        }
    }
    done
}

fn model_reads(l: &Log) -> usize {
    l.lock()
        .unwrap()
        .iter()
        .filter(|c| *c == "GET /v1/direct/models")
        .count()
}

/// The line of the Model box that shows the model `alias`.
fn row_of(app: &App, alias: &str) -> String {
    screen(app)
        .lines()
        .find(|l| l.contains(&format!(") {alias} ")))
        .unwrap_or_default()
        .to_string()
}

/// Tabs from the Prompt box to the Backend box (Prompt, Target, Repo, Base, Options, Backend).
fn to_backend(app: &mut App) {
    for _ in 0..5 {
        press(app, KeyCode::Tab);
    }
}

struct Setup {
    app: App,
    api: Api<Backends<Stage>>,
    work: Log,
    spare: Log,
}

async fn setup(spare: Result<ModelList, u16>) -> Setup {
    let (wl, sl): (Log, Log) = (Arc::default(), Arc::default());
    let p = plane(vec![("work", Ok(work_list()), &wl), ("spare", spare, &sl)]).await;
    let mut app = new_app();
    attach_backends(&mut app, &p, Some("work".into()));
    Setup {
        app,
        api: Api::new(p),
        work: wl,
        spare: sl,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_tui_form_models_picking_the_other_backend_reads_its_list_once_and_moves_the_default_model()
 {
    let Setup {
        mut app,
        api,
        work,
        spare,
    } = setup(Ok(spare_list())).await;
    // The form opens on `work`: its list is read once, and its default model is the form's.
    let effects = press(&mut app, KeyCode::Char('n'));
    assert_eq!(reads(&effects), ["work"], "{effects:?}");
    drive(&mut app, &api, effects).await;
    assert!(
        flat(&app).contains("model: Claude Sonnet 5.5 (stage default)"),
        "{}",
        screen(&app)
    );
    // The Backend box picks `spare`: its list is read once, and its default model moves in.
    to_backend(&mut app);
    let effects = press(&mut app, KeyCode::Right);
    assert_eq!(reads(&effects), ["spare"], "{effects:?}");
    assert!(
        flat(&app).contains("reading the models of spare"),
        "{}",
        screen(&app)
    );
    drive(&mut app, &api, effects).await;
    assert!(flat(&app).contains("(•) spare"), "{}", screen(&app));
    assert!(
        flat(&app).contains("model: GPT-6.2 Sol (stage default)"),
        "{}",
        screen(&app)
    );
    // Back and forth: each list is held for the life of the app and read no more.
    assert!(reads(&press(&mut app, KeyCode::Left)).is_empty());
    assert!(
        flat(&app).contains("model: Claude Sonnet 5.5 (stage default)"),
        "{}",
        screen(&app)
    );
    assert!(reads(&press(&mut app, KeyCode::Right)).is_empty());
    assert!(
        flat(&app).contains("model: GPT-6.2 Sol (stage default)"),
        "{}",
        screen(&app)
    );
    assert_eq!((model_reads(&work), model_reads(&spare)), (1, 1));
    // `r` on the Backend box reads the picked backend's list again.
    let effects = press(&mut app, KeyCode::Char('r'));
    assert_eq!(reads(&effects), ["spare"], "{effects:?}");
    drive(&mut app, &api, effects).await;
    assert_eq!(model_reads(&spare), 2);
}

fn ctrl_s(app: &mut App) -> Vec<Effect> {
    app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL))
}

/// Opens the form, types a prompt, picks the zip target and goes to the Backend box (Target, Repo, Base, Options, Backend).
async fn compose_on_spare(s: &mut Setup) {
    let effects = press(&mut s.app, KeyCode::Char('n'));
    drive(&mut s.app, &s.api, effects).await;
    for c in "add a test".chars() {
        press(&mut s.app, KeyCode::Char(c));
    }
    press(&mut s.app, KeyCode::Tab);
    press(&mut s.app, KeyCode::Right);
    press(&mut s.app, KeyCode::Right);
    for _ in 0..4 {
        press(&mut s.app, KeyCode::Tab);
    }
    let effects = press(&mut s.app, KeyCode::Right);
    drive(&mut s.app, &s.api, effects).await;
    assert!(flat(&s.app).contains("(•) spare"), "{}", screen(&s.app));
}

/// From the Backend box: the Model box, its first model, then `down` models further.
fn pick_model(app: &mut App, down: usize) {
    press(app, KeyCode::Tab);
    press(app, KeyCode::Home);
    for _ in 0..down {
        press(app, KeyCode::Down);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_tui_form_models_the_model_box_marks_what_the_backend_refuses_and_the_form_refuses_the_start()
 {
    let mut s = setup(Ok(spare_list())).await;
    compose_on_spare(&mut s).await;
    // The Model box marks the model spare does not list and the one whose quota is 0 in spare's account.
    assert!(
        row_of(&s.app, "glm").contains("not on the list of this stage"),
        "{}",
        screen(&s.app)
    );
    assert!(
        row_of(&s.app, "astra-6").contains(
            "cannot run on this stage: tokens-per-minute quota L-53A144CD is 0 in account 222233334444 (us-east-1)"
        ),
        "{}",
        screen(&s.app)
    );
    assert!(
        !row_of(&s.app, "opus").contains("cannot run"),
        "{}",
        screen(&s.app)
    );
    // A start on GLM 5.3 (the fifth model) is refused on the form with the stage's own sentence, and nothing is sent.
    let before = model_reads(&s.spare) + s.spare.lock().unwrap().len();
    pick_model(&mut s.app, 4);
    let effects = ctrl_s(&mut s.app);
    assert!(effects.is_empty(), "{effects:?}");
    let unknown = ham_core::models::ModelRefusal::Unknown {
        id: GLM.into(),
        known: spare_list()
            .models
            .iter()
            .filter(|m| m.engine.is_none() && m.selectable)
            .map(|m| m.id.clone())
            .collect(),
    }
    .to_string();
    assert!(
        flat(&s.app).contains(&format!("error: {unknown}")),
        "{}",
        screen(&s.app)
    );
    // A start on GPT-6 Astra (the fourth) is refused with the sentence of the stage's 422 `model-quota-zero`.
    press(&mut s.app, KeyCode::Up);
    let effects = ctrl_s(&mut s.app);
    assert!(effects.is_empty(), "{effects:?}");
    let zero = format!(
        "GPT-6 Astra ({ASTRA6}) cannot run on this stage: its tokens-per-minute quota L-53A144CD is 0 in account 222233334444 (us-east-1), so every call of \
         the model would be throttled. The run was not started. The account owner can raise the quota in Service Quotas (service Amazon Bedrock, quota \
         code L-53A144CD), or you can pick another model."
    );
    assert!(
        flat(&s.app).contains(&format!("error: {zero}")),
        "{}",
        screen(&s.app)
    );
    assert_eq!(
        model_reads(&s.spare) + s.spare.lock().unwrap().len(),
        before,
        "no call"
    );
    // On `work`, whose list has both, the same model starts on `work`.
    press(&mut s.app, KeyCode::BackTab);
    let effects = press(&mut s.app, KeyCode::Left);
    assert!(
        reads(&effects).is_empty(),
        "work's list is held: {effects:?}"
    );
    let effects = ctrl_s(&mut s.app);
    assert!(
        matches!(effects.as_slice(), [Effect::SubmitDirectOn { backend, args, .. }] if backend == "work" && args.model.as_deref() == Some(ASTRA6)),
        "{effects:?}"
    );
    assert_eq!(model_reads(&s.work), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_tui_form_models_a_failed_read_keeps_the_compiled_in_list_and_names_the_backend() {
    let mut s = setup(Err(403)).await;
    compose_on_spare(&mut s).await;
    let text = flat(&s.app);
    assert!(
        text.contains("spare: its models could not be read"),
        "{}",
        screen(&s.app)
    );
    assert!(text.contains("HTTP 403"), "{}", screen(&s.app));
    // The compiled-in list and its default: nothing of work's list stays on spare, and no model is marked.
    assert!(
        text.contains("model: Claude Opus 5.5 (built-in default)"),
        "{}",
        screen(&s.app)
    );
    assert!(
        !row_of(&s.app, "glm").contains("not on the list"),
        "{}",
        screen(&s.app)
    );
    // The next pick of spare reads it again.
    press(&mut s.app, KeyCode::Left);
    let effects = press(&mut s.app, KeyCode::Right);
    assert_eq!(reads(&effects), ["spare"], "{effects:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_tui_form_models_a_model_picked_by_hand_stays_when_the_backend_changes() {
    let mut s = setup(Ok(spare_list())).await;
    let effects = press(&mut s.app, KeyCode::Char('n'));
    drive(&mut s.app, &s.api, effects).await;
    // On `work`, pick Claude Opus 5.5 (the first model) by hand, then pick `spare` in the Backend box.
    to_backend(&mut s.app);
    pick_model(&mut s.app, 0);
    assert!(
        flat(&s.app).contains("model: Claude Opus 5.5 (chosen here)"),
        "{}",
        screen(&s.app)
    );
    press(&mut s.app, KeyCode::BackTab);
    let effects = press(&mut s.app, KeyCode::Right);
    assert_eq!(reads(&effects), ["spare"], "{effects:?}");
    drive(&mut s.app, &s.api, effects).await;
    assert!(flat(&s.app).contains("(•) spare"), "{}", screen(&s.app));
    assert!(
        flat(&s.app).contains("model: Claude Opus 5.5 (chosen here)"),
        "{}",
        screen(&s.app)
    );
}

/// Issue 1271: the client of `cli::tui_session`, whose start-up read of `work` laid its defaults (Claude Sonnet 5.5) before the
/// backends were attached, with `work`'s form read answering `work` (or failing).
async fn setup_started(work: Result<ModelList, u16>) -> Setup {
    let (wl, sl): (Log, Log) = (Arc::default(), Arc::default());
    let p = plane(vec![("work", work, &wl), ("spare", Ok(spare_list()), &sl)]).await;
    let mut app = new_app();
    app.set_stage_models(ham_core::models::StageModels::of_list(&work_list()));
    attach_backends(&mut app, &p, Some("work".into()));
    Setup {
        app,
        api: Api::new(p),
        work: wl,
        spare: sl,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_tui_form_models_the_start_backend_keeps_its_start_up_defaults_while_its_read_is_out_or_failed()
 {
    let mut s = setup_started(Err(403)).await;
    let effects = press(&mut s.app, KeyCode::Char('n'));
    assert_eq!(reads(&effects), ["work"], "{effects:?}");
    // While the read is out, the form shows the defaults read when the client started, not the compiled-in ones.
    assert!(
        flat(&s.app).contains("model: Claude Sonnet 5.5 (stage default)"),
        "{}",
        screen(&s.app)
    );
    drive(&mut s.app, &s.api, effects).await;
    // The read failed: the line names the backend, and the start-up defaults stay.
    let text = flat(&s.app);
    assert!(
        text.contains("work: its models could not be read"),
        "{}",
        screen(&s.app)
    );
    assert!(
        text.contains("model: Claude Sonnet 5.5 (stage default)"),
        "{}",
        screen(&s.app)
    );
    assert_eq!(model_reads(&s.work), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_tui_form_models_another_backend_keeps_the_last_shown_defaults_while_its_read_is_out()
{
    let mut s = setup_started(Ok(work_list())).await;
    let effects = press(&mut s.app, KeyCode::Char('n'));
    drive(&mut s.app, &s.api, effects).await;
    to_backend(&mut s.app);
    let effects = press(&mut s.app, KeyCode::Right);
    assert_eq!(reads(&effects), ["spare"], "{effects:?}");
    // The read of spare is out: the form keeps what it showed, work's default, until spare's list arrives.
    assert!(
        flat(&s.app).contains("reading the models of spare"),
        "{}",
        screen(&s.app)
    );
    assert!(
        flat(&s.app).contains("model: Claude Sonnet 5.5 (stage default)"),
        "{}",
        screen(&s.app)
    );
    drive(&mut s.app, &s.api, effects).await;
    assert!(
        flat(&s.app).contains("model: GPT-6.2 Sol (stage default)"),
        "{}",
        screen(&s.app)
    );
    assert_eq!(model_reads(&s.spare), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_tui_form_models_one_backend_reads_nothing_from_the_form() {
    let l: Log = Arc::default();
    let one = plane(vec![("default", Ok(spare_list()), &l)]).await;
    let mut app = new_app();
    attach_backends(&mut app, &one, None);
    assert_eq!(app.start(), [Effect::LoadRuns]);
    // The start's one read is applied as before (`cli::tui_session` reads it before the first frame).
    app.set_stage_models(ham_core::models::StageModels::of_list(&spare_list()));
    let effects = press(&mut app, KeyCode::Char('n'));
    assert!(reads(&effects).is_empty(), "{effects:?}");
    let text = flat(&app);
    assert!(
        text.contains("model: GPT-6.2 Sol (stage default)"),
        "{}",
        screen(&app)
    );
    assert!(!text.contains("Backend ("), "{}", screen(&app));
    assert!(
        !row_of(&app, "glm").contains("not on the list"),
        "{}",
        screen(&app)
    );
    assert_eq!(model_reads(&l), 0);
    let _ = Engine::DEFAULT;
}

/// Issue 524: the line about a backend whose models could not be read does not hide the one that names a replaced pick.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i524_a_replaced_pick_is_named_beside_a_failed_read_of_the_backend() {
    let mut s = setup(Err(403)).await;
    compose_on_spare(&mut s).await;
    pick_model(&mut s.app, 1);
    // Backend, options, base ref, repository, target.
    for _ in 0..5 {
        press(&mut s.app, KeyCode::BackTab);
    }
    press(&mut s.app, KeyCode::Up);
    assert_eq!(s.app.composer_engine(), "codex", "{}", screen(&s.app));
    let said = "does not list Claude Sonnet 5.5, the model you picked";
    assert!(flat(&s.app).contains(said), "{}", screen(&s.app));
    // The next key brings the backend's line back.
    press(&mut s.app, KeyCode::Tab);
    assert!(
        flat(&s.app).contains("its models could not be read"),
        "{}",
        screen(&s.app)
    );
}
