//! Issue 16: the start option `--context <n|max>` (or `--context <model>=<n|max>`, which must name the run's model) sets the context window of
//! one run. It sets `engineConfig.settings.context.window_tokens` over the key of `engines/cline.toml` for that run only, adds the member when
//! the file sets none, keeps every other key of the file and writes no file. The value follows the rule of `context.window_tokens` (the protocol's
//! own check): a positive whole number or `max`. A second `--context`, 0, a negative number, a word and an empty value are usage errors at the
//! parse; a number above the run's model's window, another model's name and an engine whose key table has no `context.window_tokens` are refused
//! when the run's settings are resolved, before any request exists. These tests go through the parser, the one resolver of a run's settings and
//! the one merge `rules_cmd::direct_inputs_for` calls, so they hold for the command line, `ham continue` and the composer alike.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::config::{Config, parse_config};
use ham_core::engine_file;
use ham_core::request::{
    DirectInputs, direct_idempotency_key, resolve_run_settings, with_run_context,
};
use serde_json::{Value, json};

const PROMPT: &str = "Add a percent_change(a, b) function";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const OPUS: &str = "us.anthropic.claude-opus-5-5";

fn parse_start(extra: &[&str]) -> Result<Command, String> {
    let mut words = vec![PROMPT, "--s3-only", "--direct"];
    words.extend_from_slice(extra);
    parse(&words).map(|i| i.command).map_err(|e| e.to_string())
}

fn usage(extra: &[&str]) -> String {
    match parse_start(extra) {
        Ok(c) => panic!("{extra:?} parsed: {c:?}"),
        Err(e) => e,
    }
}

/// The request body of a start with `extra` and the engine file `file` (none: no file), through the resolver and the one merge of the start,
/// with the Idempotency-Key of one nonce.
fn body_of(cfg: &Config, extra: &[&str], file: Option<&str>) -> Result<Value, String> {
    let Command::StartDirect(a) = parse_start(extra)? else {
        panic!("{extra:?} is not a direct start");
    };
    let run = resolve_run_settings(cfg, &|_| None, &a, false).map_err(|e| e.to_string())?;
    let engine = run.engine.id;
    let from_file = file.and_then(|text| engine_file::read_text(text, engine).config);
    let inputs = DirectInputs {
        engine_config: with_run_context(from_file, engine, run.args.context.as_ref()),
        ..DirectInputs::default()
    };
    let r = run.request(inputs).map_err(|e| e.to_string())?;
    Ok(json!({
        "body": serde_json::to_value(&r).unwrap(),
        "key": direct_idempotency_key(&r, "i16c-nonce"),
    }))
}

/// The runs of these tests are on Claude Sonnet 5.5, which the option names, whatever the default model is.
fn on_sonnet() -> Config {
    Config {
        default_model: Some("sonnet".into()),
        ..Config::default()
    }
}

fn body(extra: &[&str], file: Option<&str>) -> Value {
    body_of(&on_sonnet(), extra, file).unwrap()
}

fn refused(extra: &[&str]) -> String {
    match body_of(&on_sonnet(), extra, None) {
        Ok(v) => panic!("{extra:?} was not refused: {v}"),
        Err(e) => e,
    }
}

// ---- 1. the parse ----------------------------------------------------------------------------------------------------------------------

#[test]
fn i16c_the_option_parses_a_number_max_and_the_model_forms_and_round_trips_through_to_argv() {
    let id_max = format!("{SONNET}=max");
    for extra in [
        vec!["--context", "200000"],
        vec!["--context", "max"],
        vec!["--context", "sonnet=200000"],
        vec!["--context", id_max.as_str()],
        vec!["--model", "opus", "--context", "opus=1000000"],
    ] {
        let mut words = vec![PROMPT, "--s3-only", "--direct"];
        words.extend(extra.iter().copied());
        let inv = parse(&words).unwrap_or_else(|e| panic!("{extra:?}: {e}"));
        let argv = inv.to_argv();
        assert!(
            argv.windows(2)
                .any(|w| w[0] == "--context" && w[1] == extra[extra.len() - 1]),
            "the start line keeps the option as typed: {argv:?}"
        );
        assert_eq!(
            parse(&argv.iter().map(String::as_str).collect::<Vec<_>>()).unwrap(),
            inv,
            "{argv:?}"
        );
    }
    // `ham continue` takes it too, and its start line keeps it.
    let inv = parse(&[
        "continue",
        "01M4ZHFBV5SDX7J92E6YRH4QTW",
        "now the docs",
        "--context",
        "120000",
    ])
    .unwrap();
    let argv = inv.to_argv();
    assert!(
        argv.windows(2).any(|w| w == ["--context", "120000"]),
        "{argv:?}"
    );
    assert_eq!(
        parse(&argv.iter().map(String::as_str).collect::<Vec<_>>()).unwrap(),
        inv
    );
}

#[test]
fn i16c_zero_a_negative_a_word_an_empty_value_and_a_second_option_are_usage_errors() {
    for (extra, want) in [
        (vec!["--context", "0"], "a positive whole number or max"),
        (vec!["--context", "-5"], "--context"),
        (vec!["--context", "abc"], "a positive whole number or max"),
        (vec!["--context", "1.5"], "a positive whole number or max"),
        (vec!["--context", ""], "a positive whole number or max"),
        (vec!["--context", "m="], "a positive whole number or max"),
        (vec!["--context", "=5000"], "--context"),
        (
            vec!["--context", "sonnet=0"],
            "a positive whole number or max",
        ),
        (vec!["--context"], "--context needs a value"),
        (
            vec!["--context", "200000", "--context", "max"],
            "--context is given twice",
        ),
    ] {
        let e = usage(&extra);
        assert!(
            e.contains(want) && e.contains("--context"),
            "{extra:?}: {e}"
        );
    }
    // Without `--direct` it is refused as the other options of a direct run are.
    let e = parse(&[PROMPT, "--s3-only", "--context", "200000"])
        .unwrap_err()
        .to_string();
    assert!(e.contains("--context is an option of a direct run"), "{e}");
}

// ---- 2. the request --------------------------------------------------------------------------------------------------------------------

#[test]
fn i16c_the_option_alone_adds_the_member_with_the_window() {
    let v = body(&["--context", "200000"], None);
    assert_eq!(
        v["body"]["engineConfig"],
        json!({"engine": "cline", "schema": 1, "settings": {"context": {"window_tokens": 200000}}}),
        "{v}"
    );
    let v = body(&["--context", "max"], None);
    assert_eq!(
        v["body"]["engineConfig"]["settings"],
        json!({"context": {"window_tokens": "max"}}),
        "{v}"
    );
    // No option and no file: no member, the request of before.
    assert!(body(&[], None)["body"].get("engineConfig").is_none());
}

#[test]
fn i16c_the_option_and_the_file_key_with_one_value_give_one_body_and_one_idempotency_key() {
    let by_option = body(&["--context", "200000"], None);
    let by_file = body(&[], Some("schema = 1\n[context]\nwindow_tokens = 200000\n"));
    assert_eq!(by_option["body"], by_file["body"]);
    assert_eq!(by_option["key"], by_file["key"]);
    // The model form names the run's model: the same request again.
    let by_alias = body(&["--context", "sonnet=200000"], None);
    assert_eq!(by_alias["body"], by_file["body"]);
    assert_eq!(by_alias["key"], by_file["key"]);
    let max_by_option = body(&["--context", &format!("{SONNET}=max")], None);
    let max_by_file = body(
        &[],
        Some("schema = 1\n[context]\nwindow_tokens = \"max\"\n"),
    );
    assert_eq!(max_by_option, max_by_file);
}

#[test]
fn i16c_the_option_wins_over_the_file_key_and_keeps_every_other_key_of_the_file() {
    let file = "# mine\nschema = 1\n[reasoning]\neffort = \"low\"\n[context]\nwindow_tokens = 500000\ncompaction = \"basic\"\n[tools]\ndisable = [\"spawn_agent\"]\n";
    let v = body(&["--context", "120000"], Some(file));
    assert_eq!(
        v["body"]["engineConfig"],
        json!({"engine": "cline", "schema": 1, "settings": {
            "context": {"compaction": "basic", "window_tokens": 120000},
            "reasoning": {"effort": "low"},
            "tools": {"disable": ["spawn_agent"]},
        }}),
        "{v}"
    );
    // `max` means the model's own window for this run, even when the file sets a lower one.
    let v = body(&["--context", "max"], Some(file));
    assert_eq!(
        v["body"]["engineConfig"]["settings"]["context"]["window_tokens"], "max",
        "{v}"
    );
    // A file without the key gets it added beside its own keys.
    let v = body(
        &["--context", "64000"],
        Some("schema = 1\n[reasoning]\neffort = \"high\"\n"),
    );
    assert_eq!(
        v["body"]["engineConfig"]["settings"],
        json!({"context": {"window_tokens": 64000}, "reasoning": {"effort": "high"}}),
        "{v}"
    );
    // Without the option the file's own value goes.
    let v = body(&[], Some(file));
    assert_eq!(
        v["body"]["engineConfig"]["settings"]["context"]["window_tokens"],
        500000
    );
}

// ---- 3. the refusals -------------------------------------------------------------------------------------------------------------------

#[test]
fn i16c_a_number_above_the_models_window_is_refused_in_the_stages_words() {
    let e = refused(&["--context", "1000001"]);
    assert_eq!(
        e,
        "--context 1,000,001 exceeds the 1,000,000-token context window for Claude Sonnet 5.5."
    );
    // The window of the run's model decides: GPT-6.1 Sol has 920,000.
    let e = refused(&["--model", "sol-6.1", "--context", "950000"]);
    assert!(
        e.contains("exceeds the 920,000-token context window for GPT-6.1 Sol"),
        "{e}"
    );
    // The model's own window is allowed.
    assert!(body(&["--context", "1000000"], None)["body"]["engineConfig"].is_object());
    // The model of `default_model` decides when no `--model` is given.
    let cfg = parse_config("configVersion = 1\ndefault_model = \"sol-6.1\"\n").unwrap();
    let e = body_of(&cfg, &["--context", "950000"], None).unwrap_err();
    assert!(
        e.contains("920,000-token context window for GPT-6.1 Sol"),
        "{e}"
    );
}

#[test]
fn i16c_another_models_name_is_refused_with_both_names() {
    let e = refused(&["--context", "opus=200000"]);
    assert!(
        e.contains("opus") && e.contains("Claude Sonnet 5.5") && e.contains("--context"),
        "{e}"
    );
    let e = refused(&["--model", "opus", "--context", &format!("{SONNET}=max")]);
    assert!(e.contains(SONNET) && e.contains("Claude Opus 5.5"), "{e}");
    // A word that names no model at all is refused the same way.
    let e = refused(&["--context", "gpt-9=200000"]);
    assert!(
        e.contains("gpt-9") && e.contains("Claude Sonnet 5.5"),
        "{e}"
    );
    // The id of the run's model is taken.
    let v = body(
        &["--model", OPUS, "--context", &format!("{OPUS}=5000")],
        None,
    );
    assert_eq!(
        v["body"]["engineConfig"]["settings"]["context"]["window_tokens"],
        5000
    );
}

#[test]
fn i16c_an_engine_without_a_context_window_setting_is_refused_and_names_the_engine() {
    for value in ["200000", "max"] {
        let e = refused(&["--engine", "opencode", "--context", value]);
        assert!(
            e.contains("OpenCode")
                && e.contains("no context window setting")
                && e.contains("--context"),
            "{e}"
        );
    }
}

#[test]
fn i16c_a_model_with_no_passing_smoke_record_is_refused_before_the_context_check() {
    // The built-in list has no row without a smoke record, so a list of the test's own stands in: the resolver's model check refuses first.
    let row = |id: &str, smoked: bool| {
        let mut v = json!({"id": id, "name": format!("Name of {id}"), "vendor": "v", "baseModelId": "v.n", "protocol": "converse",
            "region": "us-east-1", "contextTokens": 200000, "maxOutputTokens": 8192});
        if smoked {
            v["smokeRecordId"] = json!("s6:x+K3:y");
            v["smokedAt"] = json!("2026-10-06T21:35:00Z");
            v["default"] = json!(true);
            v["alias"] = json!("one");
        }
        v
    };
    let doc = json!({"schemaVersion": 1, "models": [row("a.one", true), row("a.two", false)]});
    let models = ham_core::models::Models::parse(&doc.to_string()).unwrap();
    let Command::StartDirect(a) =
        parse_start(&["--model", "a.two", "--context", "100000"]).unwrap()
    else {
        panic!("not a start");
    };
    let e = ham_core::request::resolve_run_settings_in(
        &models,
        &Config::default(),
        &|_| None,
        &a,
        false,
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("smoke"), "{e}");
}

#[test]
fn i16c_the_help_of_a_run_names_the_option_and_its_check() {
    for text in [
        ham_core::help::top_text(),
        ham_core::help::command_text("continue").unwrap(),
    ] {
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains("--context <n|max>"), "{flat}");
        assert!(flat.contains("context.window_tokens"), "{flat}");
    }
}

/// Review of issue 16: the run's model that `<model>=` must name is the one the start resolves, so `HAMH_MODEL` decides it when no `--model`
/// is given.
#[test]
fn i16c_the_model_of_hamh_model_is_the_model_the_option_must_name() {
    let Command::StartDirect(a) = parse_start(&["--context", "opus=200000"]).unwrap() else {
        panic!("not a start");
    };
    let env = |k: &str| (k == "HAMH_MODEL").then(|| "opus".to_string());
    let run = resolve_run_settings(&Config::default(), &env, &a, false).unwrap();
    assert_eq!(run.model.id, OPUS);
    let Command::StartDirect(a) = parse_start(&["--context", "sonnet=200000"]).unwrap() else {
        panic!("not a start");
    };
    let e = resolve_run_settings(&Config::default(), &env, &a, false)
        .unwrap_err()
        .to_string();
    assert!(e.contains("this run's model is Claude Opus 5.5"), "{e}");
}

/// Review of issue 16: every refusal sentence of `--context` that the user guide quotes is the sentence `ham` gives for that number and that
/// model of the built-in list (a quoted refusal holds for any wording of the guide around it).
#[test]
fn i16c_each_refusal_the_user_guide_quotes_is_the_one_ham_gives() {
    let guide = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/user-guide.md"
    ))
    .unwrap();
    let mut quoted = 0;
    for piece in guide.split("\"--context ").skip(1) {
        let Some(sentence) = piece.split('"').next() else {
            continue;
        };
        let Some((number, rest)) = sentence.split_once(" exceeds the ") else {
            continue;
        };
        let Some((_, name)) = rest.split_once("-token context window for ") else {
            continue;
        };
        let name = name.trim_end_matches('.');
        let model = ham_core::models::builtin()
            .models()
            .iter()
            .find(|m| m.name == name)
            .unwrap_or_else(|| {
                panic!("the guide quotes a refusal for {name:?}, which is no model of the list")
            });
        let digits: String = number.chars().filter(char::is_ascii_digit).collect();
        let e = refused(&["--model", &model.id, "--context", &digits]);
        assert_eq!(
            format!("--context {sentence}"),
            e,
            "the guide quotes a refusal ham does not give"
        );
        quoted += 1;
    }
    assert!(
        quoted >= 1,
        "the user guide quotes the refusal of a number above the window"
    );
}
