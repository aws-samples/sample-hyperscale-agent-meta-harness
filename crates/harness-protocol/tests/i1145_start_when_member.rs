//! Issue 1145 (protocol 1.71.0): a run the stage holds and starts itself.
//!
//! The start request takes the member `startWhen`, an object with exactly one of `at` (a UTC time in the Wait state's own form,
//! `YYYY-MM-DDTHH:MM:SSZ`) or `afterRun` (the id of a run). A request without the member is byte for byte the request of protocol 1.70.0.
//! The run summary and the Run item carry the same object while the run waits. [`start_when_refusal`] is the one shape check of `ham` and
//! control-api; it judges no state (a time that has passed starts at the first look of the stage).

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::api::v1::{StartDirectRunRequest, StartWhen};
use harness_protocol::common::parse_utc_unix;
use harness_protocol::direct::{MAX_START_AHEAD_S, start_when_refusal};
use serde_json::{Value, json};

const AS_1_70_0: &str = "{\"prompt\":\"Return every word in upper case.\",\"target\":{\"mode\":\"s3-only\"},\"model\":\"us.anthropic.claude-sonnet-5-5\",\"rules\":[]}";

/// A made-up run id (the form of a real one, no real run).
const RUN: &str = "01K6A0000000000000000000S7";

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

fn now() -> i64 {
    parse_utc_unix("2026-12-04T00:00:00Z").unwrap()
}

fn at(t: &str) -> StartWhen {
    StartWhen {
        at: Some(t.to_string()),
        after_run: None,
    }
}

#[test]
fn i1145_the_protocol_is_1_84_0_in_both_openapi_documents() {
    assert_eq!(PROTOCOL_VERSION, "1.84.0");
    let d = docs();
    assert_eq!(d["openapi-v1.json"]["info"]["version"], "1.84.0");
    assert_eq!(d["openapi-internal.json"]["info"]["version"], "1.84.0");
}

#[test]
fn i1145_a_request_without_start_when_is_the_request_of_1_70_0() {
    let r = start(json!({})).unwrap();
    assert_eq!(r.start_when, None);
    assert_eq!(serde_json::to_string(&r).unwrap(), AS_1_70_0);
}

#[test]
fn i1145_a_time_and_a_run_round_trip() {
    let r = start(json!({"startWhen": {"at": "2026-12-04T09:00:00Z"}})).unwrap();
    assert_eq!(r.start_when, Some(at("2026-12-04T09:00:00Z")));
    assert_eq!(
        serde_json::to_value(&r).unwrap()["startWhen"],
        json!({"at": "2026-12-04T09:00:00Z"})
    );
    let r = start(json!({"startWhen": {"afterRun": RUN}})).unwrap();
    let w = r.start_when.clone().unwrap();
    assert_eq!((w.at, w.after_run.as_deref()), (None, Some(RUN)));
    assert_eq!(
        serde_json::to_value(&r).unwrap()["startWhen"],
        json!({"afterRun": RUN})
    );
}

#[test]
fn i1145_the_condition_refuses_a_member_it_does_not_know() {
    assert!(
        start(json!({"startWhen": {"at": "2026-12-04T09:00:00Z", "cron": "0 9 * * *"}})).is_err()
    );
    assert!(start(json!({"startWhen": "2026-12-04T09:00:00Z"})).is_err());
}

#[test]
fn i1145_the_check_needs_exactly_one_of_a_time_and_a_run() {
    let both = StartWhen {
        at: Some("2026-12-04T09:00:00Z".into()),
        after_run: Some(RUN.into()),
    };
    let neither = StartWhen {
        at: None,
        after_run: None,
    };
    for w in [both, neither] {
        let why = start_when_refusal(&w, now()).unwrap();
        assert!(why.contains("exactly one of at and afterRun"), "{why}");
    }
}

#[test]
fn i1145_the_time_needs_the_wait_state_form() {
    assert_eq!(start_when_refusal(&at("2026-12-04T09:00:00Z"), now()), None);
    for bad in [
        "2026-12-04T09:00:00+00:00",
        "2026-12-04 09:00:00Z",
        "2026-12-04T09:00:00.5Z",
        "2026-12-04t09:00:00z",
        "2026-13-04T09:00:00Z",
        "2026-12-04T09:00Z",
        "",
    ] {
        let why = start_when_refusal(&at(bad), now()).unwrap_or_default();
        assert!(why.contains("2026-12-04T09:00:00Z"), "{bad:?}: {why}");
    }
}

#[test]
fn i1145_the_time_is_at_most_364_days_ahead_and_a_time_that_has_passed_is_no_refusal() {
    assert_eq!(MAX_START_AHEAD_S, 364 * 86_400);
    let ahead = |s: i64| {
        let t = now() + s;
        let days = t.div_euclid(86_400);
        let secs = t.rem_euclid(86_400);
        // The same calendar the protocol reads, written back by the test: a date from the epoch day.
        let (y, m, d) = civil(days);
        format!(
            "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
            secs / 3600,
            secs % 3600 / 60,
            secs % 60
        )
    };
    let edge = ahead(MAX_START_AHEAD_S);
    assert_eq!(parse_utc_unix(&edge), Some(now() + MAX_START_AHEAD_S));
    assert_eq!(start_when_refusal(&at(&edge), now()), None);
    let why = start_when_refusal(&at(&ahead(MAX_START_AHEAD_S + 1)), now()).unwrap();
    assert!(why.contains("364 days"), "{why}");
    assert_eq!(start_when_refusal(&at(&ahead(-3_600)), now()), None);
}

#[test]
fn i1145_the_run_must_be_a_run_id() {
    let run = |r: &str| StartWhen {
        at: None,
        after_run: Some(r.to_string()),
    };
    assert_eq!(start_when_refusal(&run(RUN), now()), None);
    for bad in [
        "run-1",
        "",
        "01K6A0000000000000000000S",
        "81K6A0000000000000000000S7",
    ] {
        let why = start_when_refusal(&run(bad), now()).unwrap_or_default();
        assert!(why.contains("afterRun"), "{bad:?}: {why}");
    }
}

#[test]
fn i1145_the_summary_and_the_run_item_carry_the_condition_as_an_optional_member() {
    let d = docs();
    let api = &d["openapi-v1.json"]["components"]["schemas"];
    for name in ["StartDirectRunRequest", "RunSummary"] {
        assert!(api[name]["properties"]["startWhen"].is_object(), "{name}");
        let required = api[name]["required"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(!required.contains(&json!("startWhen")), "{name}");
    }
    let items = serde_json::to_string(&d["items.schema.json"]).unwrap();
    assert!(
        items.contains("\"startWhen\""),
        "the Run item's schema names startWhen"
    );
}

#[test]
fn i1145_the_time_writer_is_the_inverse_of_the_reader() {
    use harness_protocol::common::rfc3339_of_unix;
    // Every day of four years from 2024-01-01 (2024 and 2028 are leap years), at three times of day.
    let start = parse_utc_unix("2024-01-01T00:00:00Z").unwrap();
    for day in 0..(4 * 366) {
        for secs in [0, 3_599, 86_399] {
            let t = start + day * 86_400 + secs;
            let text = rfc3339_of_unix(t);
            assert_eq!(text.len(), 20, "{text}");
            assert_eq!(parse_utc_unix(&text), Some(t), "{text}");
        }
    }
    for text in [
        "2028-02-29T23:59:59Z",
        "2027-01-01T00:00:00Z",
        "2026-12-31T23:59:59Z",
    ] {
        assert_eq!(rfc3339_of_unix(parse_utc_unix(text).unwrap()), text);
    }
}

/// Howard Hinnant's civil-from-days, the inverse of the protocol's days-from-civil.
fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}
