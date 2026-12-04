//! Issues 1130 and 1138: the client key `run.idle_timeout_retries`, the resumes on the chosen route after the engine's own idle timeout
//! before the service moves the run to the next route. 0 to 6, default 1; a count other than the default reaches the start request as
//! `idleTimeoutRetries`, and a user who keeps the default sends the request an older client sends, which a stage of an older release starts.
//! A count outside the bounds is refused by the file reader with a sentence, never moved to a bound.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::config::parse_config;
use ham_core::request::{DirectInputs, Origin, resolve_run_settings};
use ham_core::settings::{DefaultValue, Group, Key, Kind};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{DEFAULT_IDLE_TIMEOUT_RETRIES, MAX_IDLE_TIMEOUT_RETRIES};

fn resolved(config: &str) -> ham_core::request::ResolvedRun {
    let Command::StartDirect(args) = parse(&["Add a health check", "--s3-only", "--direct"])
        .unwrap()
        .command
    else {
        panic!("not a start");
    };
    let cfg = parse_config(config).unwrap();
    resolve_run_settings(&cfg, &|_| None, &args, false).unwrap()
}

fn request(config: &str) -> StartDirectRunRequest {
    resolved(config).request(DirectInputs::default()).unwrap()
}

#[test]
fn i1130_the_registry_has_the_key_with_the_protocols_bounds_and_default() {
    let key = Key::lookup("run.idle_timeout_retries").expect("the registry knows the key");
    assert_eq!(key, Key::RunIdleTimeoutRetries);
    let row = key.row();
    assert_eq!(row.file, ("run", "idle_timeout_retries"));
    assert_eq!(
        row.kind,
        Kind::Number {
            min: 0,
            max: MAX_IDLE_TIMEOUT_RETRIES,
            unit: "retries",
        }
    );
    assert_eq!(
        row.default,
        DefaultValue::Number(DEFAULT_IDLE_TIMEOUT_RETRIES)
    );
    assert_eq!(row.default_text, "1 retry");
    assert_eq!(row.wire, Some("idleTimeoutRetries"));
    assert_eq!(row.group, Group::Limits);
    assert_eq!(row.flag, "", "the key is set in the file");
    assert!(!row.security);
    assert_eq!(row.label, "Idle retries");
    for words in [
        "after the engine's own idle timeout ends a model request",
        "before it moves the run to the next route",
        "0 moves the run at the first timeout",
        "a run with one route keeps that count",
    ] {
        assert!(
            row.help.contains(words),
            "{words:?} is not in: {}",
            row.help
        );
    }
}

#[test]
fn i1130_one_retry_is_said_in_the_singular() {
    let kind = Key::RunIdleTimeoutRetries.row().kind;
    assert_eq!(kind.number_text("1").as_deref(), Some("1 retry"));
    assert_eq!(kind.number_text("3").as_deref(), Some("3 retries"));
    assert_eq!(kind.number_text("0").as_deref(), Some("off"));
    // The other units keep their words.
    let calls = Kind::Number {
        min: 1,
        max: 9,
        unit: "calls",
    };
    assert_eq!(calls.number_text("1").as_deref(), Some("1 call"));
}

#[test]
fn i1130_the_default_and_an_unset_key_send_the_request_an_older_client_sends() {
    for config in [
        "configVersion = 1\n",
        "configVersion = 1\n[run]\nidle_timeout_retries = 1\n",
    ] {
        let r = request(config);
        assert_eq!(r.idle_timeout_retries, None, "{config:?}");
        assert!(
            !serde_json::to_string(&r)
                .unwrap()
                .contains("idleTimeoutRetries"),
            "{config:?}"
        );
    }
}

#[test]
fn i1130_another_count_reaches_the_request_as_the_member() {
    for n in [0, 2, MAX_IDLE_TIMEOUT_RETRIES] {
        let config = format!("configVersion = 1\n[run]\nidle_timeout_retries = {n}\n");
        assert_eq!(request(&config).idle_timeout_retries, Some(n), "{config:?}");
    }
}

#[test]
fn i1130_a_count_outside_the_bounds_is_refused_by_the_file_reader_with_a_sentence() {
    for line in [
        "idle_timeout_retries = 7",
        "idle_timeout_retries = -1",
        "idle_timeout_retries = \"many\"",
    ] {
        let config = format!("configVersion = 1\n[run]\n{line}\n");
        let e = parse_config(&config).expect_err(&config);
        let text = e.to_string();
        assert!(
            text.contains("a whole number of retries from 0 to 6"),
            "{line}: {text}"
        );
    }
}

#[test]
fn i1130_the_origin_is_the_file_when_the_file_sets_it() {
    let r = resolved("configVersion = 1\n[run]\nidle_timeout_retries = 0\n");
    assert_eq!(r.origin(Key::RunIdleTimeoutRetries), Some(Origin::File));
    let r = resolved("configVersion = 1\n");
    assert_eq!(r.origin(Key::RunIdleTimeoutRetries), Some(Origin::Default));
}
