//! Issue 905, item 5: the rule of the check a restored tree passes before it is moved into place (`workspace::check_restored_tree`).
//!
//! The check reads `git ls-files --debug -z` and refuses an entry whose stat data git left empty (ctime `0:0` and inode 0: a file the
//! checkout did not write whole), and it refuses a tracked file that is not in the tree (`git ls-files --deleted -z`). The tests of
//! `i905_restore_whole.rs` and `i905_cut_write.rs` make files that both halves find, so each half alone was pinned by no test. Here a
//! listing recorded from git 2.50.1 pins the layout the check reads (a git whose layout changed fails these tests; the check then fails
//! closed rather than passing a tree cut short), each half of the empty-stat rule is pinned by an entry that has only that half, the
//! `--deleted` half by a file written whole and then removed, and a bundle that holds no ref ends its restore with its error.
//!
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::workspace::{
    check_restored_tree_for_tests, prepare_from_bundle_state, unwritten_entries_for_tests,
};
use common::{git, python_calc, scratch};

/// The run and the agent of the restore: made-up names.
const RUN: &str = "run905rule";
const AGENT: &str = "direct";

/// `git ls-files --debug -z` of a checkout cut on `d/big.txt` (git 2.50.1, `ulimit -f 16` with `SIGXFSZ` ignored): `a.txt` was written
/// whole and has its stat data; `d/big.txt` keeps the empty stat data git gives an entry it did not finish writing.
const RECORDED: &[u8] = b"a.txt\0  ctime: 1797422882:607200450\n  mtime: 1797422882:607200450\n  dev: 50\tino: 84175390\n  uid: 65534\tgid: 1000\n  size: 2\tflags: 0\nd/big.txt\0  ctime: 0:0\n  mtime: 0:0\n  dev: 0\tino: 0\n  uid: 0\tgid: 0\n  size: 0\tflags: 0\n";

/// The entries of a listing as `(path, not written whole)`.
fn read(listed: &[u8]) -> Vec<(String, bool)> {
    unwritten_entries_for_tests(listed)
        .unwrap()
        .into_iter()
        .map(|(p, u)| (String::from_utf8(p).unwrap(), u))
        .collect()
}

/// The recorded listing reads as two entries in the index's order, and only the entry with empty stat data is a file not written whole.
#[test]
fn d905fixfix_i905_a_recorded_debug_listing_reads_as_its_entries() {
    assert_eq!(
        read(RECORDED),
        [
            ("a.txt".to_string(), false),
            ("d/big.txt".to_string(), true)
        ]
    );
    assert_eq!(read(b""), [], "an empty index has no entry");
}

/// A listing cut inside an entry does not read: the check fails closed with its error and never passes the tree.
#[test]
fn d905fixfix_i905_a_truncated_debug_listing_is_refused() {
    let second = RECORDED.windows(9).position(|w| w == b"d/big.txt").unwrap();
    for cut in [
        RECORDED.len() - 1, // the last newline of the last entry
        second + 4,         // inside the second path, before its NUL
        second + 10,        // right after the second path's NUL
        40,                 // inside the first entry's stat data
    ] {
        let why = unwritten_entries_for_tests(&RECORDED[..cut])
            .expect_err("a cut listing does not read")
            .to_string();
        assert!(
            why.contains("the index of the restored tree cannot be read"),
            "cut at {cut}: {why}"
        );
    }
}

/// Each half of the empty-stat rule alone is no failure: an entry whose ctime is `0:0` but whose inode is set, and an entry whose
/// inode is 0 but whose ctime is set, were written whole. Only both together mark a file not written whole.
#[test]
fn d905fixfix_i905_only_an_empty_ctime_and_an_empty_inode_together_mark_a_file_not_written() {
    let listed = b"c.txt\0  ctime: 0:0\n  mtime: 1797422882:607200450\n  dev: 50\tino: 84175391\n  uid: 65534\tgid: 1000\n  size: 2\tflags: 0\ne.txt\0  ctime: 1797422882:607200450\n  mtime: 1797422882:607200450\n  dev: 50\tino: 0\n  uid: 65534\tgid: 1000\n  size: 2\tflags: 0\n";
    assert_eq!(
        read(listed),
        [("c.txt".to_string(), false), ("e.txt".to_string(), false)]
    );
}

/// A tracked file written whole (its stat data filled) and removed from the tree afterwards is found by the `--deleted` half of the
/// check alone, and the error names it; the same tree before the removal passes.
#[tokio::test]
async fn d905fixfix_i905_a_tracked_file_missing_with_its_stat_data_fails_the_check() {
    let dir = scratch("i905-deleted");
    let repo = python_calc(&dir);
    check_restored_tree_for_tests(&repo)
        .await
        .expect("a tree as the commit has it passes");
    std::fs::remove_file(repo.join("src/calc.py")).unwrap();
    let why = check_restored_tree_for_tests(&repo)
        .await
        .expect_err("a tracked file that is not in the tree fails the check")
        .to_string();
    assert!(
        why.contains("src/calc.py") && why.contains("(1 file(s) not written whole)"),
        "the error names the missing file: {why}"
    );
}

/// A bundle that holds no ref (and so no HEAD) restored with no base ends with the error of a bundle with no refs, and nothing of the
/// restore is left beside the place of the checkout.
#[tokio::test]
async fn d905fixfix_i905_a_bundle_with_no_refs_is_refused_and_leaves_nothing() {
    let dir = scratch("i905-norefs");
    let empty = dir.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    git(&empty, &["init", "-q"]);
    let pack = std::process::Command::new("git")
        .args(["pack-objects", "--stdout"])
        .current_dir(&empty)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(pack.status.success(), "an empty pack");
    let bundle = dir.join("empty.bundle");
    let mut bytes = b"# v2 git bundle\n\n".to_vec();
    bytes.extend_from_slice(&pack.stdout);
    std::fs::write(&bundle, bytes).unwrap();
    let root = dir.join("ws");
    let why = prepare_from_bundle_state(&root, RUN, AGENT, &bundle, None)
        .await
        .expect_err("a bundle with no ref has nothing to check out")
        .to_string();
    assert!(why.contains("bundle has no refs"), "{why}");
    let place = root.join(RUN).join(AGENT);
    assert!(
        !place.join("repo").exists() && !place.join("repo.restoring").exists(),
        "nothing of the restore is left"
    );
}

/// The listing of the git on this machine's search path (the git agentd starts) reads as its index: the same paths in the same order
/// as `git ls-files -z`, each with its stat data. A git whose `--debug` layout changed fails here, where the recorded listing above
/// cannot see it.
#[test]
fn d905fixfix_i905_the_debug_listing_of_this_machines_git_reads_as_its_index() {
    let dir = scratch("i905-live");
    let repo = python_calc(&dir);
    let listed = std::process::Command::new("git")
        .args(["ls-files", "--debug", "-z"])
        .current_dir(&repo)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(listed.status.success(), "git ls-files --debug -z");
    let paths: Vec<(String, bool)> = git(&repo, &["ls-files", "-z"])
        .split('\0')
        .filter(|p| !p.is_empty())
        .map(|p| (p.to_string(), false))
        .collect();
    assert_eq!(paths.len(), 3, "the fixture tracks three files");
    assert_eq!(read(&listed.stdout), paths);
}
