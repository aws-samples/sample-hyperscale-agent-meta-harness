//! Issue 1212: every row of `engine/catalog/models.json` names the Service Quotas code (service code `bedrock`) of the tokens-per-minute quota of its own route,
//! in the row's Region (`tpmQuotaCode`; Converse for a Converse row, the Mantle input quota for a Codex row on the Mantle Responses route, issue 1332), so the stage can read that quota in its own account before a run starts. The codes were read with
//! ListServiceQuotas and are the same in every account. `Catalog::parse` refuses a code that is not `L-` and 8 characters 0-9 and A-F, and two rows of one
//! model whose codes disagree, the way it refuses a disagreeing `requiresProviderSharing`.
#![allow(clippy::unwrap_used)]

use ham_core::models::{Catalog, Models, builtin_catalog};
use serde_json::{Value, json};

const MODELS_JSON: &str = include_str!("../../../engine/catalog/models.json");

/// The codes of the issue, by model id (Converse, the row's own route and Region; for the two Codex rows of issue 1332 on the Mantle Responses route,
/// the Mantle input tokens-per-minute quota).
const CODES: [(&str, &str); 10] = [
    ("us.anthropic.claude-opus-5-5", "L-A4430697"),
    ("global.anthropic.claude-sonnet-5-5", "L-31AB82D0"),
    ("us.openai.gpt-6.1-sol", "L-8C5F762B"),
    ("us.openai.gpt-6-astra", "L-53A144CD"),
    ("us.zai.glm-5.3", "L-4A544964"),
    ("global.anthropic.claude-fable-5-2", "L-0B3FA11F"),
    ("us.openai.gpt-6.2-sol", "L-160F109A"),
    ("us.openai.gpt-6.2-astra", "L-43905265"),
    ("aws-mantle/openai.gpt-6.2-sol", "L-90349BF7"),
    ("aws-mantle/openai.gpt-6.2-astra", "L-5A84392F"),
];

/// The models for which Service Quotas lists no tokens-per-minute quota, with the reason: their rows carry no code, on every engine, so the stage
/// reads nothing for them. A code is never made up.
const NO_SERVICE_QUOTA: [(&str, &str); 1] = [(
    "us.anthropic.claude-opus-5-6",
    "issue 1490: Service Quotas held no tokens-per-minute quota for Claude Opus 5.6 when its rows were added (read 2026-12-21)",
)];

fn doc() -> Value {
    serde_json::from_str(MODELS_JSON).unwrap()
}

/// The shipped document with `edit` applied to the first row whose id is `id` and whose engine is `engine` (`None`: the Cline row).
fn edited(
    id: &str,
    engine: Option<&str>,
    edit: impl Fn(&mut serde_json::Map<String, Value>),
) -> String {
    let mut v = doc();
    let row = v["models"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|m| m["id"] == id && m.get("engine").and_then(Value::as_str) == engine)
        .unwrap_or_else(|| panic!("no row {id} of engine {engine:?}"));
    edit(row.as_object_mut().unwrap());
    v.to_string()
}

#[test]
fn i1212_every_selectable_row_names_the_tpm_quota_code_of_its_route() {
    let v = doc();
    let rows = v["models"].as_array().unwrap();
    let mut seen = 0;
    let mut no_quota_rows = 0;
    for row in rows {
        let id = row["id"].as_str().unwrap();
        let selectable = row
            .get("smokeRecordId")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if let Some((_, why)) = NO_SERVICE_QUOTA.iter().find(|(m, _)| *m == id) {
            assert!(
                row.get("tpmQuotaCode").is_none(),
                "row {id} (engine {:?}) names a code, but {why}",
                row.get("engine")
            );
            for alt in row["alternateRoutes"].as_array().into_iter().flatten() {
                assert!(
                    alt.get("tpmQuotaCode").is_none(),
                    "an alternate route carries no code: {alt}"
                );
            }
            no_quota_rows += 1;
            continue;
        }
        let Some((_, want)) = CODES.iter().find(|(m, _)| *m == id) else {
            panic!(
                "row {id} is not one of the models whose code the issue names: add its code with a ListServiceQuotas read"
            );
        };
        if selectable {
            seen += 1;
        }
        assert_eq!(
            row.get("tpmQuotaCode"),
            Some(&json!(want)),
            "row {id} (engine {:?}) names the tokens-per-minute quota code of its own route",
            row.get("engine")
        );
        for alt in row["alternateRoutes"].as_array().into_iter().flatten() {
            assert!(
                alt.get("tpmQuotaCode").is_none(),
                "an alternate route carries no code in this change: {alt}"
            );
        }
    }
    assert!(
        seen >= CODES.len(),
        "every model of the issue has a selectable row: {seen}"
    );
    // Claude Opus 5.6 has a row on Cline and on OpenCode, and neither names a code.
    assert_eq!(
        no_quota_rows, 2,
        "the rows of the models with no Service Quotas entry"
    );
    for (id, _) in NO_SERVICE_QUOTA {
        assert!(
            !CODES.iter().any(|(m, _)| *m == id),
            "{id} is in both lists"
        );
        for engine in builtin_catalog().engines() {
            if let Some(m) = builtin_catalog()
                .for_engine(engine)
                .and_then(|l| l.models().iter().find(|m| m.id == id))
            {
                assert_eq!(m.tpm_quota_code, None, "{id} on {engine}");
            }
        }
    }
    // The shipped document still parses with the member, for both entry points.
    builtin_catalog();
    Catalog::parse(MODELS_JSON).unwrap();
    Models::parse(MODELS_JSON).unwrap();
    assert!(
        v["about"].as_str().unwrap().contains("tpmQuotaCode"),
        "the about text says what the member is"
    );
}

#[test]
fn i1212_a_code_that_is_not_a_service_quotas_code_is_refused() {
    let glm = "us.zai.glm-5.3";
    for bad in [
        "",
        "L-4a544964",
        "L-4A54496",
        "L-4A5449640",
        "Q-4A544964",
        "L-4A54496G",
        " L-4A544964",
    ] {
        let text = edited(glm, None, |o| {
            o.insert("tpmQuotaCode".into(), json!(bad));
        });
        for e in [
            Catalog::parse(&text).unwrap_err().to_string(),
            Models::parse(&text).unwrap_err().to_string(),
        ] {
            assert!(
                e.contains(glm)
                    && e.contains("tpmQuotaCode")
                    && e.contains("must be L- and 8 characters 0-9 and A-F"),
                "{bad:?}: {e}"
            );
        }
    }
    // A good code that differs from the shipped one is a code like any other; a row without the member is accepted too.
    let other = edited(glm, None, |o| {
        o.insert("tpmQuotaCode".into(), json!("L-0123ABCD"));
    });
    Models::parse(&other).unwrap();
    let none = edited(glm, None, |o| {
        o.remove("tpmQuotaCode");
    });
    Models::parse(&none).unwrap();
}

#[test]
fn i1212_two_rows_of_one_model_with_different_codes_are_refused() {
    let v = doc();
    let (id, engine) = v["models"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|m| {
            let e = m.get("engine").and_then(Value::as_str)?;
            Some((m["id"].as_str().unwrap().to_string(), e.to_string()))
        })
        .expect("the shipped list has a row of another engine");
    let text = edited(&id, Some(&engine), |o| {
        o.insert("tpmQuotaCode".into(), json!("L-0123ABCD"));
    });
    let e = Catalog::parse(&text).unwrap_err().to_string();
    assert!(
        e.contains(&id)
            && e.contains("tpmQuotaCode")
            && e.contains(&engine)
            && e.contains("L-0123ABCD"),
        "{e}"
    );
    assert!(!e.contains("unknown field"), "{e}");
}
