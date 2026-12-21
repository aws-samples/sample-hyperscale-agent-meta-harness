//! Support of the web-tool tests: a stand-in for the research module's loopback API on 127.0.0.1 that records every request and
//! answers each path from a script, and a tool server that serves the four web backends against it. No network host is ever reached.
#![allow(dead_code, clippy::unwrap_used)]

use agentd::direct::tools::backend::{ToolBackend, ToolContext};
use agentd::direct::tools::backends::web::{JobWait, Loopback, RepoDownload, WebFetch, WebSearch};
use agentd::direct::tools::server::{self, Limits, ServerHandle, Shared};
use agentd::direct::tools::stats::Counters;
use agentd::logging::MemoryLog;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Notify;

/// One scripted answer: an HTTP status and the body bytes.
#[derive(Clone, Debug)]
pub struct Answer {
    pub status: u16,
    pub body: String,
}

impl Answer {
    pub fn json(status: u16, v: &Value) -> Self {
        Self {
            status,
            body: v.to_string(),
        }
    }

    pub fn raw(status: u16, body: &str) -> Self {
        Self {
            status,
            body: body.to_string(),
        }
    }
}

#[derive(Default)]
struct Script {
    answers: HashMap<String, VecDeque<Answer>>,
    /// What each request was: (method, path, body).
    seen: Vec<(String, String, String)>,
    /// While set, a request is read and then held until the test releases it or drops the connection.
    hold: bool,
    /// Connections the stand-in has seen end without an answer (the client went away).
    dropped: usize,
}

/// A stand-in research loopback.
pub struct Stand {
    pub addr: SocketAddr,
    script: Arc<Mutex<Script>>,
    release: Arc<Notify>,
    arrived: Arc<Notify>,
}

impl Stand {
    pub async fn start() -> Self {
        let listener = super::common::reachable_tokio_listener();
        let addr = listener.local_addr().unwrap();
        let script = Arc::new(Mutex::new(Script::default()));
        let release = Arc::new(Notify::new());
        let arrived = Arc::new(Notify::new());
        let (s, r, a) = (script.clone(), release.clone(), arrived.clone());
        tokio::spawn(async move {
            loop {
                let Ok((conn, _)) = listener.accept().await else {
                    return;
                };
                let (s, r, a) = (s.clone(), r.clone(), a.clone());
                tokio::spawn(async move { serve(conn, s, r, a).await });
            }
        });
        Self {
            addr,
            script,
            release,
            arrived,
        }
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn loopback(&self) -> Loopback {
        Loopback::parse(&self.url()).unwrap()
    }

    pub fn push(&self, path: &str, a: Answer) {
        self.script
            .lock()
            .unwrap()
            .answers
            .entry(path.to_string())
            .or_default()
            .push_back(a);
    }

    pub fn hold(&self) {
        self.script.lock().unwrap().hold = true;
    }

    pub fn release(&self) {
        self.script.lock().unwrap().hold = false;
        self.release.notify_waiters();
    }

    /// Waits until a request has been read.
    pub async fn arrived(&self) {
        self.arrived.notified().await;
    }

    pub fn seen(&self) -> Vec<(String, String, String)> {
        self.script.lock().unwrap().seen.clone()
    }

    pub fn dropped(&self) -> usize {
        self.script.lock().unwrap().dropped
    }

    /// The JSON body of every request to `path`.
    pub fn bodies(&self, path: &str) -> Vec<Value> {
        self.seen()
            .into_iter()
            .filter(|(_, p, _)| p == path)
            .map(|(_, _, b)| serde_json::from_str(&b).unwrap())
            .collect()
    }
}

/// Reads one HTTP/1.1 request (head and a body of `Content-Length` bytes), records it, and writes the next scripted answer.
async fn serve(
    mut conn: tokio::net::TcpStream,
    script: Arc<Mutex<Script>>,
    release: Arc<Notify>,
    arrived: Arc<Notify>,
) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let (head_end, length) = loop {
        let Ok(n) = conn.read(&mut chunk).await else {
            return;
        };
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..at]).to_ascii_lowercase();
            let length = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            break (at + 4, length);
        }
    };
    while buf.len() < head_end + length {
        let Ok(n) = conn.read(&mut chunk).await else {
            return;
        };
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut first = head.lines().next().unwrap_or("").split(' ');
    let method = first.next().unwrap_or("").to_string();
    let path = first.next().unwrap_or("").to_string();
    let body = String::from_utf8_lossy(&buf[head_end..head_end + length]).to_string();
    let (answer, hold) = {
        let mut s = script.lock().unwrap();
        s.seen.push((method, path.clone(), body));
        let a = s.answers.get_mut(&path).and_then(VecDeque::pop_front);
        (a, s.hold)
    };
    arrived.notify_waiters();
    if hold {
        // Held until the test releases it (the flag is read again every 10 ms, so a release before this point is not missed), or until the
        // client hangs up (a read that ends).
        let mut one = [0u8; 1];
        let released = async {
            while script.lock().unwrap().hold {
                tokio::select! {
                    () = release.notified() => {}
                    () = tokio::time::sleep(Duration::from_millis(10)) => {}
                }
            }
        };
        tokio::select! {
            () = released => {}
            _ = conn.read(&mut one) => {
                script.lock().unwrap().dropped += 1;
                return;
            }
        }
    }
    let a = answer.unwrap_or_else(|| Answer::raw(599, "no scripted answer"));
    let text = format!(
        "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        a.status,
        a.body.len(),
        a.body
    );
    let _ = conn.write_all(text.as_bytes()).await;
    let _ = conn.shutdown().await;
}

/// The four web backends against `stand`.
pub fn web_backends(loopback: Loopback) -> Vec<Box<dyn ToolBackend>> {
    vec![
        Box::new(WebSearch::new(loopback)),
        Box::new(WebFetch::new(loopback)),
        Box::new(RepoDownload::new(loopback)),
        Box::new(JobWait::new(loopback)),
    ]
}

/// A tool server over `backends` with the result cap `cap`.
pub struct ToolRig {
    pub shared: Arc<Shared>,
    pub handle: Option<ServerHandle>,
    pub addr: SocketAddr,
    pub log: Arc<MemoryLog>,
}

impl ToolRig {
    pub async fn start(backends: Vec<Box<dyn ToolBackend>>, cap: usize) -> Self {
        Self::with_limits(backends, cap, Limits::default()).await
    }

    pub async fn with_limits(
        backends: Vec<Box<dyn ToolBackend>>,
        cap: usize,
        limits: Limits,
    ) -> Self {
        let work = super::common::scratch("web-tools-work");
        let log = MemoryLog::new();
        let ctx = ToolContext::for_directory(work, Counters::new());
        let shared = Shared::with_limits(backends, ctx, log.clone(), cap, limits);
        let listener = super::common::reachable_tokio_listener();
        let handle = server::start(listener, shared.clone());
        let addr = handle.addr();
        Self {
            shared,
            handle: Some(handle),
            addr,
            log,
        }
    }

    pub async fn stop(mut self) {
        if let Some(h) = self.handle.take() {
            h.stop().await;
        }
    }
}

/// A short pause, for a test that waits for something that must not happen.
pub async fn settle() {
    tokio::time::sleep(Duration::from_millis(50)).await;
}
