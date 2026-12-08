//! Issue 605: S3 answers a conditional write with 409 `ConditionalRequestConflict` when a delete of the key got ahead of it; its guide
//! says a `PutObject` may be retried after that answer. A create-only put of agentd treats a 409 as it treats every failure but 412:
//! it tries again with its pause, and the request counts as one that left agentd, so a 412 met afterwards is checked against the
//! checksum agentd sent (the object may be agentd's own). Only 412 is the answer "the key is taken".
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::s3::{PutNew, S3Objects};
use agentd::time::{format_rfc3339, now_unix};
use common::{creds, scratch};
use direct_support::{BUCKET, FakeAws, PutFailure, sha256_b64};
use harness_protocol::api::internal::ProcessCredentials;
use std::path::PathBuf;
use std::time::Duration;

const KEY: &str = "runs/R1/agents/direct/turns/1/bundle";
const PAUSE: Duration = Duration::from_millis(10);

fn uri() -> String {
    format!("s3://{BUCKET}/{KEY}")
}

fn c() -> ProcessCredentials {
    creds(&format_rfc3339(now_unix() + 3600))
}

fn client(aws: &FakeAws) -> S3Objects {
    S3Objects::new("us-west-2".into(), Some(aws.base.clone()))
        .with_request_timeout(Duration::from_millis(400))
}

fn file(label: &str, body: &[u8]) -> PathBuf {
    let f = scratch(label).join("object");
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    std::fs::write(&f, body).unwrap();
    f
}

/// One 409, then a free key: the retry stores the object, as after a 500.
#[tokio::test(flavor = "multi_thread")]
async fn a_409_from_a_concurrent_delete_is_tried_again_like_a_500() {
    for how in [PutFailure::Conflict409, PutFailure::Status500] {
        let aws = FakeAws::start().await;
        aws.fail_puts_before_store(KEY, 1, how);
        let put = client(&aws)
            .put_file_new_retrying_receipt(&uri(), &c(), &file("i605-409", b"mine"), 3, PAUSE)
            .await
            .unwrap_or_else(|e| panic!("TRIGGER PRESENT: {how:?} was not tried again: {e}"));
        assert_eq!(put.0, PutNew::Stored, "{how:?}");
        assert!(put.1.is_some(), "{how:?}: the record of the write");
        assert_eq!(aws.put_attempts(KEY), 2, "{how:?}: one retry");
        assert_eq!(aws.head_attempts(KEY), 0, "{how:?}: no 412, no HEAD");
        assert_eq!(aws.get(KEY), Some(b"mine".to_vec()), "{how:?}");
        assert_eq!(aws.checksum_of(KEY), Some(sha256_b64(b"mine")), "{how:?}");
    }
}

/// A 409 counts as a request that left agentd: a 412 that follows it is not taken as "someone else's" before a HEAD looked. Here the
/// object under the key is another writer's, so the HEAD finds another checksum and the result is `Exists`.
#[tokio::test(flavor = "multi_thread")]
async fn a_412_after_a_409_is_checked_with_a_head_before_it_counts_as_taken() {
    let aws = FakeAws::start().await;
    aws.fail_puts_before_store(KEY, 1, PutFailure::Conflict409);
    // The fake looks at its faults before its objects: the first put meets the 409, the second the foreign object.
    aws.put(KEY, b"{\"forged\":true}".to_vec());
    let put = client(&aws)
        .put_file_new_retrying(&uri(), &c(), &file("i605-409-412", b"mine"), 3, PAUSE)
        .await
        .unwrap();
    assert_eq!(put, PutNew::Exists);
    assert_eq!(aws.put_attempts(KEY), 2);
    assert_eq!(
        aws.head_attempts(KEY),
        1,
        "TRIGGER PRESENT: a 412 after a 409 was taken as the key's being taken without a HEAD"
    );
}

/// Every try meets a 409: the result is an error that names the 409 after the last try, never `Exists`.
#[tokio::test(flavor = "multi_thread")]
async fn a_409_on_every_try_is_an_error_after_the_tries_never_exists() {
    let aws = FakeAws::start().await;
    aws.fail_puts_before_store(KEY, u32::MAX, PutFailure::Conflict409);
    let e = client(&aws)
        .put_file_new_retrying(&uri(), &c(), &file("i605-409-all", b"mine"), 2, PAUSE)
        .await
        .unwrap_err();
    assert!(e.contains("409"), "{e}");
    assert_eq!(aws.put_attempts(KEY), 3);
    assert_eq!(aws.head_attempts(KEY), 0);
    assert_eq!(aws.get(KEY), None);
}
