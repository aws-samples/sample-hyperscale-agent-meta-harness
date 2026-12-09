//! Issue 1219: `ham status <runId>` printed only `usage: a new run takes one prompt; quote it`. A word that is no command
//! (`registry::NOT_COMMANDS`) or a one-edit typo of a command was named as such only when nothing followed it: the run id, a second bare
//! word, sent the line to the parser of a start, which refused the two words as two prompts. A first word of that kind followed by one run
//! id now names the unknown command, the closest commands, the one-run read `ham watch <runId> --once --json` and the list `ham runs
//! --json`. `show` and `events` mean `watch`. Two bare words without a run id, a target flag and `--prompt` keep their old meaning.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};

/// A made-up run id (the form of a real one, no real run).
const RUN: &str = "01M9A45RC22V2970WNK4FX03FS";

fn fails(args: &[&str]) -> String {
    parse(args).expect_err("must fail").to_string()
}

/// The names after `closest: `, up to the next `;` or `.`.
fn listed(m: &str) -> Vec<String> {
    m.split("closest: ")
        .nth(1)
        .map(|l| {
            l.split([';', '.'])
                .next()
                .unwrap()
                .split(", ")
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn i1219_each_word_with_a_run_id_names_the_unknown_command_and_the_one_run_read() {
    for word in ["status", "show", "logs", "events"] {
        for args in [vec![word, RUN], vec![word, RUN, "--json"]] {
            let m = fails(&args);
            assert!(m.starts_with("usage: "), "{args:?}: {m}");
            assert!(
                m.contains(&format!("no command \"{word}\"")),
                "{args:?}: {m}"
            );
            assert!(!m.contains("one prompt; quote it"), "{args:?}: {m}");
            assert!(
                listed(&m).iter().any(|n| n == "watch"),
                "{args:?} names watch: {m}"
            );
            assert!(
                m.contains(&format!("ham watch {RUN} --once --json")),
                "{args:?}: {m}"
            );
            assert!(m.contains("ham runs --json"), "{args:?}: {m}");
        }
    }
    let m = fails(&["status", RUN]);
    assert_eq!(listed(&m)[..2], ["runs", "watch"], "{m}");
}

#[test]
fn i1219_a_one_edit_typo_with_a_run_id_names_the_command() {
    let m = fails(&["pul", RUN]);
    assert!(m.contains("no command \"pul\""), "{m}");
    assert!(listed(&m).iter().any(|n| n == "pull"), "{m}");
    assert!(!m.contains("one prompt; quote it"), "{m}");
}

#[test]
fn i1219_two_bare_words_without_a_run_id_keep_the_message_about_quoting() {
    for args in [
        vec!["status", "please"],
        vec!["show", "the", "thing"],
        vec!["pul", "the", "thing"],
        vec!["status", RUN, "now"],
    ] {
        let m = fails(&args);
        assert!(m.contains("one prompt; quote it"), "{args:?}: {m}");
        assert!(!m.contains("no command"), "{args:?}: {m}");
    }
}

#[test]
fn i1219_a_start_with_a_run_id_word_still_starts_with_a_target_or_prompt() {
    match parse(&[&format!("status {RUN}"), "--s3-only", "--direct"])
        .unwrap()
        .command
    {
        Command::StartDirect(d) => assert_eq!(d.prompt, format!("status {RUN}")),
        other => panic!("{other:?}"),
    }
    let m = fails(&["status", RUN, "--s3-only", "--direct"]);
    assert!(m.contains("one prompt; quote it"), "{m}");
    let m = fails(&["--prompt", "status", RUN, "--s3-only", "--direct"]);
    assert!(!m.contains("no command"), "{m}");
}
