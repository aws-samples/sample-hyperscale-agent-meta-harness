//! The base leg of the test report: two defects found in it.
//! - The check of the base checkout ran `git status` as agentd in a checkout whose `.git/config` the engine's user can write, so a program named
//!   there (a clean filter) ran as agentd. The leg now compares the files of the checkout itself and reads no git setting after the steps.
//! - A step that was not started (its command could not be read) took the log of the next step that was, so every later command lost its
//!   log and its failing names.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::d590qfix_support;

use agentd::direct::report::base::Started;
use d590qfix_support::*;
use std::time::Duration;

/// A step names a clean filter in the checkout's own git settings and rewrites a tracked file with the same text (its file times change,
/// so a `git status` there would run the filter to compare it). After the steps the leg runs no program the checkout's settings name: the
/// filter's file is never written, and the unchanged checkout keeps the result.
#[tokio::test(flavor = "multi_thread")]
async fn d590qfix_review_the_check_after_the_steps_runs_no_program_the_checkout_names() {
    let dir = common::scratch("d590qfix-review-filter");
    let seen = dir.join("filter.seen");
    let probe = dir.join("probe.sh");
    std::fs::write(&probe, format!("echo seen > {}\n", seen.display())).unwrap();
    let step: &'static str = Box::leak(
        format!(
            "printf '[filter \"probe\"]\\n\\tclean = sh {}\\n' >> .git/config\nprintf '* filter=probe\\n' > .git/info/attributes\nprintf 'the base\\n' > notes.txt\n{FAILS}",
            probe.display()
        )
        .into_boxed_str(),
    );
    let r = repo_with(
        "d590qfix-review-filter-repo",
        &[
            (".ham/test-command", "sh check.sh\n"),
            ("check.sh", step),
            ("notes.txt", "the base\n"),
        ],
    );
    let (started, _log) = r.start(Duration::from_secs(60)).await;
    assert!(matches!(started, Started::Running(_)), "{started:?}");
    let text = wait_ended(&r.md(), WAIT).await;
    assert!(
        !seen.exists(),
        "agentd ran the clean filter the checkout's git settings name"
    );
    assert!(text.starts_with("state: done\n"), "{text}");
    assert_eq!(
        named(&text),
        ["  - sh check.sh :: tests/test_calc.py::test_old"]
    );
}

/// A command that cannot be read (an unclosed quote) is not started; the command after it runs, keeps its own log and names its failure.
#[tokio::test(flavor = "multi_thread")]
async fn d590qfix_review_a_step_not_started_leaves_the_next_steps_log_and_names() {
    let r = repo_with(
        "d590qfix-review-pairing",
        &[
            (".ham/test-command", "sh 'unclosed\nsh check.sh\n"),
            ("check.sh", FAILS),
        ],
    );
    let (started, _log) = r.start(Duration::from_secs(60)).await;
    assert!(matches!(started, Started::Running(_)), "{started:?}");
    let text = wait_ended(&r.md(), WAIT).await;
    assert!(text.starts_with("state: done\n"), "{text}");
    assert!(text.contains("## command 2: sh check.sh\n"), "{text}");
    assert_eq!(
        named(&text),
        ["  - sh check.sh :: tests/test_calc.py::test_old"],
        "{text}"
    );
    assert!(
        text.contains(&r.dir().join("logs/1.log").display().to_string()),
        "{text}"
    );
}

/// The hash check reads a tracked link by its target and a tracked file that a step deleted as a change: a step that points a link of the
/// base elsewhere, and one that deletes a tracked file, each give no result.
#[tokio::test(flavor = "multi_thread")]
async fn d590qfix_review_a_relinked_or_deleted_tracked_file_gives_no_result() {
    for (label, step) in [
        ("d590qfix-review-link", "ln -sfn other.txt link.txt\n"),
        ("d590qfix-review-gone", "rm notes.txt\n"),
    ] {
        let script: &'static str = Box::leak(format!("{step}{FAILS}").into_boxed_str());
        let r = repo_with(
            label,
            &[
                (".ham/test-command", "sh check.sh\n"),
                ("check.sh", script),
                ("notes.txt", "the base\n"),
                ("other.txt", "another file\n"),
            ],
        );
        std::os::unix::fs::symlink("notes.txt", r.repo.join("link.txt")).unwrap();
        common::git(&r.repo, &["add", "link.txt"]);
        common::git(&r.repo, &["commit", "-q", "-m", "a link"]);
        let mut input = r.input(Duration::from_secs(60));
        input.base = common::git(&r.repo, &["rev-parse", "HEAD"]);
        let started = agentd::direct::report::base::BaseLeg::start(
            input,
            WAIT,
            agentd::logging::MemoryLog::new(),
        )
        .await;
        assert!(
            matches!(started, Started::Running(_)),
            "{label}: {started:?}"
        );
        let text = wait_ended(&r.md(), WAIT).await;
        assert!(
            text.starts_with("state: stopped: the base checkout changed while the leg ran\n"),
            "{label}: {text}"
        );
        assert!(named(&text).is_empty(), "{label}: {text}");
    }
}

/// The index reader of the check (`base::tracked_paths`) reads every path git writes into an index of version 2 and of version 3 (an
/// entry with the extended flag: `git add --intent-to-add`), names of every length around the padding, and refuses what it does not know.
#[test]
fn d590qfix_review_the_index_reader_reads_every_tracked_path() {
    use agentd::direct::report::base::tracked_paths;
    let r = repo_with(
        "d590qfix-review-index",
        &[
            ("a", "1"),
            ("bb/c.txt", "2"),
            ("d e/f g.py", "3"),
            ("0123456/x", "4"),
            ("01234567/xy", "5"),
        ],
    );
    let want = |r: &Repo| -> Vec<std::path::PathBuf> {
        common::git(&r.repo, &["ls-files", "-z"])
            .split('\0')
            .filter(|p| !p.is_empty())
            .map(std::path::PathBuf::from)
            .collect()
    };
    let index = std::fs::read(r.repo.join(".git/index")).unwrap();
    assert_eq!(&index[4..8], &2u32.to_be_bytes(), "a version 2 index");
    assert_eq!(tracked_paths(&index).unwrap(), want(&r));
    std::fs::write(r.repo.join("new.txt"), "6").unwrap();
    common::git(&r.repo, &["add", "--intent-to-add", "new.txt"]);
    let index = std::fs::read(r.repo.join(".git/index")).unwrap();
    assert_eq!(&index[4..8], &3u32.to_be_bytes(), "a version 3 index");
    assert_eq!(tracked_paths(&index).unwrap(), want(&r));
    common::git(&r.repo, &["update-index", "--index-version", "4"]);
    let index = std::fs::read(r.repo.join(".git/index")).unwrap();
    assert_eq!(tracked_paths(&index), None, "version 4 is not read");
    assert_eq!(tracked_paths(b"DIRC"), None);
    assert_eq!(tracked_paths(b"not an index"), None);
}
