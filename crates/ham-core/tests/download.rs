//! Resumable, SHA-256-verified download planning.

#![allow(clippy::unwrap_used)] // Test helpers outside #[test] fns may unwrap.

use ham_core::download::{
    CHUNK_BYTES, DownloadError, etag_path, lock_path, part_path, plan_ranges, resume_from,
    sha256_hex, sha256_of_reader,
};
use proptest::prelude::*;
use std::path::Path;

#[test]
fn chunk_is_16_mib() {
    assert_eq!(CHUNK_BYTES, 16 * 1024 * 1024);
}

#[test]
fn ranges_cover_the_object_in_order() {
    assert_eq!(plan_ranges(10, 4, 0), vec![(0, 3), (4, 7), (8, 9)]);
    assert_eq!(plan_ranges(10, 4, 6), vec![(6, 9)]);
    assert_eq!(plan_ranges(8, 4, 8), Vec::<(u64, u64)>::new());
    assert_eq!(plan_ranges(0, 4, 0), Vec::<(u64, u64)>::new());
}

#[test]
fn sidecar_paths() {
    assert_eq!(
        part_path(Path::new("/d/app-R1-abc1234.zip")),
        Path::new("/d/app-R1-abc1234.zip.part")
    );
    assert_eq!(
        etag_path(Path::new("/d/app-R1-abc1234.zip")),
        Path::new("/d/app-R1-abc1234.zip.part.etag")
    );
    assert_eq!(
        lock_path(Path::new("/d/app-R1-abc1234.zip")),
        Path::new("/d/app-R1-abc1234.zip.part.lock")
    );
}

#[test]
fn resume_only_when_the_etag_matches() {
    assert_eq!(resume_from(100, Some("\"e1\""), "\"e1\"", 1000), 100);
    assert_eq!(resume_from(100, Some("\"e0\""), "\"e1\"", 1000), 0);
    assert_eq!(resume_from(100, None, "\"e1\"", 1000), 0);
    assert_eq!(
        resume_from(2000, Some("\"e1\""), "\"e1\"", 1000),
        0,
        "a part longer than the object restarts"
    );
}

#[test]
fn a_sha256_mismatch_names_the_digest_that_was_read() {
    let actual = sha256_hex(b"percent_change");
    assert_eq!(actual.len(), 64);
    let err = DownloadError::Sha256Mismatch {
        expected: "0".repeat(64),
        actual: actual.clone(),
    };
    assert!(err.to_string().contains(&actual));
}

#[test]
fn a_reader_is_hashed_to_its_end_and_counted() {
    // The published digests of no byte and of "abc".
    for (bytes, want) in [
        (
            &b""[..],
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        (
            &b"abc"[..],
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
    ] {
        let mut r = bytes;
        let got = sha256_of_reader(&mut r).unwrap();
        assert_eq!(got, (want.to_string(), bytes.len() as u64));
    }
    // More than one piece, and the last one is not full.
    let long: Vec<u8> = (0..(2 << 20) + 7).map(|i: u32| (i % 251) as u8).collect();
    let got = sha256_of_reader(&mut long.as_slice()).unwrap();
    assert_eq!(got, (sha256_hex(&long), long.len() as u64));
}

proptest! {
    #[test]
    fn plan_is_contiguous_and_complete(size in 0u64..10_000, chunk in 1u64..700, from_frac in 0u64..=100) {
        let from = size * from_frac / 100;
        let plan = plan_ranges(size, chunk, from);
        let mut next = from;
        for (s, e) in &plan {
            prop_assert_eq!(*s, next);
            prop_assert!(e >= s && e - s < chunk);
            next = e + 1;
        }
        prop_assert_eq!(next.max(from), size.max(from));
    }
}
