//! Issue 1502: a run names the inference Region of its model (`modelRegion`). A Region is offered only with a passing smoke record of its own; any other is
//! refused before anything is written, with the Regions the row has. A request that names none is the request it always was.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::World;
use control_api::direct::{engine_refusal, model_quota};
use control_api::direct_models::Catalog;
use control_api::quota::QuotaRead;
use harness_protocol::api::v1::StartDirectRunRequest;
use serde_json::{Value, json};

const SOL: &str = "us.openai.gpt-6.2-sol";
const CODE: &str = "L-0123ABCD";

/// One model with two smoked Regions and a third whose record is missing.
fn catalog() -> Catalog {
    let row = json!({
        "id": SOL, "name": "GPT-6.2 Sol", "vendor": "openai", "alias": "sol", "default": true,
        "baseModelId": "openai.gpt-6.2-sol", "protocol": "converse", "region": "us-east-1",
        "contextTokens": 920_000, "maxOutputTokens": 128_000, "smokeRecordId": "test:east", "tpmQuotaCode": CODE,
        "moreRegions": [
            {"region": "us-west-2", "smokeRecordId": "test:west"},
            {"region": "us-east-2"}
        ]
    });
    Catalog::parse(&json!({"schemaVersion": 1, "models": [row]}).to_string()).unwrap()
}

fn request(extra: Value) -> StartDirectRunRequest {
    let mut v = json!({"prompt": "Add tests", "target": {"mode": "s3-only"}, "model": SOL});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

#[test]
fn i1502_a_region_without_a_passing_record_is_refused_with_the_ones_the_row_has() {
    for region in ["us-east-2", "eu-west-1", ""] {
        let e = engine_refusal(&catalog(), &request(json!({"modelRegion": region}))).unwrap();
        assert_eq!((e.status, e.code), (422, "model-region-not-offered"));
        assert!(
            e.message.contains("us-east-1, us-west-2") && e.message.contains("GPT-6.2 Sol"),
            "{region:?}: {}",
            e.message
        );
    }
}

#[test]
fn i1502_each_region_with_a_record_and_no_region_at_all_start() {
    for extra in [
        json!({}),
        json!({"modelRegion": "us-east-1"}),
        json!({"modelRegion": "us-west-2"}),
    ] {
        assert_eq!(engine_refusal(&catalog(), &request(extra)), None);
    }
}

/// A start reads the quota in the Region it names, and a start that names none in the first of the row: on Codex too, whose routes are Mantle's.
#[tokio::test]
async fn i1502_a_start_reads_the_quota_in_the_region_of_the_run() {
    let codex = json!({"engine": "codex", "model": "aws-mantle/openai.gpt-6.2-sol"});
    let cline = json!({"model": "us.anthropic.claude-opus-5-5"});
    for (mut extra, code) in [(cline, "L-A4430697"), (codex, "L-90349BF7")] {
        let w = World::new();
        *w.quotas.lock().unwrap() = Some([(code.to_string(), QuotaRead::Value(1000.0))].into());
        for region in ["us-east-1", "us-west-2"] {
            let read = model_quota(&request(extra.clone()), &chat_support::deps(&w)).await;
            assert!(read.is_ok(), "{read:?}");
            let asked = w.quota_reads.lock().unwrap().last().cloned();
            assert_eq!(asked, Some((region.to_string(), code.to_string())));
            extra["modelRegion"] = json!("us-west-2");
        }
    }
}

/// A Codex model has one Region, and a start that names another is refused with it.
#[test]
fn i1502_a_codex_run_starts_in_the_region_of_its_row_alone() {
    let shipped = control_api::direct_models::builtin_catalog();
    let refusal = |region: &str| {
        let codex = json!({"engine": "codex", "model": "aws-mantle/openai.gpt-6.2-sol", "modelRegion": region});
        engine_refusal(shipped, &request(codex)).map(|e| (e.code, e.message))
    };
    assert_eq!(refusal("us-east-1"), None);
    let (code, words) = refusal("us-west-2").unwrap();
    assert_eq!(code, "model-region-not-offered");
    assert!(words.contains("its Regions are: us-east-1"), "{words}");
}

/// The model list carries the quota and its measured use of each Region of the row, each read in that Region.
#[tokio::test]
async fn i1502_the_model_list_reads_the_quota_and_the_use_in_each_region() {
    let w = World::new();
    let one = |k: &str, v: f64| Some([(k.to_string(), QuotaRead::Value(v))].into());
    *w.quotas.lock().unwrap() = one(CODE, 1000.0);
    *w.tpm_use.lock().unwrap() = one(SOL, 10.0);
    let (bound, catalog) = (std::time::Duration::from_secs(5), catalog());
    let mut list = catalog.list();
    control_api::quota::annotate(&mut list, &catalog, &&w, "111122223333", bound).await;
    control_api::limits::annotate_use(&mut list, &&w, "111122223333", bound).await;
    let read: Vec<(&str, bool)> = list.models[0]
        .quotas()
        .map(|q| (q.region.as_str(), q.used.is_some()))
        .collect();
    let want = ["us-east-1", "us-west-2", "us-east-2"];
    assert_eq!(read, want.map(|r| (r, true)));
    let asked = w.quota_reads.lock().unwrap().clone();
    assert_eq!(asked, want.map(|r| (r.to_string(), CODE.to_string())));
}
