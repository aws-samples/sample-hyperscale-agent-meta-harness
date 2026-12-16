//! Issue 1364: a script reads the events a run has recorded so far and returns, without following the run or downloading anything:
//! `ham watch [<runId>] --events [--tail <n>]`. The parser reads the form (beside `--once` and `--no-download`, which change nothing),
//! refuses `--tail` without `--events`, a `--tail` that is not a whole number of 1 or more, and `--events` or `--tail` beside
//! `--session`, each with a sentence that names the form; the argv the terminal app rebuilds carries it; the help names the form beside
//! the old one; and the refusal of an unknown word with a run id names the read of that run's events.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, Invocation, parse};
use ham_core::help::command_text;

const RUN: &str = "01K6A0000000000000000000S7";
/// The form as the help and every refusal name it.
const FORM: &str = "ham watch [<runId>] --events [--tail <n>]";

fn cmd(args: &[&str]) -> Command {
    parse(args).unwrap().command
}

fn fails(args: &[&str]) -> String {
    parse(args)
        .expect_err(&format!("{args:?} must be refused"))
        .to_string()
}

fn round_trip(args: &[&str]) {
    let inv: Invocation = parse(args).unwrap();
    assert_eq!(
        parse(&inv.to_argv()).unwrap(),
        inv,
        "{args:?} -> {:?}",
        inv.to_argv()
    );
}

#[test]
fn i1364_watch_events_reads_the_form_with_and_without_tail() {
    assert_eq!(
        cmd(&["watch", RUN, "--events"]),
        Command::WatchEvents {
            run_id: Some(RUN.into()),
            tail: None
        }
    );
    assert_eq!(
        cmd(&["watch", RUN, "--events", "--tail", "2"]),
        Command::WatchEvents {
            run_id: Some(RUN.into()),
            tail: Some(2)
        }
    );
    // The newest run, and no upper bound on n.
    assert_eq!(
        cmd(&["watch", "--tail", "100000", "--events"]),
        Command::WatchEvents {
            run_id: None,
            tail: Some(100_000)
        }
    );
    // `--once` and `--no-download` beside it change nothing: the read returns by itself and downloads nothing.
    for args in [
        &["watch", RUN, "--once", "--events"][..],
        &["watch", RUN, "--events", "--no-download"],
        &["watch", RUN, "--events", "--once", "--no-download"],
    ] {
        assert_eq!(
            cmd(args),
            Command::WatchEvents {
                run_id: Some(RUN.into()),
                tail: None
            },
            "{args:?}"
        );
    }
    let json = parse(&["watch", RUN, "--events", "--json", "--tail", "3"]).unwrap();
    assert!(json.json);
    for args in [
        &["watch", RUN, "--events"][..],
        &["watch", RUN, "--events", "--tail", "2", "--json"],
        &["watch", "--events"],
        &["watch", "--events", "--tail", "7"],
    ] {
        round_trip(args);
    }
    // The old forms are what they were.
    assert_eq!(
        cmd(&["watch", RUN, "--once"]),
        Command::Watch {
            run_id: Some(RUN.into()),
            no_download: false,
            once: true
        }
    );
}

#[test]
fn i1364_watch_events_refusals_name_the_form() {
    for bad in [
        &["watch", RUN, "--tail", "2"][..],
        &["watch", "--once", "--tail", "2"],
        &["watch", RUN, "--events", "--tail", "0"],
        &["watch", RUN, "--events", "--tail", "-1"],
        &["watch", RUN, "--events", "--tail", "two"],
        &["watch", RUN, "--events", "--tail", "2.5"],
        &["watch", RUN, "--events", "--tail", ""],
        &["watch", "--session", "nightly", "--events"],
        &["watch", "--session", "nightly", "--tail", "2"],
        &["watch", "--session", "nightly", "--events", "--tail", "2"],
        &["watch", "--session", "nightly", "--once", "--events"],
    ] {
        let m = fails(bad);
        assert!(m.starts_with("usage: "), "{bad:?}: {m}");
        assert!(m.contains(FORM), "{bad:?} names the form: {m}");
    }
    // `--tail` given without its value is refused as before.
    assert!(parse(&["watch", RUN, "--events", "--tail"]).is_err());
}

/// Issue 1364: `--tail` takes its value with the rule of a value that is no option, so `ham watch <runId> --tail --events` names the missing
/// value of `--tail` instead of taking `--events` as it and asking for `--events`.
#[test]
fn i1364_a_tail_with_no_value_before_the_next_option_names_the_missing_value() {
    let m = fails(&["watch", RUN, "--tail", "--events"]);
    assert!(
        m.contains("--tail needs a value before the next option, got --events"),
        "TRIGGER PRESENT: {m}"
    );
    assert!(!m.contains("give --events"), "{m}");
}

/// Review of issue 1364: a second `--tail` was taken silently (the last won); every valued option of the session watch given twice is
/// refused, and so is this one.
#[test]
fn i1364_tail_given_twice_is_refused() {
    let m = fails(&["watch", RUN, "--events", "--tail", "2", "--tail", "3"]);
    assert!(m.contains("--tail is given twice"), "{m}");
}

#[test]
fn i1364_the_watch_help_names_the_new_form_and_the_old_one() {
    let watch = command_text("watch").unwrap();
    for words in [
        "ham watch [<runId>] [--no-download] [--once]",
        FORM,
        "--events",
        "--tail <n>",
    ] {
        assert!(watch.contains(words), "{words}: {watch}");
    }
}

#[test]
fn i1364_the_read_once_pointer_names_the_events_of_the_run() {
    for word in ["status", "show", "events", "pul"] {
        let m = fails(&[word, RUN]);
        assert!(
            m.contains(&format!("ham watch {RUN} --events")),
            "{word}: {m}"
        );
        // What it named before stays.
        assert!(
            m.contains(&format!(
                "to read run {RUN} once: ham watch {RUN} --once --json, and to list your runs: ham runs --json"
            )),
            "{word}: {m}"
        );
    }
}
