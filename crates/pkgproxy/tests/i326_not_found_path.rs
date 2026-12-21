//! Issue 326: the log line of an answer the client receives as 404 ends with the requested path after the prefix, exactly as the
//! client sent it (still percent-encoded, `/` for an empty rest), with no query, no upstream host or base path, no header and no
//! token. Every other line keeps `pkgproxy <prefix|-> <status> <bytes> <ms>`, retry lines keep their shape, and the counters count a
//! 404 as before. Each line is read after the body ended, its `<ms>` is parsed as an unsigned integer and the rest is compared whole.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
use bytes::Bytes;
use common::*;
use pkgproxy::testing::{TestNet, start_with};
use pkgproxy::{Config, Handle, Secret, StatsSnapshot, codeartifact_upstreams, go_upstream};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

// Canaries: each is in the proxy's configuration or the upstream's answer, and none may appear in a log line.
const CA_CANARY: &str = "i326-canary-host.d.codeartifact.us-east-1.amazonaws.com";
const REPO_CANARY: &str = "i326canaryrepo";
const GO_CANARY: &str = "i326-canary-gomod.s3.us-east-1.amazonaws.com";
const GO_BASE_CANARY: &str = "i326canarybase";
const FILES_CANARY: &str = "i326-canary-files.s3.us-east-1.amazonaws.com";
const QUERY_CANARY: &str = "i326canaryquery";
const SIGNED_CANARY: &str = "i326canarysig";

/// The package token stand-in of this file, built at run time.
fn canary_token() -> String {
    ["i326", "canary", "tok", "0123456789"].join("-")
}

/// A 404 with a 4-byte plain body.
fn gone() -> Reply {
    Reply::status(404)
        .plan(Plan::Fixed(Bytes::from_static(b"gone")))
        .header("Content-Type", "text/plain")
}

/// A 200 with a 4-byte body that is passed on byte for byte.
fn ok4() -> Reply {
    Reply::ok("four").header("Content-Type", "application/octet-stream")
}

struct R326 {
    proxy: Handle,
    ca: Fake,
    files: Fake,
    go: Fake,
    log: Arc<MemLog>,
    token: String,
}

impl R326 {
    async fn send(&self, method: &str, target: &str) -> Resp {
        let addr = self.proxy.addr();
        send_raw(addr, &request(method, target, addr, &[]), method == "HEAD").await
    }

    /// The lines written since `before`, once `want` of them have arrived (5 s at most) and a later one had time to follow.
    async fn lines_after(&self, before: usize, want: usize) -> Vec<String> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.log.lines().len() < before + want && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
        self.log.lines()[before..].to_vec()
    }

    /// No canary, no token, no query mark and no URL in any line written so far.
    fn assert_no_canary(&self) {
        for l in self.log.lines() {
            for c in [
                self.token.as_str(),
                CA_CANARY,
                REPO_CANARY,
                GO_CANARY,
                GO_BASE_CANARY,
                FILES_CANARY,
                QUERY_CANARY,
                SIGNED_CANARY,
                "?",
                "https",
            ] {
                assert!(!l.contains(c), "a log line holds {c:?}: {l:?}");
            }
        }
    }
}

/// A proxy over three fakes: CodeArtifact (pypi, npm, maven, cargo) at `CA_CANARY` under repository `REPO_CANARY`, a redirect
/// target at `FILES_CANARY`, and the Go store at `GO_CANARY` under the base path `GO_BASE_CANARY`.
async fn rig326(ca: Handler, files: Handler, go: Handler, idle: Duration) -> R326 {
    let pki = Pki::new(&[CA_CANARY, GO_CANARY, FILES_CANARY]);
    let ca = Fake::start(&pki, ca).await;
    let files = Fake::start(&pki, files).await;
    let go = Fake::start(&pki, go).await;
    let log = Arc::new(MemLog::default());
    let token = canary_token();
    let mut upstreams = codeartifact_upstreams(CA_CANARY, REPO_CANARY, Secret::new(token.clone()));
    upstreams.push(go_upstream(&format!(
        "https://{GO_CANARY}/{GO_BASE_CANARY}"
    )));
    let cfg = Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        upstreams,
        expires_at_unix: None,
        max_connections: 64,
        request_timeout: Duration::from_secs(900),
        idle_timeout: idle,
        max_redirects: 5,
        log: log.clone(),
    };
    let net = TestNet {
        roots_der: vec![pki.ca_der.clone()],
        dns: BTreeMap::from([
            (CA_CANARY.to_string(), ca.addr),
            (GO_CANARY.to_string(), go.addr),
            (FILES_CANARY.to_string(), files.addr),
        ]),
        clock: Some(Arc::new(AtomicU64::new(1_000_000))),
    };
    let proxy = start_with(cfg, net).await.unwrap();
    R326 {
        proxy,
        ca,
        files,
        go,
        log,
        token,
    }
}

/// Every upstream answers the 4-byte 404.
async fn all_gone() -> R326 {
    rig326(
        always(gone()),
        always(gone()),
        always(gone()),
        Duration::from_secs(60),
    )
    .await
}

/// The line with its `<ms>` field (the fifth) parsed as an unsigned integer and replaced by `<ms>`, so the rest compares whole.
fn shape(line: &str) -> String {
    let mut parts: Vec<&str> = line.split(' ').collect();
    assert!(parts.len() >= 5, "too few fields: {line:?}");
    assert!(
        parts[4].parse::<u64>().is_ok(),
        "the fifth field is the time in ms: {line:?}"
    );
    parts[4] = "<ms>";
    parts.join(" ")
}

/// What one request added to the counters.
#[derive(Debug, PartialEq, Eq)]
struct Delta {
    requests: u64,
    bytes: u64,
    refused: u64,
    statuses: BTreeMap<u16, u64>,
    by_prefix: BTreeMap<String, u64>,
}

fn delta(a: &StatsSnapshot, b: &StatsSnapshot) -> Delta {
    let statuses = b
        .statuses
        .iter()
        .map(|(k, v)| (*k, v - a.statuses.get(k).copied().unwrap_or(0)))
        .filter(|(_, v)| *v > 0)
        .collect();
    let by_prefix = b
        .by_prefix
        .iter()
        .map(|(k, v)| (k.clone(), v - a.by_prefix.get(k).copied().unwrap_or(0)))
        .filter(|(_, v)| *v > 0)
        .collect();
    Delta {
        requests: b.requests - a.requests,
        bytes: b.bytes - a.bytes,
        refused: b.refused - a.refused,
        statuses,
        by_prefix,
    }
}

/// One request that reached `prefix` and was answered 404 with `bytes` body bytes, not refused by the proxy.
fn one_404(prefix: &str, bytes: u64) -> Delta {
    Delta {
        requests: 1,
        bytes,
        refused: 0,
        statuses: BTreeMap::from([(404, 1)]),
        by_prefix: BTreeMap::from([(prefix.to_string(), 1)]),
    }
}

/// GET then HEAD of `target`: each is a 404 with exactly one line `pkgproxy <prefix> 404 <bytes> <ms> <path>`, and the counters move
/// by one request, one 404, one hit of the prefix, the body bytes (4 for GET, 0 for HEAD) and no refusal.
async fn get_and_head_404(r: &R326, target: &str, prefix: &str, path: &str) {
    for (method, bytes) in [("GET", 4u64), ("HEAD", 0)] {
        let before_lines = r.log.lines().len();
        let before = r.proxy.snapshot();
        let resp = r.send(method, target).await;
        assert_eq!(resp.status, 404, "{method} {target}");
        let lines = r.lines_after(before_lines, 1).await;
        assert_eq!(
            lines.len(),
            1,
            "one line per request: {method} {target}: {lines:?}"
        );
        assert_eq!(
            shape(&lines[0]),
            format!("pkgproxy {prefix} 404 {bytes} <ms> {path}"),
            "{method} {target}"
        );
        assert_eq!(
            delta(&before, &r.proxy.snapshot()),
            one_404(prefix, bytes),
            "{method} {target}"
        );
    }
    r.assert_no_canary();
}

#[tokio::test]
async fn i326_a_go_404_names_the_module_path() {
    let r = all_gone().await;
    get_and_head_404(
        &r,
        "/go/github.com/rabbitmq/amqp091-go/@v/v1.10.0.info",
        "go",
        "/github.com/rabbitmq/amqp091-go/@v/v1.10.0.info",
    )
    .await;
    let seen = r.go.seen();
    assert_eq!(seen.len(), 2, "both requests reached the Go store");
    assert_eq!(
        seen[0].target,
        format!("/{GO_BASE_CANARY}/github.com/rabbitmq/amqp091-go/@v/v1.10.0.info"),
        "the base path is configured and goes upstream"
    );
}

#[tokio::test]
async fn i326_an_npm_404_keeps_the_percent_encoding_and_drops_the_query() {
    let r = all_gone().await;
    get_and_head_404(
        &r,
        &format!("/npm/@scope%2fname?q={QUERY_CANARY}"),
        "npm",
        "/@scope%2fname",
    )
    .await;
    assert_eq!(
        r.ca.seen()[0].target,
        format!("/npm/{REPO_CANARY}/@scope%2fname?q={QUERY_CANARY}"),
        "the query still goes upstream"
    );
}

#[tokio::test]
async fn i326_a_bare_prefix_404_logs_a_slash() {
    let r = all_gone().await;
    get_and_head_404(&r, "/pypi", "pypi", "/").await;
}

#[tokio::test]
async fn i326_a_maven_404_names_the_artifact_path() {
    let r = all_gone().await;
    get_and_head_404(
        &r,
        "/maven/org/example/lib/1.0/lib-1.0.pom",
        "maven",
        "/org/example/lib/1.0/lib-1.0.pom",
    )
    .await;
}

#[tokio::test]
async fn i326_a_cargo_404_names_the_crate_path() {
    let r = all_gone().await;
    get_and_head_404(
        &r,
        "/cargo/crates/serde/1.0.219",
        "cargo",
        "/crates/serde/1.0.219",
    )
    .await;
    get_and_head_404(&r, "/cargo/se/rd/serde", "cargo", "/se/rd/serde").await;
}

#[tokio::test]
async fn i326_a_redirect_that_ends_in_404_logs_only_the_original_path() {
    let r = rig326(
        always(Reply::redirect(
            302,
            &format!("https://{FILES_CANARY}/bucket/elsewhere.whl?X-Amz-Signature={SIGNED_CANARY}"),
        )),
        always(gone()),
        always(gone()),
        Duration::from_secs(60),
    )
    .await;
    let before = r.proxy.snapshot();
    let resp = r.send("GET", "/pypi/files/x.whl").await;
    assert_eq!(resp.status, 404);
    let lines = r.lines_after(0, 1).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(shape(&lines[0]), "pkgproxy pypi 404 4 <ms> /files/x.whl");
    assert_eq!(delta(&before, &r.proxy.snapshot()), one_404("pypi", 4));
    assert_eq!(r.files.count(), 1, "the redirect was followed");
    for l in r.log.lines() {
        assert!(!l.contains("bucket") && !l.contains("elsewhere"), "{l:?}");
    }
    r.assert_no_canary();
}

#[tokio::test]
async fn i326_a_streamed_404_cut_at_the_idle_time_logs_one_line_with_the_bytes_sent() {
    let r = rig326(
        always(gone()),
        always(gone()),
        always(
            Reply::status(404)
                .plan(Plan::ThenStall(Bytes::from_static(b"part")))
                .header("Content-Type", "application/octet-stream")
                .header("Content-Length", "1000"),
        ),
        Duration::from_millis(400),
    )
    .await;
    let before = r.proxy.snapshot();
    let resp = r.send("GET", "/go/example.com/m/@v/v1.0.0.zip").await;
    assert_eq!(resp.status, 404, "the head was sent before the stall");
    assert!(!resp.complete, "the client sees a short body");
    let lines = r.lines_after(0, 1).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(
        shape(&lines[0]),
        "pkgproxy go 404 4 <ms> /example.com/m/@v/v1.0.0.zip"
    );
    assert_eq!(delta(&before, &r.proxy.snapshot()), one_404("go", 4));
    r.assert_no_canary();
}

#[tokio::test]
async fn i326_a_404_after_a_retry_keeps_the_retry_line_and_names_the_path() {
    let n = Arc::new(AtomicUsize::new(0));
    let r = rig326(
        handler(move |_| {
            if n.fetch_add(1, Ordering::SeqCst) == 0 {
                Reply::status(503)
            } else {
                gone()
            }
        }),
        always(gone()),
        always(gone()),
        Duration::from_secs(60),
    )
    .await;
    assert_eq!(r.send("GET", "/pypi/simple/absent/").await.status, 404);
    let lines = r.lines_after(0, 2).await;
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0], "pkgproxy pypi retry 1 503");
    assert_eq!(shape(&lines[1]), "pkgproxy pypi 404 4 <ms> /simple/absent/");
    r.assert_no_canary();
}

// Controls: every other line keeps its shape. They pass at the base too.

#[tokio::test]
async fn i326_control_a_200_line_keeps_four_fields_after_the_word_pkgproxy() {
    let r = rig326(
        always(ok4()),
        always(ok4()),
        always(ok4()),
        Duration::from_secs(60),
    )
    .await;
    for (method, bytes) in [("GET", 4u64), ("HEAD", 0)] {
        let before = r.log.lines().len();
        let resp = r
            .send(method, "/go/github.com/rabbitmq/amqp091-go/@v/v1.10.0.info")
            .await;
        assert_eq!(resp.status, 200);
        let lines = r.lines_after(before, 1).await;
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(shape(&lines[0]), format!("pkgproxy go 200 {bytes} <ms>"));
    }
    r.assert_no_canary();
}

#[tokio::test]
async fn i326_control_retry_lines_are_unchanged() {
    let n = Arc::new(AtomicUsize::new(0));
    let r = rig326(
        handler(move |_| {
            if n.fetch_add(1, Ordering::SeqCst) == 0 {
                Reply::status(503)
            } else {
                ok4()
            }
        }),
        always(gone()),
        always(gone()),
        Duration::from_secs(60),
    )
    .await;
    assert_eq!(r.send("GET", "/pypi/simple/x").await.status, 200);
    let lines = r.lines_after(0, 2).await;
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0], "pkgproxy pypi retry 1 503");
    assert_eq!(shape(&lines[1]), "pkgproxy pypi 200 4 <ms>");
    r.assert_no_canary();
}

#[tokio::test]
async fn i326_control_a_crlf_path_is_a_400_line_with_no_path() {
    let r = all_gone().await;
    let resp = r.send("GET", "/pypi/a%0D%0Ab").await;
    assert_eq!(resp.status, 400);
    let lines = r.lines_after(0, 1).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(
        shape(&lines[0]),
        format!("pkgproxy - 400 {} <ms>", resp.body.len())
    );
    assert_eq!(r.ca.count(), 0, "nothing went upstream");
}

#[tokio::test]
async fn i326_control_an_unknown_prefix_is_a_403_line_with_no_path() {
    let r = all_gone().await;
    let resp = r.send("GET", "/nope/github.com/x/@v/list").await;
    assert_eq!(resp.status, 403);
    let lines = r.lines_after(0, 1).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(
        shape(&lines[0]),
        format!("pkgproxy - 403 {} <ms>", resp.body.len())
    );
}

#[tokio::test]
async fn i326_control_a_cargo_config_upstream_404_is_a_502_line_with_no_path() {
    let r = all_gone().await;
    let resp = r.send("GET", "/cargo/config.json").await;
    assert_eq!(resp.status, 502);
    let lines = r.lines_after(0, 1).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(
        shape(&lines[0]),
        format!("pkgproxy cargo 502 {} <ms>", resp.body.len())
    );
    assert_eq!(r.ca.count(), 1, "the config was asked for upstream");
    r.assert_no_canary();
}
