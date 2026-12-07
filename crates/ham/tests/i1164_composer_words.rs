//! Issue 1164: the words the terminal app's composer and a follow-up show for a start the stage refused because it has not allowed the run's
//! repository (`ham::api::repo_not_allowed`, `ham::api::start_failure_for`), against the fake stage. The command line's start line is in
//! `i1164_refused_start.rs`; this file names client symbols of its own, so it lives apart and the command-line tests compile against a client
//! without them.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use support::{Fake, REGION};

const REPO: &str = "cc:hamh-e2e-hamh";
const SENTENCE: &str = "refused: cc:hamh-e2e-hamh is not on the allowlist of this stage; an operator allows it with `ham-admin repos allow cc:hamh-e2e-hamh`";
/// A model this client lists as selectable, by its full id.
const MODEL: &str = "us.openai.gpt-6.1-sol";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1164_the_composer_and_a_follow_up_show_the_stages_sentence_alone_and_the_start_is_sent_once()
 {
    let fake = Fake::start_with(false).await;
    let api = ham::api::Api::new(std::sync::Arc::new(
        ham::https::HttpsPlane::new(
            &fake.endpoint,
            ham::sigv4::Signer::new(REGION, support::creds()),
        )
        .unwrap(),
    ));
    let req: harness_protocol::api::v1::StartDirectRunRequest = serde_json::from_value(
        serde_json::json!({"prompt": "Build the backlog item", "target": {"mode": "repo", "repo": REPO}, "model": MODEL}),
    )
    .unwrap();
    let e = api.start_direct_run(&req, "k-composer").await.unwrap_err();
    assert_eq!(e.status(), Some(422), "{e}");
    assert!(!e.is_retryable(), "a refusal is shown at once, not retried");
    let sentence = SENTENCE;
    assert_eq!(ham::api::repo_not_allowed(&e).as_deref(), Some(sentence));
    assert_eq!(ham::api::start_failure_for(&e, &req), sentence);
    assert_eq!(fake.mem.posts("/v1/direct/runs").len(), 1, "one POST");
    assert!(
        fake.mem.inner.lock().unwrap().runs.is_empty(),
        "no run record"
    );
}
