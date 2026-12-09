//! Protocol 1.77.0 joins two changes. This file covers the first, a wording edit: two descriptions of the contract files said an old fact.
//!
//! * `StartDirectRunRequest.removeEarlierRecords` (`openapi-v1.json`) named four kinds of record. The worker's commit takes every file that
//!   only runs wrote in the lifecycle and research folders of `.ham`, and its message names five: the goal card, the run log, the red
//!   records, the research notes and any script a run kept there. The description names the same five.
//! * `RunCompletedPayload.detail` (`orchestration.schema.json`) said at most 300 characters. The harness cuts a detail at
//!   [`MAX_DIRECT_DETAIL_CHARS`], 1,000 characters, and the description says so.
//!
//! The wording edit changes no member, type or rule. The second change of 1.77.0 adds members (a start during a stage's update:
//! the query word `duringUpdate`, `StartRunResponse.waitsForUpdate`, `RunSummary.updateWaitSince` and the Run item's `updateWait`), so
//! 1.77.0 as a whole is no wording-only version. The version test reads the current protocol version, 1.82.0.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::direct::MAX_DIRECT_DETAIL_CHARS;
use serde_json::Value;

/// The kinds of record the worker's commit message names (`crates/agentd/src/direct/earlier_records.rs`) and the user guide lists.
const KINDS: &str = "the goal card, the run log, the red records, the research notes and any script a run kept there";

fn docs() -> std::collections::BTreeMap<&'static str, Value> {
    harness_protocol::export::all_schemas()
        .into_iter()
        .collect()
}

/// A description with its line breaks and runs of blanks folded to one blank, as a person reads it.
fn folded(v: &Value) -> String {
    v.as_str()
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn b1062_the_protocol_is_1_82_0_in_both_openapi_documents() {
    assert_eq!(PROTOCOL_VERSION, "1.82.0");
    let d = docs();
    assert_eq!(d["openapi-v1.json"]["info"]["version"], "1.82.0");
    assert_eq!(d["openapi-internal.json"]["info"]["version"], "1.82.0");
}

#[test]
fn b1062_the_earlier_records_member_names_every_kind_of_record_that_goes() {
    let d = docs();
    let text = folded(
        &d["openapi-v1.json"]["components"]["schemas"]["StartDirectRunRequest"]["properties"]["removeEarlierRecords"]
            ["description"],
    );
    assert!(text.contains(KINDS), "{text}");
    assert!(
        !text.contains("the red records and the research notes)"),
        "{text}"
    );
}

#[test]
fn b1062_the_detail_of_run_completed_states_the_limit_of_1_000_characters() {
    assert_eq!(MAX_DIRECT_DETAIL_CHARS, 1_000);
    let d = docs();
    let text = folded(
        &d["orchestration.schema.json"]["$defs"]["RunCompletedPayload"]["properties"]["detail"]["description"],
    );
    assert!(text.contains("at most 1,000 characters"), "{text}");
    assert!(!text.contains("300"), "{text}");
}
