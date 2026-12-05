//! Issues 1068 and 1079: the options a script uses to start a run without following it (`--no-follow`), to wait for a run without the zip
//! (`ham watch <runId> --no-download`) and to read one run once (`ham watch <runId> --once`). The parser reads them, the argv the
//! terminal app rebuilds carries them, and the help names them.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, Invocation, parse};
use ham_core::help::{command_text, top_text};

const RUN: &str = "01K6A0000000000000000000S7";

fn cmd(args: &[&str]) -> Command {
    parse(args).unwrap().command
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
fn i1079_watch_takes_once_and_no_download() {
    assert_eq!(
        cmd(&["watch", RUN, "--once"]),
        Command::Watch {
            run_id: Some(RUN.into()),
            no_download: false,
            once: true
        }
    );
    assert_eq!(
        cmd(&["watch", RUN, "--no-download"]),
        Command::Watch {
            run_id: Some(RUN.into()),
            no_download: true,
            once: false
        }
    );
    // The newest run, and both options together (the second says nothing more).
    assert_eq!(
        cmd(&["watch", "--once", "--no-download"]),
        Command::Watch {
            run_id: None,
            no_download: true,
            once: true
        }
    );
    let json = parse(&["watch", RUN, "--json", "--once"]).unwrap();
    assert!(json.json);
    for args in [
        &["watch", RUN, "--once"][..],
        &["watch", RUN, "--no-download", "--json"],
        &["watch", "--once", "--no-download"],
    ] {
        round_trip(args);
    }
}

#[test]
fn i1079_watch_refuses_an_option_it_does_not_have() {
    for bad in [
        &["watch", RUN, "--follow"][..],
        &["watch", RUN, "--once", "x"],
    ] {
        assert!(parse(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn i1068_a_start_and_a_follow_up_take_no_follow() {
    let Command::StartDirect(d) = cmd(&["Write one file", "--s3-only", "--direct", "--no-follow"])
    else {
        panic!("a start")
    };
    assert!(d.no_follow);
    let Command::StartDirect(d) = cmd(&["Write one file", "--s3-only", "--direct"]) else {
        panic!("a start")
    };
    assert!(!d.no_follow, "a start follows the run by default");
    let Command::Continue(d, _) = cmd(&["continue", RUN, "--prompt", "Go on", "--no-follow"])
    else {
        panic!("a follow-up")
    };
    assert!(d.no_follow);
    round_trip(&[
        "Write one file",
        "--s3-only",
        "--direct",
        "--no-follow",
        "--json",
    ]);
    round_trip(&["continue", RUN, "--prompt", "Go on", "--no-follow"]);
}

#[test]
fn i1068_no_follow_without_direct_names_the_missing_flag() {
    let err = parse(&["Write one file", "--s3-only", "--no-follow"]).unwrap_err();
    assert!(err.to_string().contains("--no-follow"), "{err}");
}

#[test]
fn i1068_i1079_the_help_names_the_options() {
    let watch = command_text("watch").unwrap();
    for words in [
        "ham watch [<runId>] [--no-download] [--once]",
        "--no-download",
        "--once",
    ] {
        assert!(watch.contains(words), "{words}: {watch}");
    }
    // The options of a run are on the usage screen, and `ham continue` takes them too.
    assert!(top_text().contains("--no-follow"), "{}", top_text());
    assert!(command_text("continue").unwrap().contains("--no-follow"));
}
