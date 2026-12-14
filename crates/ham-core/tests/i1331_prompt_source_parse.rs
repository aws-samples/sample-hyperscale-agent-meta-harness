//! Issue 1331: a prompt longer than one Linux argument (131,072 bytes) reaches `ham` from a file (`--prompt-file <path>`) or from standard input
//! (`--prompt -`). Both forms parse for a new run, a `--check` start and `ham continue` (with a run id, `--ref` and `--review`), the parser reads
//! nothing (the prompt stays empty and the source is recorded), `to_argv` gives the source back, and each conflict with another way of giving the
//! prompt is a usage error that names both ways the line used.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, Invocation, parse};

const RUN: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

fn args_of(inv: &Invocation) -> &DirectArgs {
    match &inv.command {
        Command::StartDirect(d) | Command::CheckStart(d) | Command::Continue(d, _) => d,
        other => panic!("not a start: {other:?}"),
    }
}

fn parsed(words: &[&str]) -> Invocation {
    parse(words).unwrap_or_else(|e| panic!("{words:?}: {e}"))
}

fn refusal(words: &[&str]) -> String {
    match parse(words) {
        Ok(inv) => panic!("{words:?} parsed: {inv:?}"),
        Err(e) => e.to_string(),
    }
}

/// The lines of the three commands, each with `src` where the prompt source stands.
fn lines(src: &[&'static str]) -> Vec<(&'static str, Vec<&'static str>)> {
    let with = |before: &[&'static str], after: &[&'static str]| {
        let mut v = before.to_vec();
        v.extend_from_slice(src);
        v.extend_from_slice(after);
        v
    };
    vec![
        ("a new run", with(&[], &["--s3-only", "--direct"])),
        (
            "a new run on a repository",
            with(
                &["--repo", "cc:hamh-e2e-calc"],
                &["--direct", "--goal", "off"],
            ),
        ),
        ("a check", with(&[], &["--s3-only", "--direct", "--check"])),
        ("a follow-up", with(&["continue", RUN], &[])),
        (
            "a follow-up with a target",
            with(&["continue", RUN], &["--s3-only"]),
        ),
        (
            "a follow-up by ticket",
            with(&["continue", "--ref", "PROJ-7"], &[]),
        ),
        ("a review", with(&["continue", RUN, "--review"], &[])),
    ]
}

#[test]
fn i1331_prompt_file_parses_for_the_three_commands_reads_nothing_and_writes_itself_back() {
    for (what, words) in lines(&["--prompt-file", "briefs/INT10-brief.md"]) {
        let inv = parsed(&words);
        let d = args_of(&inv);
        assert_eq!(d.prompt, "", "{what}: the parser reads no file");
        assert!(
            format!("{d:?}").contains("prompt_from: Some(File(\"briefs/INT10-brief.md\"))"),
            "{what}: {d:?}"
        );
        let argv = inv.to_argv();
        let at = argv
            .iter()
            .position(|w| w == "--prompt-file")
            .unwrap_or_else(|| panic!("{what}: {argv:?}"));
        assert_eq!(argv[at + 1], "briefs/INT10-brief.md", "{what}: {argv:?}");
        assert!(!argv.iter().any(|w| w == "--prompt"), "{what}: {argv:?}");
        assert_eq!(
            parse(&argv).unwrap(),
            inv,
            "{what}: the round trip {argv:?}"
        );
    }
}

#[test]
fn i1331_a_lone_dash_after_prompt_is_standard_input_for_the_three_commands() {
    // The parser reads nothing: the prompt stays empty and the source is recorded; the client reads standard input for it before anything else.
    for (what, words) in lines(&["--prompt", "-"]) {
        let inv = parsed(&words);
        let d = args_of(&inv);
        assert_eq!(
            d.prompt, "",
            "{what}: the dash is no prompt of one character"
        );
        assert!(
            format!("{d:?}").contains("prompt_from: Some(Stdin)"),
            "{what}: {d:?}"
        );
        let argv = inv.to_argv();
        assert!(
            argv.windows(2).any(|w| w[0] == "--prompt" && w[1] == "-"),
            "{what}: {argv:?}"
        );
        assert_eq!(
            parse(&argv).unwrap(),
            inv,
            "{what}: the round trip {argv:?}"
        );
    }
}

#[test]
fn i1331_the_check_and_the_kind_of_command_are_kept_with_either_form() {
    let check = parsed(&["--prompt-file", "b.md", "--s3-only", "--direct", "--check"]);
    assert!(matches!(check.command, Command::CheckStart(_)), "{check:?}");
    let start = parsed(&["--prompt", "-", "--s3-only", "--direct", "--json"]);
    assert!(
        matches!(start.command, Command::StartDirect(_)),
        "{start:?}"
    );
    assert!(start.json);
    let review = parsed(&["continue", RUN, "--review", "--prompt-file", "notes.md"]);
    let Command::Continue(d, None) = &review.command else {
        panic!("{review:?}")
    };
    assert!(d.review && d.continue_from.as_deref() == Some(RUN), "{d:?}");
}

#[test]
fn i1331_a_text_prompt_has_no_source_and_text_dash_stays_text() {
    // `--prompt <text>` and the positional prompt keep their text and record no source; `--text -` of a follow-up is the text "-", as before.
    for words in [
        vec!["fix it", "--s3-only", "--direct"],
        vec!["--prompt", "-x first", "--s3-only", "--direct"],
    ] {
        let inv = parsed(&words);
        assert!(
            format!("{:?}", args_of(&inv)).contains("prompt_from: None"),
            "{words:?}: {inv:?}"
        );
    }
    let inv = parsed(&["continue", RUN, "--text", "-"]);
    let d = args_of(&inv);
    assert_eq!(d.prompt, "-");
    assert!(format!("{d:?}").contains("prompt_from: None"), "{d:?}");
}

#[test]
fn i1331_a_prompt_file_is_never_taken_for_a_mistyped_command() {
    // A first word one edit from a command is refused as a typo only when nothing says "this is a start": `--prompt-file` says so, and its
    // value is a path, never the run id of a read.
    let e = refusal(&["pul", "--prompt-file", RUN]);
    assert!(!e.contains("no command"), "{e}");
    assert!(e.contains("the prompt is given twice"), "{e}");
}
