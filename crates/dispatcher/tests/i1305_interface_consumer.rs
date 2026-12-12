//! The consumer of the model-id interface of issue 1305: a model row's id, as a producer lane writes it, reaches the dispatcher's real
//! session policy (`session_policy_for_routes`, the function run-session calls with the run's routes) and `bedrock_resources`.
//!
//! A Mantle model (`aws-mantle/<id>`) is granted `bedrock-mantle:CreateInference` (the `LeasedMantle` statement); the same model written
//! as a bare id gets foundation-model grants only. The recorded producer rows are in `fixtures/interfaces/model-id/`: `rows-bare.json`
//! (the form the producer wrote) and `rows-mantle.json` (the form the dispatcher reads as Mantle).
//!
//! `i1305_consumer_reads_the_rows_of_the_interface_input` is the entry point the integrator's interface check runs:
//! it reads the file that `INTEGRATE_INTERFACE_INPUT` names and prints one line per row,
//! `I1305-CONSUMER row=<id> mantle=<yes|no> resources=<n>`, then `I1305-CONSUMER rows=<n> mantle=<n>`; a row the dispatcher refuses
//! prints `I1305-CONSUMER refused row=<id>: <error>` and fails. Without the variable it reads `rows-mantle.json`.

#![allow(clippy::unwrap_used)] // test assertions unwrap by design

use dispatcher::policy::{bedrock_resources, session_policy_for_routes};
use dispatcher::stage::REGION;
use serde_json::Value;
use std::path::PathBuf;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/interfaces/model-id")
        .join(name)
}

fn row_ids(path: &PathBuf) -> Vec<String> {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    let doc: Value = serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("{} is not JSON: {e}", path.display()));
    let rows = doc["rows"]
        .as_array()
        .unwrap_or_else(|| panic!("{} has no rows list", path.display()));
    rows.iter()
        .map(|r| {
            r["id"]
                .as_str()
                .unwrap_or_else(|| panic!("a row of {} has no id", path.display()))
                .to_string()
        })
        .collect()
}

/// What the dispatcher grants one row's id: (the Mantle grant is in the session policy, the number of Bedrock resources).
fn granted(id: &str) -> Result<(bool, usize), String> {
    let policy = session_policy_for_routes(&[(id, REGION)]).map_err(|e| e.to_string())?;
    let doc: Value = serde_json::from_str(&policy).unwrap();
    let mantle = doc["Statement"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["Sid"] == "LeasedMantle" && s["Action"] == "bedrock-mantle:CreateInference");
    let resources = bedrock_resources(id).map_err(|e| e.to_string())?;
    Ok((mantle, resources.len()))
}

#[test]
fn i1305_a_bare_model_id_gets_no_mantle_grant() {
    for id in row_ids(&fixture("rows-bare.json")) {
        let (mantle, resources) = granted(&id).unwrap();
        assert!(!mantle, "{id}: a bare id got the Mantle grant");
        assert!(resources > 0, "{id}: no foundation-model grant");
    }
}

#[test]
fn i1305_a_prefixed_model_id_gets_the_mantle_grant() {
    for id in row_ids(&fixture("rows-mantle.json")) {
        let (mantle, _) = granted(&id).unwrap();
        assert!(
            mantle,
            "{id}: the aws-mantle/ form did not get the Mantle grant"
        );
    }
}

#[test]
fn i1305_the_two_forms_name_the_same_foundation_models() {
    let bare = row_ids(&fixture("rows-bare.json"));
    let mantle = row_ids(&fixture("rows-mantle.json"));
    assert_eq!(bare.len(), mantle.len());
    for (b, m) in bare.iter().zip(&mantle) {
        assert_eq!(
            bedrock_resources(b).unwrap(),
            bedrock_resources(m).unwrap(),
            "{b} and {m}"
        );
    }
}

#[test]
fn i1305_the_refusal_input_is_refused() {
    for id in row_ids(&fixture("refusal.json")) {
        assert!(
            granted(&id).is_err(),
            "{id}: the dispatcher accepted an id it must refuse"
        );
    }
}

#[test]
fn i1305_consumer_reads_the_rows_of_the_interface_input() {
    let path = std::env::var_os("INTEGRATE_INTERFACE_INPUT")
        .map_or_else(|| fixture("rows-mantle.json"), PathBuf::from);
    let ids = row_ids(&path);
    assert!(!ids.is_empty(), "{}: no row", path.display());
    let mut with_mantle = 0;
    for id in &ids {
        match granted(id) {
            Ok((mantle, resources)) => {
                with_mantle += usize::from(mantle);
                println!(
                    "I1305-CONSUMER row={id} mantle={} resources={resources}",
                    if mantle { "yes" } else { "no" }
                );
            }
            Err(e) => {
                println!("I1305-CONSUMER refused row={id}: {e}");
                panic!("I1305-CONSUMER refused row={id}: {e}");
            }
        }
    }
    println!("I1305-CONSUMER rows={} mantle={with_mantle}", ids.len());
}
