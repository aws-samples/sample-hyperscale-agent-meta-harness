//! Issue 1490, step 2: Claude Opus 5.6 (`us.anthropic.claude-opus-5-6`, short name `opus-5.6`) has a row for Cline and a row for OpenCode in
//! `engine/catalog/models.json`, each on a committed live record of 2026-12-21, each appended after the last row of its engine. The model needs
//! AWS data review, as Claude Fable 5.2 does, and names no tokens-per-minute quota code: Service Quotas lists no such quota for it. `opus`
//! stays Claude Opus 5.5, which is also the default model; the new model is chosen by its full id or `opus-5.6`, and it is the default of a run that
//! agrees to AWS data review (`defaultWithReview`, tests/i1490d_default_model.rs).
//!
//! The failover lists follow from the shipped rule (`Models::failover_routes_for`) and the one pair added to the unmeasured switches (GLM 5.3 and
//! Opus 5.6: GLM 5.3 answered no call when the switches of Opus 5.6 were recorded). Every list of every row of both engines was computed on the
//! base and on this change; the only lists that move are those of Opus 5.6 itself and the OpenCode list of Claude Fable 5.2 with sharing on.
#![allow(clippy::unwrap_used)]

use ham_core::models::{
    self, AlternateRoute, Catalog, DEFAULT_MODEL_ID, Model, ModelReasoning, Models, builtin_catalog,
};
use harness_protocol::common::{Engine, Protocol};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

const MODELS_JSON: &str = include_str!("../../../engine/catalog/models.json");

const OPUS_56: &str = "us.anthropic.claude-opus-5-6";
const OPUS_56_GL: &str = "global.anthropic.claude-opus-5-6";
const OPUS_US: &str = "us.anthropic.claude-opus-5-5";
const OPUS_GL: &str = "global.anthropic.claude-opus-5-5";
const SONNET_GL: &str = "global.anthropic.claude-sonnet-5-5";
const SONNET_US: &str = "us.anthropic.claude-sonnet-5-5";
const SOL_US: &str = "us.openai.gpt-6.1-sol";
const SOL_GL: &str = "global.openai.gpt-6.1-sol";
const ASTRA_US: &str = "us.openai.gpt-6-astra";
const GLM: &str = "us.zai.glm-5.3";
const FABLE_GL: &str = "global.anthropic.claude-fable-5-2";
const NEW_SOL_US: &str = "us.openai.gpt-6.2-sol";
const NEW_ASTRA_US: &str = "us.openai.gpt-6.2-astra";

/// The S6 record behind the Cline row and the OpenCode record behind the OpenCode row, with the SHA-256 of the committed bytes (the members of
/// the maintainers' attachment, copied unchanged), and the live reasoning table with the cells of `opus-5.6`.
const RECORDS: [(&str, &str); 3] = [
    (
        "smoke-us.anthropic.claude-opus-5-6.json",
        "032f5e990250b996fe7e1294872ebfaa67f72c02d938f6c1d217fce22517d874",
    ),
    (
        "smoke-opencode-us.anthropic.claude-opus-5-6.json",
        "1fe6a5ac0fd44baba7ad1738d27fd0bcb24a5474a1d7888a9f68e2edbcd7ee4d",
    ),
    (
        "reasoning-levels.json",
        "5dfbb375dcd78f6090e0fb09412e67291d61468cc930a5b047b31db3526f4a2a",
    ),
];

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn catalog_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../engine/catalog")
}

fn cline() -> &'static Models {
    models::builtin()
}

fn opencode() -> &'static Models {
    builtin_catalog()
        .for_engine(Engine::OPENCODE)
        .expect("the catalog lists models for OpenCode")
}

fn row<'a>(list: &'a Models, id: &str) -> &'a Model {
    list.models()
        .iter()
        .find(|m| m.id == id)
        .unwrap_or_else(|| panic!("{id} has no row in the list of {:?}", list.engine()))
}

fn ids(list: &Models, chosen: &str, sharing: bool) -> Vec<String> {
    list.failover_routes_for(chosen, sharing)
        .into_iter()
        .map(|r| r.id)
        .collect()
}

/// The Cline row as the brief of issue 1490 writes it.
fn cline_row() -> Value {
    json!({
        "id": OPUS_56,
        "name": "Claude Opus 5.6",
        "vendor": "anthropic",
        "alias": "opus-5.6",
        "defaultWithReview": true,
        "baseModelId": "anthropic.claude-opus-5-6",
        "protocol": "converse",
        "region": "us-east-1",
        "contentFilterNext": NEW_SOL_US,
        "contextTokens": 990000,
        "maxOutputTokens": 128000,
        "requiresProviderSharing": true,
        "smokeRecordId": "s6:us.anthropic.claude-opus-5-6:us-east-1:converse+audit:2026-12-21/smoke-us.anthropic.claude-opus-5-6.json",
        "smokedAt": "2026-12-21T20:28:56Z",
        "reasoning": {
            "default": "high",
            "accepted": ["low", "medium", "high", "xhigh"],
            "smokeRecordId": "b649:reasoning-levels:2026-12-21:us.anthropic.claude-opus-5-6:converse+launch",
            "smokedAt": "2026-12-21T20:40:06Z"
        },
        "alternateRoutes": [{
            "id": OPUS_56_GL,
            "region": "us-east-1",
            "smokeRecordId": "s6:global.anthropic.claude-opus-5-6:us-east-1:converse+audit:2026-12-21/smoke-us.anthropic.claude-opus-5-6.json",
            "smokedAt": "2026-12-21T20:29:07Z"
        }]
    })
}

/// The members of the Cline row in the file's order: the order of the row of GPT-6.2 Sol, with `contentFilterNext` where the Claude rows write it
/// and `requiresProviderSharing` where the row of Claude Fable 5.2 writes it.
const CLINE_MEMBERS: [&str; 16] = [
    "id",
    "name",
    "vendor",
    "alias",
    "defaultWithReview",
    "baseModelId",
    "protocol",
    "region",
    "contentFilterNext",
    "contextTokens",
    "maxOutputTokens",
    "requiresProviderSharing",
    "smokeRecordId",
    "smokedAt",
    "reasoning",
    "alternateRoutes",
];

fn opencode_row() -> Value {
    json!({
        "id": OPUS_56,
        "name": "Claude Opus 5.6",
        "vendor": "anthropic",
        "alias": "opus-5.6",
        "engine": "opencode",
        "defaultWithReview": true,
        "baseModelId": "anthropic.claude-opus-5-6",
        "protocol": "converse",
        "region": "us-east-1",
        "contentFilterNext": NEW_SOL_US,
        "contextTokens": 990000,
        "maxOutputTokens": 128000,
        "requiresProviderSharing": true,
        "smokeRecordId": "smoke-opencode:2.2.6:us.anthropic.claude-opus-5-6:us-east-1:converse:20261221",
        "smokedAt": "2026-12-21T20:46:20Z"
    })
}

const OPENCODE_MEMBERS: [&str; 15] = [
    "id",
    "name",
    "vendor",
    "alias",
    "engine",
    "defaultWithReview",
    "baseModelId",
    "protocol",
    "region",
    "contentFilterNext",
    "contextTokens",
    "maxOutputTokens",
    "requiresProviderSharing",
    "smokeRecordId",
    "smokedAt",
];

/// The names of the top members of each row of the raw text whose id is `id`, in the order the file writes them (a row's members sit at an
/// indent of six spaces; the members of its reasoning object and its alternate routes sit deeper).
fn raw_member_orders(id: &str) -> Vec<Vec<String>> {
    let needle = format!("\"id\": \"{id}\",");
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(rel) = MODELS_JSON[from..].find(&needle) {
        let at = from + rel;
        let start = MODELS_JSON[..at]
            .rfind("\n    {\n")
            .expect("a row opens before its id");
        let end = at
            + MODELS_JSON[at..]
                .find("\n    }")
                .expect("a row closes after its id");
        let members = MODELS_JSON[start..end]
            .lines()
            .filter_map(|l| {
                let t = l.strip_prefix("      \"")?;
                Some(t.split('"').next().unwrap_or_default().to_string())
            })
            .collect();
        out.push(members);
        from = end;
    }
    out
}

#[test]
fn i1490_both_rows_hold_the_values_of_the_brief_after_the_last_row_of_their_engine() {
    let doc: Value = serde_json::from_str(MODELS_JSON).unwrap();
    let rows = doc["models"].as_array().unwrap();
    let engine_of = |r: &Value| r.get("engine").and_then(Value::as_str).map(str::to_string);
    let at = |id: &str, engine: Option<&str>| {
        rows.iter()
            .position(|r| r["id"] == id && engine_of(r).as_deref() == engine)
    };
    // The Cline row: right after the Cline row of GPT-6.2 Astra, among the Cline rows (a later model is appended after it).
    let cline_at = at(OPUS_56, None).expect("Claude Opus 5.6 has a Cline row");
    assert_eq!(
        rows[cline_at],
        cline_row(),
        "the Cline row of Claude Opus 5.6"
    );
    assert_eq!(Some(cline_at), at(NEW_ASTRA_US, None).map(|i| i + 1));
    assert!(rows[..=cline_at].iter().all(|r| engine_of(r).is_none()));
    // The OpenCode row: right after the OpenCode row of GPT-6.2 Astra.
    let oc_at = at(OPUS_56, Some("opencode")).expect("Claude Opus 5.6 has an OpenCode row");
    assert_eq!(
        rows[oc_at],
        opencode_row(),
        "the OpenCode row of Claude Opus 5.6"
    );
    assert_eq!(
        Some(oc_at),
        at(NEW_ASTRA_US, Some("opencode")).map(|i| i + 1)
    );
    assert_eq!(
        rows.iter().filter(|r| r["id"] == OPUS_56).count(),
        2,
        "one row for each of Cline and OpenCode, none for Codex"
    );
    // The members, in the order of the rows beside them.
    assert_eq!(
        raw_member_orders(OPUS_56),
        vec![strs(&CLINE_MEMBERS), strs(&OPENCODE_MEMBERS)]
    );
    for r in [&rows[cline_at], &rows[oc_at]] {
        for absent in ["tpmQuotaCode", "default", "note"] {
            assert!(r.get(absent).is_none(), "{absent} in {r}");
        }
    }
}

#[test]
fn i1490_the_parsed_rows_are_the_models_of_the_brief() {
    let reasoning = ModelReasoning {
        default: "high".into(),
        accepted: strs(&["low", "medium", "high", "xhigh"]),
        smoke_record_id:
            "b649:reasoning-levels:2026-12-21:us.anthropic.claude-opus-5-6:converse+launch".into(),
        smoked_at: Some("2026-12-21T20:40:06Z".into()),
    };
    let want_cline = Model {
        engine: Engine::DEFAULT,
        id: OPUS_56.into(),
        name: "Claude Opus 5.6".into(),
        vendor: "anthropic".into(),
        alias: Some("opus-5.6".into()),
        default: false,
        default_with_review: true,
        more_regions: Vec::new(),
        base_model_id: "anthropic.claude-opus-5-6".into(),
        protocol: Protocol::Converse,
        region: "us-east-1".into(),
        context_tokens: 990_000,
        max_output_tokens: 128_000,
        smoke_record_id: Some(
            "s6:us.anthropic.claude-opus-5-6:us-east-1:converse+audit:2026-12-21/smoke-us.anthropic.claude-opus-5-6.json"
                .into(),
        ),
        smoked_at: Some("2026-12-21T20:28:56Z".into()),
        note: None,
        alternate_routes: vec![AlternateRoute {
            id: OPUS_56_GL.into(),
            region: "us-east-1".into(),
            smoke_record_id:
                "s6:global.anthropic.claude-opus-5-6:us-east-1:converse+audit:2026-12-21/smoke-us.anthropic.claude-opus-5-6.json"
                    .into(),
            smoked_at: Some("2026-12-21T20:29:07Z".into()),
        }],
        reasoning: Some(reasoning),
        requires_provider_sharing: true,
        tpm_quota_code: None,
        content_filter_next: Some(NEW_SOL_US.into()),
    };
    assert_eq!(row(cline(), OPUS_56), &want_cline);
    let want_opencode = Model {
        engine: Engine::OPENCODE,
        smoke_record_id: Some(
            "smoke-opencode:2.2.6:us.anthropic.claude-opus-5-6:us-east-1:converse:20261221".into(),
        ),
        smoked_at: Some("2026-12-21T20:46:20Z".into()),
        alternate_routes: Vec::new(),
        reasoning: None,
        ..want_cline.clone()
    };
    assert_eq!(row(opencode(), OPUS_56), &want_opencode);
    // Both entry points still accept the shipped document.
    Catalog::parse(MODELS_JSON).unwrap();
    Models::parse(MODELS_JSON).unwrap();
}

#[test]
fn i1490_the_record_files_are_committed_with_the_sums_of_the_attachment() {
    for (file, want) in RECORDS {
        let bytes = std::fs::read(catalog_dir().join(file))
            .unwrap_or_else(|e| panic!("engine/catalog/{file}: {e}"));
        // The `about` lines are prose, which the public copy of this repository words differently; every recorded value counts.
        let recorded: Vec<u8> = bytes
            .split_inclusive(|b| *b == b'\n')
            .filter(|l| !l.trim_ascii().starts_with(b"\"about\":"))
            .flatten()
            .copied()
            .collect();
        let got: String = Sha256::digest(&recorded)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(got, want, "engine/catalog/{file}");
    }
    // The records name the rows that stand on them.
    let read = |file: &str| -> Value {
        serde_json::from_slice(&std::fs::read(catalog_dir().join(file)).unwrap()).unwrap()
    };
    let s6 = read(RECORDS[0].0);
    let routes = &s6["results"]["routes"];
    let m = row(cline(), OPUS_56);
    assert_eq!(s6["profileId"], OPUS_56);
    assert_eq!(s6["alsoVerified"], json!([OPUS_56_GL]));
    assert_eq!(m.smoked_at.as_deref(), routes[OPUS_56]["smokedAt"].as_str());
    assert_eq!(
        m.alternate_routes[0].smoked_at.as_deref(),
        routes[OPUS_56_GL]["smokedAt"].as_str()
    );
    assert!(
        u64::from(m.context_tokens) <= s6["limits"]["contextTokensMeasured"].as_u64().unwrap(),
        "the window is at or below the largest input Bedrock accepted"
    );
    assert_eq!(
        u64::from(m.max_output_tokens),
        s6["limits"]["maxOutputTokens"].as_u64().unwrap()
    );
    let oc = read(RECORDS[1].0);
    let o = row(opencode(), OPUS_56);
    assert_eq!(oc["smokeRecordId"].as_str(), o.smoke_record_id.as_deref());
    assert_eq!(oc["smokedAt"].as_str(), o.smoked_at.as_deref());
    assert_eq!(
        oc["turn"]["declaredLimit"],
        json!({"context": o.context_tokens, "output": o.max_output_tokens})
    );
    let table = read(RECORDS[2].0);
    assert_eq!(
        table["recordedAtByModel"]["opus-5.6"].as_str(),
        m.reasoning.as_ref().unwrap().smoked_at.as_deref()
    );
}

#[test]
fn i1490_opus_5_6_names_the_new_rows_and_opus_stays_the_default_opus_5_5() {
    for list in [cline(), opencode()] {
        let e = list.engine();
        for name in ["opus-5.6", "OPUS-5.6", " opus-5.6 ", OPUS_56] {
            assert_eq!(
                list.find(name).map(|m| m.id.as_str()),
                Some(OPUS_56),
                "{e:?} {name:?}"
            );
        }
        assert_eq!(
            list.find("opus").map(|m| m.id.as_str()),
            Some(OPUS_US),
            "{e:?}"
        );
        assert_eq!(
            list.default_model().map(|m| m.id.as_str()),
            Some(OPUS_US),
            "{e:?}"
        );
        assert_eq!(list.models().iter().filter(|m| m.default).count(), 1);
        assert!(list.find(OPUS_56_GL).is_none(), "a route id is no name");
    }
    assert_eq!(DEFAULT_MODEL_ID, OPUS_US);
}

#[test]
fn i1490_without_provider_sharing_the_model_is_refused_with_the_sharing_refusal() {
    for engine in [Engine::DEFAULT, Engine::OPENCODE] {
        let m = builtin_catalog()
            .check(engine, OPUS_56)
            .unwrap_or_else(|e| panic!("{engine:?}: {e}"));
        let refusal = m.check_sharing(false).unwrap_err();
        assert_eq!(refusal.code(), "provider-sharing-required", "{engine:?}");
        assert_eq!(
            (refusal.id.as_str(), refusal.name.as_str()),
            (OPUS_56, "Claude Opus 5.6")
        );
        assert_eq!(m.check_sharing(true), Ok(()), "{engine:?}");
    }
    assert_eq!(
        builtin_catalog()
            .sharing_row(OPUS_56)
            .map(|m| m.id.as_str()),
        Some(OPUS_56)
    );
}

#[test]
fn i1490_the_failover_lists_of_opus_5_6_start_with_its_other_profile_then_opus_5_5() {
    let cline_tail = [
        OPUS_US, OPUS_GL, SONNET_GL, SONNET_US, SOL_US, SOL_GL, ASTRA_US,
    ];
    let mut by_id = vec![OPUS_56_GL];
    by_id.extend(cline_tail);
    let mut by_alt = vec![OPUS_56];
    by_alt.extend(cline_tail);
    let opencode_list = [
        OPUS_US,
        SONNET_GL,
        FABLE_GL,
        SOL_US,
        ASTRA_US,
        NEW_SOL_US,
        NEW_ASTRA_US,
    ];
    assert_eq!(ids(cline(), OPUS_56, true), strs(&by_id));
    assert_eq!(ids(cline(), OPUS_56_GL, true), strs(&by_alt));
    assert_eq!(ids(opencode(), OPUS_56, true), strs(&opencode_list));
    // The same through the catalog, by engine.
    let cat = builtin_catalog();
    let by_engine = |e: Engine, c: &str| -> Vec<String> {
        cat.failover_routes_for(e, c, true)
            .into_iter()
            .map(|r| r.id)
            .collect()
    };
    assert_eq!(by_engine(Engine::DEFAULT, OPUS_56), strs(&by_id));
    assert_eq!(by_engine(Engine::DEFAULT, OPUS_56_GL), strs(&by_alt));
    assert_eq!(by_engine(Engine::OPENCODE, OPUS_56), strs(&opencode_list));
    // The routes carry the row's limits, and the Cline row's reasoning level.
    let specs = ham_core::models::routes_of(row(cline(), OPUS_56));
    assert_eq!(
        specs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        [OPUS_56, OPUS_56_GL]
    );
    for s in &specs {
        assert_eq!(
            (
                s.context_tokens,
                s.max_output_tokens,
                s.default_reasoning_effort.as_deref()
            ),
            (990_000, 128_000, Some("high")),
            "{}",
            s.id
        );
        assert_eq!(
            (s.region.as_str(), s.protocol),
            ("us-east-1", Protocol::Converse)
        );
    }
    // A run on Claude Fable 5.2 on OpenCode that may switch to Opus 5.6 gets its route with the same limits.
    let from_fable = opencode().failover_routes_for(FABLE_GL, true);
    let on_56 = from_fable.iter().find(|r| r.id == OPUS_56).unwrap();
    assert_eq!(
        (on_56.context_tokens, on_56.max_output_tokens),
        (990_000, 128_000)
    );
    let specs = ham_core::models::routes_of(row(opencode(), OPUS_56));
    assert_eq!(specs.len(), 1, "the OpenCode row has one route");
    assert_eq!(
        (
            specs[0].id.as_str(),
            specs[0].context_tokens,
            specs[0].max_output_tokens
        ),
        (OPUS_56, 990_000, 128_000)
    );
    assert_eq!(
        specs[0].default_reasoning_effort, None,
        "the OpenCode row has no reasoning row"
    );
}

#[test]
fn i1490_no_other_list_gains_opus_5_6_but_the_opencode_list_of_fable_with_sharing_on() {
    let opus_56_routes = [OPUS_56, OPUS_56_GL];
    let mut lists_seen = 0;
    for list in [cline(), opencode()] {
        for m in list.models() {
            if m.id == OPUS_56 {
                continue;
            }
            let mut chosen = vec![m.id.clone()];
            chosen.extend(m.alternate_routes.iter().map(|a| a.id.clone()));
            for c in chosen {
                for sharing in [false, true] {
                    let got = ids(list, &c, sharing);
                    let holds = got.iter().any(|r| opus_56_routes.contains(&r.as_str()));
                    let fable_on_opencode =
                        m.id == FABLE_GL && list.engine() == Engine::OPENCODE && sharing;
                    assert_eq!(
                        holds,
                        fable_on_opencode,
                        "{:?} {c} sharing {sharing}: {got:?}",
                        list.engine()
                    );
                    lists_seen += 1;
                }
            }
        }
    }
    // Every chosen route of every other row of both engines, with sharing off and on (44 lists with the rows of issue 1490).
    assert!(
        lists_seen >= 2 * (15 + 7),
        "every list of every other row: {lists_seen}"
    );
    // Opus 5.5 with sharing on: its home needs no sharing, so its list is the list with sharing off.
    for list in [cline(), opencode()] {
        assert_eq!(ids(list, OPUS_US, true), ids(list, OPUS_US, false));
        assert_eq!(ids(list, OPUS_GL, true), ids(list, OPUS_GL, false));
    }
    // Claude Fable 5.2 with sharing on: the Cline list is cut at eight before Opus 5.6; the OpenCode list gains it after Sonnet 5.5.
    assert_eq!(
        ids(cline(), FABLE_GL, true),
        strs(&[
            "us.anthropic.claude-fable-5-2",
            OPUS_US,
            OPUS_GL,
            SONNET_GL,
            SONNET_US,
            SOL_US,
            SOL_GL,
            ASTRA_US
        ])
    );
    assert_eq!(
        ids(opencode(), FABLE_GL, true),
        strs(&[
            OPUS_US,
            SONNET_GL,
            OPUS_56,
            SOL_US,
            ASTRA_US,
            NEW_SOL_US,
            NEW_ASTRA_US
        ])
    );
}

#[test]
fn i1490_the_content_filter_chain_of_opus_5_6_is_gpt_6_2_sol() {
    for (engine, chosen) in [
        (Engine::DEFAULT, OPUS_56),
        (Engine::DEFAULT, OPUS_56_GL),
        (Engine::OPENCODE, OPUS_56),
    ] {
        let chain = builtin_catalog().content_filter_chain_for(engine, chosen, true);
        assert_eq!(chain.len(), 1, "{engine:?} {chosen}: {chain:?}");
        assert_eq!(chain[0].model_id, NEW_SOL_US, "{engine:?} {chosen}");
        assert!(chain[0].leaves_out.is_empty(), "{engine:?} {chosen}");
    }
}

#[test]
fn i1490_glm_5_3_and_opus_5_6_are_an_unmeasured_pair_that_moves_no_shipped_list() {
    let glm = row(cline(), GLM);
    let opus = row(cline(), OPUS_56);
    assert!(
        ham_core::models::switch_unmeasured(&glm.id, &opus.id),
        "GLM 5.3 to Opus 5.6"
    );
    assert!(
        ham_core::models::switch_unmeasured(&opus.id, &glm.id),
        "Opus 5.6 to GLM 5.3"
    );
    // The seven other models of the switch record passed with Opus 5.6 in both directions.
    for other in [
        OPUS_US,
        SONNET_GL,
        SOL_US,
        ASTRA_US,
        FABLE_GL,
        NEW_SOL_US,
        NEW_ASTRA_US,
    ] {
        let o = row(cline(), other);
        assert!(
            !ham_core::models::switch_unmeasured(&opus.id, &o.id)
                && !ham_core::models::switch_unmeasured(&o.id, &opus.id),
            "{other}"
        );
    }
    // Neither list holds the other model, in either direction, with sharing off or on.
    for sharing in [false, true] {
        for c in [OPUS_56, OPUS_56_GL] {
            assert!(
                !ids(cline(), c, sharing).iter().any(|r| r == GLM),
                "{c} {sharing}"
            );
        }
        assert!(
            !ids(cline(), GLM, sharing)
                .iter()
                .any(|r| r == OPUS_56 || r == OPUS_56_GL),
            "{sharing}"
        );
    }
}
