//! Issue 1502 (protocol 1.96.0): the start names the inference Region of its model, a row of the model list names its other Regions and
//! `session.started` names the Region of the session. Each member is left out when absent, so every other body is one of 1.95.0.
#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::{ModelRow, StartDirectRunRequest};
use harness_protocol::image_rows::{row_of, this_build, unread_request};
use harness_protocol::orchestration::SessionStartedPayload;
use harness_protocol::start_inputs::StartInputs;
use serde_json::{Value, json};

fn start(region: Option<&str>) -> StartDirectRunRequest {
    let mut v = json!({"prompt": "Add tests", "target": {"mode": "s3-only"}, "model": "us.openai.gpt-6.2-sol"});
    if let Some(r) = region {
        v["modelRegion"] = json!(r);
    }
    serde_json::from_value(v).unwrap()
}

#[test]
fn i1502_the_start_and_the_kept_inputs_carry_the_region_only_when_it_is_named() {
    let named = start(Some("us-west-2"));
    assert_eq!(
        serde_json::to_value(&named).unwrap()["modelRegion"],
        "us-west-2"
    );
    let kept = StartInputs::of(&named);
    assert_eq!(
        serde_json::to_value(&kept).unwrap(),
        json!({"modelRegion": "us-west-2"})
    );
    let plain = start(None);
    assert!(
        !serde_json::to_string(&plain)
            .unwrap()
            .contains("modelRegion")
    );
    assert_eq!(
        serde_json::to_value(StartInputs::of(&plain)).unwrap(),
        json!({})
    );
}

#[test]
fn i1502_an_image_of_1_94_0_reports_the_member_unread() {
    let stored = serde_json::to_value(start(Some("us-west-2"))).unwrap();
    assert!(unread_request(&stored, this_build()).is_empty());
    assert_eq!(
        unread_request(&stored, row_of("1.95.0").unwrap()),
        ["modelRegion"]
    );
}

#[test]
fn i1502_a_row_names_its_regions_and_quotas_and_one_with_one_region_is_as_before() {
    let quota = |r: &str| json!({"code": "L-160F109A", "account": "111122223333", "region": r, "state": "available", "value": 5});
    let mut row = json!({
        "id": "m", "name": "M", "vendor": "v", "protocol": "converse", "region": "us-east-1", "contextTokens": 1,
        "maxOutputTokens": 1, "selectable": true, "default": false, "tpmQuota": quota("us-east-1"),
    });
    let one: ModelRow = serde_json::from_value(row.clone()).unwrap();
    assert_eq!(serde_json::to_value(&one).unwrap(), row);
    assert_eq!(one.regions().collect::<Vec<_>>(), [("us-east-1", true)]);
    row["moreRegions"] = json!([
        {"region": "us-west-2", "selectable": true, "tpmQuota": quota("us-west-2")},
        {"region": "us-east-2", "selectable": false}
    ]);
    let more: ModelRow = serde_json::from_value(row).unwrap();
    let regions: Vec<_> = more.regions().collect();
    assert_eq!(
        regions,
        [
            ("us-east-1", true),
            ("us-west-2", true),
            ("us-east-2", false)
        ]
    );
    let read: Vec<&str> = more.quotas().map(|q| q.region.as_str()).collect();
    assert_eq!(read, ["us-east-1", "us-west-2"]);
}

#[test]
fn i1502_session_started_without_a_region_reads_and_writes_as_before() {
    let v: Value = json!({"engine": "cline", "modelId": "m"});
    let p: SessionStartedPayload = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(
        (p.region.as_deref(), serde_json::to_value(&p).unwrap()),
        (None, v)
    );
}

/// "Cannot run on this stage" is said of a row only when no Region that a run can choose has a quota.
#[test]
fn i1502_a_region_nobody_can_choose_does_not_make_a_row_runnable() {
    let quota = |r: &str, state: &str| json!({"code": "L-160F109A", "account": "111122223333", "region": r, "state": state});
    let row = |selectable: bool, state: &str| -> ModelRow {
        serde_json::from_value(json!({
            "id": "m", "name": "M", "vendor": "v", "protocol": "converse", "region": "us-east-1", "contextTokens": 1,
            "maxOutputTokens": 1, "selectable": true, "default": false, "tpmQuota": quota("us-east-1", "zero"),
            "moreRegions": [{"region": "us-west-2", "selectable": selectable, "tpmQuota": quota("us-west-2", state)}]
        }))
        .unwrap()
    };
    assert!(row(false, "available").zero_everywhere().is_some());
    assert!(row(true, "zero").zero_everywhere().is_some());
    assert!(row(true, "available").zero_everywhere().is_none());
}
