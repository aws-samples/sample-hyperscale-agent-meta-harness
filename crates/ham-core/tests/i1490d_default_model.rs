//! Issue 1490: the default model of a run that names none. Claude Opus 5.5 is the default row of Cline and of OpenCode, and Claude Opus 5.6 is the
//! row a run uses when it agrees to AWS data review and the stage offers it (`defaultWithReview`). The rules of the catalog, and the table of
//! choices of `request::resolve_run_settings_with_stage_list`, the function behind every start.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse_with_preview};
use ham_core::config::{Config, parse_config};
use ham_core::models::{Catalog, DEFAULT_MODEL_ID, ModelList, ModelSource, builtin_catalog};
use ham_core::request::{DirectInputs, ResolvedRun, resolve_run_settings_with_stage_list};
use harness_protocol::common::Engine;
use serde_json::{Value, json};

const MODELS_JSON: &str = include_str!("../../../engine/catalog/models.json");
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const OPUS_56: &str = "us.anthropic.claude-opus-5-6";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const GLM: &str = "us.zai.glm-5.3";
const CODEX_SOL: &str = "aws-mantle/openai.gpt-6.2-sol";
const LINE: &str = "This run uses Claude Opus 5.5. With AWS data review on, runs without a model use Claude Opus 5.6: ham config set run.provider_sharing on";

fn doc() -> Value {
    serde_json::from_str(MODELS_JSON).unwrap()
}

fn engine_of(row: &Value) -> &str {
    row["engine"].as_str().unwrap_or("cline")
}

fn row_mut<'a>(doc: &'a mut Value, engine: &str, id: &str) -> &'a mut Value {
    doc["models"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|r| engine_of(r) == engine && r["id"] == id)
        .unwrap()
}

fn refused(doc: &Value) -> String {
    Catalog::parse(&doc.to_string()).unwrap_err().to_string()
}

// ---- the catalog --------------------------------------------------------------------------------------------------------------------------

#[test]
fn i1490d_opus_5_5_is_the_default_and_opus_5_6_the_default_with_review_on_both_engines() {
    assert_eq!(DEFAULT_MODEL_ID, OPUS);
    let doc = doc();
    let marked = |member: &str| -> Vec<(String, String)> {
        doc["models"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r[member] == json!(true))
            .map(|r| {
                (
                    engine_of(r).to_string(),
                    r["id"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };
    let pair = |e: &str, id: &str| (e.to_string(), id.to_string());
    assert_eq!(
        marked("default"),
        [
            pair("cline", OPUS),
            pair("opencode", OPUS),
            pair("codex", CODEX_SOL)
        ]
    );
    assert_eq!(
        marked("defaultWithReview"),
        [pair("cline", OPUS_56), pair("opencode", OPUS_56)]
    );
    // The default needs no agreement, so every run may start on it.
    for e in builtin_catalog().engines() {
        let d = builtin_catalog()
            .for_engine(e)
            .unwrap()
            .default_model()
            .unwrap();
        assert!(
            d.selectable() && !d.requires_provider_sharing,
            "{e}: {}",
            d.id
        );
    }
}

/// What stays (green before the change too): the short names and the order of the rows, which is the order of failover.
#[test]
fn i1490d_the_aliases_and_the_row_order_do_not_move() {
    for engine in [Engine::CLINE, Engine::OPENCODE] {
        let list = builtin_catalog().for_engine(engine).unwrap();
        for (alias, id) in [("opus", OPUS), ("opus-5.6", OPUS_56), ("sonnet", SONNET)] {
            assert_eq!(list.find(alias).unwrap().id, id, "{engine} {alias}");
        }
        let ids: Vec<&str> = list.models().iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids[..2], [OPUS, SONNET], "{engine}");
        assert_eq!(ids.last(), Some(&OPUS_56), "{engine}");
    }
}

#[test]
fn i1490d_the_catalog_refuses_a_wrong_default_with_review() {
    for engine in ["cline", "opencode"] {
        // More than one row of an engine.
        let mut d = doc();
        row_mut(&mut d, engine, OPUS_56)["defaultWithReview"] = json!(true);
        row_mut(&mut d, engine, "global.anthropic.claude-fable-5-2")["defaultWithReview"] =
            json!(true);
        let e = refused(&d);
        assert!(
            e.contains("more than one model is marked defaultWithReview"),
            "{engine}: {e}"
        );
        // A row that is not selectable.
        let mut d = doc();
        let r = row_mut(&mut d, engine, OPUS_56);
        r["defaultWithReview"] = json!(true);
        r["smokeRecordId"] = json!("");
        let e = refused(&d);
        assert!(
            e.contains(OPUS_56)
                && e.contains("defaultWithReview")
                && e.contains("no passing smoke record"),
            "{engine}: {e}"
        );
        // A row that needs no AWS data review.
        let mut d = doc();
        row_mut(&mut d, engine, OPUS_56)
            .as_object_mut()
            .unwrap()
            .remove("defaultWithReview");
        row_mut(&mut d, engine, no_review(engine))["defaultWithReview"] = json!(true);
        let e = refused(&d);
        assert!(
            e.contains("defaultWithReview") && e.contains("requiresProviderSharing"),
            "{engine}: {e}"
        );
        // An engine without a default row.
        let mut d = doc();
        for r in d["models"].as_array_mut().unwrap() {
            if engine_of(r) == engine {
                r.as_object_mut().unwrap().remove("default");
            }
        }
        row_mut(&mut d, engine, OPUS_56)["defaultWithReview"] = json!(true);
        let e = refused(&d);
        assert!(
            e.contains("defaultWithReview") && e.contains("no default model"),
            "{engine}: {e}"
        );
        // A default row that needs AWS data review.
        let mut d = doc();
        for r in d["models"].as_array_mut().unwrap() {
            if engine_of(r) == engine {
                let o = r.as_object_mut().unwrap();
                o.remove("default");
                o.remove("defaultWithReview");
            }
        }
        row_mut(&mut d, engine, OPUS_56)["default"] = json!(true);
        let e = refused(&d);
        assert!(
            e.contains("the default model") && e.contains("requiresProviderSharing"),
            "{engine}: {e}"
        );
    }
}

/// A model of the engine that needs no review.
fn no_review(engine: &str) -> &'static str {
    if engine == "cline" { GLM } else { SONNET }
}

// ---- the table of choices -----------------------------------------------------------------------------------------------------------------

/// The list a stage serves whose default model of Cline and OpenCode is `default`, with the mark on the Opus 5.6 rows or without it.
fn served(default: &str, mark: bool) -> ModelList {
    let mut v = serde_json::to_value(builtin_catalog().list()).unwrap();
    v["default"] = json!(default);
    for r in v["models"].as_array_mut().unwrap() {
        if engine_of(r) != "codex" {
            r["default"] = json!(r["id"] == default);
        }
        r.as_object_mut().unwrap().remove("defaultWithReview");
        if mark && r["id"] == OPUS_56 {
            r["defaultWithReview"] = json!(true);
        }
    }
    serde_json::from_value(v).unwrap()
}

fn direct(engine: &str, extra: &[&str]) -> DirectArgs {
    let mut words = vec![
        "--prompt",
        "build x",
        "--s3-only",
        "--direct",
        "--no-rules",
        "--engine",
        engine,
    ];
    words.extend(extra);
    match parse_with_preview(&words, &["codex".to_string()])
        .unwrap()
        .command
    {
        Command::StartDirect(a) => a,
        other => panic!("{other:?}"),
    }
}

struct Case<'a> {
    engine: &'a str,
    flags: &'a [&'a str],
    env: Option<&'a str>,
    config: Option<&'a str>,
    agrees: bool,
    list: Option<ModelList>,
}

fn config(model: Option<&str>, agrees: bool, extra: &str) -> Config {
    let model = model
        .map(|m| format!("default_model = \"{m}\"\n"))
        .unwrap_or_default();
    parse_config(&format!(
        "{model}[run]\nprovider_sharing = {agrees}\n{extra}[engine]\npreview = [\"codex\"]\n"
    ))
    .unwrap()
}

fn resolved(c: &Case<'_>) -> Result<ResolvedRun, String> {
    let env = |k: &str| {
        (k == "HAMH_MODEL")
            .then(|| c.env.map(str::to_string))
            .flatten()
    };
    resolve_run_settings_with_stage_list(
        &config(c.config, c.agrees, ""),
        &env,
        &direct(c.engine, c.flags),
        false,
        c.list.as_ref(),
    )
    .map_err(|e| e.to_string())
}

/// The model of the resolved settings, which is the model of the request built from them.
fn chosen(c: &Case<'_>) -> (String, ModelSource) {
    let r = resolved(c).unwrap();
    let request = r.request(DirectInputs::default()).unwrap();
    assert_eq!(
        request.model, r.model.id,
        "the request names the chosen model"
    );
    (r.model.id.clone(), r.model.source)
}

#[test]
fn i1490d_the_default_path_takes_opus_5_6_only_with_the_mark_and_the_agreement() {
    // Every way the default path decides: nothing set, blank values, and `latest` at each layer.
    type Layers<'a> = (&'a [&'a str], Option<&'a str>, Option<&'a str>);
    let paths: [Layers<'_>; 7] = [
        (&[], None, None),
        (&[], Some(" "), None),
        (&[], Some(""), Some("latest")),
        (&["--model", "latest"], None, None),
        (&["--model", "LATEST"], Some("glm"), Some("sonnet")),
        (&[], Some("latest"), Some("sonnet")),
        (&[], None, Some("latest")),
    ];
    for (flags, env, config) in paths {
        for engine in ["cline", "opencode", "codex"] {
            for agrees in [false, true] {
                for (what, list) in [
                    ("marked", Some(served(OPUS, true))),
                    ("unmarked", Some(served(OPUS, false))),
                    ("older stage", Some(served(SONNET, false))),
                    ("not read", None),
                ] {
                    let want = match (engine, what, agrees) {
                        ("codex", _, _) => CODEX_SOL,
                        (_, "marked", true) => OPUS_56,
                        (_, "older stage", _) => SONNET,
                        _ => OPUS,
                    };
                    let case = Case {
                        engine,
                        flags,
                        env,
                        config,
                        agrees,
                        list,
                    };
                    let (id, source) = chosen(&case);
                    let at =
                        format!("{engine}, {what}, agrees {agrees}, {flags:?} {env:?} {config:?}");
                    assert_eq!(id, want, "{at}");
                    if want == OPUS_56 {
                        assert_eq!(source.label(), "default with AWS data review", "{at}");
                    }
                }
            }
        }
    }
}

#[test]
fn i1490d_the_flag_of_the_run_beats_the_setting_in_both_directions() {
    for engine in ["cline", "opencode"] {
        for (word, agrees, want) in [("on", false, OPUS_56), ("off", true, OPUS)] {
            let flags = ["--provider-sharing", word];
            let case = Case {
                engine,
                flags: &flags,
                env: None,
                config: None,
                agrees,
                list: Some(served(OPUS, true)),
            };
            assert_eq!(chosen(&case).0, want, "{engine} --provider-sharing {word}");
        }
    }
}

/// What stays: a model a layer names is that model, whatever the agreement and the mark say, and an empty flag is an error.
#[test]
fn i1490d_a_named_model_is_never_replaced_and_an_empty_flag_is_an_error() {
    for agrees in [false, true] {
        let list = || Some(served(OPUS, true));
        for (flags, env, config, want) in [
            (&["--model", "sonnet"][..], None, None, SONNET),
            (&["--model", OPUS], None, None, OPUS),
            (&[], Some("sonnet"), Some("latest"), SONNET),
            (&[], None, Some("opus"), OPUS),
        ] {
            let case = Case {
                engine: "cline",
                flags,
                env,
                config,
                agrees,
                list: list(),
            };
            assert_eq!(chosen(&case).0, want, "{flags:?} {env:?} {config:?}");
        }
        let mut args = direct("cline", &[]);
        args.model = Some(String::new());
        let none = |_: &str| None;
        let e = resolve_run_settings_with_stage_list(
            &config(None, agrees, ""),
            &none,
            &args,
            false,
            list().as_ref(),
        )
        .unwrap_err();
        assert!(e.to_string().contains("--model needs a model id"), "{e}");
    }
}

#[test]
fn i1490d_a_marked_row_this_ham_does_not_list_is_left_alone() {
    let mut v = serde_json::to_value(served(OPUS, true)).unwrap();
    for r in v["models"].as_array_mut().unwrap() {
        if r["id"] == OPUS_56 {
            r["id"] = json!("us.anthropic.claude-opus-9");
        }
    }
    let list: ModelList = serde_json::from_value(v).unwrap();
    let case = |agrees| Case {
        engine: "cline",
        flags: &[],
        env: None,
        config: None,
        agrees,
        list: Some(list.clone()),
    };
    assert_eq!(chosen(&case(true)).0, OPUS);
    assert_eq!(
        hint(&case(false), ""),
        None,
        "no word of a model this ham cannot start"
    );
}

// ---- the line -----------------------------------------------------------------------------------------------------------------------------

/// The line the resolved settings hold for the start, read from their debug text, so that this file names no member.
fn hint(c: &Case<'_>, extra: &str) -> Option<String> {
    let env = |k: &str| {
        (k == "HAMH_MODEL")
            .then(|| c.env.map(str::to_string))
            .flatten()
    };
    let r = resolve_run_settings_with_stage_list(
        &config(c.config, c.agrees, extra),
        &env,
        &direct(c.engine, c.flags),
        false,
        c.list.as_ref(),
    )
    .unwrap();
    let text = format!("{r:?}");
    let from = text.find("This run uses ")?;
    text[from..].split('"').next().map(str::to_string)
}

#[test]
fn i1490d_the_line_is_said_only_when_the_agreement_would_have_given_opus_5_6() {
    let case = |flags: &'static [&'static str], env, config, agrees, list| Case {
        engine: "cline",
        flags,
        env,
        config,
        agrees,
        list,
    };
    assert_eq!(
        hint(&case(&[], None, None, false, Some(served(OPUS, true))), "").as_deref(),
        Some(LINE)
    );
    assert_eq!(
        hint(
            &case(
                &["--model", "latest"],
                None,
                None,
                false,
                Some(served(OPUS, true))
            ),
            ""
        )
        .as_deref(),
        Some(LINE)
    );
    for (why, c, extra) in [
        (
            "the run agrees",
            case(&[], None, None, true, Some(served(OPUS, true))),
            "",
        ),
        (
            "no mark: an older stage or an operator's choice",
            case(&[], None, None, false, Some(served(OPUS, false))),
            "",
        ),
        (
            "the list was not read",
            case(&[], None, None, false, None),
            "",
        ),
        (
            "a named model",
            case(
                &["--model", "opus"],
                None,
                None,
                false,
                Some(served(OPUS, true)),
            ),
            "",
        ),
        (
            "a model of the environment",
            case(&[], Some("opus"), None, false, Some(served(OPUS, true))),
            "",
        ),
        (
            "a model of the file",
            case(&[], None, Some("opus"), false, Some(served(OPUS, true))),
            "",
        ),
        (
            "the setting is on and this run refuses",
            case(
                &["--provider-sharing", "off"],
                None,
                None,
                true,
                Some(served(OPUS, true)),
            ),
            "",
        ),
        (
            "the approved list would refuse Opus 5.6",
            case(&[], None, None, false, Some(served(OPUS, true))),
            "allowed_models = \"opus\"\n",
        ),
    ] {
        assert_eq!(hint(&c, extra), None, "{why}");
    }
    // What stays: a run of a series and a follow-up say none, whatever the settings would have given a new run.
    let series = case(
        &["--every", "day"],
        None,
        None,
        false,
        Some(served(OPUS, true)),
    );
    assert_eq!(hint(&series, ""), None, "a series");
    let mut follow_up = direct("cline", &[]);
    follow_up.continue_from = Some("01M4ZHFBV5SDX7J92E6YRH4QTW".into());
    let r = resolve_run_settings_with_stage_list(
        &config(None, false, ""),
        &|_: &str| None,
        &follow_up,
        false,
        Some(&served(OPUS, true)),
    )
    .unwrap();
    assert_eq!(r.model.id, OPUS);
    assert!(!format!("{r:?}").contains("This run uses "), "a follow-up");
    let codex = Case {
        engine: "codex",
        ..case(&[], None, None, false, Some(served(OPUS, true)))
    };
    assert_eq!(hint(&codex, ""), None, "Codex has no such row");
}

// ---- the approved list --------------------------------------------------------------------------------------------------------------------

#[test]
fn i1490d_an_approved_list_without_the_default_refuses_and_says_how_to_set_default_model() {
    let none = |_: &str| None;
    for (agrees, id, name) in [
        (false, OPUS, "Claude Opus 5.5"),
        (true, OPUS_56, "Claude Opus 5.6"),
    ] {
        let cfg = config(None, agrees, "allowed_models = \"sonnet\"\n");
        let e = resolve_run_settings_with_stage_list(
            &cfg,
            &none,
            &direct("cline", &[]),
            false,
            Some(&served(OPUS, true)),
        )
        .unwrap_err()
        .to_string();
        assert!(
            e.contains(&harness_protocol::model_choice::not_allowed_sentence(
                id,
                &[SONNET.to_string()]
            )),
            "{e}"
        );
        assert!(
            e.contains(&format!("{name} is the default model"))
                && e.contains("ham config set default_model"),
            "{e}"
        );
    }
    // A model the line names keeps the one sentence of the stage.
    let cfg = config(None, false, "allowed_models = \"sonnet\"\n");
    let e = resolve_run_settings_with_stage_list(
        &cfg,
        &none,
        &direct("cline", &["--model", "glm"]),
        false,
        None,
    )
    .unwrap_err()
    .to_string();
    assert_eq!(
        e,
        harness_protocol::model_choice::not_allowed_sentence(GLM, &[SONNET.to_string()])
    );
}

/// The help of the setting says which default a run gets on and off, and that a stage can have a default of its own.
#[test]
fn i1490d_the_help_of_the_setting_says_that_a_stage_can_have_another_default() {
    let help = ham_core::settings::Key::RunProviderSharing.row().help;
    for want in [
        "Claude Opus 5.6 where the stage offers it",
        "Claude Opus 5.5",
        "a stage can offer another default",
    ] {
        assert!(help.contains(want), "{want:?}: {help}");
    }
}
