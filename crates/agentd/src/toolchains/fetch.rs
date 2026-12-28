//! The unsigned GETs of the toolchain store (issue 1188). The stage's bucket answers the worker through its S3 gateway endpoint without
//! credentials: no signature, no session token and no cookie is ever sent, and a redirect is an answer, never followed. Only `https`, or
//! `http` to 127.0.0.1 (tests), is reached. A connection has 10 s to open; a transfer that moves no byte for the no-progress limit ends.
//! A record's body is read up to 16 KiB, an archive's up to the bytes its record names. A transport failure, a 429 and a 5xx are tried
//! again up to 3 tries with a doubling pause; a 403, a 404 and any other status are answered at once.

use bytes::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper_rustls::HttpsConnector;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::Duration;
use tokio::io::AsyncWriteExt;

/// How long a connection may take to open.
pub const CONNECT: Duration = Duration::from_secs(10);
/// The tries of one GET.
pub const TRIES: u32 = 3;
/// The pause after the first failed try; it doubles.
pub const FIRST_PAUSE: Duration = Duration::from_millis(500);

/// Why a GET gave no body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GetError {
    /// The store answered with this status (after the tries, for a 429 or a 5xx).
    Status(u16),
    /// No answer: the words of the transport.
    Transport(String),
    /// No byte moved for this many seconds.
    Stalled(u64),
    /// The body is longer than the limit.
    TooLong(u64),
    /// The URL is not one this client reaches.
    Url(String),
    /// The downloaded file could not be written.
    File(String),
}

/// The client: plain hyper with no cookie store, no redirect policy and no credential provider.
pub struct Store {
    client: Client<HttpsConnector<HttpConnector>, Empty<Bytes>>,
    stall: Duration,
    pause: Duration,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("toolchains::fetch::Store")
            .finish_non_exhaustive()
    }
}

/// Whether `url` may be reached: `https://<host>/...`, or `http://127.0.0.1[:port]/...`. An authority with a user part (`user@host`) is
/// refused: it is a credential in the URL, and the connection goes to the host after the `@`, whatever stands before it. A URL that holds
/// `?` or `#` is refused too: the module appends `/archives/<sha256>...` to the store's text, and after a query or a fragment that is no
/// longer the request's path.
pub fn allowed(url: &str) -> bool {
    if url.contains(['?', '#']) {
        return false;
    }
    let authority = |rest: &str| rest.split(['/', '?', '#']).next().unwrap_or("").to_string();
    if let Some(rest) = url.strip_prefix("https://") {
        let host = authority(rest);
        return !host.is_empty() && !host.contains('@');
    }
    url.strip_prefix("http://").is_some_and(|rest| {
        let host = authority(rest);
        let name = host.rsplit_once(':').map_or(host.as_str(), |(h, _)| h);
        !host.contains('@') && name == "127.0.0.1"
    })
}

impl Store {
    pub fn new(stall: Duration) -> Self {
        // The worker's one connector, with the store's limit to open a connection.
        Self {
            client: crate::http::unsigned_client(CONNECT),
            stall,
            pause: FIRST_PAUSE,
        }
    }

    /// One try: the status, and the body for a 200 (written to `sink`, at most `limit` bytes).
    async fn once(&self, url: &str, limit: u64, sink: &mut Sink<'_>) -> Result<u16, GetError> {
        let req = http::Request::get(url)
            .header("user-agent", "agentd-toolchains")
            .body(Empty::<Bytes>::new())
            .map_err(|_| GetError::Url(url.to_string()))?;
        let resp = tokio::time::timeout(self.stall + CONNECT, self.client.request(req))
            .await
            .map_err(|_| GetError::Stalled(self.stall.as_secs()))?
            .map_err(|e| GetError::Transport(e.to_string()))?;
        let status = resp.status().as_u16();
        if status != 200 {
            return Ok(status);
        }
        if let Some(n) = resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            && n > limit
        {
            return Err(GetError::TooLong(limit));
        }
        let mut body = resp.into_body();
        let mut got = 0u64;
        loop {
            let frame = match tokio::time::timeout(self.stall, body.frame()).await {
                Err(_) => return Err(GetError::Stalled(self.stall.as_secs())),
                Ok(None) => break,
                Ok(Some(Err(e))) => return Err(GetError::Transport(e.to_string())),
                Ok(Some(Ok(f))) => f,
            };
            if let Ok(data) = frame.into_data() {
                got = got.saturating_add(data.len() as u64);
                if got > limit {
                    return Err(GetError::TooLong(limit));
                }
                sink.take(&data).await?;
            }
        }
        Ok(200)
    }

    /// A GET with the tries of the contract. `Ok` only for a 200 whose body arrived whole.
    async fn get(&self, url: &str, limit: u64, sink: &mut Sink<'_>) -> Result<(), GetError> {
        if !allowed(url) {
            return Err(GetError::Url(url.to_string()));
        }
        let mut pause = self.pause;
        let mut last = GetError::Transport("no try was made".into());
        for n in 1..=TRIES {
            sink.reset().await?;
            let again = match self.once(url, limit, sink).await {
                Ok(200) => return Ok(()),
                Ok(s) if harness_core::throttle::later_status(s) => {
                    last = GetError::Status(s);
                    true
                }
                Ok(s) => return Err(GetError::Status(s)),
                Err(e @ GetError::Transport(_)) => {
                    last = e;
                    true
                }
                Err(e) => return Err(e),
            };
            if again && n < TRIES {
                tokio::time::sleep(pause).await;
                pause = pause.saturating_mul(2);
            }
        }
        Err(last)
    }

    /// The body of `url`, at most `limit` bytes, in memory (a record).
    pub async fn get_small(&self, url: &str, limit: u64) -> Result<Vec<u8>, GetError> {
        let mut sink = Sink::Memory(Vec::new());
        self.get(url, limit, &mut sink).await?;
        match sink {
            Sink::Memory(v) => Ok(v),
            Sink::File { .. } => Ok(Vec::new()),
        }
    }

    /// The body of `url` (an archive of `limit` bytes) written to the new file `dest`, hashed as it arrives: its size and SHA-256.
    pub async fn get_file(
        &self,
        url: &str,
        limit: u64,
        dest: &Path,
    ) -> Result<(u64, String), GetError> {
        let mut sink = Sink::File {
            path: dest,
            file: None,
            hash: Box::new(Sha256::new()),
            bytes: 0,
        };
        self.get(url, limit, &mut sink).await?;
        match sink {
            Sink::File {
                file, hash, bytes, ..
            } => {
                if let Some(mut f) = file {
                    f.flush().await.map_err(|e| GetError::File(e.to_string()))?;
                    f.sync_all()
                        .await
                        .map_err(|e| GetError::File(e.to_string()))?;
                }
                let hex: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
                Ok((bytes, hex))
            }
            Sink::Memory(_) => Err(GetError::File("no file".into())),
        }
    }
}

/// Where a body goes.
enum Sink<'a> {
    Memory(Vec<u8>),
    File {
        path: &'a Path,
        file: Option<tokio::fs::File>,
        hash: Box<Sha256>,
        bytes: u64,
    },
}

impl Sink<'_> {
    /// Back to empty before a try: a file of an earlier try is removed.
    async fn reset(&mut self) -> Result<(), GetError> {
        match self {
            Sink::Memory(v) => v.clear(),
            Sink::File {
                path,
                file,
                hash,
                bytes,
                ..
            } => {
                *file = None;
                **hash = Sha256::new();
                *bytes = 0;
                let _ = tokio::fs::remove_file(*path).await;
            }
        }
        Ok(())
    }

    async fn take(&mut self, data: &[u8]) -> Result<(), GetError> {
        match self {
            Sink::Memory(v) => v.extend_from_slice(data),
            Sink::File {
                path,
                file,
                hash,
                bytes,
            } => {
                if file.is_none() {
                    let f = tokio::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .custom_flags(libc::O_NOFOLLOW)
                        .open(*path)
                        .await
                        .map_err(|e| GetError::File(e.to_string()))?;
                    *file = Some(f);
                }
                if let Some(f) = file.as_mut() {
                    f.write_all(data)
                        .await
                        .map_err(|e| GetError::File(e.to_string()))?;
                }
                hash.update(data);
                *bytes += data.len() as u64;
            }
        }
        Ok(())
    }
}
