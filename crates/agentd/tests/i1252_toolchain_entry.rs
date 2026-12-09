//! Issue 1252: a run reads the .ham/toolchains line the toolchain fill prints. The fill (`scripts/lib/toolchain_store.py`, `cmd_fill`)
//! prints the line to commit as the digest, two spaces and a `#` comment with the toolchain's name; `fixtures/toolchains/fill-entry.txt`
//! holds that line for the shared archive, and `scripts/tests/test_toolchain_store.py` holds the fill to it byte for byte. The reader
//! (`agentd::toolchains::request::parse`) takes a digest followed by spaces or tabs and a `#` comment, and still refuses any other text
//! after a digest, by the line's number and never its text.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::toolchains::request::parse;
use agentd::toolchains::{Settings, ToolchainsHook};
use direct_support::{Direct, Opts};
use harness_protocol::direct::DirectOutcome;
use harness_protocol::runtime::TurnOutcome;
use std::sync::Arc;

/// The line the fill printed for the shared archive, with its newline.
const FILL_ENTRY: &str = include_str!("../../../fixtures/toolchains/fill-entry.txt");

/// The digest of the fill's line: the text before its first space.
fn entry_digest() -> &'static str {
    FILL_ENTRY.split(' ').next().unwrap()
}

const NOT_ONE: &str = "line 1 is not one SHA-256 of 64 lowercase hex digits";

/// A run start whose repository commits `list` as .ham/toolchains, with the toolchains module alone and `s` as its settings; the
/// detail of the summary of a run that stopped before the engine started (as the suite of issue 1188 runs it).
async fn stopped_detail(list: &'static str, s: Settings) -> String {
    let d = Direct::start(Opts {
        repo_files: vec![(".ham/toolchains", list)],
        ..Opts::default()
    })
    .await;
    let deps = Deps {
        hooks: Some(Hooks::new(vec![
            Arc::new(ToolchainsHook::new(s)) as Arc<dyn DirectHook>
        ])),
        ..Deps::default()
    };
    let resp = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    assert_ne!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let summary = d.summary();
    assert_eq!(
        summary.outcome,
        DirectOutcome::StoppedSetupFailed,
        "{summary:?}"
    );
    assert!(d.prompts_received().is_empty(), "no model call");
    summary.detail.unwrap_or_default()
}

/// The vector exercises the comment form: one line, a digest, then spaces and a `#` comment. Its exact bytes are the fill's, which
/// `scripts/tests/test_toolchain_store.py` pins; this test holds only what every line the fill may print there holds.
#[test]
fn i1252_the_vector_is_one_line_of_a_digest_spaces_and_a_comment() {
    assert!(
        FILL_ENTRY.ends_with('\n') && FILL_ENTRY.lines().count() == 1,
        "{FILL_ENTRY:?}"
    );
    let d = entry_digest();
    assert_eq!(d.len(), 64, "{d}");
    assert!(
        d.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "{d}"
    );
    let rest = &FILL_ENTRY[d.len()..];
    assert!(
        rest.starts_with(' ') && rest.trim_start_matches(' ').starts_with('#'),
        "{FILL_ENTRY:?}"
    );
}

#[test]
fn i1252_the_line_the_fill_prints_is_read_as_its_digest() {
    assert_eq!(
        parse(FILL_ENTRY.as_bytes()),
        Ok(vec![entry_digest().to_string()])
    );
}

#[test]
fn i1252_the_line_the_fill_prints_below_a_comment_line_is_read_as_its_digest() {
    let text = format!("# Lean 4 with Mathlib\n{FILL_ENTRY}");
    assert_eq!(parse(text.as_bytes()), Ok(vec![entry_digest().to_string()]));
}

#[test]
fn i1252_a_tab_before_the_comment_and_an_empty_comment_are_accepted() {
    let d = entry_digest();
    for text in [
        format!("{d}\t# lean\n"),
        format!("{d} \t #\n"),
        format!("{d} #\n"),
    ] {
        assert_eq!(parse(text.as_bytes()), Ok(vec![d.to_string()]), "{text:?}");
    }
}

#[test]
fn i1252_a_digest_followed_by_other_text_is_refused_by_its_number_without_its_text() {
    let d = entry_digest();
    for text in [
        format!("{d}  lean-SECRET-WORD\n"),
        format!("{d} lean-SECRET-WORD # lean\n"),
        format!("{d}#SECRET-WORD\n"),
        format!("{d}x  # SECRET-WORD\n"),
    ] {
        let err = parse(text.as_bytes()).unwrap_err();
        assert!(err.contains(NOT_ONE), "{text:?}: {err}");
        assert!(
            !err.contains("SECRET-WORD") && !err.contains(d),
            "the line's text: {err}"
        );
    }
}

#[test]
fn i1252_an_upper_case_digest_with_a_comment_is_refused() {
    let text = format!("{}  # lean\n", entry_digest().to_ascii_uppercase());
    let err = parse(text.as_bytes()).unwrap_err();
    assert!(err.contains(NOT_ONE), "{err}");
}

#[test]
fn i1252_one_digest_twice_with_two_comments_is_a_repeat() {
    let d = entry_digest();
    let text = format!("# toolchains\n{d}  # lean\n\n{d}  # mathlib\n");
    let err = parse(text.as_bytes()).unwrap_err();
    assert!(err.contains("line 4 repeats the digest of line 2"), "{err}");
    assert!(
        !err.contains("mathlib") && !err.contains(d),
        "the line's text: {err}"
    );
}

#[test]
fn i1252_five_digests_with_comments_are_refused() {
    let text: String = (b'a'..=b'e')
        .map(|c| {
            format!(
                "{}  # tool {}\n",
                (c as char).to_string().repeat(64),
                c as char
            )
        })
        .collect();
    let err = parse(text.as_bytes()).unwrap_err();
    assert!(err.contains("at most 4"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1252_a_run_whose_list_holds_the_line_the_fill_prints_passes_the_reader() {
    let detail = stopped_detail(
        FILL_ENTRY,
        Settings {
            store: Some("   ".into()),
            ..Settings::default()
        },
    )
    .await;
    assert!(
        !detail.contains("is not one SHA-256"),
        "the reader refused the fill's line: {detail}"
    );
    assert!(
        detail.contains(
            "the repository's .ham/toolchains names 1 toolchain(s) and this stage has no toolchain store; update the stage (./setup.sh --update) or remove the file"
        ),
        "{detail}"
    );
}
