//! The accept step of every loopback stand-in of the ham tests.
//! [`accept_retrying`] takes the next connection of a listener; after an accept error it waits [`RETRY_AFTER`] and accepts again, for as
//! long as the stand-in runs. A loop that gave up at the first error dropped its listener, so every later connection of the `ham` under test
//! was refused. The wait keeps a shortage of descriptors (`EMFILE`, `ENFILE`) from spinning a processor. `tests/i1387_ham_accept_retry.rs`
//! holds every loop of the tests to it.
#![allow(dead_code)]

use std::future::Future;
use std::time::Duration;

/// How long [`accept_retrying`] waits after an accept error before it accepts again.
pub const RETRY_AFTER: Duration = Duration::from_millis(10);

/// The next connection that `accept` gives (call it as `accept_retrying(|| listener.accept()).await`): an accept error is waited out for
/// [`RETRY_AFTER`] and the accept is made again, so the caller's loop never ends on one.
pub async fn accept_retrying<T, F, Fut>(mut accept: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = std::io::Result<T>>,
{
    loop {
        match accept().await {
            Ok(conn) => return conn,
            Err(_) => tokio::time::sleep(RETRY_AFTER).await,
        }
    }
}
