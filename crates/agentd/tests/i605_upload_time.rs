//! Issue 605: the whole-time limit of an upload grows with the size of its file. A bundle may be 2 GiB (the delivery's limit), and
//! with the fixed 120 s of a request an upload slower than about 17 MiB a second was cut and tried again, each try cut the same way.
//! The limit is a floor of 120 s, one second more for each MiB of the file, and a ceiling the stage sets (`AGENTD_DIRECT_UPLOAD_MAX_S`).
//!
//! The upload tests run against a stand-in for the bucket that reads the body slowly (`b860_support::bucket`, `Plan::read_slowly`),
//! with a floor and a rate scaled down to seconds so that a test ends quickly. The time a test leaves the stand-in has seconds of room
//! on either side, so a loaded host fails no test.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::b860_support;
#[allow(unused_imports)]
use crate::common;

use agentd::config::DirectConfig;
use agentd::http::{
    UPLOAD_BYTES_PER_S, UPLOAD_CEILING, UPLOAD_CEILING_MAX, UPLOAD_FLOOR, UploadTime,
};
use agentd::s3::S3Objects;
use b860_support::bucket::{Bucket, Plan};
use b860_support::{MIB, big_file};
use common::{creds, scratch};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const GIB: u64 = 1024 * MIB;

fn stand_in_creds() -> harness_protocol::api::internal::ProcessCredentials {
    creds("2099-01-01T00:00:00Z")
}

fn config(pairs: &[(&str, &str)]) -> DirectConfig {
    let m: BTreeMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    DirectConfig::from_vars(&|k| m.get(k).cloned())
}

/// The stand-in reads 64 KiB every 40 ms: a file of 4 MiB takes about 2.6 s.
fn slow_bucket() -> Bucket {
    Bucket::start(Plan {
        read_slowly: Some((64 * 1024, Duration::from_millis(40))),
        ..Plan::default()
    })
}

#[test]
fn the_default_limit_is_the_floor_for_a_small_file_and_grows_one_second_a_mib() {
    let t = UploadTime::default();
    assert_eq!(UPLOAD_FLOOR, Duration::from_secs(120));
    assert_eq!(UPLOAD_BYTES_PER_S, MIB);
    assert_eq!(t.for_bytes(0), Duration::from_secs(120));
    assert_eq!(t.for_bytes(MIB - 1), Duration::from_secs(120));
    assert_eq!(
        t.for_bytes(100 * MIB),
        Duration::from_secs(220),
        "TRIGGER PRESENT: the limit of an upload does not grow with its file"
    );
    assert_eq!(t.for_bytes(2 * GIB), Duration::from_secs(120 + 2048));
}

#[test]
fn the_ceiling_bounds_the_limit_and_never_goes_below_the_floor() {
    let t = UploadTime::default();
    assert_eq!(UPLOAD_CEILING, Duration::from_secs(3_600));
    assert_eq!(t.for_bytes(10 * GIB), UPLOAD_CEILING);
    assert_eq!(t.for_bytes(u64::MAX), UPLOAD_CEILING);
    let low = UploadTime::with_ceiling(Duration::from_secs(600));
    assert_eq!(low.for_bytes(2 * GIB), Duration::from_secs(600));
    assert_eq!(low.for_bytes(MIB), Duration::from_secs(121));
    let below = UploadTime::with_ceiling(Duration::from_secs(30));
    assert_eq!(below.for_bytes(2 * GIB), UPLOAD_FLOOR, "the floor wins");
    let fixed = UploadTime::fixed(Duration::from_secs(7));
    assert_eq!(fixed.for_bytes(0), Duration::from_secs(7));
    assert_eq!(fixed.for_bytes(2 * GIB), Duration::from_secs(7));
}

#[test]
fn the_stage_setting_sets_the_ceiling_within_its_bounds() {
    assert_eq!(config(&[]).upload_ceiling, UPLOAD_CEILING);
    assert_eq!(
        config(&[("AGENTD_DIRECT_UPLOAD_MAX_S", "7200")]).upload_ceiling,
        Duration::from_secs(7_200)
    );
    // Below the floor is the floor; above one day is one day; a value that is no whole number is the default.
    assert_eq!(
        config(&[("AGENTD_DIRECT_UPLOAD_MAX_S", "5")]).upload_ceiling,
        UPLOAD_FLOOR
    );
    assert_eq!(
        config(&[("AGENTD_DIRECT_UPLOAD_MAX_S", "999999")]).upload_ceiling,
        UPLOAD_CEILING_MAX
    );
    for bad in ["", "soon", "-1", "1.5"] {
        assert_eq!(
            config(&[("AGENTD_DIRECT_UPLOAD_MAX_S", bad)]).upload_ceiling,
            UPLOAD_CEILING,
            "{bad:?}"
        );
    }
    assert_eq!(
        config(&[("AGENTD_DIRECT_UPLOAD_MAX_S", "7200")]).upload_time(),
        UploadTime::with_ceiling(Duration::from_secs(7_200))
    );
}

/// A fake slow server: every other request of the client has 1 s, and an upload has a floor of 1 s and one second more per 512 KiB
/// of its file, so an upload of 4 MiB has 9 s and is stored in one try. With the fixed limit of a request it was cut after 1 s.
#[tokio::test(flavor = "multi_thread")]
async fn a_slow_upload_of_a_larger_file_is_given_time_for_its_size() {
    let dir = scratch("i605-slow");
    let file = big_file(&dir, "bundle", 4 * MIB);
    let bucket = slow_bucket();
    let objects = S3Objects::new("us-east-1".into(), Some(bucket.endpoint.clone()))
        .with_request_timeout(Duration::from_secs(1))
        .with_upload_time(UploadTime {
            floor: Duration::from_secs(1),
            bytes_per_s: 512 * 1024,
            ceiling: Duration::from_secs(60),
        });
    let began = Instant::now();
    let put = objects
        .put_file_receipt(
            &bucket.uri("runs/R/turns/1/bundle"),
            &stand_in_creds(),
            file.path(),
        )
        .await;
    let took = began.elapsed();
    let pin = put.unwrap_or_else(|e| {
        panic!(
            "TRIGGER PRESENT: a slow upload of 4 MiB was cut by a limit that does not grow with the file after {took:?}: {e}"
        )
    });
    assert!(
        took > Duration::from_secs(1),
        "the stand-in was slow: {took:?}"
    );
    let puts = bucket.puts();
    assert_eq!(puts.len(), 1, "{puts:?}");
    assert_eq!(puts[0].bytes, 4 * MIB);
    assert_eq!(pin.sha256, puts[0].sha256_hex);
}

/// The same slow server under a ceiling of 1 s: however large the file, the upload ends at the ceiling with the sentence of a
/// request that timed out, long before the server has read the body.
#[tokio::test(flavor = "multi_thread")]
async fn the_ceiling_ends_a_slow_upload_whatever_the_size() {
    let dir = scratch("i605-ceiling");
    let file = big_file(&dir, "bundle", 4 * MIB);
    let bucket = slow_bucket();
    let objects = S3Objects::new("us-east-1".into(), Some(bucket.endpoint.clone()))
        .with_upload_time(UploadTime {
            floor: Duration::from_millis(500),
            bytes_per_s: 1024,
            ceiling: Duration::from_secs(1),
        });
    let began = Instant::now();
    let e = objects
        .put_file_receipt(
            &bucket.uri("runs/R/turns/1/bundle"),
            &stand_in_creds(),
            file.path(),
        )
        .await
        .unwrap_err();
    let took = began.elapsed();
    assert!(e.contains("timed out"), "{e}");
    assert!(took < Duration::from_secs(2), "{took:?}");
    assert!(bucket.puts().is_empty(), "{:?}", bucket.puts());
}

/// A client with a fixed request limit keeps it for its uploads (the copies of the work keep the budget of their store).
#[tokio::test(flavor = "multi_thread")]
async fn a_fixed_request_limit_still_bounds_an_upload() {
    let dir = scratch("i605-fixed");
    let file = big_file(&dir, "bundle", 4 * MIB);
    let bucket = slow_bucket();
    let objects = S3Objects::new("us-east-1".into(), Some(bucket.endpoint.clone()))
        .with_request_timeout(Duration::from_millis(800));
    let e = objects
        .put_file_receipt(
            &bucket.uri("runs/R/snapshot.bundle"),
            &stand_in_creds(),
            file.path(),
        )
        .await
        .unwrap_err();
    assert!(e.contains("timed out"), "{e}");
}

/// Only the callers of the end of a run scale the limit (`with_upload_time`): a client made with `S3Objects::new` keeps the fixed
/// limit of a request for its uploads, as every other upload of agentd had before (the context, research and audit copies, the
/// messages of earlier sessions). A later `with_request_timeout` makes the limit fixed again.
#[test]
fn a_plain_client_keeps_the_fixed_request_limit_for_its_uploads() {
    let plain = S3Objects::new("us-east-1".into(), None);
    assert_eq!(
        plain.upload_time(),
        UploadTime::fixed(UPLOAD_FLOOR),
        "TRIGGER PRESENT: a client that asked for no upload time scales its uploads"
    );
    let scaled = S3Objects::new("us-east-1".into(), None)
        .with_upload_time(UploadTime::with_ceiling(Duration::from_secs(600)));
    assert_eq!(
        scaled.upload_time(),
        UploadTime::with_ceiling(Duration::from_secs(600))
    );
    let fixed = scaled.with_request_timeout(Duration::from_secs(9));
    assert_eq!(
        fixed.upload_time(),
        UploadTime::fixed(Duration::from_secs(9))
    );
}
