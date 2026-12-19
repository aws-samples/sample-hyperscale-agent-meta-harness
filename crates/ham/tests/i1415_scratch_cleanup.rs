//! Issue 1415: a scratch home of `support::scratch` is removed when its test ends, also when the test fails or panics, and
//! `HAMH_TEST_KEEP_SCRATCH=1` keeps it for debugging. The tests left their `ham-test-*` folders in the shared temp folder before.
//!
//! The environment of this process cannot be changed in a test (`std::env::set_var` is unsafe and the crate forbids unsafe code), so the
//! variable is tried in a child: this test binary, started again for one ignored test alone, with a fresh `TMPDIR`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use std::path::{Path, PathBuf};
use std::process::Command;

/// The variable that keeps scratch homes; `1` keeps them.
const KEEP: &str = "HAMH_TEST_KEEP_SCRATCH";

/// Whether this process runs with scratch homes kept: then a guard leaves its folder, as asked.
fn kept_here() -> bool {
    std::env::var_os(KEEP).is_some_and(|v| v == "1")
}

/// What the child test writes before its guard drops: the folder, on a line of its own.
const SAID: &str = "i1415 scratch home: ";

#[test]
fn i1415_a_scratch_home_is_gone_after_its_guard_drops() {
    let dir = support::scratch("i1415-drop");
    std::fs::write(dir.join("file.txt"), "text").unwrap();
    std::fs::create_dir_all(dir.join("sub/deeper")).unwrap();
    std::fs::write(dir.join("sub/deeper/inner.txt"), "more").unwrap();
    let path: PathBuf = dir.to_path_buf();
    assert!(path.is_dir(), "{} was not made", path.display());
    drop(dir);
    assert_eq!(
        path.exists(),
        kept_here(),
        "{} after its guard dropped ({KEEP} set: {})",
        path.display(),
        kept_here()
    );
}

#[test]
fn i1415_a_scratch_home_is_gone_after_a_panic_in_its_test() {
    let seen = std::sync::Mutex::new(None::<PathBuf>);
    let ended = std::panic::catch_unwind(|| {
        let dir = support::scratch("i1415-panic");
        std::fs::write(dir.join("file.txt"), "text").unwrap();
        std::fs::create_dir(dir.join("sub")).unwrap();
        *seen.lock().unwrap() = Some(dir.to_path_buf());
        panic!("a test that fails while its scratch home is held");
    });
    assert!(ended.is_err(), "the closure did not panic");
    let path = seen.lock().unwrap().clone().expect("the folder was made");
    assert_eq!(
        path.exists(),
        kept_here(),
        "{} after a panic unwound its guard ({KEEP} set: {})",
        path.display(),
        kept_here()
    );
}

/// The child of the next test: makes a scratch home with a file in it, says where, and ends, so its guard drops.
#[test]
#[ignore = "the child of i1415_the_keep_variable_keeps_a_scratch_home_and_names_it; it runs only when that test starts it"]
fn i1415_child_makes_a_scratch_home() {
    let dir = support::scratch("i1415-child");
    std::fs::write(dir.join("file.txt"), "text").unwrap();
    println!("{SAID}{}", dir.display());
}

/// Runs the child test in a process of its own, with `tmp` as its temp folder and the keep variable set or not.
fn child(tmp: &Path, keep: bool) -> (Option<PathBuf>, String, String) {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "i1415_scratch_cleanup::i1415_child_makes_a_scratch_home",
        "--exact",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
    ])
    .env("TMPDIR", tmp)
    .env_remove(KEEP);
    if keep {
        cmd.env(KEEP, "1");
    }
    let out = cmd.output().unwrap();
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    );
    assert!(
        out.status.success(),
        "the child failed:\n{stdout}\n{stderr}"
    );
    assert!(
        stdout.contains("1 passed"),
        "the child did not run its test:\n{stdout}\n{stderr}"
    );
    let made = stdout
        .lines()
        .find_map(|l| l.split_once(SAID).map(|(_, p)| PathBuf::from(p)));
    (made, stdout, stderr)
}

/// The lines of the test code that turn a fresh scratch home straight into a bare path, so its guard drops (and the home goes) at once while
/// the path is still used: `.to_path_buf()`, `.into_os_string()` or `.canonicalize()` right after the call's closing parenthesis. A guard kept in a `let`
/// and borrowed (`dir.to_path_buf()`, `dir.clone()`) is not such a line.
fn dropped_at_once(text: &str) -> Vec<usize> {
    const DROPS: [&str; 3] = [".to_path_buf()", ".into_os_string()", ".canonicalize()"];
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let mut rest = line;
        while let Some(at) = rest.find("scratch(") {
            let after = &rest[at + "scratch(".len()..];
            let mut depth = 1usize;
            let close = after.char_indices().find_map(|(i, c)| {
                match c {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                (depth == 0).then_some(i)
            });
            let Some(close) = close else { break };
            let tail = &after[close + 1..];
            if DROPS.iter().any(|d| tail.starts_with(d)) {
                out.push(n + 1);
                break;
            }
            rest = tail;
        }
    }
    out
}

/// Every `.rs` file under `dir`, with its path.
fn rust_files(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push((p.clone(), std::fs::read_to_string(&p).unwrap()));
        }
    }
}

/// The test code of `ham`, `ham-e2e` and `ham-admin` (the three programs that build `support`) keeps every fresh scratch home's guard.
#[test]
fn i1415_no_test_turns_a_fresh_scratch_home_into_a_bare_path() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for tree in ["ham/tests", "ham-e2e/tests", "ham-admin/tests"] {
        rust_files(&crates.join(tree), &mut files);
    }
    assert!(
        files.iter().any(|(p, _)| p.ends_with("support/mod.rs")),
        "the scan reads the test trees"
    );
    let found: Vec<String> = files
        .iter()
        .flat_map(|(p, t)| {
            dropped_at_once(t)
                .into_iter()
                .map(move |n| format!("{}:{n}", p.display()))
        })
        .collect();
    assert!(
        found.is_empty(),
        "these lines drop a scratch home's guard at once, so the home is removed while the test uses its path; bind the guard to a `let`:\n{}",
        found.join("\n")
    );
}

/// The checker itself: each form that drops the guard at once is named, a guard kept in a `let` and borrowed is not.
#[test]
fn i1415_the_scan_names_a_guard_dropped_at_once_and_passes_a_kept_one() {
    // The samples are put together here, so that this file holds no such line itself (the goal's grep of issue 1415 reads it as text).
    let call =
        |prefix: &str, arg: &str, tail: &str| format!("    let p = {prefix}scratch({arg}){tail}");
    for line in [
        call("support::", "\"x\"", ".to_path_buf();"),
        call("", "&format!(\"{a}-b\")", ".into_os_string();"),
        call("crate::support::", "label", ".canonicalize().unwrap();"),
    ] {
        assert_eq!(dropped_at_once(&line), [1], "{line}");
    }
    for line in [
        "    let dir = support::scratch(\"x\");",
        "    let p = dir.to_path_buf();",
        "    let home = scratch(&format!(\"{a}-b\"));",
        "    Follow::Lines { download } => download.then(|| home.to_path_buf()),",
    ] {
        assert_eq!(dropped_at_once(line), Vec::<usize>::new(), "{line}");
    }
}

/// The `ham-test-*` entries directly under `tmp`.
fn left_in(tmp: &Path) -> Vec<String> {
    std::fs::read_dir(tmp)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("ham-test-"))
        .collect()
}

#[test]
fn i1415_the_keep_variable_keeps_a_scratch_home_and_names_it() {
    let tmp = support::scratch("i1415-tmp");
    let (kept, stdout, stderr) = child(&tmp, true);
    let kept = kept.unwrap_or_else(|| panic!("the child named no folder:\n{stdout}\n{stderr}"));
    assert!(
        kept.starts_with(&*tmp),
        "{} is not in the child's temp folder {}",
        kept.display(),
        tmp.display()
    );
    assert!(
        kept.join("file.txt").is_file(),
        "{KEEP}=1 did not keep {}:\n{stderr}",
        kept.display()
    );
    let named = kept.display().to_string();
    assert!(
        stderr
            .lines()
            .any(|l| l.contains(&named) && l.contains(KEEP)),
        "no line of the child's error output names the kept folder {named} and {KEEP}:\n{stderr}"
    );
    assert_eq!(
        left_in(&tmp),
        [kept.file_name().unwrap().to_string_lossy().into_owned()],
        "the kept folder is the one entry the child left"
    );
}

#[test]
fn i1415_without_the_keep_variable_a_child_leaves_no_scratch_home() {
    let tmp = support::scratch("i1415-tmp");
    let (made, stdout, stderr) = child(&tmp, false);
    let made = made.unwrap_or_else(|| panic!("the child named no folder:\n{stdout}\n{stderr}"));
    assert!(
        made.starts_with(&*tmp),
        "{} is not in the child's temp folder {}",
        made.display(),
        tmp.display()
    );
    assert!(
        !made.exists(),
        "{} is left after the child's test ended",
        made.display()
    );
    assert_eq!(
        left_in(&tmp),
        Vec::<String>::new(),
        "the child left ham-test-* entries in its temp folder"
    );
    assert!(
        !stderr.contains(KEEP),
        "the child named the keep variable without it:\n{stderr}"
    );
}
