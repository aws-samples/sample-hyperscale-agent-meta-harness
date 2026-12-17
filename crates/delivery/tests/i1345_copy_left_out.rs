//! Issue 1345: a delivery from a saved copy of the work tree says what the copy leaves out.
//!
//! Issue 1345 had the worker list those folders, beside `target/`, in the checkout's local exclude list, so a copy leaves their untracked files
//! out. The section "The delivered copy" of EVIDENCE.md ends with one paragraph that says so in every state: what the copy leaves out, how a
//! project keeps such a folder, and that a downloaded copy needs its packages installed again. When files that differ lie in those folders (a
//! tracked file, a folder the repository's own `.gitignore` keeps), the paragraph says how many.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

use delivery::copy_differs::CopyDiffers;
use delivery::git::Change;
use harness_protocol::direct::banned_claim_word;

const SAVED: &str = "The delivered work is a copy of the work tree that the harness saved.";
const COMMIT: &str = "5c5eb6c0123456789abcdef0123456789abcdef0";

/// The first sentence of the paragraph: what the copy leaves out, under the worker's rules.
const LEFT_OUT: &str = "Like the end commit, the copy leaves out untracked files that an ignore rule matches: the harness lists `node_modules/` in any folder, `build/` at the top of the repository when the commit the session started on had no file there, and `target/` unless `run.exclude_target_dir` is `false`, in the repository's local exclude list.";
/// The second sentence when no file that differs lies in those folders.
const KEPT: &str = "A file a commit tracks stays in the copy, and a `.gitignore` line `!node_modules/` or `!/build/` keeps such a folder.";
/// The second sentence when some do, behind their count.
const KEPT_THERE: &str = "a file a commit tracks there stays in the copy, as does a folder that a `.gitignore` line `!node_modules/` or `!/build/` keeps.";
/// The last sentence.
const PACKAGES: &str = "So a copy, the one that `ham pull <runId> --snapshot` downloads included, lacks the installed packages that these rules leave out: install them again.";

fn paragraph() -> String {
    format!("{LEFT_OUT} {KEPT} {PACKAGES}")
}

fn counted(count: &str) -> String {
    format!("{LEFT_OUT} {count}: {KEPT_THERE} {PACKAGES}")
}

fn change(status: char, path: &str) -> Change {
    Change {
        status,
        path: path.into(),
    }
}

fn done(changes: Vec<Change>) -> CopyDiffers {
    CopyDiffers::Done {
        commit: COMMIT.into(),
        engine_commit: true,
        changes,
    }
}

#[test]
fn i1345_a_copy_with_no_file_in_those_folders_ends_with_the_paragraph() {
    let copy = done(vec![
        change('M', "src/app.js"),
        change('A', "src/build/notes.md"),
        change('A', "test/app.test.js"),
    ]);
    assert_eq!(
        copy.lines("Cline"),
        vec![
            format!(
                "{SAVED} 3 files of it differ from Cline's last commit `5c5eb6c`. Cline had not committed them when the copy was saved, so one of them may be half done:"
            ),
            String::new(),
            "- src/app.js (changed)".to_string(),
            "- src/build/notes.md (added)".to_string(),
            "- test/app.test.js (added)".to_string(),
            String::new(),
            paragraph(),
        ]
    );
}

#[test]
fn i1345_a_copy_that_equals_the_commit_ends_with_the_paragraph() {
    assert_eq!(
        done(vec![]).lines("OpenCode"),
        vec![
            format!("{SAVED} It equals OpenCode's last commit `5c5eb6c`: no file differs."),
            String::new(),
            paragraph(),
        ]
    );
    let none = CopyDiffers::Done {
        commit: COMMIT.into(),
        engine_commit: false,
        changes: vec![],
    };
    assert_eq!(
        none.lines("Cline"),
        vec![
            format!(
                "{SAVED} Cline made no commit in this run, and the copy equals the commit the run started from, `5c5eb6c`: no file differs."
            ),
            String::new(),
            paragraph(),
        ]
    );
}

#[test]
fn i1345_a_copy_with_files_in_those_folders_counts_them_exactly() {
    // Four lie in those folders: `node_modules` at the top and deeper, the top-level `build`, and `target`. A `build` folder below
    // the top is no such folder, and neither is a folder whose name only begins like one.
    let copy = done(vec![
        change('A', "a/node_modules/y.js"),
        change('A', "build/out.txt"),
        change('A', "buildx/a.txt"),
        change('A', "node_modules/x/index.js"),
        change('M', "src/build/notes.md"),
        change('A', "target/debug/z"),
    ]);
    assert_eq!(
        copy.lines("Cline"),
        vec![
            format!(
                "{SAVED} 6 files of it differ from Cline's last commit `5c5eb6c`. Cline had not committed them when the copy was saved, so one of them may be half done:"
            ),
            String::new(),
            "- a/node_modules/y.js (added)".to_string(),
            "- build/out.txt (added)".to_string(),
            "- buildx/a.txt (added)".to_string(),
            "- node_modules/x/index.js (added)".to_string(),
            "- src/build/notes.md (changed)".to_string(),
            "- target/debug/z (added)".to_string(),
            String::new(),
            counted("4 of the 6 files that differ are in those folders"),
        ]
    );
}

#[test]
fn i1345_one_file_in_those_folders_is_counted_in_the_singular() {
    let one_of_two = done(vec![
        change('A', "node_modules/left-pad/index.js"),
        change('M', "src/app.js"),
    ]);
    assert_eq!(
        one_of_two.lines("Cline").last().unwrap(),
        &counted("1 of the 2 files that differ is in those folders")
    );
    // The only file that differs, inside a `target` folder below the top.
    let alone = done(vec![change('M', "crates/x/target/release/x")]);
    assert_eq!(
        alone.lines("Cline").last().unwrap(),
        &counted("The 1 file that differs is in those folders")
    );
    // Every file that differs lies in those folders.
    let all = done(vec![
        change('A', "build/out.txt"),
        change('A', "node_modules/x/index.js"),
    ]);
    assert_eq!(
        all.lines("Cline").last().unwrap(),
        &counted("All 2 files that differ are in those folders")
    );
    // A file named `target` or `node_modules` is no folder: `target/` and `node_modules/` match folders only.
    let files_named_so = done(vec![
        change('A', "docs/target"),
        change('A', "node_modules"),
    ]);
    assert_eq!(files_named_so.lines("Cline").last().unwrap(), &paragraph());
}

#[test]
fn i1345_an_unknown_comparison_ends_with_the_paragraph_and_no_count() {
    assert_eq!(
        CopyDiffers::Unknown.lines("Cline"),
        vec![
            format!(
                "{SAVED} Which of its files differ from Cline's last commit could not be read."
            ),
            String::new(),
            paragraph(),
        ]
    );
}

#[test]
fn i1345_the_paragraph_holds_no_claim_word_and_no_engine_name() {
    for copy in [
        CopyDiffers::Unknown,
        done(vec![]),
        done(vec![change('A', "node_modules/x/index.js")]),
    ] {
        let lines = copy.lines("OpenCode");
        let last = lines.last().unwrap();
        assert!(last.starts_with(LEFT_OUT), "{last}");
        assert_eq!(banned_claim_word(last), None, "{last}");
        assert!(
            !last.contains("Cline") && !last.contains("OpenCode"),
            "{last}"
        );
        // At most three sentences, each ending with a full stop.
        assert!(
            last.ends_with('.') && last.matches(". ").count() <= 2,
            "{last}"
        );
    }
}
