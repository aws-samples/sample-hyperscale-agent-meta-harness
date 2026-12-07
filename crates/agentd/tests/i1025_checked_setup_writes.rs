//! Issue 1025: the worker's append to the checkout's `.git/info/exclude` at set-up is a checked write.
//!
//! The session's storage can refuse the data of a write with errno 28 while its files leave room: the write call works, and the refusal
//! comes at the sync or at the close and leaves the file empty (`agentd::checked_write`). The append to the exclude file read neither,
//! so a refusal there was not seen, and the end commit could track the files the worker lists there (`__pycache__/`, `*.py[cod]`,
//! `target/`). The stand-in of these tests ([`RefusedAtClose`]) is that storage: the write call works, no byte arrives, the sync works
//! and the close answers errno 28.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::checked_write::{FileCalls, Host};
use agentd::workspace::{
    BUILD_OUTPUT, GENERATED, NEW_SUFFIX, WsError, exclude_generated_with_calls, prepare_local,
};
use common::{python_calc, scratch};
use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

/// The session's storage while it refuses data, as it was seen at the close: the write call works and no byte arrives, the sync works,
/// and the close answers errno 28. It counts the files it was asked to make.
#[derive(Debug, Default)]
struct RefusedAtClose {
    created: AtomicU32,
}

impl FileCalls for RefusedAtClose {
    fn create(&self, path: &Path, mode: u32) -> std::io::Result<File> {
        self.created.fetch_add(1, Ordering::SeqCst);
        Host.create(path, mode)
    }

    fn write(&self, _file: &mut File, _bytes: &[u8]) -> std::io::Result<()> {
        Ok(())
    }

    fn sync(&self, _file: &File) -> std::io::Result<()> {
        Ok(())
    }

    fn close(&self, file: File) -> std::io::Result<()> {
        Host.close(file)?;
        Err(std::io::Error::from_raw_os_error(28))
    }
}

/// The host's calls, counting the files they were asked to make.
#[derive(Debug, Default)]
struct Counting {
    created: AtomicU32,
}

impl FileCalls for Counting {
    fn create(&self, path: &Path, mode: u32) -> std::io::Result<File> {
        self.created.fetch_add(1, Ordering::SeqCst);
        Host.create(path, mode)
    }
}

async fn checkout(label: &str) -> agentd::workspace::Worktree {
    let d = scratch(label);
    let src = python_calc(&d);
    prepare_local(&d.join("ws"), "run1025", "direct", &src)
        .await
        .unwrap()
}

#[tokio::test]
async fn i1025_a_refusal_at_the_close_of_the_exclude_file_is_seen_and_leaves_the_file_as_it_stood()
{
    let wt = checkout("i1025-exclude-refused").await;
    let exclude = wt.repo.join(".git/info/exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    std::fs::write(&exclude, "# the user's own line\nown/\n").unwrap();
    let calls = RefusedAtClose::default();
    let answer = exclude_generated_with_calls(&wt, true, &calls);
    match &answer {
        Err(WsError::StorageRefused { file, step, .. }) => {
            assert_eq!(file, ".git/info/exclude");
            assert_eq!(*step, "close");
        }
        other => panic!("the refusal at the close was not seen: {other:?}"),
    }
    assert!(
        calls.created.load(Ordering::SeqCst) >= 1,
        "the write went past the stand-in"
    );
    assert_eq!(
        std::fs::read_to_string(&exclude).unwrap(),
        "# the user's own line\nown/\n",
        "the exclude file stands as it stood"
    );
    let beside = wt.repo.join(format!(".git/info/exclude{NEW_SUFFIX}"));
    assert!(
        std::fs::symlink_metadata(&beside).is_err(),
        "the file beside the exclude file is taken away again"
    );
}

#[tokio::test]
async fn i1025_the_exclude_file_gets_every_entry_once_in_one_checked_write_and_keeps_its_own_lines()
{
    let wt = checkout("i1025-exclude-taken").await;
    let exclude = wt.repo.join(".git/info/exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    // A last line without its line end, and one entry the file already lists.
    std::fs::write(&exclude, "own/\n__pycache__/\nlast").unwrap();
    let calls = Counting::default();
    exclude_generated_with_calls(&wt, true, &calls).unwrap();
    assert_eq!(
        calls.created.load(Ordering::SeqCst),
        1,
        "one checked write for the entries that were missing"
    );
    let text = std::fs::read_to_string(&exclude).unwrap();
    assert!(text.starts_with("own/\n__pycache__/\nlast\n"), "{text}");
    for entry in GENERATED.iter().copied().chain([BUILD_OUTPUT]) {
        assert_eq!(
            text.lines().filter(|l| *l == entry).count(),
            1,
            "{entry}: {text}"
        );
    }
    // Again: nothing is missing, so nothing is written.
    exclude_generated_with_calls(&wt, true, &calls).unwrap();
    assert_eq!(calls.created.load(Ordering::SeqCst), 1);
    assert_eq!(std::fs::read_to_string(&exclude).unwrap(), text);
}

#[tokio::test]
async fn i1025_the_exclude_file_keeps_its_own_bytes_and_reads_a_listed_entry_with_a_carriage_return()
 {
    let wt = checkout("i1025-exclude-bytes").await;
    let exclude = wt.repo.join(".git/info/exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    // A line that is not UTF-8 text, and an entry listed with a Windows line end.
    let own: &[u8] = b"caf\xe9/\r\n__pycache__/\r\n";
    std::fs::write(&exclude, own).unwrap();
    exclude_generated_with_calls(&wt, false, &Host).unwrap();
    let bytes = std::fs::read(&exclude).unwrap();
    assert!(
        bytes.starts_with(own),
        "the file's own bytes stand as they were: {bytes:?}"
    );
    assert_eq!(
        &bytes[own.len()..],
        b"*.py[cod]\n",
        "only the missing entry is added"
    );
}

#[tokio::test]
async fn i1025_a_checkout_without_an_exclude_file_gets_one_without_the_build_folder_when_it_is_off()
{
    let wt = checkout("i1025-exclude-new").await;
    let exclude = wt.repo.join(".git/info/exclude");
    let _ = std::fs::remove_file(&exclude);
    exclude_generated_with_calls(&wt, false, &Host).unwrap();
    let text = std::fs::read_to_string(&exclude).unwrap();
    assert_eq!(text, format!("{}\n", GENERATED.join("\n")));
}
