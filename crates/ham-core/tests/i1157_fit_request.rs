//! The files of `--attach` placed beside everything else a start request carries (`ham_core::attachments::fit_request`).
// Issue 1157, point 1: `read_files` counts only the files before a file; the request also holds the prompt, the rules and the skills.
#![allow(clippy::unwrap_used)]

use ham_core::attachments::{LocalUpload, fit_request, read_files};
use ham_core::command::{Command, parse};
use ham_core::models::ModelPrefs;
use ham_core::request::{DirectInputs, direct_run_request_in};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{MAX_REQUEST_BYTES, check_request, event_body_bytes};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const MIB: usize = 1024 * 1024;

fn sha(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

/// A new folder of this test under the scratch directory.
fn scratch(label: &str) -> PathBuf {
    let base = std::env::var_os("TMPDIR").map_or_else(std::env::temp_dir, PathBuf::from);
    let mut n = 0u32;
    loop {
        let dir = base.join(format!("i1157-{label}-{}-{n}", std::process::id()));
        if std::fs::create_dir(&dir).is_ok() {
            return dir;
        }
        n += 1;
    }
}

fn write(dir: &Path, name: &str, bytes: &[u8]) -> String {
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p.display().to_string()
}

/// The request a start builds for `prompt` and the files `paths` names, as `read_files` reads them, with the uploads it made.
fn built(prompt: &str, paths: &[String]) -> (StartDirectRunRequest, Vec<LocalUpload>) {
    let Command::StartDirect(args) = parse(&[prompt, "--s3-only", "--direct"]).unwrap().command
    else {
        panic!("not a start");
    };
    let files = read_files(paths).unwrap();
    let inputs = DirectInputs {
        attachments: files.attachments,
        uploads: files.uploads.clone(),
        ..DirectInputs::default()
    };
    let request = direct_run_request_in(
        ham_core::models::builtin(),
        &args,
        inputs,
        &ModelPrefs::default(),
    )
    .unwrap();
    (request, files.uploads)
}

fn names(request: &StartDirectRunRequest) -> (Vec<String>, Vec<String>) {
    (
        request.attachments.iter().map(|a| a.name.clone()).collect(),
        request.uploads.iter().map(|u| u.name.clone()).collect(),
    )
}

fn bytes_of(request: &StartDirectRunRequest) -> usize {
    event_body_bytes(&serde_json::to_vec(request).unwrap())
}

#[test]
fn i1157_a_request_that_fits_is_returned_as_it_is() {
    let dir = scratch("fits");
    let paths = vec![
        write(&dir, "a.txt", b"alpha\n"),
        write(&dir, "b.csv", b"1,2\n"),
    ];
    let (request, uploads) = built("Add a test", &paths);
    let (placed, sent) = fit_request(request.clone(), uploads.clone(), &paths).unwrap();
    assert_eq!(placed, request);
    assert_eq!(sent, uploads);
}

#[test]
fn i1157_a_file_that_fits_alone_but_not_beside_the_prompt_is_uploaded_with_its_hash() {
    let dir = scratch("beside-prompt");
    let data = vec![b'b'; 3 * MIB];
    let paths = vec![write(&dir, "data.txt", &data)];
    let prompt = "p".repeat(4 * MIB);
    let (request, uploads) = built(&prompt, &paths);
    assert!(
        check_request(&request).is_err(),
        "the trigger: read_files kept the file in an over request"
    );
    assert!(uploads.is_empty());
    let (placed, sent) = fit_request(request, uploads, &paths).unwrap();
    assert!(check_request(&placed).is_ok());
    assert_eq!(names(&placed), (vec![], vec!["data.txt".to_string()]));
    assert_eq!(placed.uploads[0].size, data.len() as u64);
    assert_eq!(placed.uploads[0].sha256, sha(&data));
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].path, Path::new(&paths[0]));
    assert_eq!(sent[0].item, placed.uploads[0]);
}

#[test]
fn i1157_the_files_keep_their_order_and_a_later_small_file_stays_in_the_request() {
    let dir = scratch("order");
    let big = vec![b'x'; 2 * MIB];
    let paths = vec![
        write(&dir, "a.txt", b"first\n"),
        write(&dir, "big.txt", &big),
        write(&dir, "c.txt", b"third\n"),
    ];
    let prompt = "p".repeat(5 * MIB);
    let (request, uploads) = built(&prompt, &paths);
    let (placed, sent) = fit_request(request, uploads, &paths).unwrap();
    assert!(check_request(&placed).is_ok());
    assert_eq!(
        names(&placed),
        (
            vec!["a.txt".to_string(), "c.txt".to_string()],
            vec!["big.txt".to_string()]
        )
    );
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].item.sha256, sha(&big));
}

#[test]
fn i1157_the_count_is_the_one_of_the_refusal_where_a_quote_takes_four_bytes() {
    let dir = scratch("quotes");
    // 2 MiB of quotes fit as raw bytes, but each one is \" in the body and four bytes in the event: 8 MiB.
    let quotes = vec![b'"'; 2 * MIB];
    let paths = vec![write(&dir, "quotes.txt", &quotes)];
    let (request, uploads) = built("Read the file", &paths);
    assert!(
        check_request(&request).is_err(),
        "the trigger: the raw count kept it"
    );
    let (placed, sent) = fit_request(request, uploads, &paths).unwrap();
    assert!(check_request(&placed).is_ok());
    assert_eq!(names(&placed), (vec![], vec!["quotes.txt".to_string()]));
    assert_eq!(sent[0].item.sha256, sha(&quotes));
}

#[test]
fn i1157_a_file_read_as_an_upload_already_keeps_its_upload() {
    let dir = scratch("kept-upload");
    let huge = vec![b'h'; 6 * MIB + 1];
    let data = vec![b'd'; 3 * MIB];
    let paths = vec![
        write(&dir, "huge.txt", &huge),
        write(&dir, "data.txt", &data),
    ];
    let prompt = "p".repeat(4 * MIB);
    let (request, uploads) = built(&prompt, &paths);
    assert_eq!(
        uploads.len(),
        1,
        "read_files made the file over one request an upload"
    );
    let (placed, sent) = fit_request(request, uploads.clone(), &paths).unwrap();
    assert!(check_request(&placed).is_ok());
    assert_eq!(
        names(&placed),
        (vec![], vec!["huge.txt".to_string(), "data.txt".to_string()])
    );
    assert_eq!(sent[0], uploads[0]);
    assert_eq!(sent[1].item.sha256, sha(&data));
}

#[test]
fn i1157_a_file_leaves_the_request_from_the_end_when_the_upload_items_push_it_over() {
    let dir = scratch("items");
    // A file of 2 KiB: its item in `uploads` is far smaller than the file in the request, so moving it out makes room.
    let small = vec![b's'; 2048];
    let big = vec![b'y'; MIB];
    let paths = vec![write(&dir, "a.txt", &small), write(&dir, "big.txt", &big)];
    // The prompt is cut so that the request with a.txt alone is 10 bytes under the limit; big.txt cannot fit, and its item in
    // `uploads` takes more than 10 bytes.
    let (probe, _) = built("p", &paths[..1]);
    let prompt = "p".repeat(MAX_REQUEST_BYTES - 10 - bytes_of(&probe) + 1);
    let (alone, _) = built(&prompt, &paths[..1]);
    assert_eq!(bytes_of(&alone), MAX_REQUEST_BYTES - 10);
    let (request, uploads) = built(&prompt, &paths);
    let (placed, sent) = fit_request(request, uploads, &paths).unwrap();
    assert!(check_request(&placed).is_ok(), "{}", bytes_of(&placed));
    assert_eq!(
        names(&placed),
        (vec![], vec!["big.txt".to_string(), "a.txt".to_string()])
    );
    assert_eq!(sent[1].item.sha256, sha(&small));
}

#[test]
fn i1157_a_file_that_fits_to_the_byte_stays_in_the_request() {
    let dir = scratch("to-the-byte");
    let data = b"exactly\n".to_vec();
    let paths = vec![write(&dir, "e.txt", &data)];
    let (probe, _) = built("p", &paths);
    let prompt = "p".repeat(MAX_REQUEST_BYTES - bytes_of(&probe) + 1);
    let (request, uploads) = built(&prompt, &paths);
    assert_eq!(bytes_of(&request), MAX_REQUEST_BYTES);
    let (placed, _) = fit_request(request.clone(), uploads, &paths).unwrap();
    assert_eq!(placed, request, "a request at the limit fits");
}

#[test]
fn i1157_a_request_over_by_its_prompt_alone_keeps_its_files_for_the_refusal() {
    let dir = scratch("prompt-alone");
    let paths = vec![write(&dir, "a.txt", b"alpha\n")];
    let prompt = "p".repeat(MAX_REQUEST_BYTES + 1);
    let (request, uploads) = built(&prompt, &paths);
    let (placed, sent) = fit_request(request.clone(), uploads.clone(), &paths).unwrap();
    assert_eq!(placed, request);
    assert_eq!(sent, uploads);
}

#[test]
fn i1157_a_request_whose_files_are_not_those_of_the_paths_is_returned_as_it_is() {
    let dir = scratch("mismatch");
    let data = vec![b'b'; 3 * MIB];
    let paths = vec![write(&dir, "data.txt", &data)];
    let other = vec![write(&dir, "other.txt", b"x\n")];
    let (request, uploads) = built(&"p".repeat(4 * MIB), &paths);
    let (placed, sent) = fit_request(request.clone(), uploads.clone(), &other).unwrap();
    assert_eq!(placed, request, "left to the start's own refusal");
    assert_eq!(sent, uploads);
}
