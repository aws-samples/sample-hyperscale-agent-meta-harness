//! Issue 1273, point 1: with two backends a run command about a run id that no backend holds keeps its 404 `not-found` (and so its exit code),
//! and its words say that every backend was asked and name them. A client with one backend prints the stage's own sentence. The compiled `ham`
//! runs against two loopback stand-in stages (`stages`), each a fresh process with no run map.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::stages;

use stages::{Spec, Stage, ham, home, one, serve, two};

const NOWHERE: &str = "01M9H00000000000000000X273";
const ASKED: &str = "no run 01M9H00000000000000000X273 on any backend (asked work and spare)";

async fn world() -> (Stage, Stage, std::path::PathBuf) {
    let work = serve(Spec {
        runs: vec!["01M9H00000000000000000W273"],
        repos: vec![],
        started: "01M9H00000000000000000W274",
    })
    .await;
    let spare = serve(Spec {
        runs: vec!["01M9H00000000000000000S273"],
        repos: vec![],
        started: "01M9H00000000000000000S274",
    })
    .await;
    let h = home("i1273", &two(&work.endpoint, &spare.endpoint));
    (work, spare, h)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1273_watch_of_a_run_no_backend_holds_names_every_backend_asked() {
    let (work, spare, h) = world().await;
    let r = ham(&h, &["watch", NOWHERE, "--once"]).await;
    assert_eq!(r.code, 1, "{}{}", r.out, r.err);
    assert!(r.err.contains(ASKED), "{}", r.err);
    assert!(
        r.err.contains("HTTP 404") && r.err.contains("(not-found)"),
        "{}",
        r.err
    );
    assert_eq!(work.run_reads(NOWHERE), 1, "{:?}", work.calls());
    assert_eq!(spare.run_reads(NOWHERE), 1, "{:?}", spare.calls());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1273_pull_of_a_run_no_backend_holds_names_every_backend_asked() {
    let (_work, _spare, h) = world().await;
    let r = ham(&h, &["pull", NOWHERE]).await;
    assert_ne!(r.code, 0, "{}{}", r.out, r.err);
    assert!(r.err.contains(ASKED), "{}", r.err);
}

/// Guard, green on the base too: one backend prints the stage's own sentence.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1273_guard_one_backend_prints_the_stages_own_sentence() {
    let only = serve(Spec {
        runs: vec![],
        repos: vec![],
        started: "01M9H00000000000000000W275",
    })
    .await;
    let h = home("i1273-one", &one(&only.endpoint));
    let r = ham(&h, &["watch", NOWHERE, "--once"]).await;
    assert_eq!(r.code, 1, "{}{}", r.out, r.err);
    assert!(
        r.err.contains("HTTP 404: no such run (not-found)"),
        "{}",
        r.err
    );
    assert!(!r.err.contains("any backend"), "{}", r.err);
}
