//! Issue 1502: a run names the inference Region of its model with `--model-region` or `run.model_region`. A Region the model's row has no passing smoke
//! record in is refused before the start, `ham models`, the quota lines and the run card name the Region, and a run that names none is unchanged.
#![allow(clippy::unwrap_used)]

use ham_core::backends::{ModelRead, model_read_of};
use ham_core::command::{Command, DirectArgs, parse};
use ham_core::config::parse_config;
use ham_core::limits::quota_use_line;
use ham_core::models::{Catalog, ModelList, Models, QuotaState, render_models_with};
use ham_core::render::{FinalCard, final_card};
use ham_core::request::{DirectInputs, resolve_run_settings, resolve_run_settings_continuing};
use ham_core::route_list::routes_block;
use ham_core::state::RunState;
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::common::Engine;
use harness_protocol::envelope::Envelope;
use serde_json::{Value, json};

const RUN: &str = "01M88EMAFQ41X2S6X4YFVRNTG2";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";

fn args(extra: &[&str]) -> DirectArgs {
    let words = [&["Repair the parser", "--s3-only", "--direct"], extra].concat();
    match parse(&words).unwrap_or_else(|e| panic!("{e}")).command {
        Command::StartDirect(a) => a,
        other => panic!("not a start: {other:?}"),
    }
}

/// The start request of `args` with this `run.model_region` in the file, or the sentence that refuses it.
fn request(args: &DirectArgs, key: &str) -> Result<Value, String> {
    let file = match key {
        "" => "configVersion = 1\n".to_string(),
        r => format!("configVersion = 1\n[run]\nmodel_region = \"{r}\"\n"),
    };
    let cfg = parse_config(&file).map_err(|e| e.to_string())?;
    let run = resolve_run_settings(&cfg, &|_| None, args, false).map_err(|e| e.to_string())?;
    let request = run.request(DirectInputs::default());
    Ok(serde_json::to_value(request.map_err(|e| e.to_string())?).unwrap())
}

#[test]
fn i1502_the_flag_and_the_key_name_the_region_and_a_run_without_them_names_none() {
    let flag = ["--model-region", "us-east-1"];
    assert_eq!(
        request(&args(&flag), "").unwrap()["modelRegion"],
        "us-east-1"
    );
    assert_eq!(
        request(&args(&[]), "us-east-1").unwrap()["modelRegion"],
        "us-east-1"
    );
    assert_eq!(
        request(&args(&flag), "us-west-2").unwrap()["modelRegion"],
        "us-east-1",
        "the flag wins over the key"
    );
    assert_eq!(request(&args(&[]), "").unwrap().get("modelRegion"), None);
}

#[test]
fn i1502_a_region_without_a_record_is_refused_before_the_start_with_the_ones_the_model_has() {
    for e in [
        request(&args(&["--model-region", "eu-west-1"]), "").unwrap_err(),
        request(&args(&[]), "eu-west-1").unwrap_err(),
    ] {
        for words in [
            "Claude Opus 5.5",
            "\"eu-west-1\"",
            "its Regions are: us-east-1",
        ] {
            assert!(e.contains(words), "{words:?} is not in: {e}");
        }
    }
}

/// The key of the file goes with a model that the settings choose: a follow-up that keeps the model of its run keeps the Region of its run too, and a
/// review or a follow-up with `--model` takes the key as a new run does.
#[test]
fn i1502_the_key_goes_with_the_model_of_the_settings_and_not_with_a_kept_one() {
    let cfg = parse_config("configVersion = 1\n[run]\nmodel_region = \"us-east-1\"\n").unwrap();
    let region = |args: &DirectArgs, kept: Option<&str>| {
        let run =
            resolve_run_settings_continuing(&cfg, &|_| None, args, false, None, kept).unwrap();
        run.request(DirectInputs::default()).unwrap().model_region
    };
    let mut follow = args(&[]);
    follow.continue_from = Some(RUN.into());
    assert_eq!(
        region(&follow, Some(OPUS)),
        None,
        "the run it continues named none"
    );
    assert_eq!(
        region(&follow, None).as_deref(),
        Some("us-east-1"),
        "a review"
    );
    follow.model = Some("sonnet".into());
    assert_eq!(
        region(&follow, None).as_deref(),
        Some("us-east-1"),
        "--model"
    );
}

/// The list of a stage whose Claude Opus 5.5 has two Regions, each with its own quota and use.
fn served() -> ModelList {
    let quota = |region: &str, value: u64| {
        json!({"code": "L-A4430697", "account": "111122223333", "region": region, "state": "available", "value": value,
               "use": {"state": "read", "tokensPerMinute": value / 2, "windowMinutes": 15, "source": format!("CloudWatch {region}")}})
    };
    serde_json::from_value(json!({"default": OPUS, "models": [{
        "id": OPUS, "name": "Claude Opus 5.5", "vendor": "anthropic", "alias": "opus", "protocol": "converse", "region": "us-east-1",
        "contextTokens": 1000, "maxOutputTokens": 100, "selectable": true, "default": true, "tpmQuota": quota("us-east-1", 2_000_000),
        "moreRegions": [{"region": "us-west-2", "selectable": true, "tpmQuota": quota("us-west-2", 4_000_000)}]
    }]}))
    .unwrap()
}

#[test]
fn i1502_ham_models_and_the_quota_line_name_each_region() {
    let text = render_models_with(&served(), None, Engine::DEFAULT);
    assert!(text.contains("us-east-1, us-west-2: opus"), "{text}");
    let routes = routes_block(&served());
    let of = |region: &str| {
        routes
            .lines()
            .any(|l| l.contains(OPUS) && l.contains(region))
    };
    assert!(of("us-east-1") && of("us-west-2"), "{routes}");
    let line = quota_use_line(&served()).unwrap().detail;
    for words in [
        "1M",
        "2M",
        "4M",
        "CloudWatch us-east-1",
        "CloudWatch us-west-2",
    ] {
        assert!(line.contains(words), "{words:?} is not in: {line}");
    }
}

/// A list with the rows of two engines names the engine of each line: the same model can have other Regions on another engine.
#[test]
fn i1502_the_regions_of_a_list_of_two_engines_name_the_engine() {
    let mut list = served();
    let mut other = list.models[0].clone();
    other.engine = Some(Engine::OPENCODE);
    other.more_regions.clear();
    list.models.push(other);
    let text = render_models_with(&list, None, Engine::DEFAULT);
    for line in [
        "  Cline    us-east-1, us-west-2: opus\n",
        "  OpenCode us-east-1: opus\n",
    ] {
        assert!(text.contains(line), "{line:?} is not in: {text}");
    }
}

fn card(region: Option<&str>) -> String {
    let mut v = json!({"engine": "cline", "modelId": OPUS});
    if let Some(r) = region {
        v["region"] = json!(r);
    }
    let event: Envelope = serde_json::from_value(json!({
        "schemaVersion": 1, "eventId": "01M5A2R7K3C9XJ4D8E6F000001", "runId": RUN, "agentId": "direct", "seq": 1,
        "ts": "2026-12-10T04:20:45Z", "type": "session.started", "authority": "harness", "payload": {"kind": "inline", "value": v}
    }))
    .unwrap();
    let mut state = RunState::new(RUN);
    state.apply(event);
    final_card(&state.view(), &FinalCard::default())
}

#[test]
fn i1502_the_card_names_the_region_of_the_session_and_nothing_for_an_older_stage() {
    let named = card(Some("us-west-2"));
    assert!(
        named.contains("Region    us-west-2 (us. profile)"),
        "{named}"
    );
    assert!(!card(None).contains("Region "), "{}", card(None));
}

/// The shipped list with every route in us-east-1 alone, whatever Regions its rows gain, then changed by `edit`.
fn shipped(edit: impl Fn(&str, &mut Value)) -> Catalog {
    let text = include_str!("../../../engine/catalog/models.json");
    let mut v: Value = serde_json::from_str(text).unwrap();
    for row in v["models"].as_array_mut().unwrap() {
        if row.get("engine").is_none() {
            let id = row["id"].as_str().unwrap().to_string();
            row.as_object_mut().unwrap().remove("moreRegions");
            row["region"] = json!("us-east-1");
            let others = row.get_mut("alternateRoutes");
            for a in others.and_then(Value::as_array_mut).into_iter().flatten() {
                a["region"] = json!("us-east-1");
            }
            edit(&id, row);
        }
    }
    Catalog::parse(&v.to_string()).unwrap()
}

fn start(region: Option<&str>) -> StartDirectRunRequest {
    let mut v = json!({"prompt": "p", "target": {"mode": "s3-only"}, "model": OPUS});
    if let Some(r) = region {
        v["modelRegion"] = json!(r);
    }
    serde_json::from_value(v).unwrap()
}

/// The Region of a run is chosen at its start and stays: the models it can switch to are those with a record in that Region, called there.
#[test]
fn i1502_the_models_a_run_can_switch_to_are_those_of_its_region() {
    let west =
        json!([{"region": "us-west-2", "smokeRecordId": "test:west"}, {"region": "us-east-2"}]);
    let list = shipped(|id, row| {
        if [OPUS, SONNET].contains(&id) {
            row["moreRegions"] = west.clone();
        }
    });
    let routes = |region| {
        let routes = list.failover_of(&start(region)).into_iter();
        routes.map(|r| (r.id, r.region)).collect::<Vec<_>>()
    };
    assert_eq!(
        routes(Some("us-west-2")),
        [(SONNET.to_string(), "us-west-2".to_string())]
    );
    assert_eq!(routes(Some("us-east-2")), [], "no record there");
    let steps = |region| list.content_filter_chain_of(&start(region)).len();
    assert!(steps(Some("us-west-2")) == 0 && steps(None) > 0);
    let east = routes(None);
    assert_eq!(east, routes(Some("us-east-1")));
    assert!(
        east.len() > 1 && east.iter().all(|(_, r)| r == "us-east-1"),
        "{east:?}"
    );
}

/// The list of routes is cut at eight, and the last rows fall off it in the first Region. In a Region that few models have, they are routes, and GPT-6.2
/// Sol is the step to another vendor, which leaves out no route of another Region.
#[test]
fn i1502_a_late_row_of_the_region_is_not_cut_for_rows_of_another() {
    let (sol, astra) = ("us.openai.gpt-6.2-sol", "us.openai.gpt-6.2-astra");
    let list = shipped(|id, row| {
        if [OPUS, sol, astra].contains(&id) {
            row["moreRegions"] = json!([{"region": "us-west-2", "smokeRecordId": "test:west"}]);
        }
    });
    let west = start(Some("us-west-2"));
    let routes = list.failover_of(&west);
    let ids: Vec<&str> = routes.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, [sol, astra]);
    assert!(routes.iter().all(|r| r.region == "us-west-2"), "{routes:?}");
    assert!(list.failover_of(&start(None)).iter().all(|r| r.id != astra));
    let chain = list.content_filter_chain_of(&west);
    let steps: Vec<_> = chain.iter().flat_map(|s| &s.routes).collect();
    assert_eq!(steps, [&routes[0]]);
    assert!(chain[0].leaves_out.is_empty(), "GLM 5.3 is no route there");
}

/// A run that names no Region is in the first of its row, and its automatic fallbacks stay there: the other models and the chain of vendors.
#[test]
fn i1502_the_automatic_fallbacks_stay_in_the_first_region_of_the_row() {
    let list = shipped(|id, row| {
        if id == OPUS {
            row["region"] = json!("us-west-2");
            row["alternateRoutes"][0]["region"] = json!("us-west-2");
        }
    });
    let ids: Vec<String> = list
        .failover_of(&start(None))
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(ids, ["global.anthropic.claude-opus-5-5"]);
    let chain = list.content_filter_chain_for(Engine::DEFAULT, OPUS, false);
    assert!(chain.is_empty(), "{chain:?}");
}

/// A run on Claude Opus 5.5 in us-west-2 that switched to Claude Sonnet 5.5, and is over with the `run.completed` payload `end`.
fn switched(end: Option<Value>) -> RunState {
    let mut state = RunState::new(RUN);
    let mut apply = |n: u32, kind: &str, authority: &str, v: Value| {
        let event = json!({
            "schemaVersion": 1, "eventId": format!("01M5A2R7K3C9XJ4D8E6F{n:06}"), "runId": RUN, "agentId": "direct", "seq": n,
            "ts": "2026-12-10T04:20:45Z", "type": kind, "authority": authority, "payload": {"kind": "inline", "value": v}
        });
        state.apply(serde_json::from_value(event).unwrap());
    };
    let own = json!({"engine": "cline", "modelId": OPUS, "region": "us-west-2"});
    apply(1, "session.started", "harness", own);
    let switch = json!({"turn": 1, "kind": "provider-switch", "n": 1, "from": OPUS, "to": SONNET, "switchKind": "model", "class": "transient"});
    apply(2, "turn.progress", "agent", switch);
    if let Some(end) = end {
        apply(3, "run.completed", "harness", end);
    }
    state
}

/// The Region of a run stays, so a switch does not change the one the run screen names.
#[test]
fn i1502_after_a_switch_the_run_is_in_the_region_of_its_session() {
    assert_eq!(
        switched(None).view().region_now().as_deref(),
        Some("us-west-2 (global. profile, may serve from any Region)")
    );
}

/// The card of a finished run names the run's model, and the Region of that one, also after a switch.
#[test]
fn i1502_a_finished_run_that_switched_names_the_region_of_its_own_model() {
    let state = switched(Some(json!({"status": "cleared"})));
    let card = final_card(&state.view(), &FinalCard::default());
    assert!(card.contains("Model     Claude Opus 5.5"), "{card}");
    assert!(card.contains("Region    us-west-2 (us. profile)"), "{card}");
}

/// A finished run that says it ended on another model has that model on the card, so the profile kind of its Region is that model's.
#[test]
fn i1502_a_run_that_ended_on_another_model_names_the_profile_kind_of_that_one() {
    let detail = format!("Ran on {SONNET} after 1 switch.");
    let state = switched(Some(
        json!({"status": "cleared", "outcome": "reported_done", "detail": detail}),
    ));
    let card = final_card(&state.view(), &FinalCard::default());
    assert!(card.contains("Model     Claude Sonnet 5.5"), "{card}");
    assert!(
        card.contains("Region    us-west-2 (global. profile"),
        "{card}"
    );
}

/// Issue 1276: another backend can take a run when the Region of the run has a quota there; one that does not offer the Region cannot.
#[test]
fn i1502_another_backend_is_judged_by_the_region_of_the_run() {
    let mut list = served();
    let row = &mut list.models[0];
    row.more_regions[0].tpm_quota.as_mut().unwrap().state = QuotaState::Zero;
    let read = |region| model_read_of(&list, OPUS, None, region);
    assert_eq!(read(None), ModelRead::Takes);
    assert_eq!(read(Some("us-west-2")), ModelRead::QuotaZero);
    assert_eq!(read(Some("us-east-2")), ModelRead::Unlisted);
}

/// The catalog refuses a Region named twice or not at all, and a second Region on a model that needs AWS data review.
#[test]
fn i1502_the_catalog_refuses_a_repeated_a_blank_and_a_reviewed_region() {
    let parse = |region: &str, review: bool| {
        let row = json!({
            "id": OPUS, "name": "Claude Opus 5.5", "vendor": "anthropic", "alias": "opus", "default": true, "baseModelId": "anthropic.claude-opus-5-5",
            "protocol": "converse", "region": "us-east-1", "contextTokens": 1000, "maxOutputTokens": 100, "smokeRecordId": "test:east",
            "requiresProviderSharing": review, "moreRegions": [{"region": region, "smokeRecordId": "test:other"}]
        });
        let list = Models::parse(&json!({"schemaVersion": 1, "models": [row]}).to_string());
        list.map(|_| ()).map_err(|e| e.to_string())
    };
    assert_eq!(parse("us-west-2", false), Ok(()));
    for region in ["us-east-1", " "] {
        let e = parse(region, false).unwrap_err();
        assert!(e.contains("a blank or repeated Region"), "{e}");
    }
    let e = parse("us-west-2", true).unwrap_err();
    assert!(
        e.contains("needs AWS data review, so it has one Region"),
        "{e}"
    );
}
