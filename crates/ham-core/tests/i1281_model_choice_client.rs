//! Issue 1281: the client of model choice. `ham say <runId> --model <id|alias> <text>` parses into `Command::Say` with the model, which the
//! client resolves against the model list and sends as `SendMessageRequest.model`; the line it rebuilds parses the same. `run.allowed_models`
//! is the run's approved model list: ids or aliases separated by commas, each stored as its full id, sent as `allowedModels`; nothing set
//! sends no member, and a start whose model is off the list is refused before anything is sent, in the sentence the stage uses.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::config::parse_config;
use ham_core::messages::with_model;
use ham_core::request::{DirectInputs, resolve_run_settings};
use ham_core::settings::{DefaultValue, Group, Key, Kind};
use harness_protocol::messages::MessageMode;
use harness_protocol::model_choice::not_allowed_sentence;

const RUN: &str = "01K6A0000000000000000000S7";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";

#[test]
fn i1281_say_takes_a_model_and_rebuilds_it() {
    let inv = parse(&["say", RUN, "go on on Sonnet", "--next", "--model", "sonnet"]).unwrap();
    match &inv.command {
        Command::Say { model, next, .. } => {
            assert_eq!(model.as_deref(), Some("sonnet"));
            assert!(*next);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(parse(&inv.to_argv()).unwrap(), inv);
    let plain = parse(&["say", RUN, "go on", "--next"]).unwrap();
    assert!(matches!(&plain.command, Command::Say { model: None, .. }));
}

#[test]
fn i1281_a_model_is_a_message_and_never_an_answer() {
    // A model goes with a message: without --next or --now it is a message for after the turn, and never beside --request.
    let inv = parse(&["say", RUN, "go on", "--model", "sonnet"]).unwrap();
    assert!(
        matches!(&inv.command, Command::Say { next: true, .. }),
        "{inv:?}"
    );
    assert!(
        parse(&[
            "say",
            RUN,
            "go on",
            "--model",
            "sonnet",
            "--request",
            "01K6A0000000000000000000R1"
        ])
        .is_err()
    );
    assert!(parse(&["say", RUN, "go on", "--model"]).is_err());
    assert!(parse(&["finish", RUN, "--model", "sonnet"]).is_err());
}

#[test]
fn i1281_the_message_carries_the_full_id_of_an_alias() {
    let req = with_model(
        ham_core::messages::plain(
            "01M5A2R7K3C9XJ4D8E6F000001".into(),
            "go on",
            MessageMode::Next,
        ),
        "sonnet",
    )
    .unwrap();
    assert_eq!(req.model.as_deref(), Some(SONNET));
    let e = with_model(
        ham_core::messages::plain(
            "01M5A2R7K3C9XJ4D8E6F000001".into(),
            "go on",
            MessageMode::Next,
        ),
        "no-such-model",
    )
    .unwrap_err();
    assert!(e.contains("no-such-model"), "{e}");
}

#[test]
fn i1281_the_registry_has_the_list_with_nothing_set_by_default() {
    let key = Key::lookup("run.allowed_models").expect("the registry knows the key");
    assert_eq!(key, Key::RunAllowedModels);
    let row = key.row();
    assert_eq!(row.file, ("run", "allowed_models"));
    assert_eq!(row.kind, Kind::Models);
    assert_eq!(row.default, DefaultValue::Absent);
    assert_eq!(row.wire, Some("allowedModels"));
    assert_eq!(row.group, Group::Limits);
    assert_eq!(row.label, "Allowed models");
}

fn start(
    config: &str,
    model: &str,
) -> Result<harness_protocol::api::v1::StartDirectRunRequest, String> {
    let Command::StartDirect(args) =
        parse(&["Fix the parser", "--s3-only", "--direct", "--model", model])
            .unwrap()
            .command
    else {
        panic!("not a start");
    };
    let cfg = parse_config(config).unwrap();
    resolve_run_settings(&cfg, &|_| None, &args, false)
        .map_err(|e| e.to_string())?
        .request(DirectInputs::default())
        .map_err(|e| e.to_string())
}

#[test]
fn i1281_the_list_reaches_the_request_as_full_ids_and_nothing_set_sends_no_member() {
    let r = start(
        "configVersion = 1\n[run]\nallowed_models = \"opus, sonnet\"\n",
        OPUS,
    )
    .unwrap();
    assert_eq!(r.allowed_models, [OPUS, SONNET]);
    let none = start("", OPUS).unwrap();
    assert!(none.allowed_models.is_empty());
    assert!(
        serde_json::to_value(&none)
            .unwrap()
            .get("allowedModels")
            .is_none()
    );
}

#[test]
fn i1281_a_start_off_the_list_is_refused_before_anything_is_sent() {
    let e = start(
        "configVersion = 1\n[run]\nallowed_models = \"opus\"\n",
        SONNET,
    )
    .unwrap_err();
    assert!(
        e.contains(&not_allowed_sentence(SONNET, &[OPUS.into()])),
        "{e}"
    );
}

#[test]
fn i1281_a_list_with_a_name_that_is_no_model_is_refused_when_read() {
    let e =
        parse_config("configVersion = 1\n[run]\nallowed_models = \"opus, nope\"\n").unwrap_err();
    assert!(e.to_string().contains("nope"), "{e}");
}

/// A switch the user asked for with `ham say --model` (class `requested`) says so in plain words, never "after a failure".
#[test]
fn i1281_a_requested_switch_says_you_asked_for_it() {
    use harness_protocol::envelope::{Authority, Envelope, EventType, Payload, SCHEMA_VERSION};
    let e = Envelope {
        schema_version: SCHEMA_VERSION,
        event_id: "01M5A2R7K3C9XJ4D8E6F000009".into(),
        run_id: RUN.into(),
        agent_id: Some("direct".into()),
        task_id: None,
        seq: 9,
        authority: Authority::Agent,
        event_type: EventType::TurnProgress,
        ts: "2026-12-10T08:00:00Z".into(),
        payload: Payload::Inline {
            value: serde_json::json!({"turn": 1, "kind": "provider-switch", "n": 1, "from": OPUS, "to": SONNET,
                "switchKind": "model", "class": "requested"}),
        },
    };
    let n = ham_core::notice::notice_of(&e).unwrap();
    assert_eq!(
        n.text,
        "Switched to another model (switch 1): Claude Opus 5.5 to Claude Sonnet 5.5, as you asked."
    );
}

// ---- review of issue 1281: the client lines of run.allowed_models and ham say --model that no test reached ---------------------

/// `--model` is given once: a second one is a usage error that names the flag; `--now` keeps the interrupt and the rebuilt line says so.
#[test]
fn dnew_r45bcov_say_refuses_a_second_model_and_keeps_now() {
    let e = parse(&["say", RUN, "go on", "--model", "opus", "--model", "sonnet"]).unwrap_err();
    assert!(e.to_string().contains("--model is given twice"), "{e}");
    let inv = parse(&["say", RUN, "go on", "--now", "--model", "sonnet"]).unwrap();
    match &inv.command {
        Command::Say {
            model, next, now, ..
        } => {
            assert_eq!(model.as_deref(), Some("sonnet"));
            assert!(*now && !*next, "--now keeps the interrupt");
        }
        other => panic!("{other:?}"),
    }
    let argv = inv.to_argv();
    assert!(
        argv.windows(2).any(|w| w == ["--model", "sonnet"]),
        "{argv:?}"
    );
    assert_eq!(parse(&argv).unwrap(), inv);
}

/// `ham config set run.allowed_models` stores the full ids of the names given, joined by `, `; `get` reads them back and the request
/// carries them. An empty entry, a name the model list does not know and a model named twice (also through its alias) are refused in words
/// that name them, and the file stays as it was.
#[test]
fn dnew_r45bcov_config_set_stores_full_ids_and_refuses_a_bad_list() {
    use ham_core::config::{Config, allowed_models, get_key, models_setting, set_key};
    let cfg = set_key(&Config::default(), "run.allowed_models", "opus , sonnet").unwrap();
    let stored = format!("{OPUS}, {SONNET}");
    assert_eq!(
        get_key(&cfg, "run.allowed_models").unwrap().as_deref(),
        Some(stored.as_str())
    );
    assert_eq!(allowed_models(&cfg), [OPUS, SONNET]);
    assert!(allowed_models(&Config::default()).is_empty());
    let empty = models_setting("opus,,sonnet").unwrap_err();
    assert!(empty.contains("empty"), "{empty}");
    let unknown = models_setting("opus, nope").unwrap_err();
    assert!(unknown.contains("nope"), "{unknown}");
    let twice = models_setting(&format!("opus, {OPUS}")).unwrap_err();
    assert!(
        twice.contains("holds already") && twice.contains(OPUS),
        "{twice}"
    );
    let e = set_key(&Config::default(), "run.allowed_models", "opus, nope").unwrap_err();
    assert!(e.to_string().contains("nope"), "{e}");
}

/// The file's value must be text in quotes: a number or a list of TOML is refused when the file is read, with words that say what it holds.
#[test]
fn dnew_r45bcov_a_list_that_is_not_text_is_refused_when_read() {
    for value in ["3", "[\"opus\"]"] {
        let e = parse_config(&format!(
            "configVersion = 1\n[run]\nallowed_models = {value}\n"
        ))
        .unwrap_err();
        assert!(
            e.to_string()
                .contains("model ids or aliases separated by commas"),
            "{value}: {e}"
        );
    }
}

/// The registry's words of the kind: the type column of the reference table and the kind's own word.
#[test]
fn dnew_r45bcov_the_kind_of_the_list_has_its_words() {
    assert_eq!(Kind::Models.word(), "models");
    assert_eq!(
        Kind::Models.type_text(),
        "model ids or aliases separated by commas"
    );
    // Finding 8 of the review: the help says a run never moves to a model off the list, not to another model.
    let help = Key::RunAllowedModels.row().help;
    assert!(
        help.contains("never moves to a model off the list"),
        "{help}"
    );
    assert!(!help.contains("never moves to another"), "{help}");
}

/// `ham help say` names `--model` in a usage form and in its options, with the words of the approved list.
#[test]
fn dnew_r45bcov_the_help_of_say_names_the_model_option() {
    let t = ham_core::help::command_text("say").unwrap();
    assert!(
        t.contains("ham say <runId> <text> --model <id|alias> [--now]"),
        "{t}"
    );
    assert!(t.contains("--model <id|alias>"), "{t}");
    let flat: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(flat.contains("run.allowed_models"), "{flat}");
}
