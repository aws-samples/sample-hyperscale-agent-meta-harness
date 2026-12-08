//! Issue 605: a conflict on the bundle or on `summary.json` is said once in the turn's error. The end sequence classifies the run with
//! `classify::upload_conflict`, whose detail already holds the sentence "the object <object> already existed before agentd wrote it";
//! the upload error said it a second time, and `turn-complete.error`, the invocation's answer and `summary.json` carried both. The test
//! report's conflict was said once already (`direct_report.rs`); these tests hold the same for the bundle and the summary, for a
//! foreign object agentd wrote over and for one it could not write over.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::classify::upload_conflict_text;
use agentd::direct::{BUNDLE_OBJECT, SUMMARY_OBJECT};
use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::{DirectOutcome, DirectSummary, s3 as keys};
use harness_protocol::runtime::TurnOutcome;

/// What the run said about a conflict on `object`: the error of turn-complete, of the invocation's answer and of the summary agentd
/// stored, each with the conflict's sentence exactly once.
fn said_once(object: &str, complete: &str, answer: Option<&str>, summary: Option<&str>) {
    let sentence = upload_conflict_text(object);
    for (what, error) in [
        ("turn-complete.error", Some(complete)),
        ("the invocation's error", answer),
        ("summary.json error", summary),
    ] {
        let error = error.unwrap_or_else(|| panic!("{what} is empty"));
        assert_eq!(
            error.matches(sentence.as_str()).count(),
            1,
            "TRIGGER PRESENT: {what} says the conflict on {object} more than once or not at all: {error}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bundle_conflict_is_said_once_in_the_turns_error() {
    let d = Direct::start(Opts::default()).await;
    d.aws.put(&keys::bundle_key(RUN), b"not a bundle".to_vec());
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Failed);
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedOther);
    let complete = d.aws.complete()[0].error.clone().unwrap();
    said_once(
        BUNDLE_OBJECT,
        &complete,
        resp.error.as_deref(),
        s.error.as_deref(),
    );
    assert_eq!(resp.error.as_deref(), Some(complete.as_str()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_summary_conflict_is_said_once_in_the_turns_error() {
    let d = Direct::start(Opts::default()).await;
    d.aws
        .put(&keys::summary_key(RUN), b"{\"forged\":true}".to_vec());
    let (_, resp) = d.invoke().await;
    d.wait_healthy().await;
    assert_eq!(resp.outcome, TurnOutcome::Failed);
    let own: DirectSummary =
        serde_json::from_slice(&d.aws.get(&keys::summary_key(RUN)).unwrap()).unwrap();
    assert_eq!(own.outcome, DirectOutcome::StoppedOther);
    let complete = d.aws.complete()[0].error.clone().unwrap();
    said_once(
        SUMMARY_OBJECT,
        &complete,
        resp.error.as_deref(),
        own.error.as_deref(),
    );
}

/// agentd could not write its own bundle over the foreign one: the error names the conflict once and says why it was not replaced.
#[tokio::test(flavor = "multi_thread")]
async fn a_bundle_conflict_that_was_not_replaced_is_said_once_with_the_reason() {
    let d = Direct::start(Opts::default()).await;
    d.aws.put(&keys::bundle_key(RUN), b"not a bundle".to_vec());
    d.aws.fail_overwrites(&keys::bundle_key(RUN), u32::MAX);
    let (_, resp) = d.invoke().await;
    let s = d.summary();
    let complete = d.aws.complete()[0].error.clone().unwrap();
    said_once(
        BUNDLE_OBJECT,
        &complete,
        resp.error.as_deref(),
        s.error.as_deref(),
    );
    assert!(complete.contains("could not be written over"), "{complete}");
}

/// agentd could not write its own summary over the foreign one: the foreign summary stays, and turn-complete and the answer say
/// the conflict once and why it was not replaced.
#[tokio::test(flavor = "multi_thread")]
async fn a_summary_conflict_that_was_not_replaced_is_said_once_with_the_reason() {
    let d = Direct::start(Opts::default()).await;
    d.aws
        .put(&keys::summary_key(RUN), b"{\"forged\":true}".to_vec());
    d.aws.fail_overwrites(&keys::summary_key(RUN), u32::MAX);
    let (_, resp) = d.invoke().await;
    d.wait_healthy().await;
    let complete = d.aws.complete()[0].error.clone().unwrap();
    let sentence = upload_conflict_text(SUMMARY_OBJECT);
    for error in [complete.as_str(), resp.error.as_deref().unwrap()] {
        assert_eq!(
            error.matches(sentence.as_str()).count(),
            1,
            "TRIGGER PRESENT: the error says the conflict on {SUMMARY_OBJECT} more than once or not at all: {error}"
        );
        assert!(error.contains("could not be written over"), "{error}");
    }
}

/// Both objects were there first: the summary's conflict is the detail and the bundle's moves to the upload error, so each object's
/// sentence is in the final error once.
#[tokio::test(flavor = "multi_thread")]
async fn a_bundle_and_a_summary_conflict_are_each_said_once() {
    let d = Direct::start(Opts::default()).await;
    d.aws.put(&keys::bundle_key(RUN), b"not a bundle".to_vec());
    d.aws
        .put(&keys::summary_key(RUN), b"{\"forged\":true}".to_vec());
    let (_, resp) = d.invoke().await;
    d.wait_healthy().await;
    let own: DirectSummary =
        serde_json::from_slice(&d.aws.get(&keys::summary_key(RUN)).unwrap()).unwrap();
    let complete = d.aws.complete()[0].error.clone().unwrap();
    for object in [BUNDLE_OBJECT, SUMMARY_OBJECT] {
        said_once(
            object,
            &complete,
            resp.error.as_deref(),
            own.error.as_deref(),
        );
    }
    assert_eq!(d.aws.progress("upload-conflict").len(), 2);
}
