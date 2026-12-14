//! Issue 524 (Codex as an engine): control-api over a test catalog that holds a smoked and a pending Codex row (`engine: "codex"`, `protocol:
//! "mantle-responses"`): the shipped `models.json` without its own Codex rows (issue 1332 added them with their smoke records), plus those two. The pending row is refused with `model-not-smoked`, whatever the build's profiles; the smoked row
//! passes the pair check, and with the Codex profile in the build (lane 3) control-api lets it through; a build without the profile would
//! refuse it with `unknown-engine`. `ham` still refuses Codex until its row in the client's table of engines is `Available`; the model list
//! names the smoked row under the Codex engine only, and no failover of a Cline or OpenCode run names a Codex row.
#![allow(clippy::unwrap_used)]

use control_api::direct::engine_refusal;
use control_api::direct_models::models_response_of_catalog;
use ham_core::models::Catalog;
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::common::{Engine, Protocol};
use serde_json::{Value, json};

const MODELS_JSON: &str = include_str!("../../../engine/catalog/models.json");
/// A Codex row names the Mantle route `aws-mantle/<base id>`, the form the session policy grants Mantle for (the parser refuses another).
const SMOKED: &str = "aws-mantle/openai.gpt-6.2-sol";
const PENDING: &str = "aws-mantle/openai.gpt-6.2-astra";
/// A stand-in Service Quotas code of the right form; a Mantle route's code is a live fact the maintainers read.
const STAND_IN_CODE: &str = "L-0524C0DE";

fn codex() -> Engine {
    Engine::new("codex").unwrap()
}

fn codex_row(id: &str, alias: &str, smoke: Option<&str>) -> Value {
    let mut row = json!({
        "engine": "codex", "id": id, "name": id, "vendor": "openai", "alias": alias,
        "baseModelId": id.strip_prefix("aws-mantle/").unwrap_or(id), "protocol": "mantle-responses", "region": "us-east-1",
        "tpmQuotaCode": STAND_IN_CODE, "contextTokens": 920000, "maxOutputTokens": 128000
    });
    if let Some(s) = smoke {
        row["smokeRecordId"] = json!(s);
    }
    row
}

fn catalog(smoked: bool) -> Catalog {
    let mut v: Value = serde_json::from_str(MODELS_JSON).unwrap();
    let rows = v["models"].as_array_mut().unwrap();
    // The shipped Codex rows (issue 1332) reuse the ids of the test rows: the test rows are the only Codex rows here.
    rows.retain(|m| m["engine"] != "codex");
    if smoked {
        rows.push(codex_row(SMOKED, "sol", Some("i524g:test:codex:sol")));
    }
    rows.push(codex_row(PENDING, "astra", None));
    Catalog::parse(&v.to_string()).unwrap_or_else(|e| panic!("{e}"))
}

fn request(model: &str, engine: Option<&str>) -> StartDirectRunRequest {
    let mut b = json!({
        "prompt": "Add percent_change(a, b) with tests",
        "target": {"mode": "s3-only"},
        "model": model,
        "rules": []
    });
    if let Some(e) = engine {
        b["engine"] = json!(e);
    }
    serde_json::from_value(b).unwrap()
}

#[test]
fn i524g_a_pending_codex_row_is_refused_with_model_not_smoked() {
    for smoked in [false, true] {
        let c = catalog(smoked);
        let e = engine_refusal(&c, &request(PENDING, Some("codex"))).unwrap();
        assert_eq!((e.status, e.code), (422, "model-not-smoked"), "{e:?}");
        assert!(
            e.message.contains(PENDING) && e.message.contains("codex"),
            "{}",
            e.message
        );
    }
    // The same id on the default engine, which has no row of it, is refused too.
    let e = engine_refusal(&catalog(true), &request(PENDING, None)).unwrap();
    assert_eq!(e.status, 422, "{e:?}");
}

#[test]
fn i524g_a_smoked_codex_row_passes_the_pair_check_and_waits_only_for_the_profile() {
    let c = catalog(true);
    let refused = engine_refusal(&c, &request(SMOKED, Some("codex")));
    let has_profile = harness_core::engine_profile::known_engine("codex").is_ok();
    match (has_profile, refused) {
        (true, r) => assert_eq!(r, None),
        (false, Some(e)) => {
            assert_eq!((e.status, e.code), (422, "unknown-engine"), "{e:?}");
            // The engines a run may name need a profile, so the words never offer Codex while the build has none.
            assert!(
                !e.message.contains("codex,") && !e.message.ends_with("codex"),
                "{}",
                e.message
            );
        }
        (false, None) => panic!("a run started on an engine this build has no profile for"),
    }
    // A Codex row is no choice of the other engines (the default engine answers in its own words, `unknown-model`, as ever).
    let e = engine_refusal(&c, &request(SMOKED, Some("cline"))).unwrap();
    assert_eq!((e.status, e.code), (422, "unknown-model"), "{e:?}");
    let e = engine_refusal(&c, &request(SMOKED, Some("opencode"))).unwrap();
    assert_eq!((e.status, e.code), (422, "model-not-smoked"), "{e:?}");
}

#[test]
fn i524g_the_model_list_names_the_smoked_codex_row_under_codex_only() {
    for smoked in [false, true] {
        let rows = models_response_of_catalog(&catalog(smoked)).rows;
        let codex_rows: Vec<_> = rows.iter().filter(|r| r.engine == codex()).collect();
        let ids: Vec<&str> = codex_rows.iter().map(|r| r.profile_id.as_str()).collect();
        assert_eq!(
            ids,
            if smoked { vec![SMOKED] } else { vec![] },
            "smoked {smoked}"
        );
        for r in codex_rows {
            assert_eq!(r.protocol, Protocol::MantleResponses);
        }
        assert!(
            rows.iter()
                .filter(|r| r.profile_id == SMOKED || r.profile_id == PENDING)
                .all(|r| r.engine == codex()),
            "a Codex id under another engine"
        );
        let list = catalog(smoked).list();
        for row in list
            .models
            .iter()
            .filter(|r| r.id == SMOKED || r.id == PENDING)
        {
            assert_eq!(row.engine, Some(codex()), "{}", row.id);
            assert_eq!(row.selectable, row.id == SMOKED, "{}", row.id);
        }
    }
}

#[test]
fn i524g_no_failover_of_a_cline_or_opencode_run_names_a_codex_row() {
    let c = catalog(true);
    for engine in [Engine::CLINE, Engine::OPENCODE] {
        for home in c.for_engine(engine).unwrap().models() {
            for sharing in [false, true] {
                for r in c.failover_routes_for(engine, &home.id, sharing) {
                    assert!(
                        r.id != SMOKED && r.id != PENDING,
                        "{engine} {}: {}",
                        home.id,
                        r.id
                    );
                    assert_ne!(
                        r.protocol,
                        Protocol::MantleResponses,
                        "{engine} {}",
                        home.id
                    );
                }
            }
        }
    }
}
