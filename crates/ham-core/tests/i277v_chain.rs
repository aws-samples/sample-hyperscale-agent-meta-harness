//! Issue 277: the chain of vendors is data. A row of `engine/catalog/models.json` may name, in `contentFilterNext`, the similar-class model
//! of the next vendor; the chain of a run follows the names from the model it chose, and a run whose content filter blocked every model of
//! one vendor moves to the next vendor's model. Claude Opus 5.5 and Claude Sonnet 5.5 name GPT-6.2 Sol in both engines.

#![allow(clippy::unwrap_used)]

use ham_core::models::{Catalog, ModelsError, builtin_catalog};
use harness_protocol::common::Engine;
use serde_json::{Value, json};

const OPUS_US: &str = "us.anthropic.claude-opus-5-5";
const OPUS_GL: &str = "global.anthropic.claude-opus-5-5";
const SONNET_GL: &str = "global.anthropic.claude-sonnet-5-5";
const SOL_US: &str = "us.openai.gpt-6.1-sol";
const GLM: &str = "us.zai.glm-5.3";
const FABLE_GL: &str = "global.anthropic.claude-fable-5-2";
const NEW_SOL_US: &str = "us.openai.gpt-6.2-sol";
const NEW_SOL_GL: &str = "global.openai.gpt-6.2-sol";
const NEW_ASTRA_US: &str = "us.openai.gpt-6.2-astra";

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// The models of the chain of `chosen`, by id.
fn chain(catalog: &Catalog, engine: Engine, chosen: &str, sharing: bool) -> Vec<String> {
    catalog
        .content_filter_chain_for(engine, chosen, sharing)
        .into_iter()
        .map(|s| s.model_id)
        .collect()
}

fn doc() -> Value {
    serde_json::from_str(include_str!("../../../engine/catalog/models.json")).unwrap()
}

fn row_mut<'a>(d: &'a mut Value, engine: Option<&str>, id: &str) -> &'a mut Value {
    d["models"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|r| r["id"] == id && r.get("engine").and_then(Value::as_str) == engine)
        .unwrap()
}

/// A selectable row of a made-up vendor, for a catalog of a test: no model of it ships.
fn made_up(engine: Option<&str>, id: &str, vendor: &str) -> Value {
    let mut r = json!({
        "id": id, "name": "Third", "vendor": vendor, "baseModelId": id.split_once('.').unwrap().1,
        "protocol": "converse", "region": "us-east-1", "contextTokens": 900000, "maxOutputTokens": 64000,
        "smokeRecordId": "s6:made-up:us-east-1:converse:2026-12-11/smoke-made-up.json", "smokedAt": "2026-12-11T00:00:00Z"
    });
    if let Some(e) = engine {
        r["engine"] = json!(e);
    }
    r
}

#[test]
fn i277v_the_chain_of_opus_and_sonnet_is_gpt_6_2_sol_in_both_engines() {
    let catalog = builtin_catalog();
    for engine in [Engine::CLINE, Engine::OPENCODE] {
        for chosen in [OPUS_US, SONNET_GL] {
            assert_eq!(
                chain(catalog, engine, chosen, false),
                strs(&[NEW_SOL_US]),
                "{engine}: {chosen}"
            );
        }
    }
    // The routes of the member: its own route and its other profile on Cline, its one route on OpenCode.
    let cline = catalog.content_filter_chain_for(Engine::CLINE, OPUS_US, false);
    let ids: Vec<&str> = cline[0].routes.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, [NEW_SOL_US, NEW_SOL_GL]);
    let oc = catalog.content_filter_chain_for(Engine::OPENCODE, OPUS_US, false);
    let ids: Vec<&str> = oc[0].routes.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, [NEW_SOL_US]);
    // A chosen alternate route is the same model.
    assert_eq!(
        chain(catalog, Engine::CLINE, OPUS_GL, false),
        strs(&[NEW_SOL_US])
    );
}

#[test]
fn i277v_the_models_that_end_as_today_have_no_chain() {
    let catalog = builtin_catalog();
    for engine in [Engine::CLINE, Engine::OPENCODE] {
        for chosen in [
            SOL_US,
            NEW_SOL_US,
            NEW_ASTRA_US,
            FABLE_GL,
            GLM,
            "us.nobody.model",
        ] {
            assert!(
                chain(catalog, engine, chosen, true).is_empty(),
                "{engine}: {chosen}"
            );
        }
    }
}

/// The Cline list of Opus 5.5 holds GLM 5.3, whose switch with GPT-6.2 Sol was not measured: the step names it as a route the session
/// leaves out once it is on the new model. The OpenCode lists hold no GLM 5.3, so their step leaves nothing out.
#[test]
fn i277v_the_step_names_the_routes_of_the_list_that_the_move_leaves_out() {
    let catalog = builtin_catalog();
    let step = &catalog.content_filter_chain_for(Engine::CLINE, OPUS_US, false)[0];
    assert_eq!(step.leaves_out, strs(&[GLM]));
    let step = &catalog.content_filter_chain_for(Engine::CLINE, SONNET_GL, false)[0];
    assert_eq!(step.leaves_out, strs(&[GLM]));
    let step = &catalog.content_filter_chain_for(Engine::OPENCODE, OPUS_US, false)[0];
    assert!(step.leaves_out.is_empty(), "{:?}", step.leaves_out);
}

/// After a move, no route the session can still move to is a model unmeasured against the model it is on: for every home of both engines
/// and every member of its chain, the list less the routes the step leaves out holds no pair that was not measured.
#[test]
fn i277v_no_list_of_either_engine_holds_both_models_of_an_unmeasured_pair_after_the_move() {
    let catalog = builtin_catalog();
    let mut steps_read = 0;
    for engine in catalog.engines() {
        let list = catalog.for_engine(engine).unwrap();
        for home in list.models() {
            for sharing in [false, true] {
                let failover = list.failover_routes_for(&home.id, sharing);
                for step in catalog.content_filter_chain_for(engine, &home.id, sharing) {
                    steps_read += 1;
                    let member = list.find(&step.model_id).unwrap();
                    for r in &failover {
                        let of = list.find_route(&r.id).unwrap();
                        let left_out = step.leaves_out.contains(&r.id);
                        assert_eq!(
                            left_out,
                            ham_core::models::switch_unmeasured(&of.id, &member.id),
                            "{engine}: {} then {}: {}",
                            home.id,
                            member.id,
                            r.id
                        );
                    }
                    for id in &step.leaves_out {
                        assert!(failover.iter().any(|r| &r.id == id), "{id}");
                    }
                }
            }
        }
    }
    assert!(steps_read >= 4, "{steps_read}");
}

/// The chain is data: a row of a made-up third vendor, named on the GPT-6.2 Sol row, is third in the chain, with no change of code.
#[test]
fn i277v_a_third_vendors_row_named_on_the_second_joins_the_chain_with_no_code() {
    let mut d = doc();
    d["models"]
        .as_array_mut()
        .unwrap()
        .push(made_up(None, "us.zzz.third-1", "zzz"));
    row_mut(&mut d, None, NEW_SOL_US)["contentFilterNext"] = json!("us.zzz.third-1");
    let catalog = Catalog::parse(&d.to_string()).unwrap();
    assert_eq!(
        chain(&catalog, Engine::CLINE, OPUS_US, false),
        strs(&[NEW_SOL_US, "us.zzz.third-1"])
    );
    // A run that chose GPT-6.2 Sol starts its chain at the third vendor.
    assert_eq!(
        chain(&catalog, Engine::CLINE, NEW_SOL_US, false),
        strs(&["us.zzz.third-1"])
    );
    // The other engine has no such row: its chain is what it was.
    assert_eq!(
        chain(&catalog, Engine::OPENCODE, OPUS_US, false),
        strs(&[NEW_SOL_US])
    );
}

#[test]
fn i277v_the_chain_ends_at_a_vendor_it_already_holds() {
    let mut d = doc();
    // GPT-6.2 Sol names Claude Sonnet 5.5, whose vendor opened the chain of an Opus run.
    row_mut(&mut d, None, NEW_SOL_US)["contentFilterNext"] = json!(SONNET_GL);
    let catalog = Catalog::parse(&d.to_string()).unwrap();
    assert_eq!(
        chain(&catalog, Engine::CLINE, OPUS_US, false),
        strs(&[NEW_SOL_US])
    );
    assert_eq!(
        chain(&catalog, Engine::CLINE, NEW_SOL_US, false),
        strs(&[SONNET_GL])
    );
}

#[test]
fn i277v_a_name_that_is_no_row_of_the_engine_or_a_row_of_the_same_vendor_is_refused() {
    let refused = |engine: Option<&str>, id: &str, next: &str| -> String {
        let mut d = doc();
        row_mut(&mut d, engine, id)["contentFilterNext"] = json!(next);
        match Catalog::parse(&d.to_string()) {
            Err(ModelsError::Invalid(m)) => m,
            other => panic!("{other:?}"),
        }
    };
    let m = refused(None, OPUS_US, "us.nobody.model");
    assert!(
        m.contains(OPUS_US) && m.contains("contentFilterNext") && m.contains("us.nobody.model"),
        "{m}"
    );
    let m = refused(None, OPUS_US, SONNET_GL);
    assert!(
        m.contains("contentFilterNext") && m.contains("same vendor"),
        "{m}"
    );
    // A row of another engine's list is no row of this engine's.
    let mut d = doc();
    d["models"]
        .as_array_mut()
        .unwrap()
        .push(made_up(Some("opencode"), "us.zzz.only-oc", "zzz"));
    row_mut(&mut d, None, OPUS_US)["contentFilterNext"] = json!("us.zzz.only-oc");
    assert!(Catalog::parse(&d.to_string()).is_err());
    // A model that names itself names its own vendor.
    let m = refused(None, NEW_SOL_US, NEW_SOL_US);
    assert!(m.contains("same vendor"), "{m}");
}

/// A name that forms an unmeasured pair with the chosen model, or with an earlier member, is skipped and the chain goes on past it.
#[test]
fn i277v_a_member_that_forms_an_unmeasured_pair_is_skipped() {
    let mut d = doc();
    d["models"]
        .as_array_mut()
        .unwrap()
        .push(made_up(None, "us.zzz.third-1", "zzz"));
    // Claude Fable 5.2 is unmeasured against GPT-6.2 Sol: a Fable run skips GPT-6.2 Sol and goes on to the third vendor.
    row_mut(&mut d, None, FABLE_GL)["contentFilterNext"] = json!(NEW_SOL_US);
    row_mut(&mut d, None, NEW_SOL_US)["contentFilterNext"] = json!("us.zzz.third-1");
    let catalog = Catalog::parse(&d.to_string()).unwrap();
    assert_eq!(
        chain(&catalog, Engine::CLINE, FABLE_GL, true),
        strs(&["us.zzz.third-1"])
    );
    // GPT-6.2 Sol names GLM 5.3, unmeasured against it: an Opus run's chain holds Sol and stops there.
    let mut d = doc();
    row_mut(&mut d, None, NEW_SOL_US)["contentFilterNext"] = json!(GLM);
    let catalog = Catalog::parse(&d.to_string()).unwrap();
    assert_eq!(
        chain(&catalog, Engine::CLINE, OPUS_US, false),
        strs(&[NEW_SOL_US])
    );
}

#[test]
fn i277v_a_member_that_needs_provider_sharing_is_skipped_unless_the_run_may_use_it() {
    let mut d = doc();
    let mut z = made_up(None, "us.zzz.third-1", "zzz");
    z["requiresProviderSharing"] = json!(true);
    let mut y = made_up(None, "us.yyy.home-1", "yyy");
    y["requiresProviderSharing"] = json!(true);
    y["contentFilterNext"] = json!(NEW_SOL_US);
    d["models"].as_array_mut().unwrap().push(z);
    d["models"].as_array_mut().unwrap().push(y);
    row_mut(&mut d, None, NEW_SOL_US)["contentFilterNext"] = json!("us.zzz.third-1");
    let catalog = Catalog::parse(&d.to_string()).unwrap();
    // A run that is on no sharing model never moves to one, whatever its setting says.
    for sharing in [false, true] {
        assert_eq!(
            chain(&catalog, Engine::CLINE, OPUS_US, sharing),
            strs(&[NEW_SOL_US]),
            "{sharing}"
        );
    }
    // A run that is on a sharing model itself with sharing on may; with sharing off it is refused at its start, and its chain has no such member.
    assert_eq!(
        chain(&catalog, Engine::CLINE, "us.yyy.home-1", true),
        strs(&[NEW_SOL_US, "us.zzz.third-1"])
    );
    assert_eq!(
        chain(&catalog, Engine::CLINE, "us.yyy.home-1", false),
        strs(&[NEW_SOL_US])
    );
}

/// Part (b) of the brief is kept as the lead decided: the failover lists of every model stay what they were; the chain travels beside them.
#[test]
fn i277v_the_failover_lists_hold_no_chain_route_the_lists_stay() {
    let catalog = builtin_catalog();
    let ids: Vec<String> = catalog
        .failover_routes_for(Engine::CLINE, OPUS_US, false)
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(
        ids,
        strs(&[
            OPUS_GL,
            SONNET_GL,
            "us.anthropic.claude-sonnet-5-5",
            SOL_US,
            "global.openai.gpt-6.1-sol",
            "us.openai.gpt-6-astra",
            "global.openai.gpt-6-astra",
            GLM
        ])
    );
}
