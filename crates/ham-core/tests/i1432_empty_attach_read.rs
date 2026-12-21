//! Issue 1432 (protocol 1.91.0): `ham ... --attach <file>` reads a file of no byte as an ordinary item: size 0, content "", the SHA-256 of no
//! bytes, a text item, in its place in the order the paths were given. A review loop attaches the diff since the previous review, which is
//! empty when a fix round changed nothing outside `.ham/`; the start must go ahead.
#![allow(clippy::unwrap_used)]

use ham_core::attachments::{read_attachments, read_files};
use harness_protocol::direct::check_attachments;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The SHA-256 of no bytes.
const EMPTY_SHA: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

fn tmp() -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    loop {
        let candidate = std::env::temp_dir().join(format!(
            "ham-i1432-{}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        match std::fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("{}: {e}", candidate.display()),
        }
    }
}

fn write(root: &Path, name: &str, bytes: &[u8]) -> String {
    let p = root.join(name);
    std::fs::write(&p, bytes).unwrap();
    p.display().to_string()
}

fn three(t: &Path) -> Vec<String> {
    vec![
        write(t, "review-notes.md", b"Fix the two findings.\n"),
        write(t, "change-since-previous-review.diff", b""),
        write(t, "data.bin", &[0, 1, 2]),
    ]
}

#[test]
fn i1432_read_attachments_reads_an_empty_file_as_an_item_of_size_0_in_its_place() {
    let t = tmp();
    let items = read_attachments(&three(&t)).unwrap();
    let names: Vec<&str> = items.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "review-notes.md",
            "change-since-previous-review.diff",
            "data.bin"
        ]
    );
    let empty = &items[1];
    assert_eq!(empty.size, 0);
    assert_eq!(empty.content, "");
    assert_eq!(empty.sha256, EMPTY_SHA);
    assert!(!empty.is_binary(), "an empty file is text");
    assert_eq!(check_attachments(&items), Ok(()));
}

#[test]
fn i1432_read_files_reads_an_empty_file_into_the_request_and_uploads_nothing() {
    let t = tmp();
    let files = read_files(&three(&t)).unwrap();
    assert!(files.uploads.is_empty(), "{:?}", files.uploads);
    assert_eq!(files.attachments.len(), 3);
    assert_eq!(
        files.attachments[1].name,
        "change-since-previous-review.diff"
    );
    assert_eq!(files.attachments[1].size, 0);
    assert_eq!(files.attachments[1].sha256, EMPTY_SHA);
    // An empty file alone is read too.
    let only = read_files(&[write(&t, "empty.diff", b"")]).unwrap();
    assert_eq!(only.attachments.len(), 1);
    assert_eq!(only.attachments[0].size, 0);
}
