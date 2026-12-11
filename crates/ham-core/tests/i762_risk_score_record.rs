//! Issue 762: a row of the utility model's catalog may hold a smoke record for risk scoring (`purposes.risk-score`), the record of the
//! pinned prompt of `run-session`'s op `score-risk`. Risk scoring is served only by a row that holds that record (root invariant 6). It
//! is no `UtilityPurpose`, so no run-name, tag or prompt-help reader changes; its stage switch is the word `risk-score` of
//! `UTILITY_PURPOSES` (`crates/run-session/tests/d762fix_risk_model.rs`). The shipped row holds no such record, so the op stays off until
//! the maintainers add one (`crates/run-session/tests/i762_risk_model.rs` holds the gate; `d762fix_risk_score_record.rs` ties a record to
//! the system text).
#![allow(clippy::unwrap_used)]

use ham_core::utility::{UtilityCatalogError, UtilityModels};
use serde_json::{Value, json};

const CATALOG: &str = include_str!("../assets/utility-models.json");
const ID: &str = "s6:fixture/smoke-utility-risk-score-fixture.json";
const AT: &str = "2026-12-10T00:00:00Z";

fn catalog_with(record: Value) -> String {
    let mut v: Value = serde_json::from_str(CATALOG).unwrap();
    v["models"][0]["purposes"]["risk-score"] = record;
    v.to_string()
}

#[test]
fn i762_a_row_may_hold_a_smoke_record_for_risk_scoring() {
    let text = catalog_with(json!({"smokeRecordId": ID, "smokedAt": AT}));
    let catalog = UtilityModels::parse(&text)
        .unwrap_or_else(|e| panic!("the key risk-score is a record this build reads: {e}"));
    let row = catalog.default_model();
    // The other purposes keep their records.
    assert!(row.purposes.run_tags.is_some() && row.purposes.prompt_help.is_some());
    assert!(
        format!("{:?}", row.purposes).contains(ID),
        "{:?}",
        row.purposes
    );
}

#[test]
fn i762_the_shipped_row_holds_no_record_for_risk_scoring_and_a_bad_record_is_refused() {
    let shipped: Value = serde_json::from_str(CATALOG).unwrap();
    assert!(shipped["models"][0]["purposes"].get("risk-score").is_none());
    for (label, record, needle) in [
        (
            "blank id",
            json!({"smokeRecordId": " ", "smokedAt": AT}),
            "purposes.risk-score has a blank smokeRecordId",
        ),
        (
            "blank time",
            json!({"smokeRecordId": ID, "smokedAt": ""}),
            "purposes.risk-score has a blank smokedAt",
        ),
        (
            "no plain file",
            json!({"smokeRecordId": "s6:x/not-a-file", "smokedAt": AT}),
            "purposes.risk-score: the smoke record id",
        ),
    ] {
        match UtilityModels::parse(&catalog_with(record)) {
            Err(UtilityCatalogError::Invalid(m)) | Err(UtilityCatalogError::Parse(m)) => {
                assert!(m.contains(needle), "{label}: {m}")
            }
            Ok(_) => panic!("{label}: the record should be refused"),
        }
    }
}
