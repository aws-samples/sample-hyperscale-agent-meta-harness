//! `GET /v1/limits`, which `ham doctor` and the Runs screen read, says `updating: true` while a deploy holds the stage's deploy lock, the mark a
//! start reads. The member is left out when no deploy is at work and when the lock could not be read.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, World, get_logged};
use control_api::admission::STALE_AFTER_S;
use control_api::handler::{DeployLock, StoreError};
use serde_json::Value;
use std::sync::atomic::Ordering;
use std::time::Duration;

fn lock(value: &str, age_s: i64) -> Option<Result<DeployLock, StoreError>> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    Some(Ok(DeployLock {
        value: value.into(),
        written_epoch_s: Some(now.as_secs() as i64 - age_s),
    }))
}

async fn updating(
    held: Option<Result<DeployLock, StoreError>>,
    query: &[(&str, &str)],
) -> (Value, Vec<String>) {
    let w = World::new();
    *w.deploy_lock.lock().unwrap() = held;
    let (status, v, log) = get_logged(&w, ME, "/v1/limits", query).await;
    assert_eq!(status, 200, "{v}");
    (v["updating"].clone(), log)
}

#[tokio::test]
async fn i894_the_limits_answer_says_updating_while_a_deploy_holds_the_stage() {
    for query in [&[][..], &[("only", "throttled")]] {
        assert_eq!(updating(lock("holder=x", 60), query).await.0, true);
        // The update that lets new runs start is an update too.
        assert_eq!(updating(lock("starts=yes", 60), query).await.0, true);
        assert_eq!(updating(None, query).await.0, Value::Null);
    }
    assert_eq!(updating(lock("deploys=no", 60), &[]).await.0, Value::Null);
    let stale = lock("holder=x", STALE_AFTER_S as i64 + 60);
    assert_eq!(updating(stale, &[]).await.0, Value::Null);
    let failed = Some(Err(StoreError::Unavailable("slow".into())));
    let (word, log) = updating(failed, &[]).await;
    assert_eq!(word, Value::Null);
    assert!(log.iter().any(|l| l.contains("deploy lock")), "{log:?}");
}

#[tokio::test]
async fn i894_a_lock_read_that_never_answers_does_not_hold_the_limits_answer() {
    let w = World::new();
    w.lock_hangs.store(true, Ordering::SeqCst);
    let asked = get_logged(&w, ME, "/v1/limits", &[]);
    let answer = tokio::time::timeout(Duration::from_secs(30), asked).await;
    let (status, v, log) = answer.expect("the limits answer waited for the deploy lock");
    assert_eq!((status, &v["updating"]), (200, &Value::Null), "{v}");
    assert!(log.iter().any(|l| l.contains("deploy lock")), "{log:?}");
}
