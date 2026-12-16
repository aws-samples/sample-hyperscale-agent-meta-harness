//! Issue 1387 for the stand-ins of the ham tests: the accept loops of `crates/ham-e2e` and `crates/agentd/tests` keep listening after an
//! accept error through one helper per crate; the loops of `crates/ham/tests` ended at the first error, which dropped their listener, and
//! every later connection of the `ham` under test was refused. Every loop takes its next connection through
//! `support::accept::accept_retrying`, which waits `support::accept::RETRY_AFTER` (10 ms) after an error and accepts again.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use std::sync::atomic::{AtomicUsize, Ordering};

fn rust_files(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<(String, String)>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            rust_files(root, &path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            out.push((rel, std::fs::read_to_string(&path).unwrap()));
        }
    }
}

/// No file under `crates/ham/tests` but the helper awaits the accept of a listener in a loop: the guard matches every line that awaits an
/// accept outside `support/accept.rs`, except the one accept of a single connection that unwraps its result (it fails the test at once and
/// ends no loop; `i1146_upload_start.rs`). The text it looks for is made at run time, so this file holds none.
#[test]
fn i1387_no_accept_loop_of_the_ham_tests_ends_at_an_accept_error() {
    let call = format!(".accept(){}", ".await");
    let single = format!("{call}.unwrap()");
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut files = Vec::new();
    rust_files(&dir, &dir, &mut files);
    assert!(
        files.iter().any(|(f, _)| f == "all.rs"),
        "the tests folder holds all.rs"
    );
    let found: Vec<String> = files
        .iter()
        .filter(|(f, _)| f != "support/accept.rs")
        .flat_map(|(f, text)| {
            text.lines()
                .enumerate()
                .filter(|(_, l)| l.contains(call.as_str()) && !l.contains(single.as_str()))
                .map(move |(n, l)| format!("tests/{f}:{}: {}", n + 1, l.trim()))
        })
        .collect();
    assert!(
        found.is_empty(),
        "TRIGGER PRESENT: {} accept loops end at an accept error; take support::accept::accept_retrying:\n{}",
        found.len(),
        found.join("\n")
    );
}

/// The helper waits out an accept error and gives the connection that follows: three scripted errors, then a connection.
#[tokio::test(start_paused = true)]
async fn i1387_the_ham_tests_helper_accepts_again_after_each_error() {
    let calls = AtomicUsize::new(0);
    let started = tokio::time::Instant::now();
    let got = support::accept::accept_retrying(|| {
        let n = calls.fetch_add(1, Ordering::SeqCst);
        async move {
            if n < 3 {
                Err(std::io::Error::from_raw_os_error(24))
            } else {
                Ok(n)
            }
        }
    })
    .await;
    assert_eq!(got, 3);
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    assert!(
        started.elapsed() >= support::accept::RETRY_AFTER * 3,
        "{:?}",
        started.elapsed()
    );
}
