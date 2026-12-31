//! Issue 1525: the small signed calls of agentd that made one attempt ask again when the service asks to slow down: the first bytes of an object, a
//! listing, a HEAD, a research item, the transcript's reads and the package token. An answer that is a refusal is asked for once. A
//! stand-in on the loopback address answers from a list; no AWS call.
#![allow(clippy::unwrap_used)]

use crate::common;

use agentd::creds::{CredStore, HttpRefresher, RefreshContext, Refresher as _};
use agentd::direct::research::store::{ObjectStore as _, S3Store as ResearchStore};
use agentd::direct::transcript::s3store::S3Store as TranscriptStore;
use agentd::direct::transcript::store::ChunkStore as _;
use agentd::http::SignedHttp;
use agentd::packages::{PackagesIndex, mint_token};
use agentd::s3::S3Objects;
use agentd::time::{SystemClock, format_rfc3339, now_unix};
use axum::Router;
use axum::http::StatusCode;
use harness_protocol::api::internal::{CredsRequest, ProcessCredentials};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

const SLOW: (u16, &str) = (503, "<Error><Code>SlowDown</Code></Error>");
const REFUSED: (u16, &str) = (403, "<Error><Code>AccessDenied</Code></Error>");
const SENTENCE: &str =
    "asked to slow down (too many requests at once); wait a minute, then try again";

type Answers = Arc<Mutex<VecDeque<(u16, &'static str)>>>;

/// A service that gives `answers` in order; what is left of them says how often it was asked.
async fn service(answers: &[(u16, &'static str)]) -> (String, Answers) {
    let left: Answers = Arc::new(Mutex::new(answers.iter().copied().collect()));
    let kept = left.clone();
    let app = Router::new().fallback(move || {
        let (status, body) = left
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or((500, "asked too often"));
        async move { (StatusCode::from_u16(status).unwrap(), body) }
    });
    let listener = common::reachable_tokio_listener();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), kept)
}

fn creds() -> ProcessCredentials {
    common::creds(&format_rfc3339(now_unix() + 3600))
}

fn refresh_context(url: &str) -> RefreshContext {
    RefreshContext {
        run_id: "r".into(),
        agent_id: "direct".into(),
        runtime_session_id: "x".repeat(40),
        internal_api_url: url.into(),
        region: "us-east-1".into(),
    }
}

async fn cred_store(url: &str) -> Arc<CredStore> {
    let store = CredStore::new(Arc::new(HttpRefresher::new()), Arc::new(SystemClock));
    store
        .install(refresh_context(url), creds(), "nonce".into())
        .await;
    store
}

fn objects(url: &str) -> S3Objects {
    S3Objects::new("us-east-1".into(), Some(url.into()))
}

async fn mint(url: String) -> Result<String, String> {
    let index = PackagesIndex {
        domain: "d".into(),
        owner: "111122223333".into(),
        repository: "packages".into(),
        api_endpoint: Some(url),
    };
    mint_token(&SignedHttp::new(), &creds(), &index, "us-east-1", 900).await
}

#[tokio::test]
async fn i1525_a_throttled_read_of_the_first_bytes_is_asked_again() {
    let (url, left) = service(&[SLOW, (200, "abc")]).await;
    let got = objects(&url).get_prefix("s3://b/k", &creds(), 10).await;
    assert_eq!(got.unwrap(), b"abc");
    assert!(left.lock().unwrap().is_empty());
}

#[tokio::test]
async fn i1525_a_throttled_listing_and_a_throttled_head_are_asked_again() {
    let (url, _) = service(&[SLOW, (200, "<Key>k</Key>")]).await;
    let listed = objects(&url).key_listed("b", "k", &creds()).await;
    assert_eq!(listed.map_err(|e| e.error), Ok(true));
    let (url, _) = service(&[SLOW, (200, "")]).await;
    let head = objects(&url).head_checksum("s3://b/k", &creds()).await;
    assert!(head.is_ok(), "{head:?}");
}

#[tokio::test]
async fn i1525_a_throttled_read_of_a_research_item_is_asked_again() {
    let (url, _) = service(&[SLOW, (200, "item")]).await;
    let creds = cred_store(&url).await;
    let store = ResearchStore::new(creds, "us-east-1".into(), Some(url), "b".into());
    assert_eq!(store.get("k").await.unwrap(), b"item");
}

#[tokio::test]
async fn i1525_a_throttled_listing_of_the_transcript_is_asked_again() {
    let (url, _) = service(&[SLOW, (200, "<Key>p/1</Key>")]).await;
    let creds = cred_store(&url).await;
    let store = TranscriptStore::new(creds, "us-east-1".into(), Some(url), "b".into());
    assert_eq!(store.list("p/", None).await.unwrap(), ["p/1"]);
}

#[tokio::test]
async fn i1525_a_throttled_package_token_is_asked_for_again() {
    let token = r#"{"authorizationToken":"tok-1"}"#;
    let (url, _) = service(&[(429, r#"{"message":"Rate exceeded"}"#), (200, token)]).await;
    assert_eq!(mint(url).await.unwrap(), "tok-1");
}

#[tokio::test]
async fn i1525_a_throttled_refresh_of_the_credentials_is_asked_for_again() {
    let next = serde_json::json!({"credentials": creds(), "nextNonce": "n"}).to_string();
    let next: &'static str = Box::leak(next.into_boxed_str());
    let (url, _) = service(&[(429, r#"{"message":"Too Many Requests"}"#), (200, next)]).await;
    let ctx = refresh_context(&url);
    let ask = CredsRequest {
        run_id: "r".into(),
        agent_id: "direct".into(),
        runtime_session_id: "x".repeat(40),
        nonce: "nonce".into(),
    };
    let got = HttpRefresher::new().refresh(&ctx, &creds(), ask).await;
    assert_eq!(got.map(|c| c.next_nonce), Ok("n".into()));
}

#[tokio::test]
async fn i1525_a_throttle_that_lasts_names_the_service_and_what_to_do() {
    let (url, left) = service(&[SLOW; 6]).await;
    let e = objects(&url)
        .get_prefix("s3://b/k", &creds(), 10)
        .await
        .unwrap_err();
    assert!(e.ends_with(&format!("S3 {SENTENCE}")), "{e}");
    assert!(left.lock().unwrap().is_empty(), "six asks");
    let (url, _) = service(&[(429, ""); 6]).await;
    let e = mint(url).await.unwrap_err();
    assert!(e.ends_with(&format!("CodeArtifact {SENTENCE}")), "{e}");
}

/// What stays: a refusal is an answer, asked for once.
#[tokio::test]
async fn i1525_a_refused_read_is_asked_once() {
    let (url, left) = service(&[REFUSED, (200, "abc")]).await;
    assert!(
        objects(&url)
            .get_prefix("s3://b/k", &creds(), 10)
            .await
            .is_err()
    );
    assert_eq!(left.lock().unwrap().len(), 1);
}

/// A transport of the message routes that the gateway throttles.
#[derive(Debug)]
struct Throttled;

impl agentd::direct::messages::http::Transport for Throttled {
    fn post<'a>(
        &'a self,
        _path: &'a str,
        _body: Vec<u8>,
    ) -> agentd::BoxFuture<'a, Result<(u16, Vec<u8>), String>> {
        Box::pin(async { Ok((429, br#"{"message":"Too Many Requests"}"#.to_vec())) })
    }
}

#[tokio::test]
async fn i1525_a_gateway_that_stays_throttled_is_named_by_every_call_through_it() {
    use agentd::direct::messages::MessageStore as _;
    use agentd::events::EventSink as _;
    let slow = (429, r#"{"message":"Too Many Requests"}"#);
    let (url, _) = service(&[slow; 6]).await;
    let ask = CredsRequest {
        run_id: "r".into(),
        agent_id: "direct".into(),
        runtime_session_id: "x".repeat(40),
        nonce: "nonce".into(),
    };
    let ctx = refresh_context(&url);
    let refresh = HttpRefresher::new().refresh(&ctx, &creds(), ask).await;
    let (url, _) = service(&[slow]).await;
    let sink = agentd::events::HttpEventSink::new(cred_store(&url).await, url, "us-east-1".into());
    let beat = harness_protocol::api::internal::HeartbeatRequest {
        usage_by_model: Vec::new(),
        run_id: "r".into(),
        agent_id: "direct".into(),
        turn: 1,
        ending: None,
        usage: None,
    };
    let beat = sink.heartbeat(beat).await;
    let store = agentd::direct::messages::http::HttpMessageStore::new(
        Arc::new(Throttled),
        "01M4ZHFBV5SDX7J92E6YRH4QTW",
        "direct",
        "01M5A0000000000000000000GE",
    );
    let history = store.delivered().await;
    let claim = store.claim("m", "e").await;
    let said = [
        format!("{:?}", refresh.map(|_| ())),
        format!("{:?}", beat.map(|_| ())),
        format!("{:?}", history.map(|_| ())),
        format!("{:?}", claim.map(|_| ())),
    ];
    let silent: Vec<&String> = said
        .iter()
        .filter(|s| !s.contains(&format!("the stage's API gateway {SENTENCE}")))
        .collect();
    assert!(silent.is_empty(), "{silent:#?}");
}

#[tokio::test]
async fn i1525_an_object_that_quotes_a_throttle_is_read_once() {
    let page = "a page about S3: <Error><Code>SlowDown</Code></Error>";
    let (url, left) = service(&[(200, page), REFUSED]).await;
    let got = objects(&url).get_prefix("s3://b/k", &creds(), 100).await;
    assert_eq!(got.unwrap(), page.as_bytes());
    assert_eq!(left.lock().unwrap().len(), 1, "asked again after a 200");
}

#[tokio::test]
async fn i1525_a_throttled_head_names_s3_although_its_answer_has_no_body() {
    let (url, _) = service(&[SLOW; 6]).await;
    let e = objects(&url).head_checksum("s3://b/k", &creds()).await;
    let said = format!("{:?}", e.map(|_| ()));
    assert!(said.contains(&format!("S3 {SENTENCE}")), "{said}");
}
