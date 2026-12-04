//! Issue 1145: the start options `--start-at <time>` and `--after <runId>` of a direct run. The time is a UTC time (`Z`) or one with an
//! offset from UTC, with or without seconds, and reaches the request as the stage's form (UTC, whole seconds); a time that has passed by
//! the client's clock is refused before anything is sent. `--after` names the run the new run waits for. The two say two different starts.
//! Neither given sends the request an older client sends.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse};
use ham_core::config::parse_config;
use ham_core::request::{DirectInputs, resolve_run_settings};
use harness_protocol::common::rfc3339_of_unix;

const RUN: &str = "01K6A0000000000000000000S7";

fn now_s() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap()
}

fn start(extra: &[&str]) -> Result<DirectArgs, String> {
    let mut a = vec!["Add a health check", "--s3-only", "--direct"];
    a.extend_from_slice(extra);
    match parse(&a).map_err(|e| e.to_string())?.command {
        Command::StartDirect(args) => Ok(args),
        _ => panic!("not a start"),
    }
}

#[test]
fn i1145_a_utc_time_or_one_with_an_offset_reaches_the_condition_in_utc() {
    // A day from now, on a whole minute, so the form without seconds names the same instant.
    let t = (now_s() + 86_400) / 60 * 60;
    let utc = rfc3339_of_unix(t);
    let shifted = rfc3339_of_unix(t - 7 * 3_600);
    let with_offset = format!("{}-07:00", &shifted[..19]);
    let no_seconds = format!("{}Z", &utc[..16]);
    let plus = format!("{}+05:30", &rfc3339_of_unix(t + 5 * 3_600 + 30 * 60)[..19]);
    for given in [
        utc.as_str(),
        with_offset.as_str(),
        no_seconds.as_str(),
        plus.as_str(),
    ] {
        let args = start(&["--start-at", given]).unwrap();
        let w = args.start_when.unwrap();
        assert_eq!(
            (w.at.as_deref(), w.after_run),
            (Some(utc.as_str()), None),
            "{given}"
        );
    }
}

#[test]
fn i1145_after_names_the_run_to_wait_for() {
    let w = start(&["--after", RUN]).unwrap().start_when.unwrap();
    assert_eq!((w.at, w.after_run.as_deref()), (None, Some(RUN)));
}

#[test]
fn i1145_wrong_times_and_ids_are_refused_with_a_sentence() {
    let e = start(&["--start-at", "2020-01-01T00:00:00Z"]).unwrap_err();
    assert!(e.contains("has passed"), "{e}");
    // An hour ago, by this machine's clock.
    let just_passed = rfc3339_of_unix(now_s() - 3_600);
    let e = start(&["--start-at", &just_passed]).unwrap_err();
    assert!(e.contains("has passed"), "{e}");
    for bad in [
        "tomorrow",
        "2027-01-05 09:00",
        "2027-13-05T09:00:00Z",
        "2027-01-05T09:00:00+0700",
        "2027-01-05T09:00:00+24:00",
        "2027-01-05T09:00:00+05:60",
        "2027-01-05T09:00:00+0a:00",
        "2027-01-05T09:00:00+05-30",
        "2027-01-05T09:00:00\u{e9}",
        "2027-01-05T09Z",
    ] {
        let e = start(&["--start-at", bad]).unwrap_err();
        assert!(e.contains("--start-at takes a time like"), "{bad}: {e}");
    }
    let e = start(&["--after", "run-1"]).unwrap_err();
    assert!(e.contains("--after takes the id of a run"), "{e}");
    let later = rfc3339_of_unix(now_s() + 400 * 86_400);
    let e = start(&["--start-at", &later]).unwrap_err();
    assert!(e.contains("364 days"), "{e}");
}

#[test]
fn i1145_the_two_say_two_starts_and_each_is_given_once() {
    let t = rfc3339_of_unix(now_s() + 3_600);
    let e = start(&["--start-at", &t, "--after", RUN]).unwrap_err();
    assert!(e.contains("--start-at and --after"), "{e}");
    let e = start(&["--after", RUN, "--after", RUN]).unwrap_err();
    assert!(e.contains("--after is given twice"), "{e}");
    let e = start(&["--start-at", &t, "--start-at", &t]).unwrap_err();
    assert!(e.contains("--start-at is given twice"), "{e}");
}

#[test]
fn i1145_they_are_options_of_a_direct_run() {
    let t = rfc3339_of_unix(now_s() + 3_600);
    for (flag, value) in [("--after", RUN), ("--start-at", t.as_str())] {
        let e = parse(&["Add a health check", "--s3-only", flag, value])
            .unwrap_err()
            .to_string();
        assert!(
            e.contains(&format!(
                "{flag} is an option of a direct run; add --direct"
            )),
            "{e}"
        );
    }
}

#[test]
fn i1145_the_request_carries_the_condition_and_a_start_without_it_carries_none() {
    let cfg = parse_config("configVersion = 1\n").unwrap();
    let request = |args: &DirectArgs| {
        resolve_run_settings(&cfg, &|_| None, args, false)
            .unwrap()
            .request(DirectInputs::default())
            .unwrap()
    };
    let held = start(&["--after", RUN]).unwrap();
    assert_eq!(request(&held).start_when, held.start_when);
    assert!(request(&held).start_when.is_some());
    assert_eq!(request(&start(&[]).unwrap()).start_when, None);
}

#[test]
fn i1145_the_help_names_both_options() {
    let text = ham_core::help::top_text();
    assert!(text.contains("--start-at <time>"), "{text}");
    assert!(text.contains("--after <runId>"), "{text}");
}
