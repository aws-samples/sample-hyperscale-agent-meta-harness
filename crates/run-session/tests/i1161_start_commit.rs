//! Issue 1161 point 12: the run list names the commit a run started from. `start-session` records the commit the repo-gateway staged
//! (`staged.baseSha`) on the run's search item as `baseSha`, once (`if_not_exists`), so `ham runs --json` can name it beside `baseRef` for
//! every run, also one whose pull request targets `main`. The search item is derived data: a write that fails never stops the start.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use serde_json::{Value, json};
use support::fakes::*;

async fn start(mem: &Mem, staged: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged}),
    )
    .unwrap();
    handle(&mem.deps(), &op).await
}

fn seeded() -> Mem {
    let mem = Mem::default();
    mem.seed(repo_target(), "Add percent_change(a, b) with tests", MODEL);
    mem
}

#[tokio::test]
async fn i1161_start_session_records_the_staged_commit_on_the_search_item() {
    let mem = seeded();
    start(&mem, staged()).await.unwrap();
    let item = mem.search_item().expect("the start wrote the search item");
    assert_eq!(
        item.get("baseSha").map(String::as_str),
        Some(BASE),
        "{item:?}"
    );
    assert_eq!(item["runId"], RUN);
    // A second start (a retry, or the next session of the run) keeps the commit the run started from.
    let mut later = staged();
    later["baseSha"] = json!("3".repeat(40));
    let _ = start(&mem, later).await;
    assert_eq!(mem.search_item().unwrap()["baseSha"], BASE);
}

#[tokio::test]
async fn i1161_a_staged_base_that_is_no_commit_id_is_not_recorded() {
    let mem = seeded();
    let mut odd = staged();
    odd["baseSha"] = json!("not-a-commit");
    let _ = start(&mem, odd).await;
    assert!(
        mem.search_item().is_none_or(|i| !i.contains_key("baseSha")),
        "{:?}",
        mem.search_item()
    );
}

#[tokio::test]
async fn i1161_a_failed_write_of_the_search_item_does_not_stop_the_start() {
    let mem = seeded();
    mem.fail(
        "put_run_base_sha",
        RunSessionError::Unavailable("throttled".into()),
    );
    start(&mem, staged()).await.unwrap();
    assert!(mem.search_item().is_none_or(|i| !i.contains_key("baseSha")));
}
