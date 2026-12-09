//! Issue 1238: the reason of a plan with no command says where the report looked. Four read-only review runs delivered
//! `review/test_check_findings.py` and a log under `review/`, and the Tests line said only "test_*.py files", which read as a file the report
//! missed. The reason now names both Python test names, the folders they are read in (the root, `tests/`, `test/`) and the folder of the run log
//! and the goal card: `.ham/lifecycle` with no `.ham/records`, the `lifecycle` folder of the folder `.ham/records` names, or none when the
//! records are off. The search itself is the same. Nothing here starts a process.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::report::plan::{NO_COMMAND_REASON, Plan, plan};
use harness_protocol::direct::{MAX_REPORT_REASON_CHARS, NO_COMMAND_LOOKED_FOR};
use std::path::{Path, PathBuf};

fn tree(label: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = common::scratch(label).join("tree");
    for (rel, text) in files {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    root
}

fn no_command(root: &Path) -> String {
    match plan(root) {
        Plan::NoCommand(why) => why,
        Plan::Steps(s) => panic!("a plan: {s:?}"),
    }
}

/// The end of every such reason: how a repository names the command of another layout (issue 1069).
const ENDS: &str = "a .ham/test-command file in the repository, or a file sent with --test-command, names the command";

fn shape(why: &str) {
    assert!(why.starts_with("it looked for .ham/test-command"), "{why}");
    assert!(why.starts_with(NO_COMMAND_LOOKED_FOR), "{why}");
    assert!(why.ends_with(ENDS), "{why}");
    assert!(why.chars().count() <= MAX_REPORT_REASON_CHARS, "{why}");
}

#[test]
fn i1238_with_no_records_file_the_reason_names_both_test_names_their_folders_and_ham_lifecycle() {
    let root = tree("i1238-default", &[("README.md", "# notes\n")]);
    let why = no_command(&root);
    shape(&why);
    for words in [
        "test_*.py",
        "*_test.py",
        "at the root or in tests/ or test/",
        ".ham/lifecycle",
    ] {
        assert!(why.contains(words), "{words} missing from: {why}");
    }
    // The reason of a tree with no `.ham/records` is the constant the other tests compare plans with.
    assert_eq!(why, NO_COMMAND_REASON);
}

#[test]
fn i1238_a_records_file_that_names_a_folder_puts_its_lifecycle_folder_in_the_reason() {
    let root = tree(
        "i1238-moved",
        &[("README.md", "# notes\n"), (".ham/records", "review\n")],
    );
    let why = no_command(&root);
    shape(&why);
    assert!(why.contains("review/lifecycle"), "{why}");
    assert!(!why.contains(".ham/lifecycle"), "{why}");
    assert!(why.contains("*_test.py"), "{why}");
    // The longest folder a records file may name still leaves the reason inside its bound.
    let long = "d".repeat(100);
    let root = tree(
        "i1238-moved-long",
        &[(".ham/records", format!("# where\n{long}\n").as_str())],
    );
    let why = no_command(&root);
    shape(&why);
    assert!(why.contains(&format!("{long}/lifecycle")), "{why}");
}

#[test]
fn i1238_records_off_says_the_records_are_off() {
    let root = tree(
        "i1238-off",
        &[("README.md", "# notes\n"), (".ham/records", "off\n")],
    );
    let why = no_command(&root);
    shape(&why);
    assert!(why.contains("the records are off"), "{why}");
    assert!(!why.contains(".ham/lifecycle"), "{why}");
}

/// The case of the issue: the review runs kept their test file and their log under `review/`, which no source of the plan reads. The search
/// is the same as before: such a tree still has no command.
#[test]
fn i1238_a_test_file_and_a_log_only_under_review_still_give_no_command() {
    let root = tree(
        "i1238-review",
        &[
            (
                "review/test_check_findings.py",
                "import unittest\n\n\nclass T(unittest.TestCase):\n    def test_x(self):\n        self.assertTrue(True)\n",
            ),
            (
                "review/lifecycle/LOG.md",
                "RUN | python3 -B -m unittest discover -s review -v | exit 0 | pass 7 fail 0 | OK\n",
            ),
            (
                "review/LOG.md",
                "RUN | python3 -B -m unittest discover -s review -v | exit 0 | pass 7 fail 0 | OK\n",
            ),
        ],
    );
    let why = no_command(&root);
    shape(&why);
    assert_eq!(why, NO_COMMAND_REASON);
}
