//! Issue 1525: a request the API gateway throttles (HTTP 429 with the gateway's own body) ends with the sentence that names the service and what to do,
//! and a part of a download that S3 answers with a 429 is asked for again as one with a 5xx is.
#![allow(clippy::unwrap_used)]

use crate::support;

use ham::api::{Api, Retry};
use ham::http::{ControlPlane, Response, RetentionAnswer, TransportError};
use ham::pull::download;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// The made-up run whose zip is downloaded.
const RUN: &str = "01M4ZHFBV5SDX7J92E6YRH4QTW";

/// A stage that answers every request 429 as the gateway does, and gives an object whose first `slow` parts are 429.
struct Plane {
    object: Vec<u8>,
    slow: AtomicU32,
    calls: AtomicU32,
    /// How many first looks at an object (its byte 0) and reads of Bedrock's data retention mode are throttled.
    first: AtomicU32,
    /// What a throttled read of S3 is answered with.
    with: (u16, &'static str),
}

/// Whether one of the throttled answers `left` is taken.
fn taken(left: &AtomicU32) -> bool {
    left.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
        .is_ok()
}

fn answer(status: u16, headers: &[(&str, String)], body: Vec<u8>) -> Response {
    Response {
        status,
        headers: headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect::<BTreeMap<_, _>>(),
        body,
    }
}

impl ControlPlane for Plane {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if path.contains("/snapshot/") {
            let copy = json!({"url": "https://b.s3.us-east-1.amazonaws.com/c", "expiresAt": "2099-01-01T00:00:00Z", "headSha": "a".repeat(40),
                "takenAt": "2026-01-01T00:00:00Z", "sizeBytes": 7, "etag": "\"e\"", "runStatus": "active"});
            return Ok(answer(200, &[], copy.to_string().into_bytes()));
        }
        if method == "POST" {
            let url =
                json!({"url": "https://bucket.example/z", "expiresAt": "2099-01-01T00:00:00Z"});
            return Ok(answer(200, &[], url.to_string().into_bytes()));
        }
        let body = json!({"message": "Too Many Requests"}).to_string();
        Ok(answer(429, &[], body.into_bytes()))
    }

    async fn fetch(
        &self,
        _url: &str,
        range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        let (from, to) = range.unwrap();
        let slow = taken(if to > 0 { &self.slow } else { &self.first });
        let n = self.object.len();
        let (from, end) = (from as usize, (to as usize + 1).min(n));
        let said = [
            ("etag", "\"e\"".to_string()),
            ("content-range", format!("bytes {from}-{}/{n}", end - 1)),
        ];
        if slow {
            return Ok(answer(self.with.0, &said, self.with.1.into()));
        }
        Ok(answer(206, &said, self.object[from..end].to_vec()))
    }

    async fn data_retention(
        &self,
        _target: Option<&str>,
    ) -> Option<Result<RetentionAnswer, TransportError>> {
        let response = match taken(&self.first) {
            true => answer(429, &[], b"{\"message\":\"Too many requests\"}".to_vec()),
            false => answer(200, &[], b"{\"mode\":\"default\"}".to_vec()),
        };
        Some(Ok(RetentionAnswer {
            region: "us-east-1".into(),
            response,
        }))
    }
}

fn api(slow: u32) -> Api<Plane> {
    throttling(slow, 0, (429, ""))
}

fn throttling(slow: u32, first: u32, with: (u16, &'static str)) -> Api<Plane> {
    let plane = Plane {
        first: AtomicU32::new(first),
        with,
        object: b"the zip".to_vec(),
        slow: AtomicU32::new(slow),
        calls: AtomicU32::new(0),
    };
    Api::new(Arc::new(plane)).with_retry(Retry {
        attempts: 3,
        base: Duration::from_millis(1),
    })
}

#[tokio::test]
async fn i1525_a_request_the_gateway_throttled_says_which_service_and_what_to_do() {
    let api = api(0);
    let e = api.whoami().await.unwrap_err().to_string();
    assert!(
        e.contains("the stage's API gateway asked to slow down (too many requests at once); wait a minute, then try again"),
        "{e}"
    );
    assert_eq!(api.plane().calls.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn i1525_a_part_of_a_download_answered_429_is_asked_for_again() {
    let api = api(2);
    let bytes = api.plane().object.clone();
    let artifact = serde_json::from_value(json!({
        "artifactId": "a", "kind": "zip", "s3Uri": "s3://b/runs/r/deliverable/x.zip", "sizeBytes": bytes.len(), "sha256": support::sha256_hex(&bytes)
    }))
    .unwrap();
    let dir = support::scratch("i1525-pull");
    let got = download(&api, RUN, &artifact, &dir).await;
    let pulled = got.unwrap();
    assert_eq!(std::fs::read(&pulled.path).unwrap(), bytes);
}

const SLOW: (u16, &str) = (503, "<Error><Code>SlowDown</Code></Error>");
const S3_SAID: &str =
    "S3 asked to slow down (too many requests at once); wait a minute, then try again";

async fn pull(api: &Api<Plane>, dir: &str) -> Result<Vec<u8>, String> {
    let bytes = api.plane().object.clone();
    let artifact = serde_json::from_value(json!({
        "artifactId": "a", "kind": "zip", "s3Uri": "s3://b/runs/r/deliverable/x.zip", "sizeBytes": bytes.len(), "sha256": support::sha256_hex(&bytes)
    }))
    .unwrap();
    let dir = support::scratch(dir);
    let got = download(api, RUN, &artifact, &dir).await;
    got.map(|p| std::fs::read(p.path).unwrap())
        .map_err(|e| e.to_string())
}

#[tokio::test]
async fn i1525_the_first_look_at_a_download_is_asked_for_again() {
    for with in [(429, ""), SLOW] {
        let api = throttling(0, 2, with);
        assert_eq!(
            pull(&api, "i1525-first").await,
            Ok(api.plane().object.clone())
        );
    }
}

#[tokio::test]
async fn i1525_a_download_throttled_to_the_end_names_s3_whatever_status_carries_it() {
    for (slow, first) in [(9, 0), (0, 9)] {
        for with in [(429, ""), SLOW] {
            let e = pull(&throttling(slow, first, with), "i1525-last").await;
            assert!(e.as_ref().is_err_and(|e| e.contains(S3_SAID)), "{e:?}");
        }
    }
}

#[tokio::test]
async fn i1525_a_copy_throttled_to_the_end_names_s3() {
    for with in [(429, ""), SLOW] {
        let dir = support::scratch("i1525-copy");
        let run = "01M4ZHFBV5SDX7J92E6YRH4QTW";
        let got = ham::chat_routes::fetch_snapshot(&throttling(9, 0, with), run, &dir).await;
        let e = got.unwrap_err().to_string();
        assert!(e.contains(S3_SAID), "{e}");
    }
}

#[tokio::test]
async fn i1525_a_throttled_read_of_the_data_retention_mode_is_asked_for_again() {
    let survey = ham::sharing::survey(&throttling(0, 2, SLOW)).await.unwrap();
    let mode = ham_core::sharing::Read::Mode("default".into());
    assert_eq!(survey.read, mode);
    let last = ham_core::sharing::Read::from_answer(429, b"{\"message\":\"Too many requests\"}");
    let said =
        "Bedrock asked to slow down (too many requests at once); wait a minute, then try again";
    assert!(format!("{last:?}").contains(said), "{last:?}");
    let doctor = ham::doctor::sharing_check(&throttling(0, 9, SLOW), true).await;
    assert!(format!("{doctor:?}").contains(said), "{doctor:?}");
}

/// The zip and the saved copy take a part by one check: a part with fewer bytes than its range is refused by both.
#[tokio::test]
async fn i1525_a_part_with_fewer_bytes_than_its_range_is_refused_by_both_downloads() {
    let cut = (206, "x");
    let zip = pull(&throttling(1, 0, cut), "i1525-cut").await.unwrap_err();
    let dir = support::scratch("i1525-cut-copy");
    let run = "01M4ZHFBV5SDX7J92E6YRH4QTW";
    let copy = ham::chat_routes::fetch_snapshot(&throttling(1, 0, cut), run, &dir).await;
    for said in [zip, copy.unwrap_err().to_string()] {
        assert!(said.ends_with("1 bytes, expected 7"), "{said}");
    }
}
