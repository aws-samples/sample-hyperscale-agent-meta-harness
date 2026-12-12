//! The loopback bind of agentd's servers for the engine: the tool server ([`crate::direct::tools`]) and the research API
//! ([`crate::direct::research`]) both bind through [`bind`] (issue 1323).
//!
//! A server binds `127.0.0.1` on its fixed port. When that port is taken it binds port 0, and the kernel picks a port of the ephemeral range.
//! The engine's sandbox closes some ports to connect ([`crate::sandbox::Policy::deny_connect`]: agentd's own listen port, the credential
//! endpoint's port and 80), and those can be in that range. The self-check of a server connects from agentd, which no sandbox confines, so
//! it cannot see such a port. [`ClosedPorts`] is the set the engine's policy closes, and the bind never hands a server a port in it.

use crate::sandbox::Policy;
use std::future::Future;
use std::sync::Arc;
use tokio::net::TcpListener;

/// The ports the engine may not connect to: the engine policy's own `deny_connect`, or a check a test gives.
#[derive(Clone)]
pub struct ClosedPorts(Arc<dyn Fn(u16) -> bool + Send + Sync>);

impl std::fmt::Debug for ClosedPorts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClosedPorts").finish_non_exhaustive()
    }
}

impl Default for ClosedPorts {
    fn default() -> Self {
        Self::none()
    }
}

impl ClosedPorts {
    /// No port is closed: an engine with no Landlock sandbox (the `uid` mode).
    pub fn none() -> Self {
        Self(Arc::new(|_| false))
    }

    /// The ports the engine's policy closes to connect.
    pub fn of_policy(policy: &Policy) -> Self {
        let ports = policy.deny_connect.clone();
        Self(Arc::new(move |p| ports.contains(&p)))
    }

    /// A check of a port (tests: a set that holds the first port the kernel gives).
    pub fn check(f: impl Fn(u16) -> bool + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }

    /// Whether either set closes `port`.
    pub fn or(self, other: ClosedPorts) -> Self {
        Self(Arc::new(move |p| (self.0)(p) || (other.0)(p)))
    }

    /// Whether the engine may not connect to `port`.
    pub fn closes(&self, port: u16) -> bool {
        (self.0)(port)
    }
}

/// How many ports the fallback asks the kernel for before it gives up: the engine's policy closes a handful of ports, so a try that hits one
/// again and again is no chance.
pub const FALLBACK_TRIES: usize = 16;

/// Binds `127.0.0.1:port` when it is free and the engine may connect to it. Otherwise, when the port is taken or `closed` closes it, binds port 0
/// and checks the port the kernel gave against `closed`: a closed port keeps its socket bound while the next port is asked for, so the kernel
/// does not hand it back, and the first open port is returned (the held sockets are dropped then). After [`FALLBACK_TRIES`] closed ports the
/// bind fails and says why. Port 0 asks for any free port at once, with the same check. `who` starts every error (`tools: <kind>`).
pub async fn bind(port: u16, closed: &ClosedPorts, who: &str) -> Result<TcpListener, String> {
    bind_with(port, closed, who, |p| TcpListener::bind(("127.0.0.1", p))).await
}

/// [`bind`] with the caller's own bind of `127.0.0.1:<port>` (`open`), so that a module whose sources pin where it listens (the research API:
/// `crates/agentd/tests/direct_research_sources.rs`) keeps that bind in its own file. The fallback is this one, for every server.
pub async fn bind_with<F, Fut>(
    port: u16,
    closed: &ClosedPorts,
    who: &str,
    open: F,
) -> Result<TcpListener, String>
where
    F: Fn(u16) -> Fut,
    Fut: Future<Output = std::io::Result<TcpListener>>,
{
    if port != 0 && !closed.closes(port) {
        match open(port).await {
            Ok(l) => return Ok(l),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {}
            Err(e) => return Err(format!("{who}: {}", e.kind())),
        }
    }
    let mut held: Vec<TcpListener> = Vec::with_capacity(FALLBACK_TRIES);
    for _ in 0..FALLBACK_TRIES {
        let l = open(0).await.map_err(|e| format!("{who}: {}", e.kind()))?;
        let got = l.local_addr().map_err(|e| format!("{who}: {}", e.kind()))?;
        if !closed.closes(got.port()) {
            return Ok(l);
        }
        held.push(l);
    }
    Err(format!(
        "{who}: every port the kernel gave ({FALLBACK_TRIES} tries) was closed to the engine"
    ))
}
