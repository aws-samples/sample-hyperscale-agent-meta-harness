//! Row R43: the start options `--every <interval>` and `--until <time>` of a direct run, a run that repeats on a clock. The interval is
//! `day`, `week` or a whole number of hours from 1 to 720 (`12h`); the request carries the protocol's `schedule` member (`firstAt`,
//! `everyS`, `until`) and no `startWhen`. The first run starts at `--start-at`, else one interval from now. `--every` beside `--after` is
//! refused (a series repeats on a clock), and so is `--until` without `--every`. Without the options the request is the one an older
//! client sends.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse};
use ham_core::config::parse_config;
use ham_core::request::{DirectInputs, resolve_run_settings};
use harness_protocol::common::{parse_utc_unix, rfc3339_of_unix};
use serde_json::{Value, json};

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

/// The request `ham` sends for the options, as JSON.
fn sent(extra: &[&str]) -> Value {
    let args = start(extra).unwrap();
    let cfg = parse_config("configVersion = 1\n").unwrap();
    let run = resolve_run_settings(&cfg, &|_| None, &args, false).unwrap();
    serde_json::to_value(run.request(DirectInputs::default()).unwrap()).unwrap()
}

#[test]
fn r43_each_interval_form_reaches_the_schedule_in_seconds() {
    for (given, every_s) in [
        ("day", 86_400),
        ("week", 604_800),
        ("1h", 3_600),
        ("12h", 43_200),
        ("720h", 2_592_000),
    ] {
        let body = sent(&["--every", given]);
        assert_eq!(
            body["schedule"]["everyS"],
            json!(every_s),
            "{given}: {body}"
        );
        assert!(
            body.get("startWhen").is_none(),
            "a series names its own first start: {body}"
        );
    }
}

#[test]
fn r43_without_start_at_the_first_run_is_one_interval_from_now() {
    let before = now_s();
    let body = sent(&["--every", "12h"]);
    let first = parse_utc_unix(body["schedule"]["firstAt"].as_str().unwrap()).unwrap();
    let after = now_s();
    assert!(
        (before + 43_200..=after + 43_200).contains(&first),
        "{first} is not 12 hours after {before}..{after}"
    );
    assert!(body["schedule"].get("until").is_none(), "{body}");
}

#[test]
fn r43_start_at_and_until_name_the_first_start_and_the_end() {
    let t = (now_s() + 86_400) / 60 * 60;
    let first = rfc3339_of_unix(t);
    let end = rfc3339_of_unix(t + 30 * 86_400);
    let body = sent(&["--every", "day", "--start-at", &first, "--until", &end]);
    assert_eq!(
        body["schedule"],
        json!({"firstAt": first, "everyS": 86_400, "until": end}),
        "{body}"
    );
    // `--until` takes the forms of `--start-at`: an offset from UTC reaches the request in UTC.
    let shifted = rfc3339_of_unix(t + 30 * 86_400 - 7 * 3_600);
    let with_offset = format!("{}-07:00", &shifted[..19]);
    let body = sent(&[
        "--every",
        "day",
        "--start-at",
        &first,
        "--until",
        &with_offset,
    ]);
    assert_eq!(body["schedule"]["until"], json!(end), "{body}");
}

#[test]
fn r43_an_interval_outside_the_forms_is_refused_before_anything_is_sent() {
    for given in [
        "0h", "721h", "12", "1.5h", "12H", "2d", "hour", "-1h", "01h", "",
    ] {
        let e = start(&["--every", given]).unwrap_err();
        assert!(
            e.contains("--every takes day, week or a whole number of hours from 1 to 720"),
            "{given:?}: {e}"
        );
    }
}

#[test]
fn r43_every_beside_after_is_refused_and_until_needs_every() {
    let e = start(&["--every", "day", "--after", RUN]).unwrap_err();
    assert!(
        e.contains("--every repeats a run on a clock and --after waits for another run; give one"),
        "{e}"
    );
    let end = rfc3339_of_unix(now_s() + 86_400 * 3);
    let e = start(&["--until", &end]).unwrap_err();
    assert!(
        e.contains("--until ends a series of runs; it needs --every"),
        "{e}"
    );
    let e = start(&["--every", "day", "--every", "week"]).unwrap_err();
    assert!(e.contains("--every is given twice"), "{e}");
}

#[test]
fn r43_an_until_that_has_passed_or_comes_before_the_first_start_is_refused() {
    let past = rfc3339_of_unix(now_s() - 60);
    let e = start(&["--every", "day", "--until", &past]).unwrap_err();
    assert!(e.contains(&format!("--until {past} has passed")), "{e}");
    let first = rfc3339_of_unix(now_s() + 3 * 86_400);
    let end = rfc3339_of_unix(now_s() + 2 * 86_400);
    let e = start(&["--every", "day", "--start-at", &first, "--until", &end]).unwrap_err();
    assert!(e.contains("must be after schedule.firstAt"), "{e}");
}

#[test]
fn r43_the_options_belong_to_a_direct_run() {
    // A new run needs --direct whatever it holds; the options of a series add no rule of their own to that refusal.
    let e = match parse(&["Add a health check", "--s3-only", "--every", "day"]) {
        Ok(_) => panic!("a run without --direct took --every"),
        Err(e) => e.to_string(),
    };
    assert!(e.contains("a new run needs --direct"), "{e}");
}

#[test]
fn r43_a_run_without_the_options_sends_no_schedule() {
    let body = sent(&[]);
    assert!(body.get("schedule").is_none(), "{body}");
}

#[test]
fn r43_continue_takes_every_and_until_like_a_new_run() {
    // `ham continue <runId> [<text>]` parses the start options of a new run, `--every` and `--until` among them: a follow-up can repeat on
    // a clock with the same rules (the user guide, "Repeating runs").
    let end = rfc3339_of_unix(now_s() + 86_400 * 3);
    let inv = parse(&[
        "continue",
        RUN,
        "Check again",
        "--every",
        "day",
        "--until",
        &end,
    ])
    .unwrap();
    let Command::Continue(args, _) = inv.command else {
        panic!("not a follow-up");
    };
    let schedule = args.schedule.expect("the follow-up carries the schedule");
    assert_eq!(schedule.every_s, 86_400);
    assert_eq!(schedule.until.as_deref(), Some(end.as_str()));
    let e = parse(&["continue", RUN, "--until", &end])
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("--until ends a series of runs; it needs --every"),
        "{e}"
    );
}
