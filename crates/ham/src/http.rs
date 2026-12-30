//! The transport seam: what `ham` needs from the control plane and the object store. The live
//! implementation is [`crate::https::HttpsPlane`]; tests put a local API behind the same trait.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::Path;
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    /// Lowercase header names.
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

/// Transport failures. Messages name the host and path only: never a query (a presigned URL's
/// query holds a session token), a request body or a credential.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TransportError {
    /// The connection failed or dropped before a whole answer arrived.
    #[error("network: {0}")]
    Network(String),
    /// The host of the stage address (`api_endpoint`) did not resolve: a DNS failure on connect. The text holds the host; it says the stage may have
    /// been removed or replaced and names the two ways forward, `./setup.sh --status` for the current endpoint and `ham config set api_endpoint <url>`.
    /// Only a call to the stage ends here. A failed lookup of a presigned object URL stays [`TransportError::Network`]: that host is the object
    /// store's, not the stage's. Every other connect failure (refused, a handshake that ends) keeps the `network:` words as well.
    /// Issue 1459: these are the words of one try. A call that tried two or more times and failed every lookup ends in
    /// [`TransportError::UnresolvedAfter`], which counts them.
    #[error(
        "the stage address does not resolve ({0}). The stage may have been removed or replaced. Run `./setup.sh --status` to see the current endpoint, or `ham config set api_endpoint <url>` to set it."
    )]
    Unresolved(String),
    /// Issue 1459: a call in which two or more tries, the last one included, failed their lookup of the stage address (an earlier try may have
    /// been answered): the host, how many lookups failed and the time from the first try to the end of the last one. The same hint as [`TransportError::Unresolved`], so no one reads a resolver that missed
    /// for a while as one miss.
    #[error(
        "the stage address does not resolve ({host}): {lookups} lookups failed over {} s. The stage may have been removed or replaced. Run `./setup.sh --status` to see the current endpoint, or `ham config set api_endpoint <url>` to set it.",
        tenths(*over)
    )]
    UnresolvedAfter {
        host: String,
        lookups: u32,
        over: Duration,
    },
    #[error("timed out: {0}")]
    Timeout(String),
    /// A URL or endpoint `ham` will not call.
    #[error("{0}")]
    Refused(String),
    #[error("AWS credentials: {0}")]
    Credentials(String),
    #[error("SigV4 signing: {0}")]
    Sign(String),
    /// A refusal the client makes itself, before or instead of a call to one of several backends. It never goes to the network and is
    /// never retried.
    #[error("{0}")]
    Local(ham_core::backends::Local),
}

impl TransportError {
    /// Network drops, timeouts and a lookup that failed may succeed on a retry (a resolver can fail once and answer at the next try); the other
    /// kinds cannot. The counted lookups of [`TransportError::UnresolvedAfter`] are a failed lookup to every outer loop too.
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            TransportError::Network(_)
                | TransportError::Unresolved(_)
                | TransportError::UnresolvedAfter { .. }
                | TransportError::Timeout(_)
        )
    }
}

/// A time in seconds with one decimal (`120.0`, `7.5`), rounded to the nearest tenth.
fn tenths(d: Duration) -> String {
    let t = (d.as_millis() + 50) / 100;
    format!("{}.{}", t / 10, t % 10)
}

/// The answer of the Bedrock control plane to the read of the account's data retention mode, and the Region it was asked in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetentionAnswer {
    pub region: String,
    pub response: Response,
}

pub trait ControlPlane: Send + Sync + 'static {
    /// One SigV4-signed `/v1` call: `path` starts with `/v1/` and may carry a query; `headers`
    /// use lowercase names and are signed.
    fn call(
        &self,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> impl Future<Output = Result<Response, TransportError>> + Send;

    /// An unsigned GET of a presigned object URL: whole, or one inclusive byte range, optionally
    /// only while the object's ETag equals `if_match`.
    fn fetch(
        &self,
        url: &str,
        range: Option<(u64, u64)>,
        if_match: Option<&str>,
    ) -> impl Future<Output = Result<Response, TransportError>> + Send;

    /// An unsigned PUT of the file at `path` to a presigned object URL (issue 1146), with exactly `headers` (the signed ones the stage named) and
    /// the file's bytes streamed from the disk as the body. A plane with no network of its own (a stand-in of the tests) refuses it.
    fn put_file(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        path: &Path,
    ) -> impl Future<Output = Result<Response, TransportError>> + Send {
        let _ = (url, headers, path);
        async {
            Err(TransportError::Refused(
                "this transport cannot upload a file".into(),
            ))
        }
    }

    /// [`ControlPlane::call`] aimed at one backend by its alias. A plane with one backend ignores the alias; the set of backends
    /// (`crate::backends::Backends`) sends the call to that backend and to no other.
    fn call_on(
        &self,
        target: Option<&str>,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> impl Future<Output = Result<Response, TransportError>> + Send {
        let _ = target;
        self.call(method, path, headers, body)
    }

    /// The account's Bedrock data retention mode in the stage's Region, read with the caller's own credentials: `GET /data-retention` on the Bedrock
    /// control plane, signed for `bedrock`. `ham doctor` shows it, and the start of a run on a model that needs AWS data review reads it. `None` for a
    /// plane with no credentials of its own (a stand-in), which adds no line and is never changed. `target` names the backend; the set of backends
    /// refuses a read that names none when it holds several, so no account is picked by its place in the file.
    fn data_retention(
        &self,
        target: Option<&str>,
    ) -> impl Future<Output = Option<Result<RetentionAnswer, TransportError>>> + Send {
        let _ = target;
        async { None }
    }

    /// The switch of the account's Bedrock data retention mode in the stage's Region to `mode`, with the caller's own credentials: `PUT
    /// /data-retention` on the Bedrock control plane with `{"mode": mode}`, signed for `bedrock`. Only `crate::sharing` calls it, for a run
    /// whose user agreed to AWS data review. `None` for a plane with no credentials of its own (a stand-in). `target` names the backend, as for the read.
    fn put_data_retention(
        &self,
        target: Option<&str>,
        mode: &str,
    ) -> impl Future<Output = Option<Result<RetentionAnswer, TransportError>>> + Send {
        let _ = (target, mode);
        async { None }
    }

    /// Issue 1544: one CodeCommit operation in the stage's account and Region with the caller's own credentials (`crate::pull_requests`).
    /// `None` for a plane with no credentials of its own (a stand-in). `target` names the backend, as for the read of the mode.
    fn codecommit(
        &self,
        target: Option<&str>,
        operation: &str,
        input: &serde_json::Value,
    ) -> impl Future<Output = Option<Result<Response, TransportError>>> + Send {
        let _ = (target, operation, input);
        async { None }
    }

    /// The backend a start goes to: the one `target` names, else the one that holds the runs of `source` (the run a follow-up, a resume or
    /// a retry continues, and the run a held start waits for, issue 1268), else the default one. `Ok(None)` for a plane with one backend, which is never aimed. The set of backends refuses a start that
    /// names another backend than the one that holds those runs, a run no backend holds, and a new run with no backend chosen: the check of
    /// AWS data review asks this first, so the account it reads and switches is the one the run starts in.
    fn start_backend(
        &self,
        target: Option<&str>,
        source: ham_core::backends::Followed<'_>,
    ) -> impl Future<Output = Result<Option<String>, TransportError>> + Send {
        let _ = (target, source);
        async { Ok(None) }
    }

    /// The backends and how each answered last; `None` for a plane with one backend, so no screen shows a banner, a column or a count for it.
    fn backend_view(&self) -> Option<ham_core::backends::BackendView> {
        None
    }

    /// Each backend of the client with whether its config declares it safe for customer content, for one backend as well as for several;
    /// empty for a plane that knows no declaration.
    fn declared_safe(&self) -> Vec<(String, bool)> {
        Vec::new()
    }

    /// The backend a run is in, once the client has seen the run.
    fn backend_of(&self, run_id: &str) -> Option<String> {
        let _ = run_id;
        None
    }

    /// Issue 1302: the backend field of a run in a line about it: [`ControlPlane::backend_of`], or, for a run of one stage reached under
    /// several aliases, every alias of that stage in config order joined by `,` (`work,spare`), as `ham runs` names it.
    fn backend_field(&self, run_id: &str) -> Option<String> {
        self.backend_of(run_id)
    }

    /// Makes the backends that were left alone after a failure (a lapsed login, a backend that was down) tried again at the next call.
    fn retry_down(&self) {}

    /// True while a read on a timer leaves this backend alone because its login has lapsed.
    fn paused(&self, alias: &str) -> bool {
        let _ = alias;
        false
    }

    /// Records that a read of this backend ran out of time.
    fn note_slow(&self, alias: &str) {
        let _ = alias;
    }

    /// Records whether the rows shown for this backend are the ones of an earlier read.
    fn set_stale(&self, alias: &str, stale: bool) {
        let _ = (alias, stale);
    }
}

/// `scheme://authority/path` of a URL, without its query or fragment, for messages.
pub fn redact_url(url: &str) -> String {
    let cut = url.find(['?', '#']).unwrap_or(url.len());
    url[..cut].to_string()
}
