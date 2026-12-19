//! Issue 431 (protocol 1.90.0): when the manifest names a file's normalised hash (`normSha256`), agentd checks it against the bytes it
//! unpacks, beside the SHA-256 and the length it always checks; a file whose normalised hash differs is refused like one whose bytes
//! differ. A manifest without the member is checked as before.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::research::extract::{ExtractCaps, ExtractError, WantedFile, extract_targz};
use common::scratch;
use flate2::Compression;
use flate2::write::GzEncoder;
use harness_protocol::research_copy::normalised_sha256_hex;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Write;

fn targz(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut b = tar::Builder::new(Vec::new());
    for (p, body) in files {
        let mut h = tar::Header::new_gnu();
        h.set_size(body.len() as u64);
        h.set_mode(0o644);
        h.set_mtime(0);
        h.set_cksum();
        b.append_data(&mut h, p, *body).unwrap();
    }
    let tar = b.into_inner().unwrap();
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&tar).unwrap();
    enc.finish().unwrap()
}

fn sha(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

fn caps() -> ExtractCaps {
    ExtractCaps {
        max_unpacked_bytes: 1024 * 1024,
        max_files: 100,
        max_file_bytes: 256 * 1024,
        min_free_bytes: 0,
    }
}

fn wanted(body: &[u8], norm: Option<String>) -> BTreeMap<String, WantedFile> {
    BTreeMap::from([(
        "a.txt".to_string(),
        WantedFile {
            sha256: sha(body),
            bytes: body.len() as u64,
            norm_sha256: norm,
        },
    )])
}

fn tidy(root: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    for e in walk(root) {
        let _ = std::fs::set_permissions(&e, std::fs::Permissions::from_mode(0o755));
    }
    let _ = std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o755));
    let _ = std::fs::remove_dir_all(root);
}

fn walk(p: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            let path = e.path();
            if path.is_dir() {
                out.extend(walk(&path));
            }
            out.push(path);
        }
    }
    out
}

#[test]
fn i431_a_matching_normalised_hash_is_unpacked() {
    let body = b"line one  \r\nline two\r\n\r\n".repeat(40);
    let archive = targz(&[("a.txt", &body)]);
    let parent = scratch("i431-ok");
    let dest = parent.join("repo");
    let got = extract_targz(
        &archive,
        &dest,
        &wanted(&body, Some(normalised_sha256_hex(&body))),
        &caps(),
    )
    .unwrap();
    assert_eq!(got.files.len(), 1);
    assert_eq!(std::fs::read(dest.join("a.txt")).unwrap(), body);
    tidy(&parent);
}

#[test]
fn i431_a_normalised_hash_that_differs_is_refused_and_nothing_is_left() {
    let body = b"line one\nline two\n".repeat(40);
    let archive = targz(&[("a.txt", &body)]);
    let parent = scratch("i431-bad");
    let dest = parent.join("repo");
    let err = extract_targz(
        &archive,
        &dest,
        &wanted(&body, Some(normalised_sha256_hex(b"other text\n"))),
        &caps(),
    )
    .unwrap_err();
    assert_eq!(err, ExtractError::Integrity("a.txt".into()));
    assert!(!dest.join("a.txt").exists());
    tidy(&parent);
}

#[test]
fn i431_a_manifest_without_the_member_is_checked_as_before() {
    let body = b"line one\nline two\n".repeat(40);
    let archive = targz(&[("a.txt", &body)]);
    let parent = scratch("i431-old");
    let dest = parent.join("repo");
    let got = extract_targz(&archive, &dest, &wanted(&body, None), &caps()).unwrap();
    assert_eq!(got.files.len(), 1);
    tidy(&parent);
}
