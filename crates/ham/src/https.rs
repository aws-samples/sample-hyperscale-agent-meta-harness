//! The live transport: hyper 1 with rustls, the ring provider and the webpki root store (S11: no
//! Apple framework, so the same code links for aarch64-apple-darwin). `/v1` calls are signed with
//! [`Signer`]; presigned object URLs are fetched unsigned. Plain HTTP is allowed only to a
//! loopback host (the tests' local API).

use crate::http::{ControlPlane, Response, RetentionAnswer, TransportError, redact_url};
use crate::sigv4::{Signer, error_chain};
use bytes::Bytes;
use ham_core::throttle::{jittered, later_status};
use http_body_util::{BodyExt, Full};
use hyper_rustls::HttpsConnector;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use std::collections::BTreeMap;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::time::Instant;

/// A `/v1` call answers within this time or is a timeout.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// One 16 MiB range arrives within this time or is a timeout.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(300);

pub struct HttpsPlane {
    base: String,
    signer: Signer,
    client: Client<HttpsConnector<HttpConnector>, Full<Bytes>>,
    /// The same connector for a PUT whose body is a file read as the connection takes it (issue 1146).
    upload_client: Client<HttpsConnector<HttpConnector>, FileBody>,
    /// Issue 1548: until when the stage, which refused a call with a wait (`Retry-After`), is asked nothing more.
    busy: Mutex<Option<Instant>>,
    /// Issue 1548: the part of a named wait that this client adds to it, 0 to 1. Drawn once: of a draw for each refused call the latest would
    /// count, which is close to 1 for every client with many calls.
    share: f64,
}

/// Issue 1548: the longest wait of a stage that `ham` keeps to, in seconds.
const MAX_BUSY_S: u64 = 60;

/// The body of a PUT of one file (issue 1146): the file read in pieces of 1 MiB as the connection takes them, with its exact length, so a file
/// of gigabytes is never held in memory. A file that ends before its length is an error: it changed after `ham` read it.
pub(crate) struct FileBody {
    file: tokio::fs::File,
    left: u64,
    buf: Vec<u8>,
}

impl FileBody {
    fn new(file: tokio::fs::File, len: u64) -> Self {
        Self {
            file,
            left: len,
            buf: vec![0u8; 1 << 20],
        }
    }
}

impl hyper::body::Body for FileBody {
    type Data = Bytes;
    type Error = std::io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Bytes>, std::io::Error>>> {
        let this = &mut *self;
        if this.left == 0 {
            return Poll::Ready(None);
        }
        let want = usize::try_from(this.left).map_or(this.buf.len(), |l| l.min(this.buf.len()));
        let mut read = tokio::io::ReadBuf::new(&mut this.buf[..want]);
        match tokio::io::AsyncRead::poll_read(Pin::new(&mut this.file), cx, &mut read) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(e)) => Poll::Ready(Some(Err(e))),
            Poll::Ready(Ok(())) => {
                let n = read.filled().len();
                if n == 0 {
                    return Poll::Ready(Some(Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "the file is shorter than when ham read it",
                    ))));
                }
                this.left -= n as u64;
                Poll::Ready(Some(Ok(hyper::body::Frame::data(Bytes::copy_from_slice(
                    &this.buf[..n],
                )))))
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        self.left == 0
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        hyper::body::SizeHint::with_exact(self.left)
    }
}

impl std::fmt::Debug for HttpsPlane {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpsPlane")
            .field("base", &self.base)
            .field("signer", &self.signer)
            .finish_non_exhaustive()
    }
}

/// `https://`, or `http://` to 127.0.0.1, ::1 or localhost.
pub(crate) fn check_url(url: &str) -> Result<http::Uri, TransportError> {
    let refused = |why: &str| TransportError::Refused(format!("{why}: {}", redact_url(url)));
    let uri: http::Uri = url.parse().map_err(|_| refused("not a URL"))?;
    let host = uri.host().ok_or_else(|| refused("no host"))?;
    match uri.scheme_str() {
        Some("https") => Ok(uri),
        Some("http") if matches!(host, "127.0.0.1" | "localhost" | "[::1]" | "::1") => Ok(uri),
        Some("http") => Err(refused("plain HTTP is allowed only to a loopback host")),
        _ => Err(refused("not an http(s) URL")),
    }
}

/// True when `e`, or one of its sources, is the connector's report of a name lookup that failed. hyper-util labels that link `dns error`, and the
/// platform's own text starts `failed to lookup address information`; either counts when it is a whole link, so a longer text that only holds the
/// words does not. A refused connection, a handshake that ends and a certificate that is not trusted carry neither.
pub fn is_dns_failure(e: &(dyn std::error::Error + 'static)) -> bool {
    let mut link: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(err) = link {
        let text = err.to_string();
        if text == "dns error" || text.starts_with("failed to lookup address information") {
            return true;
        }
        link = err.source();
    }
    false
}

fn lower_headers(h: &http::HeaderMap) -> BTreeMap<String, String> {
    h.iter()
        .map(|(k, v)| {
            (
                k.as_str().to_ascii_lowercase(),
                v.to_str().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

impl HttpsPlane {
    /// `api_endpoint` is the stage base URL (`https://<api>.execute-api.<region>.amazonaws.com/<stage>`);
    /// routes are appended to it.
    pub fn new(api_endpoint: &str, signer: Signer) -> Result<Self, TransportError> {
        check_url(api_endpoint)?;
        // An explicit provider: in workspace builds another crate enables rustls' aws-lc-rs too, and
        // with two providers compiled in rustls cannot choose a process default.
        let https = hyper_rustls::HttpsConnectorBuilder::new()
            .with_provider_and_webpki_roots(std::sync::Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .map_err(|e| TransportError::Refused(format!("TLS setup: {e}")))?
            .https_or_http()
            .enable_http1()
            .build();
        Ok(Self {
            base: api_endpoint.trim_end_matches('/').to_string(),
            signer,
            client: Client::builder(TokioExecutor::new()).build(https.clone()),
            upload_client: Client::builder(TokioExecutor::new()).build(https),
            busy: Mutex::default(),
            share: jittered(Duration::from_secs(1)).as_secs_f64(),
        })
    }

    /// `stage_host` is the host of the stage address when the request goes to the stage; a name lookup that fails for it is
    /// [`TransportError::Unresolved`]. A request to any other host (a presigned object URL) names no stage, so its failed lookup is a network error.
    async fn send(
        &self,
        req: http::Request<Full<Bytes>>,
        what: &str,
        timeout: Duration,
        stage_host: Option<&str>,
    ) -> Result<Response, TransportError> {
        exchange(&self.client, req, what, timeout, stage_host).await
    }

    fn busy(&self) -> MutexGuard<'_, Option<Instant>> {
        self.busy.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Issue 1548: how long a stage that answered `r` is asked nothing: the wait it named with a refusal (429 or 5xx), and the client's `share` of
/// it again, so the clients it refused together do not come back together. `None` for any other answer.
fn busy_for(r: &Response, share: f64) -> Option<Duration> {
    let named = r
        .headers
        .get("retry-after")
        .filter(|_| later_status(r.status));
    let wait = Duration::from_secs(named?.parse::<u64>().ok()?.min(MAX_BUSY_S));
    Some(wait + wait.mul_f64(share))
}

/// One request through `client` and its whole answer within `timeout`; see [`HttpsPlane::send`] for `stage_host`.
async fn exchange<B>(
    client: &Client<HttpsConnector<HttpConnector>, B>,
    req: http::Request<B>,
    what: &str,
    timeout: Duration,
    stage_host: Option<&str>,
) -> Result<Response, TransportError>
where
    B: hyper::body::Body + Send + Unpin + 'static,
    B::Data: Send,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let exchange = async {
        let resp = client.request(req).await.map_err(|e| match stage_host {
            Some(host) if is_dns_failure(&e) => TransportError::Unresolved(host.to_string()),
            _ => TransportError::Network(format!("{what}: {}", error_chain(&e))),
        })?;
        let status = resp.status().as_u16();
        let headers = lower_headers(resp.headers());
        let body = resp
            .into_body()
            .collect()
            .await
            .map_err(|e| TransportError::Network(format!("{what}: {}", error_chain(&e))))?
            .to_bytes()
            .to_vec();
        Ok(Response {
            status,
            headers,
            body,
        })
    };
    tokio::time::timeout(timeout, exchange)
        .await
        .map_err(|_| TransportError::Timeout(what.to_string()))?
}

impl HttpsPlane {
    /// One call of an AWS service in the signer's Region with the caller's own credentials.
    async fn aws(
        &self,
        service: &str,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<RetentionAnswer, TransportError> {
        let region = self.signer.region().to_string();
        let url = format!("https://{service}.{region}.amazonaws.com{path}");
        let what = format!("{method} {}", redact_url(&url));
        let uri = check_url(&url)?;
        let signed = self
            .signer
            .sign_for(service, method, &url, headers, &body)
            .await?;
        let mut builder = http::Request::builder().method(method).uri(uri);
        for (k, v) in headers.iter().chain(signed.iter()) {
            builder = builder.header(k.as_str(), v.as_str());
        }
        let req = builder
            .body(Full::new(Bytes::from(body)))
            .map_err(|e| TransportError::Refused(format!("{what}: {e}")))?;
        let response = self.send(req, &what, CALL_TIMEOUT, None).await?;
        Ok(RetentionAnswer { region, response })
    }
}

impl ControlPlane for HttpsPlane {
    async fn data_retention(
        &self,
        _target: Option<&str>,
    ) -> Option<Result<RetentionAnswer, TransportError>> {
        // A plain-HTTP stage address is a loopback stand-in of the tests (`check_url` allows no other): it has no Bedrock account behind it, so no
        // call leaves the machine.
        if self.base.starts_with("http://") {
            return None;
        }
        Some(
            self.aws("bedrock", "GET", "/data-retention", &[], Vec::new())
                .await,
        )
    }

    async fn put_data_retention(
        &self,
        _target: Option<&str>,
        mode: &str,
    ) -> Option<Result<RetentionAnswer, TransportError>> {
        // The same rule as the read: a plain-HTTP stage address is a loopback stand-in with no Bedrock account behind it.
        if self.base.starts_with("http://") {
            return None;
        }
        let headers = [("content-type".to_string(), "application/json".to_string())];
        let body = serde_json::json!({ "mode": mode }).to_string().into_bytes();
        Some(
            self.aws("bedrock", "PUT", "/data-retention", &headers, body)
                .await,
        )
    }

    async fn codecommit(
        &self,
        _target: Option<&str>,
        operation: &str,
        input: &serde_json::Value,
    ) -> Option<Result<Response, TransportError>> {
        // The same rule as the read of the mode: no account stands behind a loopback stand-in.
        if self.base.starts_with("http://") {
            return None;
        }
        let headers = [
            ("content-type", "application/x-amz-json-1.1".to_string()),
            ("x-amz-target", format!("CodeCommit_20150413.{operation}")),
        ]
        .map(|(k, v)| (k.to_string(), v));
        let body = input.to_string().into_bytes();
        let answer = self.aws("codecommit", "POST", "/", &headers, body).await;
        Some(answer.map(|a| a.response))
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let url = format!("{}{path}", self.base);
        let what = format!("{method} {}", redact_url(&url));
        let uri = check_url(&url)?;
        let host = uri.host().unwrap_or_default().to_string();
        // A refusal that arrives while this call sleeps can move the end of the wait, so it looks again.
        loop {
            let busy = *self.busy();
            let Some(until) = busy.filter(|until| *until > Instant::now()) else {
                break;
            };
            tokio::time::sleep_until(until).await;
        }
        let signed = self.signer.sign(method, &url, headers, &body).await?;
        let mut builder = http::Request::builder().method(method).uri(uri);
        for (k, v) in headers.iter().chain(signed.iter()) {
            builder = builder.header(k.as_str(), v.as_str());
        }
        let req = builder
            .body(Full::new(Bytes::from(body)))
            .map_err(|e| TransportError::Refused(format!("{what}: {e}")))?;
        let answer = self.send(req, &what, CALL_TIMEOUT, Some(&host)).await?;
        // Every answer of the control plane says which backend sent it (the tag on each screen reads it); a presigned fetch below is S3's.
        crate::version::note_answer(answer.status, &answer.headers);
        if let Some(wait) = busy_for(&answer, self.share) {
            let mut busy = self.busy();
            *busy = (*busy).max(Some(Instant::now() + wait));
        }
        Ok(answer)
    }

    async fn fetch(
        &self,
        url: &str,
        range: Option<(u64, u64)>,
        if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        let what = format!("GET {}", redact_url(url));
        let uri = check_url(url)?;
        let mut builder = http::Request::builder().method("GET").uri(uri);
        if let Some((start, end)) = range {
            builder = builder.header("range", format!("bytes={start}-{end}"));
        }
        if let Some(etag) = if_match {
            builder = builder.header("if-match", etag);
        }
        let req = builder
            .body(Full::new(Bytes::new()))
            .map_err(|e| TransportError::Refused(format!("{what}: {e}")))?;
        self.send(req, &what, FETCH_TIMEOUT, None).await
    }

    async fn put_file(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        path: &Path,
    ) -> Result<Response, TransportError> {
        let what = format!("PUT {}", redact_url(url));
        let uri = check_url(url)?;
        let refused = |e: std::io::Error| {
            TransportError::Refused(format!("{what}: {}: {}", path.display(), e.kind()))
        };
        let file = tokio::fs::File::open(path).await.map_err(refused)?;
        let len = file.metadata().await.map_err(refused)?.len();
        let mut builder = http::Request::builder().method("PUT").uri(uri);
        for (k, v) in headers {
            builder = builder.header(k.as_str(), v.as_str());
        }
        let req = builder
            .body(FileBody::new(file, len))
            .map_err(|e| TransportError::Refused(format!("{what}: {e}")))?;
        // The time a PUT may take grows with its length, at the rate a download is held to: one FETCH_TIMEOUT for each 16 MiB.
        let pieces = u32::try_from(len.div_ceil(16 << 20).max(1)).unwrap_or(u32::MAX);
        exchange(
            &self.upload_client,
            req,
            &what,
            FETCH_TIMEOUT.saturating_mul(pieces),
            None,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn i1548_only_a_refusal_with_a_wait_makes_a_wait_and_never_more_than_two_minutes() {
        let of = |status, wait: Option<&str>, share| {
            let r = Response {
                status,
                headers: wait
                    .map(|w| ("retry-after".into(), w.into()))
                    .into_iter()
                    .collect(),
                body: Vec::new(),
            };
            busy_for(&r, share).map(|w| w.as_secs())
        };
        for (status, wait) in [
            (200, Some("5")),
            (409, Some("120")),
            (503, None),
            (503, Some("soon")),
        ] {
            assert_eq!(of(status, wait, 1.0), None, "{status} {wait:?}");
        }
        for status in [429, 503] {
            assert_eq!(of(status, Some("5"), 0.0), Some(5), "{status}");
            assert_eq!(of(status, Some("5"), 1.0), Some(10), "{status}");
        }
        assert_eq!(of(503, Some("18446744073709551615"), 1.0), Some(120));
    }
}
