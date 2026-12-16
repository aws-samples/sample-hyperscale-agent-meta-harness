//! Issue 1362: the search item of a run that switched models holds the model it ended on (`endedOnModelId`) and how many switches it made
//! (`modelSwitches`), written by run-session's end from the run's summary. `RunIndexItem` reads them leniently (a value of another type is
//! left out and the item is still read), and `RunRow::new` carries them as row members only when the id is a plain model id (letters,
//! digits and `.`, `-`, `_`, `:`, `/`, at most 200 characters) and the count is at least 1, both together. `model` stays the chosen model.
#![allow(clippy::unwrap_used)]

use ham_core::run_index::{RunIndexItem, RunRow};
use harness_protocol::api::v1::RunSummary;
use serde_json::{Value, json};

const RUN: &str = "01K6A0000000000000000000E2";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const SOL: &str = "us.openai.gpt-6.1-sol";

fn summary() -> RunSummary {
    serde_json::from_value(json!({
        "runId": RUN, "status": "complete", "phase": "delivering", "target": {"mode": "s3-only"},
        "createdAt": "2026-12-11T07:20:00Z", "ownerPrincipalArn": "arn:aws:iam::111122223333:role/test",
    }))
    .unwrap()
}

fn item(extra: Value) -> RunIndexItem {
    let mut v = json!({"runId": RUN, "createdAt": "2026-12-11T07:20:00Z", "lastActivity": "2026-12-11T09:15:03Z",
                       "promptHead": "Write the proofs", "model": OPUS, "outcome": "Cline reported done"});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

fn row_of(extra: Value) -> Value {
    serde_json::to_value(RunRow::new(summary(), Some(&item(extra)))).unwrap()
}

#[test]
fn i1362_the_row_carries_the_stored_ended_on_model_and_count_beside_the_chosen_model() {
    let row = row_of(json!({"endedOnModelId": SOL, "modelSwitches": 5}));
    assert_eq!(
        row["endedOnModelId"], SOL,
        "TRIGGER PRESENT: the row has no ended-on model: {row}"
    );
    assert_eq!(row["modelSwitches"], 5, "{row}");
    assert_eq!(row["model"], OPUS, "{row}");
    // The item writes them back under the same names.
    let stored =
        serde_json::to_value(item(json!({"endedOnModelId": SOL, "modelSwitches": 5}))).unwrap();
    assert_eq!(stored["endedOnModelId"], SOL, "{stored}");
    assert_eq!(stored["modelSwitches"], 5, "{stored}");
}

#[test]
fn i1362_a_value_of_another_type_or_form_is_left_out_and_the_item_is_read() {
    for extra in [
        json!({}),
        json!({"endedOnModelId": 7, "modelSwitches": "five"}),
        json!({"endedOnModelId": SOL, "modelSwitches": 0}),
        json!({"endedOnModelId": SOL, "modelSwitches": -2}),
        json!({"endedOnModelId": SOL}),
        json!({"modelSwitches": 3}),
        json!({"endedOnModelId": "us.openai.gpt-6.1-sol\u{1b}[2J", "modelSwitches": 3}),
        json!({"endedOnModelId": "two words", "modelSwitches": 3}),
        json!({"endedOnModelId": "", "modelSwitches": 3}),
        json!({"endedOnModelId": "m".repeat(201), "modelSwitches": 3}),
    ] {
        let row = row_of(extra.clone());
        assert_eq!(row["title"], "Write the proofs", "the item is read: {row}");
        assert!(
            row.get("endedOnModelId").is_none() && row.get("modelSwitches").is_none(),
            "{extra}: {row}"
        );
    }
    // An id of 200 characters of the allowed set is a plain id: the cases above fail for their values.
    let long = format!(
        "arn:aws:bedrock:us-east-1:111122223333:inference-profile/{}",
        "a".repeat(143)
    );
    assert_eq!(long.chars().count(), 200);
    let row = row_of(json!({"endedOnModelId": long, "modelSwitches": 1}));
    assert_eq!(
        row["endedOnModelId"],
        long.as_str(),
        "TRIGGER PRESENT: {row}"
    );
}
