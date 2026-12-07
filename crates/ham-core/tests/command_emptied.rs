//! Issue 923: `ham emptied <older copy> <newer copy> [--base <file>]`, the parser side. Two copies of a run's work that `ham pull` downloaded are
//! compared on this machine; the work is in `crates/ham/src/emptied.rs`.

#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, SUBCOMMANDS, parse};
use ham_core::registry::{EffectClass, class_of};

fn cmd(args: &[&str]) -> Command {
    parse(args)
        .unwrap_or_else(|e| panic!("{args:?}: {e}"))
        .command
}

#[test]
fn emptied_takes_two_copies_and_an_optional_base() {
    assert!(SUBCOMMANDS.contains(&"emptied"));
    assert_eq!(
        cmd(&["emptied", "a.bundle", "b.bundle"]),
        Command::Emptied {
            older: "a.bundle".into(),
            newer: "b.bundle".into(),
            base: None,
        }
    );
    let with_base = cmd(&["emptied", "a.bundle", "--base", "R-base.bundle", "b.bundle"]);
    assert_eq!(
        with_base,
        Command::Emptied {
            older: "a.bundle".into(),
            newer: "b.bundle".into(),
            base: Some("R-base.bundle".into()),
        }
    );
    // It reads two files and writes none: it runs at once from the message box, with no second Enter.
    assert_eq!(class_of(&with_base), EffectClass::ReadOnly);
    let inv = parse(&["--json", "emptied", "a b.bundle", "c.bundle", "--base", "d"]).unwrap();
    assert!(inv.json);
    assert_eq!(parse(&inv.to_argv()).unwrap(), inv);
}

#[test]
fn emptied_usage_errors() {
    for (args, needle) in [
        (vec!["emptied"], "ham emptied needs <older copy>"),
        (vec!["emptied", "a"], "ham emptied needs <newer copy>"),
        (vec!["emptied", "a", "b", "c"], "unexpected argument"),
        (vec!["emptied", "a", "b", "--into", "x"], "unknown option"),
        (vec!["emptied", "a", "b", "--base"], "--base"),
        (
            vec!["emptied", "", "b"],
            "two copies that ham pull downloaded",
        ),
        (
            vec!["emptied", "a", "b", "--base", ""],
            "two copies that ham pull downloaded",
        ),
    ] {
        let err = parse(&args).expect_err("must fail").to_string();
        assert!(
            err.starts_with("usage:") && err.contains(needle),
            "{args:?}: {err}"
        );
    }
}
