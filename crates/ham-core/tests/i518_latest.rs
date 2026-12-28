//! Issue 518: the reserved model name `latest`. It names the model a run on an engine gets when nothing is set: the stage's own default model of
//! the run's engine when the stage served one, else the row of the engine's list marked `"default": true`. A layer that names `latest` stops the
//! weaker layers as any set value does and then takes that default path; the source stays the layer that named it (Stage when the stage's default
//! answered). The word is reserved in every engine's list, `ham config set default_model latest` stores the word, `run.allowed_models` refuses it,
//! and a start request carries the concrete id, never the word. `Models::find` and `Models::check` (what a run record and control-api read) do
//! not know the word.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse};
use ham_core::config::{Config, RunTable, parse_config, set_key};
use ham_core::config_write::plan_set;
use ham_core::messages::{plain, with_model};
use ham_core::models::{
    Catalog, ModelError, ModelList, ModelPrefs, ModelRefusal, ModelSource, Models, ModelsError,
    Resolved, StageModels, builtin, builtin_catalog, resolve, resolve_given, resolve_on_engine,
    resolve_with_stage, wants_stage_default,
};
use ham_core::request::{
    DirectInputs, SettingsError, resolve_run_settings, resolve_run_settings_with_stage_list,
    resolve_run_settings_with_stage_models, wants_stage_model,
};
use harness_protocol::common::Engine;
use harness_protocol::messages::MessageMode;
use serde_json::{Value, json};

const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const GLM: &str = "us.zai.glm-5.3";
const FABLE: &str = "global.anthropic.claude-fable-5-2";
const RESERVED: &str = "the name latest is reserved: it names the default model of the list";
const NOT_ALLOWED: &str = "run.allowed_models names fixed models; latest moves with each release, so name the model's id or alias";
/// The spellings a person may type: any case, white space around it.
const SPELLINGS: [&str; 4] = ["latest", " LaTeSt ", "LATEST", "Latest\n"];

/// The committed model list, as the build compiles it in.
const MODELS_JSON: &str = include_str!("../../../engine/catalog/models.json");

/// A row of a stand-in list: smoked unless `smoked` is false, on `engine` when given.
fn row(id: &str, alias: &str, engine: Option<&str>, default: bool, smoked: bool) -> Value {
    let base = id.split_once('.').map_or(id, |(_, rest)| rest);
    let mut v = json!({
        "id": id, "name": format!("Name of {id}"), "vendor": "v", "alias": alias, "baseModelId": base, "protocol": "converse",
        "region": "us-east-1", "contextTokens": 200_000, "maxOutputTokens": 8192
    });
    if smoked {
        v["smokeRecordId"] = json!("s6:test-record");
    }
    if default {
        v["default"] = json!(true);
    }
    if let Some(e) = engine {
        v["engine"] = json!(e);
    }
    v
}

fn doc(rows: Vec<Value>) -> String {
    json!({"schemaVersion": 1, "models": rows}).to_string()
}

fn list(rows: Vec<Value>) -> Models {
    Models::parse(&doc(rows)).unwrap()
}

/// Two engines with different default rows: the default engine's list marks `us.v.one-1`, the second engine's list marks `us.v.two-1`.
fn two_engines() -> Catalog {
    Catalog::parse(&doc(vec![
        row("us.v.one-1", "one", None, true, true),
        row("us.v.two-1", "two", None, false, true),
        row("us.v.one-1", "one", Some("opencode"), false, true),
        row("us.v.two-1", "two", Some("opencode"), true, true),
    ]))
    .unwrap()
}

fn prefs(env: Option<&str>, config: Option<&str>) -> ModelPrefs {
    ModelPrefs {
        env: env.map(str::to_string),
        config: config.map(str::to_string),
    }
}

fn picked(r: Result<Resolved<'_>, ModelError>) -> (String, ModelSource) {
    let r = r.unwrap();
    (r.model.id.clone(), r.source)
}

/// The committed list of the default engine with the default mark on `id` alone (a stand-in that keeps every built-in id and record).
fn builtin_with_default(id: &str) -> Models {
    let mut d: Value = serde_json::from_str(MODELS_JSON).unwrap();
    let rows: Vec<Value> = d["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r.get("engine").is_none())
        .cloned()
        .map(|mut r| {
            let mark = r["id"] == id;
            r["default"] = json!(mark);
            r
        })
        .collect();
    d["models"] = json!(rows);
    Models::parse(&d.to_string()).unwrap()
}

fn direct(args: &[&str]) -> DirectArgs {
    match parse(args).unwrap().command {
        Command::StartDirect(d) => d,
        other => panic!("{other:?}"),
    }
}

// ---- the three layers, on the lists of two engines -----------------------------------------------------------------------------------

#[test]
fn i518_latest_through_each_layer_resolves_to_the_default_row_of_the_list_it_is_given() {
    let catalog = two_engines();
    let one = catalog.for_engine(Engine::DEFAULT).unwrap();
    let two = catalog.for_engine(Engine::OPENCODE).unwrap();
    for typed in SPELLINGS {
        for (models, want) in [(one, "us.v.one-1"), (two, "us.v.two-1")] {
            let want = want.to_string();
            assert_eq!(
                picked(resolve(models, Some(typed), &ModelPrefs::default())),
                (want.clone(), ModelSource::Flag),
                "--model {typed:?}"
            );
            assert_eq!(
                picked(resolve(models, None, &prefs(Some(typed), None))),
                (want.clone(), ModelSource::Env),
                "HAMH_MODEL={typed:?}"
            );
            assert_eq!(
                picked(resolve(models, None, &prefs(None, Some(typed)))),
                (want.clone(), ModelSource::Config),
                "default_model = {typed:?}"
            );
            assert_eq!(
                picked(resolve_given(models, typed)),
                (want, ModelSource::Given),
                "given {typed:?}"
            );
        }
    }
}

#[test]
fn i518_latest_keeps_the_order_of_the_layers() {
    let catalog = two_engines();
    for (models, want, other, other_id) in [
        (
            catalog.for_engine(Engine::DEFAULT).unwrap(),
            "us.v.one-1",
            "two",
            "us.v.two-1",
        ),
        (
            catalog.for_engine(Engine::OPENCODE).unwrap(),
            "us.v.two-1",
            "one",
            "us.v.one-1",
        ),
    ] {
        // `--model latest` beats a set HAMH_MODEL and default_model, each naming another model.
        assert_eq!(
            picked(resolve(
                models,
                Some("latest"),
                &prefs(Some(other), Some(other))
            )),
            (want.to_string(), ModelSource::Flag)
        );
        // `HAMH_MODEL=latest` beats default_model.
        assert_eq!(
            picked(resolve(models, None, &prefs(Some("latest"), Some(other)))),
            (want.to_string(), ModelSource::Env)
        );
        // A stronger layer that names a model wins over a weaker `latest`.
        assert_eq!(
            picked(resolve(models, Some(other), &prefs(Some("latest"), None))),
            (other_id.to_string(), ModelSource::Flag)
        );
        assert_eq!(
            picked(resolve(models, None, &prefs(Some(other), Some("latest")))),
            (other_id.to_string(), ModelSource::Env)
        );
    }
}

// ---- the stage's own default -----------------------------------------------------------------------------------------------------------

#[test]
fn i518_wants_the_stage_default_when_the_strongest_set_value_is_latest() {
    let none = ModelPrefs::default();
    assert!(wants_stage_default(None, &none), "nothing set, as before");
    for typed in SPELLINGS {
        assert!(wants_stage_default(Some(typed), &none), "--model {typed:?}");
        assert!(
            wants_stage_default(Some(typed), &prefs(Some("opus"), Some("glm"))),
            "--model {typed:?} over a set HAMH_MODEL and default_model"
        );
        assert!(
            wants_stage_default(None, &prefs(Some(typed), Some("opus"))),
            "HAMH_MODEL={typed:?}"
        );
        assert!(
            wants_stage_default(None, &prefs(None, Some(typed))),
            "default_model = {typed:?}"
        );
        // A stronger layer names another model: the stage's default does not decide.
        assert!(!wants_stage_default(
            Some("opus"),
            &prefs(Some(typed), None)
        ));
        assert!(!wants_stage_default(
            None,
            &prefs(Some("opus"), Some(typed))
        ));
    }
    assert!(
        !wants_stage_default(Some(""), &none),
        "an empty --model is no latest"
    );
    assert!(!wants_stage_default(None, &prefs(Some("opus"), None)));
    assert!(!wants_stage_default(None, &prefs(None, Some("glm"))));
}

#[test]
fn i518_latest_takes_the_stage_default_as_unset_does() {
    let models = builtin();
    // GLM 5.3 is a stage default that differs from the built-in default.
    let unset = picked(resolve_with_stage(
        models,
        None,
        &ModelPrefs::default(),
        Some(GLM),
    ));
    assert_eq!(unset, (GLM.to_string(), ModelSource::Stage));
    for typed in SPELLINGS {
        assert_eq!(
            picked(resolve_with_stage(
                models,
                Some(typed),
                &prefs(Some("opus"), None),
                Some(GLM)
            )),
            unset,
            "--model {typed:?}"
        );
        assert_eq!(
            picked(resolve_with_stage(
                models,
                None,
                &prefs(Some(typed), Some("opus")),
                Some(GLM)
            )),
            unset,
            "HAMH_MODEL={typed:?}"
        );
        assert_eq!(
            picked(resolve_with_stage(
                models,
                None,
                &prefs(None, Some(typed)),
                Some(GLM)
            )),
            unset,
            "default_model = {typed:?}"
        );
    }
    // A stage default that is this build's own default is the built-in default; `latest` then keeps the source of its layer.
    assert_eq!(
        picked(resolve_with_stage(
            models,
            Some("latest"),
            &ModelPrefs::default(),
            Some(OPUS)
        )),
        (OPUS.to_string(), ModelSource::Flag)
    );
    // A stronger layer that names a model is not the stage's to decide.
    assert_eq!(
        picked(resolve_with_stage(
            models,
            Some("opus"),
            &prefs(Some("latest"), None),
            Some(GLM)
        )),
        (OPUS.to_string(), ModelSource::Flag)
    );
}

#[test]
fn i518_latest_on_the_second_engine_takes_that_engines_stage_default() {
    let list = builtin_catalog().for_engine(Engine::OPENCODE).unwrap();
    let own = list.default_model().unwrap().id.clone();
    let other = list
        .models()
        .iter()
        .find(|m| m.selectable() && m.id != own && !m.requires_provider_sharing)
        .unwrap()
        .id
        .clone();
    let mut stage = StageModels::of_default_engine(Some(GLM));
    stage.set(Engine::OPENCODE, Some(&other));
    let on = |flag: Option<&str>, p: &ModelPrefs, engine: Engine| {
        picked(resolve_on_engine(builtin(), engine, flag, p, &stage))
    };
    let unset = on(None, &ModelPrefs::default(), Engine::OPENCODE);
    assert_eq!(unset, (other.clone(), ModelSource::Stage));
    assert_eq!(
        on(
            Some(" Latest "),
            &prefs(Some("opus"), Some("glm")),
            Engine::OPENCODE
        ),
        unset
    );
    assert_eq!(
        on(None, &prefs(Some("LATEST"), Some("glm")), Engine::OPENCODE),
        unset
    );
    // The default engine takes its own stage default.
    assert_eq!(
        on(Some("latest"), &ModelPrefs::default(), Engine::DEFAULT),
        (GLM.to_string(), ModelSource::Stage)
    );
}

/// The list a stage serves, with `cline` as its default model of the default engine.
fn served(cline: &str) -> ModelList {
    let mut list = builtin_catalog().list();
    for row in &mut list.models {
        if row.engine.is_none() {
            row.default = row.id == cline;
        }
    }
    list.default = cline.to_string();
    list
}

#[test]
fn i518_a_start_with_latest_asks_the_stage_and_runs_its_default() {
    let env = |_: &str| None;
    let latest = direct(&["p", "--s3-only", "--direct", "--model", "latest"]);
    let cfg = Config {
        default_model: Some("opus".into()),
        ..Config::default()
    };
    assert!(wants_stage_model(&cfg, &env, &latest));
    let named = direct(&["p", "--s3-only", "--direct", "--model", "opus"]);
    assert!(!wants_stage_model(&Config::default(), &env, &named));
    let r = resolve_run_settings_with_stage_list(&cfg, &env, &latest, false, Some(&served(GLM)))
        .unwrap();
    assert_eq!(
        (r.model.id.as_str(), r.model.source),
        (GLM, ModelSource::Stage)
    );
    assert_eq!(r.request(DirectInputs::default()).unwrap().model, GLM);
}

// ---- the list's default row ---------------------------------------------------------------------------------------------------------------

#[test]
fn i518_a_list_without_a_default_row_answers_no_default_for_latest() {
    let models = list(vec![
        row("us.v.one-1", "one", None, false, true),
        row("us.v.two-1", "two", None, false, true),
    ]);
    for typed in SPELLINGS {
        assert_eq!(
            resolve_given(&models, typed).map(|r| r.source),
            Err(ModelError::NoDefault)
        );
        assert_eq!(
            resolve(&models, Some(typed), &ModelPrefs::default()).map(|r| r.source),
            Err(ModelError::NoDefault)
        );
        assert_eq!(
            resolve(&models, None, &prefs(Some(typed), None)).map(|r| r.source),
            Err(ModelError::NoDefault)
        );
    }
}

#[test]
fn i518_latest_on_each_built_in_list_is_its_default_row_with_a_passing_smoke_record() {
    let catalog = builtin_catalog();
    assert!(catalog.engines().len() >= 3, "{:?}", catalog.engines());
    for engine in catalog.engines() {
        let models = catalog.for_engine(engine).unwrap();
        let default = models.default_model().unwrap();
        assert!(default.selectable(), "{engine}: {}", default.id);
        for typed in SPELLINGS {
            let r = resolve_given(models, typed).unwrap();
            assert_eq!(r.model.id, default.id, "{engine}: {typed:?}");
            assert!(r.model.selectable());
            assert_eq!(
                picked(resolve(models, Some(typed), &ModelPrefs::default())),
                (default.id.clone(), ModelSource::Flag)
            );
        }
    }
}

#[test]
fn i518_explicit_ids_and_aliases_resolve_as_before_and_an_unsmoked_row_never_resolves() {
    let models = builtin();
    assert_eq!(
        picked(resolve_given(models, "opus")),
        (OPUS.to_string(), ModelSource::Given)
    );
    assert_eq!(
        picked(resolve(models, Some(OPUS), &prefs(Some("latest"), None))),
        (OPUS.to_string(), ModelSource::Flag)
    );
    assert_eq!(
        picked(resolve(models, None, &prefs(Some("GLM"), Some("latest")))),
        (GLM.to_string(), ModelSource::Env)
    );
    assert!(matches!(
        resolve_given(models, "no-such-model"),
        Err(ModelError::Unknown { .. })
    ));
    // A stand-in list with a row that has no passing smoke record: named, it is refused; `latest` gives the smoked default row.
    let stand_in = list(vec![
        row("us.v.one-1", "one", None, true, true),
        row("us.v.new-1", "new", None, false, false),
    ]);
    for name in ["new", "us.v.new-1"] {
        assert!(
            matches!(
                resolve_given(&stand_in, name),
                Err(ModelError::NotSmoked { ref id, .. }) if id == "us.v.new-1"
            ),
            "{name}"
        );
    }
    for typed in SPELLINGS {
        let r = resolve_given(&stand_in, typed).unwrap();
        assert_eq!(r.model.id, "us.v.one-1");
        assert!(r.model.selectable());
    }
    // The parser refuses a default row without a passing smoke record, so `latest` can never name one.
    let refused = Models::parse(&doc(vec![
        row("us.v.one-1", "one", None, false, true),
        row("us.v.new-1", "new", None, true, false),
    ]));
    assert!(
        matches!(refused, Err(ModelsError::Invalid(_))),
        "{refused:?}"
    );
}

#[test]
fn i518_moving_the_default_mark_moves_a_stored_latest_and_never_a_stored_id() {
    let stored_latest = set_key(&Config::default(), "default_model", "latest")
        .unwrap()
        .default_model;
    assert_eq!(stored_latest.as_deref(), Some("latest"));
    let stored_id = set_key(&Config::default(), "default_model", "opus")
        .unwrap()
        .default_model;
    assert_eq!(stored_id.as_deref(), Some(OPUS));
    for mark in [SONNET, GLM] {
        let models = builtin_with_default(mark);
        assert_eq!(
            picked(resolve(
                &models,
                None,
                &prefs(None, stored_latest.as_deref())
            )),
            (mark.to_string(), ModelSource::Config)
        );
        assert_eq!(
            picked(resolve(&models, None, &prefs(None, stored_id.as_deref()))),
            (OPUS.to_string(), ModelSource::Config)
        );
    }
}

// ---- AWS data review -----------------------------------------------------------------------------------------------------------

#[test]
fn i518_a_stage_default_that_needs_sharing_is_refused_for_latest_while_sharing_is_off() {
    // No list may mark such a row default (issue 1490), so the operator's choice of the stage is the one way to a default that needs the review.
    let row = builtin().find(FABLE).unwrap();
    assert!(row.requires_provider_sharing);
    let env = |_: &str| None;
    let args = direct(&["p", "--s3-only", "--direct", "--model", "latest"]);
    match resolve_run_settings_with_stage_models(
        &Config::default(),
        &env,
        &args,
        false,
        &ham_core::models::StageModels::of_default_engine(Some(FABLE)),
        None,
    ) {
        Err(SettingsError::Model(ModelError::NeedsSharing(refusal))) => {
            assert_eq!(refusal.id, FABLE)
        }
        Err(other) => panic!("not the sharing refusal: {other}"),
        Ok(r) => panic!("not refused: {}", r.model.id),
    }
    let on = Config {
        run: Some(RunTable {
            provider_sharing: Some(true),
            ..Default::default()
        }),
        ..Config::default()
    };
    let r = resolve_run_settings_with_stage_models(
        &on,
        &env,
        &args,
        false,
        &ham_core::models::StageModels::of_default_engine(Some(FABLE)),
        None,
    )
    .unwrap();
    assert_eq!(
        (r.model.id.as_str(), r.model.source),
        (FABLE, ModelSource::Stage)
    );
    // The arguments carry the concrete id the start chose, so the request names it.
    let req = r.request(DirectInputs::default()).unwrap();
    assert_eq!(req.model, FABLE);
    assert_eq!(req.provider_sharing, Some(true));
}

// ---- the parser reserves the name ------------------------------------------------------------------------------------------------------

fn refusal(text: String) -> String {
    match Catalog::parse(&text) {
        Err(ModelsError::Invalid(m)) => m,
        other => panic!("not refused: {other:?}"),
    }
}

#[test]
fn i518_the_parser_refuses_latest_as_an_id_an_alias_or_an_alternate_route_id_in_every_list() {
    for engine in [None, Some("opencode")] {
        let with = |r: Value| {
            let mut rows = vec![row("us.v.one-1", "one", None, true, true)];
            if engine.is_some() {
                rows.push(row("us.v.one-1", "one", engine, true, true));
            }
            rows.push(r);
            doc(rows)
        };
        for word in ["latest", "Latest", "LATEST"] {
            let mut as_id = row("us.v.two-1", "two", engine, false, true);
            as_id["id"] = json!(word);
            as_id["baseModelId"] = json!(word);
            let m = refusal(with(as_id));
            assert!(m.contains(RESERVED), "{engine:?} id {word}: {m}");
            let m = refusal(with(row("us.v.two-1", word, engine, false, true)));
            assert!(m.contains(RESERVED), "{engine:?} alias {word}: {m}");
            let mut as_route = row("us.v.two-1", "two", engine, false, true);
            as_route["alternateRoutes"] =
                json!([{"id": word, "region": "us-west-2", "smokeRecordId": "s6:test-record"}]);
            let m = refusal(with(as_route));
            assert!(m.contains(RESERVED), "{engine:?} route {word}: {m}");
        }
    }
    // `Models::parse` (the default engine's list alone) refuses it too.
    let m = match Models::parse(&doc(vec![
        row("us.v.one-1", "one", None, true, true),
        row("us.v.two-1", "latest", None, false, true),
    ])) {
        Err(ModelsError::Invalid(m)) => m,
        other => panic!("not refused: {other:?}"),
    };
    assert!(m.contains(RESERVED), "{m}");
}

#[test]
fn i518_find_and_check_do_not_know_latest() {
    for engine in builtin_catalog().engines() {
        let models = builtin_catalog().for_engine(engine).unwrap();
        for typed in SPELLINGS {
            assert!(models.find(typed).is_none(), "{engine}: {typed:?}");
        }
        assert!(
            matches!(models.check("latest"), Err(ModelRefusal::Unknown { .. })),
            "{engine}"
        );
        assert!(
            builtin_catalog().check(engine, "latest").is_err(),
            "{engine}"
        );
    }
}

// ---- the start request -----------------------------------------------------------------------------------------------------------------

#[test]
fn i518_the_start_request_carries_the_concrete_id_and_never_the_word() {
    let env = |_: &str| None;
    let no_word = |req: &harness_protocol::api::v1::StartDirectRunRequest| {
        let wire = serde_json::to_string(req).unwrap().to_ascii_lowercase();
        assert!(!wire.contains("latest"), "{wire}");
    };
    for typed in SPELLINGS {
        let args = direct(&["p", "--s3-only", "--direct", "--model", typed]);
        let r = resolve_run_settings(&Config::default(), &env, &args, false).unwrap();
        assert_eq!(
            (r.model.id.as_str(), r.model.source),
            (OPUS, ModelSource::Flag)
        );
        assert_eq!(
            r.args.model.as_deref(),
            Some(OPUS),
            "the arguments a follow-up reuses"
        );
        let req = r.request(DirectInputs::default()).unwrap();
        assert_eq!(req.model, OPUS);
        no_word(&req);
    }
    // HAMH_MODEL and default_model the same way.
    let by_env = |k: &str| (k == "HAMH_MODEL").then(|| " Latest ".to_string());
    let bare = direct(&["p", "--s3-only", "--direct"]);
    let r = resolve_run_settings(&Config::default(), &by_env, &bare, false).unwrap();
    assert_eq!(
        (r.model.id.as_str(), r.model.source),
        (OPUS, ModelSource::Env)
    );
    let req = r.request(DirectInputs::default()).unwrap();
    assert_eq!(req.model, OPUS);
    no_word(&req);
    let cfg = parse_config("default_model = \"LATEST\"\n").unwrap();
    let r = resolve_run_settings(&cfg, &env, &bare, false).unwrap();
    assert_eq!(
        (r.model.id.as_str(), r.model.source),
        (OPUS, ModelSource::Config)
    );
    let req = r.request(DirectInputs::default()).unwrap();
    assert_eq!(req.model, OPUS);
    no_word(&req);
    // A run on Codex (on its way: `engine.preview` turns it on and `default_engine` names it, since the plain parser refuses `--engine codex`)
    // takes the Codex list's default row.
    let codex = Engine::new("codex").unwrap();
    let codex_default = builtin_catalog()
        .for_engine(codex)
        .unwrap()
        .default_model()
        .unwrap()
        .id
        .clone();
    let cfg = parse_config(
        "defaultEngine = \"codex\"\nconfigVersion = 1\n[engine]\npreview = [\"codex\"]\n",
    )
    .unwrap();
    let args = direct(&["p", "--s3-only", "--direct", "--model", "latest"]);
    assert_eq!(r_engine(&cfg, &env, &args), "codex");
    let r = resolve_run_settings(&cfg, &env, &args, false).unwrap();
    assert_eq!(
        (r.model.id.as_str(), r.model.source),
        (codex_default.as_str(), ModelSource::Flag)
    );
    let req = r.request(DirectInputs::default()).unwrap();
    assert_eq!(req.model, codex_default);
    no_word(&req);
}

/// The engine a start of `args` under `cfg` runs on.
fn r_engine(cfg: &Config, env: &dyn Fn(&str) -> Option<String>, args: &DirectArgs) -> &'static str {
    resolve_run_settings(cfg, env, args, false)
        .unwrap()
        .engine
        .id
}

// ---- the config file ---------------------------------------------------------------------------------------------------------------------

#[test]
fn i518_config_set_default_model_stores_latest_as_typed_and_an_alias_as_its_id() {
    for typed in SPELLINGS {
        let cfg = set_key(&Config::default(), "default_model", typed).unwrap();
        assert_eq!(cfg.default_model.as_deref(), Some("latest"), "{typed:?}");
        let plan = plan_set("", "default_model", typed).unwrap();
        assert_eq!(plan.stored.as_deref(), Some("latest"), "{typed:?}");
        let text = plan.text.unwrap();
        assert!(
            text.contains("\"latest\"") && !text.contains(OPUS),
            "{text}"
        );
    }
    let cfg = set_key(&Config::default(), "default_model", "sonnet").unwrap();
    assert_eq!(cfg.default_model.as_deref(), Some(SONNET));
    let cfg = set_key(&Config::default(), "default_model", OPUS).unwrap();
    assert_eq!(cfg.default_model.as_deref(), Some(OPUS));
    assert!(set_key(&Config::default(), "default_model", "no-such-model").is_err());
}

#[test]
fn i518_a_file_value_of_latest_in_any_case_is_read_as_latest() {
    for word in ["latest", "LATEST", "Latest", " latest "] {
        let cfg = parse_config(&format!("default_model = \"{word}\"\n")).unwrap();
        assert_eq!(cfg.default_model.as_deref(), Some("latest"), "{word:?}");
    }
    // Every other value is kept as the file has it.
    let cfg = parse_config("default_model = \"opus\"\n").unwrap();
    assert_eq!(cfg.default_model.as_deref(), Some("opus"));
}

#[test]
fn i518_run_allowed_models_refuses_latest_with_its_sentence() {
    for value in ["latest", "opus, Latest", " LATEST ", "nope, latest"] {
        let e = set_key(&Config::default(), "run.allowed_models", value).unwrap_err();
        assert!(e.to_string().contains(NOT_ALLOWED), "{value:?}: {e}");
        let file = format!("configVersion = 1\n[run]\nallowed_models = \"{value}\"\n");
        let e = parse_config(&file).unwrap_err();
        assert!(e.to_string().contains(NOT_ALLOWED), "{value:?}: {e}");
    }
    // Every other value is read as before.
    let cfg = set_key(&Config::default(), "run.allowed_models", "opus, sonnet").unwrap();
    assert_eq!(
        cfg.run.unwrap().allowed_models.as_deref(),
        Some(format!("{OPUS}, {SONNET}").as_str())
    );
}

// ---- ham say --model -----------------------------------------------------------------------------------------------------------------------

#[test]
fn i518_say_model_latest_keeps_the_unknown_model_refusal_and_sets_no_model() {
    let request = || {
        plain(
            "01M5A2R7K3C9XJ4D8E6F000001".into(),
            "go on",
            MessageMode::Next,
        )
    };
    for typed in ["latest", " Latest ", "LATEST"] {
        let e = with_model(request(), typed).unwrap_err();
        let want = ModelError::Unknown {
            input: typed.to_string(),
            from: ModelSource::Given,
            known: builtin().choices(),
        }
        .to_string();
        assert_eq!(e, want, "{typed:?}");
    }
    let req = with_model(request(), "sonnet").unwrap();
    assert_eq!(req.model.as_deref(), Some(SONNET));
}

// ---- the resend of an uncertain start --------------------------------------------------------------------------------------------------

/// The resend line names the concrete id; a model named by its id or alias stays a pin.
#[test]
fn i518_a_start_whose_model_latest_named_pins_the_concrete_id_for_the_resend() {
    let env = |_: &str| None;
    let flag = direct(&[
        "p",
        "--s3-only",
        "--direct",
        "--engine",
        "cline",
        "--model",
        " Latest ",
    ]);
    let r = resolve_run_settings(&Config::default(), &env, &flag, false).unwrap();
    assert_eq!(
        r.resend_pins().as_deref(),
        Some(format!("--model {OPUS} --engine cline").as_str())
    );
    let file = parse_config("default_model = \"latest\"\ndefault_engine = \"cline\"\n").unwrap();
    let bare = direct(&["p", "--s3-only", "--direct"]);
    let r = resolve_run_settings(&file, &env, &bare, false).unwrap();
    assert_eq!(
        r.resend_pins().as_deref(),
        Some(format!("--model {OPUS} --engine cline").as_str())
    );
    // A named model and engine are pins, as before.
    let named = direct(&[
        "p",
        "--s3-only",
        "--direct",
        "--engine",
        "cline",
        "--model",
        "sonnet",
    ]);
    let r = resolve_run_settings(&Config::default(), &env, &named, false).unwrap();
    assert_eq!(r.resend_pins(), None);
}
