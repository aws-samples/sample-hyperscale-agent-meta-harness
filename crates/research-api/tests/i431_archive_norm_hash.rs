//! Issue 431 (protocol 1.90.0): the filter writes each kept file's normalised hash into the manifest (`ManifestFile.normSha256`), the
//! SHA-256 of `research_copy::normalise` of its bytes, for every file, so the delivery validator need not unpack the stored archive to
//! compute it. The floor of the copy rule is applied where a hash is matched, never here.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::job_support;

use harness_protocol::research::ResearchLimits;
use harness_protocol::research_copy::normalised_sha256_hex;
use job_support::*;
use research_api::archive::filter_archive;

#[test]
fn i431_every_kept_file_carries_the_hash_of_its_normalised_bytes() {
    let lf = text(2000);
    let crlf: Vec<u8> = String::from_utf8(lf.clone())
        .unwrap()
        .replace('\n', "\r\n")
        .into_bytes();
    let small = b"x = 1\n".to_vec();
    let g = archive_of(&[("a.txt", &lf), ("b.txt", &crlf), ("small.py", &small)]);
    let f = filter_archive(&g, &[], &ResearchLimits::default()).unwrap();
    assert_eq!(f.files.len(), 3);
    for m in &f.files {
        assert_eq!(m.sha256.len(), 64);
        let bytes = match m.path.as_str() {
            "a.txt" => &lf,
            "b.txt" => &crlf,
            _ => &small,
        };
        assert_eq!(
            m.norm_sha256.as_deref(),
            Some(normalised_sha256_hex(bytes).as_str()),
            "{}",
            m.path
        );
    }
    // A CRLF copy and its LF original have one normalised hash and two hashes of their bytes.
    assert_eq!(f.files[0].norm_sha256, f.files[1].norm_sha256);
    assert_ne!(f.files[0].sha256, f.files[1].sha256);
}
