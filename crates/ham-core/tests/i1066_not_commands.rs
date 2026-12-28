//! Issue 1066: the guide names six words that are no command of ham: login, logs, run, start, status and stop. `ham status` was read as the
//! prompt of a new run and failed with "exactly one of --repo, --new-repo, --s3-only is required", and `ham help status` named no command
//! near it, because only a word one or two edits from a command name was matched. Each of the six now says it is no command, names the
//! commands a person means by it, and keeps the way to start a run with that word as the prompt (`--prompt <word>`, or a target).
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::help::unknown_text;
use ham_core::registry::closest_in;

/// Each word and the commands it means.
const MEANT: [(&str, &[&str]); 6] = [
    ("status", &["runs", "watch"]),
    ("logs", &["watch"]),
    ("stop", &["cancel"]),
    ("login", &["doctor", "config"]),
    ("start", &[]),
    ("run", &["runs"]),
];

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
fn i1066_each_word_the_guide_names_is_no_command_and_names_what_to_use() {
    for (word, names) in MEANT {
        let m = fails(&[word]);
        assert!(m.starts_with("usage: "), "{word}: {m}");
        assert!(m.contains(&format!("no command \"{word}\"")), "{word}: {m}");
        assert!(!m.contains("exactly one of"), "{word}: {m}");
        let got = listed(&m);
        for n in names {
            assert!(got.iter().any(|g| g == n), "{word} names {n}: {m}");
        }
        assert!(
            m.contains(&format!("to start a run with \"{word}\" as the prompt")),
            "{word}: {m}"
        );
        assert!(m.contains(&format!("--prompt {word}")), "{word}: {m}");
        assert!(
            m.contains("--s3-only") && m.contains("--direct"),
            "{word}: {m}"
        );
    }
}

#[test]
fn i1066_start_and_run_say_how_a_run_starts() {
    for word in ["start", "run"] {
        let m = fails(&[word]);
        assert!(
            m.contains(
                "a new run is ham \"<prompt>\" with --repo, --new-repo or --s3-only and --direct"
            ),
            "{word}: {m}"
        );
    }
}

#[test]
fn i1066_ham_help_of_each_word_names_the_same_commands() {
    for (word, names) in MEANT {
        let m = unknown_text(word);
        assert!(
            m.starts_with(&format!("no command \"{word}\"")),
            "{word}: {m}"
        );
        let got = listed(&m);
        for n in names {
            assert!(got.iter().any(|g| g == n), "{word} names {n}: {m}");
        }
        assert!(m.ends_with("ham help lists the commands."), "{word}: {m}");
    }
}

#[test]
fn i1066_the_chat_box_suggests_the_same_commands_first() {
    for (word, names) in MEANT {
        let got = closest_in(ham_core::registry::ENTRIES, word, 3);
        for (i, n) in names.iter().enumerate() {
            assert_eq!(got.get(i), Some(n), "{word}: {got:?}");
        }
    }
}

#[test]
fn i1066_each_word_still_starts_a_run_with_prompt_or_a_target() {
    for (word, _) in MEANT {
        for args in [
            vec!["--prompt", word, "--s3-only", "--direct"],
            vec![word, "--s3-only", "--direct"],
        ] {
            match parse(&args)
                .unwrap_or_else(|e| panic!("{args:?}: {e}"))
                .command
            {
                Command::StartDirect(d) => assert_eq!(d.prompt, word, "{args:?}"),
                other => panic!("{args:?}: {other:?}"),
            }
        }
    }
}

#[test]
fn i1066_the_case_alone_does_not_hide_it() {
    let m = fails(&["Status"]);
    assert!(listed(&m).iter().any(|g| g == "runs"), "{m}");
    assert!(m.contains("--prompt Status"), "{m}");
}
