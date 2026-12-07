//! Prompt help: the client makes ONE attempt. A person waits for the answer, so a call that the stage answers with a 5xx is not
//! sent again, although the client's other calls are sent again (`Api::retried`).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::tui::{HelpAnswer, help_answer};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use support::{Fake, HelpScript, REGION, creds};

const PROMPT: &str = "fix the flaky login test";
const CLEARER: &str = "Find out why the login test fails some of the time and fix the cause. Keep what the test checks.";
const ROUTE: &str = "/v1/prompt-help";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b668_the_client_asks_the_stage_once_also_when_the_answer_is_a_503() {
    let fake = Fake::start_with(true).await;
    fake.mem.inner.lock().unwrap().help = HelpScript::Suggest(CLEARER.into());
    fake.faults.prompt_help_503.store(1, Ordering::SeqCst);
    // A client that sends its other calls up to three times.
    let a = Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 3,
        base: Duration::from_millis(10),
    });

    let e = match a.prompt_help(PROMPT).await {
        Err(e) => e,
        Ok(answer) => panic!(
            "the call was sent again and answered {:?} {:?}",
            answer.state, answer.suggestion
        ),
    };
    assert_eq!(e.status(), Some(503));
    assert_eq!(fake.mem.posts(ROUTE).len(), 1, "one attempt");
    assert!(
        fake.mem.inner.lock().unwrap().help_asked.is_empty(),
        "the helper was not reached"
    );
    // The form reads it as a failure: the run starts with the typed text and the line says so.
    assert_eq!(help_answer(Err(e)), HelpAnswer::Failed);

    // TRIGGER PRESENT: the stage answered one 503 only, so a second attempt would have brought the suggestion.
    let again = a.prompt_help(PROMPT).await.unwrap();
    assert_eq!(again.suggestion.as_deref(), Some(CLEARER));
    assert_eq!(fake.mem.posts(ROUTE).len(), 2);
}
