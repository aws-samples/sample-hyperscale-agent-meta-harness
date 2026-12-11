//! The settings of the worker's memory guard in the start request.
//!
//! One thing changed on the wire: the start request takes the member `memoryGuard` (`MemoryGuardOptions`: `enabled`, `floorMib`,
//! `intervalMs`). Absent means that the guard runs with its defaults, so a request without the member is byte for byte the request
//! of protocol 1.65.0. [`check_memory_guard`] is the one check of the two numbers: a value outside its bounds is refused with a
//! sentence and never moved to the nearest bound.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{
    DEFAULT_MEMORY_GUARD_FLOOR_MIB, DEFAULT_MEMORY_GUARD_INTERVAL_MS, MAX_MEMORY_GUARD_FLOOR_MIB,
    MAX_MEMORY_GUARD_INTERVAL_MS, MIN_MEMORY_GUARD_FLOOR_MIB, MIN_MEMORY_GUARD_INTERVAL_MS,
    MemoryGuardOptions, MemoryGuardProblem, check_memory_guard,
};
use serde_json::{Value, json};

const AS_1_65_0: &str = "{\"prompt\":\"Return every word in upper case.\",\"target\":{\"mode\":\"s3-only\"},\"model\":\"us.anthropic.claude-sonnet-5-5\",\"rules\":[]}";

fn start(extra: Value) -> Result<StartDirectRunRequest, serde_json::Error> {
    let mut v = json!({
        "prompt": "Return every word in upper case.",
        "target": {"mode": "s3-only"},
        "model": "us.anthropic.claude-sonnet-5-5",
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v)
}

fn docs() -> std::collections::BTreeMap<&'static str, Value> {
    harness_protocol::export::all_schemas()
        .into_iter()
        .collect()
}

#[test]
fn b1034_the_protocol_is_1_84_0_in_both_openapi_documents() {
    assert_eq!(PROTOCOL_VERSION, "1.84.0");
    let docs = docs();
    assert_eq!(docs["openapi-v1.json"]["info"]["version"], "1.84.0");
    assert_eq!(docs["openapi-internal.json"]["info"]["version"], "1.84.0");
}

#[test]
fn b1034_a_request_without_the_member_is_the_request_of_1_65_0() {
    let default = start(json!({})).unwrap();
    assert_eq!(default.memory_guard, None);
    assert_eq!(serde_json::to_string(&default).unwrap(), AS_1_65_0);
}

#[test]
fn b1034_each_member_goes_in_and_comes_out_as_the_last_member_of_the_request() {
    let all = start(json!({"memoryGuard": {"enabled": false, "floorMib": 512, "intervalMs": 250}}))
        .unwrap();
    assert_eq!(
        all.memory_guard,
        Some(MemoryGuardOptions {
            enabled: Some(false),
            floor_mib: Some(512),
            interval_ms: Some(250),
        })
    );
    let text = serde_json::to_string(&all).unwrap();
    assert_eq!(
        text,
        format!(
            "{},\"memoryGuard\":{{\"enabled\":false,\"floorMib\":512,\"intervalMs\":250}}}}",
            &AS_1_65_0[..AS_1_65_0.len() - 1]
        )
    );
    let again: StartDirectRunRequest = serde_json::from_str(&text).unwrap();
    assert_eq!(again, all);

    // A member that names one number carries that number alone.
    let floor = start(json!({"memoryGuard": {"floorMib": 2048}})).unwrap();
    let text = serde_json::to_string(&floor).unwrap();
    assert!(
        text.ends_with(",\"memoryGuard\":{\"floorMib\":2048}}"),
        "{text}"
    );
    let interval = start(json!({"memoryGuard": {"intervalMs": 50}})).unwrap();
    assert_eq!(interval.memory_guard.unwrap().interval_ms, Some(50));
}

#[test]
fn b1034_what_a_member_means_when_it_leaves_a_value_out() {
    let none = MemoryGuardOptions::default();
    assert!(none.is_empty());
    assert_eq!(
        (none.enabled(), none.floor_mib(), none.interval_ms()),
        (true, 1_024, 100)
    );
    let off = MemoryGuardOptions {
        enabled: Some(false),
        ..none
    };
    assert!(!off.is_empty() && !off.enabled());
    let on = MemoryGuardOptions {
        enabled: Some(true),
        floor_mib: Some(300),
        interval_ms: Some(75),
    };
    assert_eq!(
        (on.enabled(), on.floor_mib(), on.interval_ms()),
        (true, 300, 75)
    );
    assert!(
        !MemoryGuardOptions {
            floor_mib: Some(300),
            ..none
        }
        .is_empty()
    );
    assert!(
        !MemoryGuardOptions {
            interval_ms: Some(75),
            ..none
        }
        .is_empty()
    );
}

#[test]
fn b1034_an_unknown_member_and_a_value_of_another_type_are_refused_by_the_request_type() {
    for bad in [
        json!({"memoryGuard": {"floor": 512}}),
        json!({"memoryGuard": {"floor_mib": 512}}),
        json!({"memoryGuard": {"floorMib": "512"}}),
        json!({"memoryGuard": {"floorMib": -1}}),
        json!({"memoryGuard": {"intervalMs": 100.5}}),
        json!({"memoryGuard": {"enabled": "off"}}),
        json!({"memoryGuard": true}),
        json!({"memory_guard": {"floorMib": 512}}),
    ] {
        assert!(start(bad.clone()).is_err(), "{bad}");
    }
}

#[test]
fn b1034_the_bounds_are_the_measured_ones_and_a_value_outside_them_is_refused_with_a_sentence() {
    assert_eq!(
        (
            MIN_MEMORY_GUARD_FLOOR_MIB,
            DEFAULT_MEMORY_GUARD_FLOOR_MIB,
            MAX_MEMORY_GUARD_FLOOR_MIB
        ),
        (128, 1_024, 2_048)
    );
    assert_eq!(
        (
            MIN_MEMORY_GUARD_INTERVAL_MS,
            DEFAULT_MEMORY_GUARD_INTERVAL_MS,
            MAX_MEMORY_GUARD_INTERVAL_MS
        ),
        (50, 100, 500)
    );
    let with = |floor_mib, interval_ms| MemoryGuardOptions {
        enabled: None,
        floor_mib,
        interval_ms,
    };
    assert_eq!(check_memory_guard(&with(None, None)), Ok(()));
    for floor in [128, 129, 1_024, 2_047, 2_048] {
        assert_eq!(
            check_memory_guard(&with(Some(floor), None)),
            Ok(()),
            "{floor}"
        );
    }
    for interval in [50, 51, 100, 499, 500] {
        assert_eq!(
            check_memory_guard(&with(None, Some(interval))),
            Ok(()),
            "{interval}"
        );
    }
    for floor in [0, 1, 127, 2_049, 8_016, u32::MAX] {
        assert_eq!(
            check_memory_guard(&with(Some(floor), None)),
            Err(MemoryGuardProblem::FloorMib(floor))
        );
    }
    for interval in [0, 1, 49, 501, 1_000, u32::MAX] {
        assert_eq!(
            check_memory_guard(&with(None, Some(interval))),
            Err(MemoryGuardProblem::IntervalMs(interval))
        );
    }
    // The floor is reported first, and the numbers are checked also when the guard is switched off.
    assert_eq!(
        check_memory_guard(&with(Some(0), Some(0))),
        Err(MemoryGuardProblem::FloorMib(0))
    );
    let off = MemoryGuardOptions {
        enabled: Some(false),
        floor_mib: Some(1),
        interval_ms: None,
    };
    assert_eq!(
        check_memory_guard(&off),
        Err(MemoryGuardProblem::FloorMib(1))
    );
    // The sentences name the member, the value and the bounds.
    assert_eq!(
        MemoryGuardProblem::FloorMib(64).to_string(),
        "memoryGuard.floorMib is 64 MiB; it must be 128 to 2048 (leaving it out means 1024)"
    );
    assert_eq!(
        MemoryGuardProblem::IntervalMs(1_000).to_string(),
        "memoryGuard.intervalMs is 1000 ms; it must be 50 to 500 (leaving it out means 100)"
    );
}

#[test]
fn b1034_the_contract_file_describes_the_member() {
    let docs = docs();
    let schemas = &docs["openapi-v1.json"]["components"]["schemas"];
    assert!(
        schemas["StartDirectRunRequest"]["properties"]["memoryGuard"].is_object(),
        "{}",
        schemas["StartDirectRunRequest"]["properties"]["memoryGuard"]
    );
    let options = &schemas["MemoryGuardOptions"];
    assert_eq!(options["additionalProperties"], false);
    for member in ["enabled", "floorMib", "intervalMs"] {
        assert!(
            options["properties"][member].is_object(),
            "{member}: {options}"
        );
    }
    assert_eq!(options["properties"].as_object().unwrap().len(), 3);
    // The member is no part of what the worker is invoked with: the worker reads the stored request.
    assert!(
        !docs["runtime.schema.json"]
            .to_string()
            .contains("memoryGuard"),
        "the invocation does not carry the member"
    );
}
