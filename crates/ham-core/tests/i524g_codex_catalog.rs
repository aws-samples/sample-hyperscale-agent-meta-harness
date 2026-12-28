//! Issue 524 (Codex as an engine; Codex runs only the GPT models on Bedrock): the one parser of the model list admits Codex rows, which
//! name `engine: "codex"` and the Mantle Responses route (`protocol: "mantle-responses"`), on a test catalog: the shipped `models.json` without its own
//! Codex rows (issue 1332 added them with their smoke records), plus the test rows below. A Codex row without a smoke record is pending and refused (`model-not-smoked`);
//! one with a record is a choice of the Codex list only, never a failover target of a Cline or OpenCode run, and the model table names its engine
//! as a person reads it: Codex.
#![allow(clippy::unwrap_used)]

use ham_core::models::{Catalog, ModelRefusal, render_models_with};
use harness_protocol::common::{Engine, Protocol};
use serde_json::{Value, json};

const MODELS_JSON: &str = include_str!("../../../engine/catalog/models.json");
/// The catalog id of a Codex row: the Mantle route `aws-mantle/<base id>`, the form for which the session policy grants Mantle
/// (`crates/dispatcher/src/policy.rs`) and the form agentd maps to the bare Mantle id Codex's `model` option takes (`openai.` and the model, no
/// inference-profile prefix, what OpenAI's Bedrock guide names for the Responses API on Mantle: source-reported; the live ids are the
/// maintainers' smoke).
const SMOKED: &str = "aws-mantle/openai.gpt-6.2-sol";
const PENDING: &str = "aws-mantle/openai.gpt-6.2-astra";
/// A stand-in Service Quotas code of the right form: a Mantle route's quota code is a live fact the maintainers read.
const STAND_IN_CODE: &str = "L-0524C0DE";

fn codex() -> Engine {
    Engine::new("codex").unwrap()
}

/// The shipped document without its Codex rows (issue 1332), so the test rows below, which reuse their ids, are the only Codex rows.
fn shipped_without_codex() -> Value {
    let mut v: Value = serde_json::from_str(MODELS_JSON).unwrap();
    v["models"]
        .as_array_mut()
        .unwrap()
        .retain(|m| m["engine"] != "codex");
    v
}

fn codex_row(id: &str, name: &str, alias: &str, smoke: Option<&str>) -> Value {
    let mut row = json!({
        "engine": "codex", "id": id, "name": name, "vendor": "openai", "alias": alias,
        "baseModelId": id.strip_prefix("aws-mantle/").unwrap_or(id), "protocol": "mantle-responses", "region": "us-east-1",
        "tpmQuotaCode": STAND_IN_CODE, "contextTokens": 920000, "maxOutputTokens": 128000
    });
    if let Some(s) = smoke {
        row["smokeRecordId"] = json!(s);
        row["smokedAt"] = json!("2026-12-10T00:00:00Z");
    }
    row
}

/// The shipped rows of Cline and OpenCode plus a smoked and a pending Codex row.
pub(crate) fn catalog_with_codex() -> Catalog {
    let mut v = shipped_without_codex();
    let rows = v["models"].as_array_mut().unwrap();
    rows.push(codex_row(
        SMOKED,
        "GPT-6.2 Sol",
        "sol",
        Some("i524g:test:codex:sol"),
    ));
    rows.push(codex_row(PENDING, "GPT-6.2 Astra", "astra", None));
    Catalog::parse(&v.to_string()).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn i524g_the_parser_admits_codex_rows_on_the_mantle_responses_route() {
    let c = catalog_with_codex();
    assert!(c.engines().contains(&codex()), "{:?}", c.engines());
    assert_eq!(
        c.engines()[0],
        Engine::DEFAULT,
        "the default engine stays first"
    );
    let list = c.for_engine(codex()).unwrap();
    let ids: Vec<&str> = list.models().iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, [SMOKED, PENDING]);
    for m in list.models() {
        assert_eq!(m.engine, codex());
        assert_eq!(m.protocol, Protocol::MantleResponses, "{}", m.id);
        assert_eq!(m.tpm_quota_code.as_deref(), Some(STAND_IN_CODE));
    }
    // The shipped lists of the other engines are what they were.
    let shipped = Catalog::parse(MODELS_JSON).unwrap();
    for e in shipped.engines().into_iter().filter(|e| *e != codex()) {
        assert_eq!(c.for_engine(e), shipped.for_engine(e), "{e}");
    }
}

#[test]
fn i524g_a_pending_codex_row_is_refused_and_a_smoked_one_is_a_choice_of_codex_only() {
    let c = catalog_with_codex();
    let e = c.check(codex(), PENDING).unwrap_err();
    assert!(
        matches!(e, ModelRefusal::NotSmokedForEngine { .. }),
        "{e:?}"
    );
    assert_eq!(e.code(), "model-not-smoked");
    assert_eq!(c.check(codex(), SMOKED).unwrap().id, SMOKED);
    // A Codex row is no choice of the other engines: the default engine, whose list does not name the id, answers in its own words as ever;
    // OpenCode, whose list does not name it either, says the pair has no smoke record.
    let e = c.check(Engine::CLINE, SMOKED).unwrap_err();
    assert_eq!(e.code(), "unknown-model", "{e}");
    let e = c.check(Engine::OPENCODE, SMOKED).unwrap_err();
    assert_eq!(e.code(), "model-not-smoked", "{e}");
    // A Converse route of the same model is no Codex choice.
    assert!(c.check(codex(), "us.openai.gpt-6.2-sol").is_err());
}

#[test]
fn i524g_no_failover_of_a_cline_or_opencode_run_names_a_codex_row() {
    let c = catalog_with_codex();
    let codex_ids: Vec<String> = c
        .for_engine(codex())
        .unwrap()
        .models()
        .iter()
        .map(|m| m.id.clone())
        .collect();
    for engine in [Engine::CLINE, Engine::OPENCODE] {
        for home in c.for_engine(engine).unwrap().models() {
            for sharing in [false, true] {
                for r in c.failover_routes_for(engine, &home.id, sharing) {
                    assert!(!codex_ids.contains(&r.id), "{engine} {}: {}", home.id, r.id);
                    assert_eq!(r.protocol, Protocol::Converse, "{engine} {}", home.id);
                }
            }
        }
    }
    // A Codex run switches only among the smoked Codex rows: with one, it has none.
    assert!(c.failover_routes_for(codex(), SMOKED, false).is_empty());
}

#[test]
fn i524g_the_model_table_names_the_codex_rows_by_the_engines_display_name() {
    let list = catalog_with_codex().list();
    let text = render_models_with(&list, None, harness_protocol::common::Engine::DEFAULT, &[]);
    let lines: Vec<&str> = text.lines().skip(1).take_while(|l| !l.is_empty()).collect();
    let mut seen = 0;
    for (line, row) in lines.iter().zip(&list.models) {
        if row.engine == Some(codex()) {
            seen += 1;
            assert!(line[2..].starts_with("Codex "), "{line}");
        }
    }
    assert_eq!(seen, 2, "{text}");
    assert!(
        !text.contains(" codex "),
        "the profile word is no display name:\n{text}"
    );
}

/// X7: the parser refuses a Codex row, or an alias of
/// one, that names another vendor's model, by the row's id; a GPT row passes, smoked or pending.
#[test]
fn i524_a_codex_row_of_another_vendors_model_is_refused_by_the_parser() {
    let base = shipped_without_codex();
    let with = |row: Value| {
        let mut v = base.clone();
        v["models"].as_array_mut().unwrap().push(row);
        Catalog::parse(&v.to_string())
    };
    assert!(with(codex_row(SMOKED, "GPT-6.2 Sol", "sol", Some("i524:x7:sol"))).is_ok());
    assert!(with(codex_row(PENDING, "GPT-6.2 Astra", "astra", None)).is_ok());
    // A Claude model under its own vendor, and a Claude id that claims the vendor openai: both refused, naming the row.
    let mut claude = codex_row(
        "anthropic.claude-opus-5-5",
        "Claude Opus 5.5",
        "opus",
        Some("i524:x7:opus"),
    );
    claude["vendor"] = json!("anthropic");
    let err = with(claude).unwrap_err().to_string();
    assert!(
        err.contains("engine codex")
            && err.contains("anthropic.claude-opus-5-5")
            && err.contains("GPT"),
        "{err}"
    );
    let disguised = codex_row(
        "anthropic.claude-opus-5-5",
        "Claude Opus 5.5",
        "opus",
        Some("i524:x7:opus"),
    );
    let err = with(disguised).unwrap_err().to_string();
    assert!(err.contains("anthropic.claude-opus-5-5"), "{err}");
    // An alias of a Codex row that names another vendor's model is refused too.
    let err = with(codex_row(
        SMOKED,
        "GPT-6.2 Sol",
        "claude-opus",
        Some("i524:x7:sol"),
    ))
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("alias") && err.contains("claude-opus"),
        "{err}"
    );
    // The rows of Cline and OpenCode keep every vendor.
    let vendors: Vec<&str> = base["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["vendor"].as_str())
        .collect();
    assert!(vendors.iter().any(|v| *v != "openai"), "{vendors:?}");
}

/// Issue 524: a Codex row, and any row on the Mantle Responses route, names the Mantle route `aws-mantle/<base id>`, the
/// one form the session policy grants Mantle for and agentd maps back to the row's own id. A row in the bare form (`openai.gpt-6.2-sol`) would
/// get foundation-model grants and no Mantle grant, so the parser refuses it and names the form; the Mantle form passes.
#[test]
fn int_x_codexfix_a_codex_or_mantle_responses_row_id_names_the_mantle_route() {
    let base = shipped_without_codex();
    let with = |row: Value| {
        let mut v = base.clone();
        v["models"].as_array_mut().unwrap().push(row);
        Catalog::parse(&v.to_string())
    };
    assert!(with(codex_row(SMOKED, "GPT-6.2 Sol", "sol", Some("x:sol"))).is_ok());
    for bare in ["openai.gpt-6.2-sol", "us.openai.gpt-6.2-sol"] {
        let mut row = codex_row(bare, "GPT-6.2 Sol", "sol", Some("x:sol"));
        row["baseModelId"] = json!("openai.gpt-6.2-sol");
        let err = with(row).unwrap_err().to_string();
        assert!(
            err.contains(bare) && err.contains("aws-mantle/"),
            "{bare}: {err}"
        );
    }
    // A row of another engine on the Mantle Responses route is held to the same form.
    let mut cline = codex_row(
        "openai.gpt-6.2-sol",
        "GPT-6.2 Sol",
        "mantle-sol",
        Some("x:sol"),
    );
    cline["engine"] = json!("cline");
    let err = with(cline).unwrap_err().to_string();
    assert!(err.contains("aws-mantle/"), "{err}");
}
