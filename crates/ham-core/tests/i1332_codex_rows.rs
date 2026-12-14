//! Issue 1332 (step 3 of 5): the Codex rows of the model list. `engine/catalog/models.json` lists a model for Codex when, and only when, a passing
//! Codex smoke record exists for
//! it, and the row stands on that file: the id, the record id, the time, the Region, the protocol and the engine release, with the record's two binary
//! hashes equal to the pins of the worker image (the adapter bundle of `engine/profiles/codex.toml`, the Codex binary of `engine/lock.toml`). Each
//! row names the Mantle input tokens-per-minute quota of its route. No switch between the two Codex models has been measured, so a Codex run gets no
//! failover route, and no Cline or OpenCode list names a Codex row. The client still refuses Codex (step 5 waits for the stage gate QG-X).
#![allow(clippy::unwrap_used)]

use ham_core::engines::{self, EngineState};
use ham_core::models::{self, Model};
use harness_protocol::common::{Engine, Protocol};
use serde_json::Value;
use std::path::PathBuf;

const SOL: &str = "aws-mantle/openai.gpt-6.2-sol";
const ASTRA: &str = "aws-mantle/openai.gpt-6.2-astra";
/// The Mantle input tokens-per-minute quota code of each row (service code `bedrock`, us-east-1, read with ListServiceQuotas).
const INPUT_QUOTA_CODES: [(&str, &str); 2] = [(SOL, "L-90349BF7"), (ASTRA, "L-5A84392F")];

fn codex() -> Engine {
    Engine::new("codex").unwrap()
}

fn catalog_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../engine/catalog")
}

/// Every `smoke-codex-*.json` of the catalog directory: (file name, parsed record), in name order.
fn smoke_records() -> Vec<(String, Value)> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(catalog_dir()).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if name.starts_with("smoke-codex-") && name.ends_with(".json") {
            let text = std::fs::read_to_string(&path).unwrap();
            out.push((name, serde_json::from_str(&text).unwrap()));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn codex_rows() -> &'static [Model] {
    models::builtin_catalog()
        .for_engine(codex())
        .map(|l| l.models())
        .unwrap_or_default()
}

fn read_toml(rel: &str) -> toml::Value {
    let text = std::fs::read_to_string(catalog_dir().join(rel)).unwrap();
    toml::from_str(&text).unwrap()
}

/// The adapter's release and bundle digest of `engine/profiles/codex.toml`, and the Codex binary digest of `engine/lock.toml` `[codex]`.
fn pins() -> (String, String, String) {
    let profile = read_toml("../profiles/codex.toml");
    let lock = read_toml("../lock.toml");
    (
        profile["version"].as_str().unwrap().to_string(),
        profile["binary"]["sha256"].as_str().unwrap().to_string(),
        lock["codex"]["binarySha256"].as_str().unwrap().to_string(),
    )
}

/// What binds a row to its record file, or the parts in which the two differ.
fn stands_on(row: &Model, record: &Value) -> Result<(), String> {
    let (version, bundle, binary) = pins();
    let id = record["model"]["id"].as_str().unwrap_or_default();
    let mut wrong: Vec<&str> = Vec::new();
    let mut need = |ok: bool, what: &'static str| {
        if !ok {
            wrong.push(what);
        }
    };
    need(row.id == id, "the id");
    need(row.engine == codex(), "the engine of the row");
    need(
        row.smoke_record_id.as_deref() == record["smokeRecordId"].as_str(),
        "the record id",
    );
    need(
        row.smoked_at.as_deref() == record["smokedAt"].as_str(),
        "the time",
    );
    need(
        Some(row.region.as_str()) == record["route"]["region"].as_str(),
        "the Region",
    );
    need(
        row.protocol == Protocol::MantleResponses
            && record["route"]["protocol"] == "mantle-responses",
        "the protocol",
    );
    need(
        Some(row.base_model_id.as_str()) == record["model"]["acpValue"].as_str(),
        "the bare id",
    );
    need(record["engine"] == "codex", "the engine of the record");
    need(
        record["engineVersion"].as_str() == Some(version.as_str()),
        "the engine release",
    );
    need(
        record["engineBinarySha256"].as_str() == Some(bundle.as_str()),
        "the adapter bundle",
    );
    need(
        record["codexBinarySha256"].as_str() == Some(binary.as_str()),
        "the Codex binary",
    );
    need(record["result"] == "pass", "a passing record");
    need(row.selectable(), "a selectable row");
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{id}: the row and its record differ in: {}",
            wrong.join(", ")
        ))
    }
}

#[test]
fn i1332_codex_has_a_row_for_each_passing_record_and_for_no_other() {
    let records = smoke_records();
    let passing: Vec<&(String, Value)> = records
        .iter()
        .filter(|(_, r)| r["result"] == "pass")
        .collect();
    let mut want: Vec<String> = passing
        .iter()
        .map(|(_, r)| r["model"]["id"].as_str().unwrap().to_string())
        .collect();
    want.sort();
    assert_eq!(want, [ASTRA, SOL], "the two passing Codex records");
    let mut have: Vec<String> = codex_rows().iter().map(|m| m.id.clone()).collect();
    have.sort();
    assert_eq!(
        have, want,
        "a Codex row for each passing record, none without one"
    );
    for (name, record) in &records {
        assert_eq!(
            name,
            &format!(
                "smoke-codex-{}.json",
                record["model"]["acpValue"].as_str().unwrap()
            )
        );
    }
}

#[test]
fn i1332_each_codex_row_stands_on_its_record_file() {
    let records = smoke_records();
    assert_eq!(records.len(), 2, "two Codex record files");
    for (name, record) in &records {
        let id = record["model"]["id"].as_str().unwrap();
        let row = codex_rows()
            .iter()
            .find(|m| m.id == id)
            .unwrap_or_else(|| panic!("{name} has no Codex row"));
        stands_on(row, record).unwrap();
    }
    for row in codex_rows() {
        assert!(
            records
                .iter()
                .any(|(_, r)| r["model"]["id"] == row.id.as_str()),
            "the Codex row {} has no record file",
            row.id
        );
    }
}

#[test]
fn i1332_the_codex_rows_are_sol_then_astra_with_their_names_figures_and_one_default() {
    let ids: Vec<&str> = codex_rows().iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, [SOL, ASTRA]);
    let want = [
        (SOL, "GPT-6.2 Sol", "sol", true),
        (ASTRA, "GPT-6.2 Astra", "astra", false),
    ];
    for (row, (id, name, alias, default)) in codex_rows().iter().zip(want) {
        assert_eq!(row.id, id);
        assert_eq!(row.name, name, "{id}");
        assert_eq!(row.vendor, "openai", "{id}");
        assert_eq!(row.alias.as_deref(), Some(alias), "{id}");
        assert_eq!(row.default, default, "{id}");
        assert_eq!(
            Some(row.base_model_id.as_str()),
            id.strip_prefix("aws-mantle/"),
            "{id}"
        );
        assert_eq!(row.region, "us-east-1", "{id}");
        assert_eq!(
            (row.context_tokens, row.max_output_tokens),
            (920_000, 128_000),
            "{id}"
        );
        // Codex has smoked no second route and has no reasoning record of its own: the row claims neither.
        assert!(row.alternate_routes.is_empty(), "{id}");
        assert!(row.reasoning.is_none(), "{id}");
        assert!(row.content_filter_next.is_none(), "{id}");
        assert!(!row.requires_provider_sharing, "{id}");
    }
    let list = models::builtin_catalog().for_engine(codex()).unwrap();
    assert_eq!(list.default_model().map(|m| m.id.as_str()), Some(SOL));
}

#[test]
fn i1332_each_codex_row_names_the_mantle_input_quota_code_of_its_route() {
    assert_eq!(codex_rows().len(), INPUT_QUOTA_CODES.len());
    for (id, code) in INPUT_QUOTA_CODES {
        let row = codex_rows()
            .iter()
            .find(|m| m.id == id)
            .unwrap_or_else(|| panic!("no Codex row {id}"));
        assert_eq!(row.tpm_quota_code.as_deref(), Some(code), "{id}");
    }
}

#[test]
fn i1332_both_codex_rows_are_choices_of_codex_with_no_failover_route() {
    let catalog = models::builtin_catalog();
    for id in [SOL, ASTRA] {
        assert_eq!(catalog.check(codex(), id).map(|m| m.id.as_str()), Ok(id));
        for sharing in [false, true] {
            assert!(
                catalog.failover_routes_for(codex(), id, sharing).is_empty(),
                "{id}: a Codex run switches to no other model (no switch between the two was measured)"
            );
        }
        // A Codex row is no choice of the other engines.
        assert!(catalog.check(Engine::CLINE, id).is_err(), "{id}");
        assert!(catalog.check(Engine::OPENCODE, id).is_err(), "{id}");
    }
}

#[test]
fn i1332_no_cline_or_opencode_failover_list_names_a_codex_row() {
    let catalog = models::builtin_catalog();
    assert!(!codex_rows().is_empty(), "the catalog lists Codex rows");
    for engine in [Engine::CLINE, Engine::OPENCODE] {
        for home in catalog.for_engine(engine).unwrap().models() {
            for sharing in [false, true] {
                for r in catalog.failover_routes_for(engine, &home.id, sharing) {
                    assert!(
                        r.id != SOL && r.id != ASTRA,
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

#[test]
fn i1332_the_client_still_refuses_codex() {
    let e = engines::find("codex").expect("the table names Codex");
    assert_eq!(e.state, EngineState::NotAvailable);
    assert!(engines::available().iter().all(|e| e.id != "codex"));
    // The rows are in the list the client compiles in, so only the engine table keeps Codex out.
    assert!(!codex_rows().is_empty(), "the catalog lists Codex rows");
}
