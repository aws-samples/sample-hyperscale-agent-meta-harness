//! Issue 864 (point R1) in control-api: the plain snapshot route and a chosen read-back copy whose object was written over.
//!
//! The Run item names the copy the service chose (`recoveredCopy`) with the S3 version its read checked. When another version is
//! current at the key now, the plain route treats the copy like a gone object: it answers with the newest saved copy, which is what
//! the blocked reason of such a run names (`ham pull <runId> --snapshot`). `?readBack=<n>` (`ham pull --read-back <n>`) keeps its
//! answer: the object that is at the key now, whatever the service chose.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, World, post, run_item, version_of};
use control_api::handler::DOWNLOAD_URL_TTL;
use ham_core::snapshot::SNAPSHOT_REF;
use harness_protocol::direct::s3 as keys;
use harness_protocol::store::RecoveredCopyRef;
use serde_json::{Value, json};

const RUN: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X3Y";
/// The commit of the copy session 1 saved.
const SAVED: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
/// The commit of the files the service read back from the storage of session 1 and chose.
const READ_BACK: &str = "3333333333333333333333333333333333333333";
/// The commit of an object another writer put at the read-back key after the read's check.
const OTHER: &str = "7777777777777777777777777777777777777777";
const BASE: &str = "1111111111111111111111111111111111111111";

fn path() -> String {
    format!("/v1/runs/{RUN}/snapshot/download-url")
}

/// A bundle that holds the whole history, as agentd writes it.
fn bundle(head: &str) -> Vec<u8> {
    format!("# v2 git bundle\n{head} {SNAPSHOT_REF}\n\nPACK-{head}").into_bytes()
}

fn record(head: &str) -> Vec<u8> {
    json!({"schemaVersion": 1, "headSha": head, "baseSha": BASE, "at": "2026-11-16T14:02:51Z", "count": 3})
        .to_string()
        .into_bytes()
}

fn read_back_key(n: u32) -> String {
    keys::recovery_bundle_key(RUN, n)
}

/// A run of `ME` in `status` that ended on session 1. Session 1 saved a copy at `SAVED` (when `saved`) and was lost; the service read
/// its storage back into a copy at `READ_BACK` and chose it, and the Run item names the version of that object (this world's version of
/// a body is [`version_of`] its bytes).
fn world(status: &str, saved: bool) -> World {
    let w = World::new();
    let mut run = run_item(
        RUN,
        ME,
        status,
        "2026-11-16T14:00:00Z",
        json!({"mode": "s3-only"}),
    );
    run.slice = Some(1);
    run.recovered_copy = Some(Box::new(RecoveredCopyRef {
        session: 1,
        key: read_back_key(1),
        version_id: Some(version_of(&bundle(READ_BACK))),
        head_sha: READ_BACK.into(),
        at: "2026-11-16T14:05:00Z".into(),
        newest_write_at: None,
        bundle_bytes: bundle(READ_BACK).len() as u64,
    }));
    w.add_run(run);
    if saved {
        w.put_object(&keys::snapshot_bundle_key_t(RUN, 1), bundle(SAVED));
        w.put_object(&keys::snapshot_json_key_t(RUN, 1), record(SAVED));
    }
    w.put_object(&read_back_key(1), bundle(READ_BACK));
    w
}

/// The answer is the saved copy of session 1, signed for its own key and version, and says nothing of a read-back copy.
fn is_the_saved_copy(w: &World, status: u16, body: &Value) {
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["headSha"], SAVED, "the saved copy: {body}");
    assert!(body.get("recovered").is_none(), "{body}");
    assert!(body.get("session").is_none(), "{body}");
    assert_eq!(body["count"], 3, "{body}");
    assert_eq!(
        w.presigned.lock().unwrap().last().cloned(),
        Some((keys::snapshot_bundle_key_t(RUN, 1), DOWNLOAD_URL_TTL)),
        "only the saved copy is signed"
    );
    assert_eq!(
        w.presigned_versions.lock().unwrap().last().cloned(),
        Some(Some(version_of(&bundle(SAVED))))
    );
}

/// Ruling 1: `recoveredCopy` names version V, the current object at the key is another version W, and a saved copy of the session
/// exists: the plain route serves the saved copy, as it does when the object is gone. The object at the key is not removed.
#[tokio::test]
async fn d864r1fixfixfix_the_plain_route_serves_the_saved_copy_when_the_chosen_copy_was_written_over()
 {
    for status in ["blocked", "complete", "active"] {
        // TRIGGER PRESENT: while V is current, the plain route answers with the chosen copy.
        let w = world(status, true);
        let (code, body, _) = post(&w, ME, &path(), &[], "").await;
        assert_eq!(code, 200, "{status}: {body}");
        assert_eq!(body["headSha"], READ_BACK, "{status}: {body}");
        assert_eq!(body["recovered"], true, "{status}: {body}");

        // Another object, of another commit, is current at the key now: the saved copy is served.
        let w = world(status, true);
        w.put_object(&read_back_key(1), bundle(OTHER));
        assert_ne!(
            version_of(&bundle(OTHER)),
            version_of(&bundle(READ_BACK)),
            "TRIGGER PRESENT: the current version is not the one the Run item names"
        );
        let (code, body, _) = post(&w, ME, &path(), &[], "").await;
        is_the_saved_copy(&w, code, &body);
        assert!(
            w.objects.lock().unwrap().contains_key(&read_back_key(1)),
            "the route removes nothing"
        );

        // The same when the object written over the copy is not even a bundle: its version is not the chosen one.
        let w = world(status, true);
        w.put_object(&read_back_key(1), b"not a bundle".to_vec());
        let (code, body, _) = post(&w, ME, &path(), &[], "").await;
        is_the_saved_copy(&w, code, &body);
    }

    // With no saved copy either, the route answers as for a run without a copy: nothing is signed.
    let w = world("blocked", false);
    w.put_object(&read_back_key(1), bundle(OTHER));
    let (code, body, _) = post(&w, ME, &path(), &[], "").await;
    assert_eq!(code, 404, "{body}");
    assert_eq!(body["code"], "no-snapshot", "{body}");
    assert!(w.presigned.lock().unwrap().is_empty());
}

/// Ruling 1: `?readBack=<n>` keeps the answer it has for the same object (the decision record `read-back-selector-answer`): the
/// object that is at the key now, signed for the version whose header was read. It is the one command that downloads that object.
/// An object at the key that is no bundle stays the 422 of an unreadable copy.
#[tokio::test]
async fn d864r1fixfixfix_the_read_back_selector_keeps_its_answer_for_a_written_over_copy() {
    let w = world("blocked", true);
    w.put_object(&read_back_key(1), bundle(OTHER));
    let (code, body, _) = post(&w, ME, &path(), &[("readBack", "1")], "").await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(body["headSha"], OTHER, "the object at the key now: {body}");
    assert_eq!(
        (body["recovered"].clone(), body["session"].clone()),
        (json!(true), json!(1))
    );
    assert_eq!(
        w.presigned_versions.lock().unwrap().clone(),
        vec![Some(version_of(&bundle(OTHER)))]
    );

    let w = world("blocked", true);
    w.put_object(&read_back_key(1), b"not a bundle".to_vec());
    let (code, body, _) = post(&w, ME, &path(), &[("readBack", "1")], "").await;
    assert_eq!(code, 422, "{body}");
    assert_eq!(body["code"], "snapshot-unreadable");
    assert!(w.presigned.lock().unwrap().is_empty());
}

/// Ruling 1: a chosen object that is gone keeps its answer: the plain route serves the saved copy, and the selector says that no
/// files were read back from that session.
#[tokio::test]
async fn d864r1fixfixfix_a_gone_chosen_copy_keeps_its_answer() {
    let w = world("blocked", true);
    w.objects.lock().unwrap().remove(&read_back_key(1));
    let (code, body, _) = post(&w, ME, &path(), &[], "").await;
    is_the_saved_copy(&w, code, &body);
    let (code, body, _) = post(&w, ME, &path(), &[("readBack", "1")], "").await;
    assert_eq!(code, 404, "{body}");
    assert_eq!(body["code"], "no-read-back");
}

/// Ruling 2 of the fourth review: the Run item stores no version of the chosen copy, and the object at its key now names another
/// commit. The plain route treats it as gone and serves the saved copy; `?readBack=<n>` of that session answers 422 for the commit it
/// does not expect, and nothing is signed or removed. Without a saved copy the plain route has nothing to serve.
#[tokio::test]
async fn d864r1fixfixfixfix_a_chosen_copy_of_another_commit_with_no_version_is_treated_as_gone() {
    let unversioned = |saved: bool| {
        let w = world("blocked", saved);
        w.runs
            .lock()
            .unwrap()
            .get_mut(RUN)
            .unwrap()
            .recovered_copy
            .as_mut()
            .unwrap()
            .version_id = None;
        w.put_object(&read_back_key(1), bundle(OTHER));
        w
    };
    let w = unversioned(true);
    let (code, body, _) = post(&w, ME, &path(), &[], "").await;
    is_the_saved_copy(&w, code, &body);

    let w = unversioned(true);
    let (code, body, logs) = post(&w, ME, &path(), &[("readBack", "1")], "").await;
    assert_eq!(code, 422, "{body}");
    assert_eq!(body["code"], "snapshot-unreadable");
    assert!(w.presigned.lock().unwrap().is_empty());
    assert!(
        logs.iter().any(|l| l.contains("another commit")),
        "{logs:?}"
    );
    assert!(w.objects.lock().unwrap().contains_key(&read_back_key(1)));

    let w = unversioned(false);
    let (code, body, _) = post(&w, ME, &path(), &[], "").await;
    assert_eq!(
        (code, body["code"].clone()),
        (404, json!("no-snapshot")),
        "{body}"
    );
}

/// Review of the fourth follow-up: the Run item stores no version of the chosen copy, and the object at its key is no bundle at all.
/// It is not the chosen copy either: the plain route serves the saved copy, and `?readBack=1` keeps the 422 of an unreadable object.
#[tokio::test]
async fn d864r1fixfixfixfix_a_chosen_copy_that_is_no_bundle_with_no_version_is_treated_as_gone() {
    let unversioned = || {
        let w = world("blocked", true);
        w.runs
            .lock()
            .unwrap()
            .get_mut(RUN)
            .unwrap()
            .recovered_copy
            .as_mut()
            .unwrap()
            .version_id = None;
        w.put_object(&read_back_key(1), b"not a bundle".to_vec());
        w
    };
    let w = unversioned();
    let (code, body, _) = post(&w, ME, &path(), &[], "").await;
    is_the_saved_copy(&w, code, &body);
    let w = unversioned();
    let (code, body, _) = post(&w, ME, &path(), &[("readBack", "1")], "").await;
    assert_eq!(code, 422, "{body}");
    assert_eq!(body["code"], "snapshot-unreadable");
    assert!(w.presigned.lock().unwrap().is_empty());
}
