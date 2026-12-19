//! Issue 431 (protocol 1.90.0): the copy rule reads the normalised hash of each stored file from the manifest (`normSha256`) and skips the
//! unpack of the stored archive when every file of the manifest carries it. A manifest of an item stored before 1.90.0, or one in which any
//! file lacks the member, is unpacked and checked as before.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::third_party_support;

use common::*;
use delivery::validator::Rule;
use harness_protocol::research::{ItemKind, ManifestFile, s3 as rs3};
use harness_protocol::research_copy::normalised_sha256_hex;
use third_party_support::*;

/// Stores a repository item whose manifest lists `files` and whose body is `body` (its hash and size are the manifest's). `with_norm`
/// says which files carry `normSha256`.
fn store(w: &World, id: &str, files: &[(&str, &str)], body: Vec<u8>, with_norm: &[bool]) {
    let mut m = manifest(id, ItemKind::Repo, "body.tar.gz", &body);
    m.files = files
        .iter()
        .zip(with_norm)
        .map(|((p, b), norm)| ManifestFile {
            path: (*p).to_string(),
            sha256: sha(b.as_bytes()),
            bytes: b.len() as u64,
            norm_sha256: norm.then(|| normalised_sha256_hex(b.as_bytes())),
        })
        .collect();
    w.v.blobs
        .insert(&rs3::manifest_key(RUN, id), m.canonical_bytes());
    w.v.blobs.insert(&m.body.key, body);
}

fn crlf(s: &str) -> String {
    s.replace('\n', "\r\n")
}

#[tokio::test]
async fn i431_a_manifest_whose_files_all_carry_the_member_is_not_unpacked() {
    let w = world();
    let lib = text(2000, "stored lib");
    let other = text(1500, "stored other");
    // The body is no gzip tar: unpacking it would fail, so a match proves the rule used the manifest's hashes.
    let body = b"not a gzip tar, but the bytes the manifest names".to_vec();
    store(
        &w,
        "i-0002",
        &[("lib.js", &lib), ("other.js", &other)],
        body,
        &[true, true],
    );
    let head = w.turn(&[("vendor/lib.js", Some(&crlf(&lib)))]);
    let out = w.validate(&head).await;
    assert!(!out.pass);
    assert_eq!(
        copies(&out),
        vec![(Rule::ThirdPartyCopy, Some("vendor/lib.js".to_string()))],
        "{:?}",
        out.violations
    );
    assert!(
        !out.violations
            .iter()
            .any(|v| v.detail.contains("could not be checked")),
        "{:?}",
        out.violations
    );
}

#[tokio::test]
async fn i431_a_manifest_with_one_file_without_the_member_is_unpacked_as_before() {
    let w = world();
    let lib = text(2000, "stored lib");
    let other = text(1500, "stored other");
    let body = b"not a gzip tar, but the bytes the manifest names".to_vec();
    store(
        &w,
        "i-0002",
        &[("lib.js", &lib), ("other.js", &other)],
        body,
        &[true, false],
    );
    let head = w.turn(&[("docs/own.md", Some("own words\n"))]);
    let out = w.validate(&head).await;
    assert!(!out.pass);
    assert!(
        out.violations
            .iter()
            .any(|v| v.detail.contains("i-0002") && v.detail.contains("could not be checked")),
        "the archive was read: {:?}",
        out.violations
    );
}

#[tokio::test]
async fn i431_a_manifest_of_1_89_0_is_unpacked_and_a_normalised_copy_is_still_found() {
    let w = world();
    let lib = text(2000, "stored lib");
    let archive = targz(&[("lib.js", lib.as_bytes())]);
    store(&w, "i-0002", &[("lib.js", &lib)], archive, &[false]);
    let head = w.turn(&[("vendor/lib.js", Some(&crlf(&lib)))]);
    let out = w.validate(&head).await;
    assert_eq!(
        copies(&out),
        vec![(Rule::ThirdPartyCopy, Some("vendor/lib.js".to_string()))],
        "{:?}",
        out.violations
    );
}
