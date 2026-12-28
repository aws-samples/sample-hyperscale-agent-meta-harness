//! Test support for the run-session crate: in-memory ports (`fakes`) and the Step Functions walker (`asl`).
#![allow(dead_code, clippy::unwrap_used)]

pub mod agentcore_replay;
pub mod asl;
pub mod fakes;
pub mod repair;

/// A listener on a loopback port this process may connect to (issue 1535). A ham session closes a few ports to `connect` while a bind to
/// port 0 can still hand one out, and a stub there is never reached; such a port stays bound here, so the next bind gets another one.
pub async fn reachable_listener() -> tokio::net::TcpListener {
    let mut closed = Vec::new();
    loop {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        match tokio::net::TcpStream::connect(listener.local_addr().unwrap()).await {
            Ok(_) => {
                listener.accept().await.unwrap();
                return listener;
            }
            Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied, "{e}"),
        }
        closed.push(listener);
    }
}
