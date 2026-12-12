//! Issue 1281, the review: `ham say <runId> <text> --model <id|alias>` through the compiled binary against the local `/v1`
//! API, which runs the real control-api handler and the real message ledger. The alias goes out as its full id and the stage puts the switch
//! for the admitted message; a name the model list does not know is refused before anything is sent; a refusal of the stage comes back as its
//! own sentence, with exit 1.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use harness_protocol::api::internal::PendingControl;
use home::{ham, home, new_run, text};
use support::Fake;

/// A run whose direct agent works and takes messages. The request the start stored is also where a ranged read finds it (this stand-in
/// keeps the two kinds of object apart; a stage's bucket holds one object).
async fn working(fake: &Fake, label: &str) -> String {
    let run = new_run(fake, label).await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    fake.mem.enable_messages(&run);
    let stored = fake.mem.stored_request_of(&run);
    fake.mem.put_object(
        &harness_protocol::store::s3::request_key(&run),
        serde_json::to_vec(&stored).unwrap(),
    );
    run
}

fn switches(fake: &Fake, run: &str) -> Vec<(String, String)> {
    fake.mem
        .controls_of(run)
        .into_iter()
        .filter_map(|c| match c.control {
            PendingControl::SwitchModel { message_id, model } => Some((message_id, model)),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dnew_r45bcov_say_model_sends_the_full_id_and_the_stage_puts_the_switch() {
    let fake = Fake::start().await;
    let run = working(&fake, "r45b-say-model").await;
    let h = home(&fake, "r45b-say-model");
    let o = ham(&h, &["say", &run, "Go on on Opus.", "--model", "opus"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let posts = fake.mem.posts(&format!("/v1/runs/{run}/messages"));
    assert_eq!(posts.len(), 1, "{posts:?}");
    let sw = switches(&fake, &run);
    assert_eq!(sw.len(), 1, "{sw:?}");
    assert_eq!(sw[0].1, "us.anthropic.claude-opus-5-5");
    assert!(
        text(&o.stdout).contains("waiting for Cline to finish its turn"),
        "{}",
        text(&o.stdout)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dnew_r45bcov_say_model_with_an_unknown_name_sends_nothing() {
    let fake = Fake::start().await;
    let run = working(&fake, "r45b-say-unknown").await;
    let h = home(&fake, "r45b-say-unknown");
    let o = ham(&h, &["say", &run, "go on", "--model", "no-such-model"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stderr));
    let err = text(&o.stderr);
    assert!(
        err.contains("no-such-model") && err.contains("the message was not sent"),
        "{err}"
    );
    assert!(
        fake.mem
            .posts(&format!("/v1/runs/{run}/messages"))
            .is_empty()
    );
    assert!(switches(&fake, &run).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dnew_r45bcov_say_model_shows_the_stage_sentence_of_a_model_that_is_no_route() {
    let fake = Fake::start().await;
    let run = working(&fake, "r45b-say-route").await;
    let h = home(&fake, "r45b-say-route");
    // A model of the list that is no route of a run on Sonnet (Fable runs only for a run that shares its prompts with the provider): the
    // stage refuses it in one sentence and stores nothing.
    let o = ham(&h, &["say", &run, "go on", "--model", "fable"]).await;
    let err = text(&o.stderr);
    assert_eq!(o.status.code(), Some(1), "{err}");
    assert!(
        err.contains("Model global.anthropic.claude-fable-5-2 is not one of the models this run can switch to"),
        "{err}"
    );
    assert!(switches(&fake, &run).is_empty(), "{err}");
}

/// Review of issue 1281, finding 6: while the run's turn retries after a provider failure, a `--next` message goes out with the next try
/// (issue 1233), but a message that names a model never rides that try: it waits for the turn to end and goes out as a turn of its own on
/// the model it asks for. The line `ham say` prints says so, and never that the message goes out with the next try.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dnew_r45bfixfixfix_say_model_during_a_retry_says_the_message_waits_for_the_turn_end() {
    let fake = Fake::start().await;
    let run = working(&fake, "r45b-say-model-retry").await;
    fake.mem.agent(
        &run,
        "direct",
        harness_protocol::envelope::EventType::TurnProgress,
        serde_json::json!({"turn": 1, "kind": "provider-retry", "attempt": 2, "of": 4, "class": "transient", "backoffS": 12,
               "detail": "Internal error: The operation timed out."}),
    );
    let h = home(&fake, "r45b-say-model-retry");
    let o = ham(&h, &["say", &run, "Go on on Opus.", "--model", "opus"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let line = text(&o.stdout);
    assert!(
        !line.contains("goes out with the next try"),
        "a message that names a model does not ride the next try: {line}"
    );
    assert!(
        line.trim().ends_with(&format!(
            "for run {run} is pending: waiting for Cline to finish its turn; the turn retries after a provider failure (try 2 of 4), and the message waits for the turn to end, then goes out as a turn of its own on the model it asks for"
        )),
        "{line}"
    );
}
