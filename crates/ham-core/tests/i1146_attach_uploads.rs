//! Issue 1146: `--attach` takes a file larger than one request. [`read_files`] puts a file in the request while it fits with the files before
//! it, as the request carries it (a file that is not text as base64); a file that does not fit is listed as an upload with its size and
//! SHA-256, and its bytes are read only to hash them. A file larger than one upload (S3's single PUT, 5 GiB) is refused before it is read.
//! [`read_attachments`], the reader of a request without uploads, keeps its refusals.
#![allow(clippy::unwrap_used)]

use ham_core::attachments::{Why, read_attachments, read_files};
use harness_protocol::direct::{AttachmentProblem, MAX_REQUEST_BYTES, MAX_UPLOAD_BYTES};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// A scratch folder of one test, removed with everything in it when the test ends.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl std::ops::Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

fn tmp(tag: &str) -> Scratch {
    let d = loop {
        let candidate = std::env::temp_dir().join(format!(
            "i1146-read-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        match std::fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("{}: {e}", candidate.display()),
        }
    };
    Scratch(d)
}

fn write(root: &Path, rel: &str, bytes: &[u8]) -> String {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, bytes).unwrap();
    p.display().to_string()
}

/// A file of `len` bytes that are all zero, made with a hole so it takes no disk.
fn holes(root: &Path, rel: &str, len: u64) -> String {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::File::create(&p).unwrap().set_len(len).unwrap();
    p.display().to_string()
}

fn sha_of_zeros(len: u64) -> String {
    let mut h = Sha256::new();
    let block = vec![0u8; 1 << 20];
    let mut left = len;
    while left > 0 {
        let n = left.min(block.len() as u64) as usize;
        h.update(&block[..n]);
        left -= n as u64;
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn i1146_a_file_that_fits_stays_in_the_request_and_nothing_is_uploaded() {
    let d = tmp("fits");
    let f = read_files(&[write(&d, "notes.md", b"a note\n")]).unwrap();
    assert_eq!(f.attachments.len(), 1);
    assert!(f.uploads.is_empty());
    assert_eq!(
        read_attachments(&[write(&d, "notes.md", b"a note\n")]).unwrap(),
        f.attachments
    );
}

#[test]
fn i1146_a_file_longer_than_a_request_is_listed_as_an_upload_with_its_size_and_sha256() {
    let d = tmp("long");
    let len = MAX_REQUEST_BYTES as u64 + 1;
    let path = holes(&d, "launch.tgz", len);
    let f = read_files(std::slice::from_ref(&path)).unwrap();
    assert!(f.attachments.is_empty());
    assert_eq!(f.uploads.len(), 1);
    let u = &f.uploads[0];
    assert_eq!(u.path, PathBuf::from(&path));
    assert_eq!((u.item.name.as_str(), u.item.size), ("launch.tgz", len));
    assert_eq!(u.item.sha256, sha_of_zeros(len));
    // The reader of a request without uploads refuses it, as before.
    let e = read_attachments(&[path]).unwrap_err();
    assert!(
        matches!(e.why, Why::Invalid(AttachmentProblem::TooLarge { .. })),
        "{e}"
    );
}

#[test]
fn i1146_the_file_that_would_take_the_request_over_its_bound_is_uploaded_and_the_rest_stay() {
    let d = tmp("total");
    let half = MAX_REQUEST_BYTES / 2 + 1;
    let a = write(&d, "a.txt", &vec![b'a'; half]);
    let b = write(&d, "b.txt", &vec![b'b'; half]);
    let c = write(&d, "c.md", b"small\n");
    let f = read_files(&[a, b.clone(), c]).unwrap();
    let names: Vec<&str> = f.attachments.iter().map(|x| x.name.as_str()).collect();
    assert_eq!(names, ["a.txt", "c.md"]);
    assert_eq!(f.uploads.len(), 1);
    assert_eq!(f.uploads[0].path, PathBuf::from(b));
}

#[test]
fn i1146_a_file_that_fits_as_bytes_but_not_as_base64_is_uploaded() {
    let d = tmp("b64");
    // Not text (a NUL byte), so the request would carry it as base64, a third longer than the bound allows.
    let mut bytes = vec![7u8; MAX_REQUEST_BYTES - 1];
    bytes[0] = 0;
    let path = write(&d, "data.bin", &bytes);
    let f = read_files(&[path]).unwrap();
    assert!(f.attachments.is_empty());
    assert_eq!(f.uploads[0].item.size, bytes.len() as u64);
    let want: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(f.uploads[0].item.sha256, want);
}

#[test]
fn i1146_a_file_larger_than_one_upload_is_refused_before_it_is_read() {
    let d = tmp("huge");
    let path = holes(&d, "huge.img", MAX_UPLOAD_BYTES + 1);
    let started = std::time::Instant::now();
    let e = read_files(std::slice::from_ref(&path)).unwrap_err();
    assert_eq!(
        e.why,
        Why::Invalid(AttachmentProblem::UploadTooLarge {
            bytes: MAX_UPLOAD_BYTES + 1,
            max: MAX_UPLOAD_BYTES
        })
    );
    assert_eq!(e.path.as_deref(), Some(path.as_str()));
    // 5 GiB of reading would take far longer than a refusal from the file's size.
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn i1146_an_upload_keeps_the_name_rules_of_an_attachment() {
    let d = tmp("names");
    let big = MAX_REQUEST_BYTES as u64 + 1;
    let e = read_files(&[holes(&d, ".launch", big)]).unwrap_err();
    assert_eq!(e.why, Why::Invalid(AttachmentProblem::BadName));
    let e = read_files(&[
        write(&d, "one/notes.md", b"x"),
        holes(&d, "two/NOTES.md", big),
    ])
    .unwrap_err();
    assert_eq!(e.why, Why::Invalid(AttachmentProblem::DuplicateName));
    let e = read_files(&[d.display().to_string()]).unwrap_err();
    assert_eq!(e.why, Why::Invalid(AttachmentProblem::NotRegular));
}

#[test]
fn i1146_the_help_of_attach_says_a_larger_file_is_uploaded_and_names_the_bound() {
    let text = ham_core::help::top_text()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        text.contains("a larger file is uploaded before the run starts, up to 5 GiB each"),
        "the help of --attach says what happens to a file that does not fit"
    );
    assert!(
        !text.contains("must fit in one request"),
        "the old rule is gone"
    );
}

// The check of issue 1146 (M1): a retry or a resume starts a new run with the stored request, and the files of its `uploads` sit under the
// earlier run's own input. The words of that refusal name the run, the route and the way out, and never `ham update`: no client carries them.
#[test]
fn i1146_the_words_for_uploads_a_retry_or_a_resume_cannot_carry_name_the_run_and_the_way_out() {
    use ham_core::attachments::{UPLOADS_NOT_CARRIED, uploads_not_carried};
    const SOURCE: &str = "01K6A0000000000000000000S7";
    const RECORDED: &str = "01K6A0000000000000000000R2";
    assert_eq!(UPLOADS_NOT_CARRIED, "uploads-not-carried");
    assert!(!UPLOADS_NOT_CARRIED.ends_with("-needs-update"));
    let retry = uploads_not_carried(SOURCE, true, None);
    assert!(
        retry.contains(SOURCE)
            && retry.contains("a retry cannot bring")
            && retry.ends_with("start a new run with the same --attach"),
        "{retry}"
    );
    let resume = uploads_not_carried(SOURCE, false, None);
    assert!(
        resume.contains("a resume cannot bring")
            && resume.ends_with(&format!(
                "continue it with ham continue {SOURCE} and the same --attach"
            )),
        "{resume}"
    );
    let recorded = uploads_not_carried(SOURCE, true, Some(RECORDED));
    assert!(
        recorded.contains(&format!("the stage recorded run {RECORDED}"))
            && recorded.contains("does not start"),
        "{recorded}"
    );
    assert!(!retry.contains(RECORDED) && !resume.contains(RECORDED));
    for w in [&retry, &resume, &recorded] {
        assert!(!w.contains("ham update") && !w.contains('\n'), "{w}");
    }
}

// The check of issue 1146 (m1): the help of --attach says what is counted. Issue 1157: the start counts the prompt, the rules and the
// skills beside the files before a file (`fit_request`), and the help says so.
#[test]
fn i1146_the_help_of_attach_says_what_the_reader_counts() {
    let text = ham_core::help::top_text()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        text.contains(
            "A file goes in the request while it fits there beside the prompt, the rules, the skills and the files before it;"
        ),
        "the help names what the start counts"
    );
    assert!(
        !text.contains("with the prompt, the rules and the files before it"),
        "the words that named the prompt and the rules are gone"
    );
}
