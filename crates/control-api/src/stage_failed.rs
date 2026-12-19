//! Protocol 1.90.0 (issue 1393): the on-failure destination of the repo-gateway's asynchronous invoke. control-api starts the stage of a message's
//! branch with an `Event` invoke of the gateway; when the gateway runs out of tries (an error, a time out, an out-of-memory) Lambda sends this
//! function the record of the invocation. control-api writes the failure text at the message's bundle key (only where no object is), the object
//! agentd reads, and moves the stored stage of the message from pending to failed with the error. agentd then delivers
//! the message's text with one sentence that names it (from the object, or from the stage of its claim), and `ham say`, `ham messages` and the messages view
//! show the failure instead of a stage that stays pending for good.
//!
//! The record is no API Gateway event: `lambda_http` hands it over as a pass-through request whose body is the record's JSON. Only a record whose
//! function ran `stage-message-branch` for a run and a message with valid ids is acted on; any other record changes nothing and is answered, so
//! Lambda does not try it again. A table that does not answer is the invocation's error, so Lambda tries the destination again.

use crate::handler::{Blobs, Deps, Execution, Store};
use lambda_http::request::RequestContext;
use lambda_http::{Body, Error, Request, RequestExt, Response};

/// What the record says of the gateway's last try, in one line: Lambda's condition and the function's error message.
pub fn reason_of(record: &serde_json::Value) -> String {
    let condition = record
        .pointer("/requestContext/condition")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("failed");
    let message = record
        .pointer("/responsePayload/errorMessage")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("no error message");
    let line = format!("the repo-gateway could not stage it ({condition}: {message})")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    line.chars()
        .take(harness_protocol::messages::MAX_DETAIL_CHARS)
        .collect()
}

/// The run and the message a record is about, when it is the record of a `stage-message-branch` invoke with valid ids.
pub fn target_of(record: &serde_json::Value) -> Option<(String, String)> {
    let payload = record.get("requestPayload")?;
    if payload.get("operation")?.as_str()? != "stage-message-branch" {
        return None;
    }
    let run = payload.get("runId")?.as_str()?;
    let message = payload.get("messageId")?.as_str()?;
    (harness_protocol::common::is_ulid(run) && harness_protocol::common::is_ulid(message))
        .then(|| (run.to_string(), message.to_string()))
}

/// How many bytes of an object already at a message's bundle key are read to tell the failure text from a bundle: the head of the text and its
/// reason, cut to [`harness_protocol::messages::MAX_DETAIL_CHARS`] characters of up to 4 bytes each.
const FAILURE_TEXT_BYTES: u64 = 4096;

fn answer(acted: bool) -> Result<Response<Body>, Error> {
    Response::builder()
        .status(200)
        .header("content-type", "application/json")
        .body(Body::Text(serde_json::json!({"acted": acted}).to_string()))
        .map_err(Error::from)
}

/// One event of the Lambda when it is a destination record: `None` for an API Gateway request (the API's own path takes it). The answer of a
/// record that is acted on or not to be acted on is a 200; a store that cannot answer is the error of the invocation.
///
/// Only a message whose stored stage is pending is acted on. Its record first writes the failure text
/// ([`harness_protocol::messages::stage_failure_text`]) at the message's bundle key, only where no object is, and then moves the stored stage
/// to failed: agentd reads either, and the text goes out with the sentence. An object already at the key is read by its first bytes: the text
/// of an earlier delivery of the record (whose move of the stage failed) still moves the stage; the gateway's bundle is kept and the stage is
/// not moved, so agentd reads it and tells the ledger what it found. A store or a bucket that does not answer is the invocation's error before
/// the stage is moved, so Lambda tries again.
pub async fn serve<S: Store, B: Blobs, E: Execution>(
    req: &Request,
    deps: &Deps<S, B, E>,
) -> Option<Result<Response<Body>, Error>> {
    if !matches!(req.request_context_ref(), Some(RequestContext::PassThrough)) {
        return None;
    }
    let text = match req.body() {
        Body::Text(t) => t.clone(),
        Body::Binary(b) => String::from_utf8_lossy(b).into_owned(),
        _ => String::new(),
    };
    let record: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    let Some((run, message)) = target_of(&record) else {
        println!("{}", serde_json::json!({"stageFailed": "ignored"}));
        return Some(answer(false));
    };
    let reason = reason_of(&record);
    // Only a stage the ledger holds pending is acted on: a message the ledger does not know, or whose stage has its result, gets no object.
    let pending = match deps.store.message_stage(&run, &message).await {
        Ok(stage) => {
            stage.is_some_and(|s| s.state == harness_protocol::messages::FetchStageState::Pending)
        }
        Err(e) => return Some(unavailable(&run, &message, &e.to_string())),
    };
    if !pending {
        println!(
            "{}",
            serde_json::json!({"stageFailed": "unchanged", "runId": run, "messageId": message})
        );
        return Some(answer(false));
    }
    let key = harness_protocol::store::s3::message_fetch_bundle_key(&run, &message);
    let text = harness_protocol::messages::stage_failure_text(&reason);
    match deps
        .blobs
        .put_absent(&key, text.as_bytes(), "text/plain")
        .await
    {
        Ok(true) => {}
        // An object is at the key already: the gateway's bundle (its last try wrote it and then failed) or the text of an earlier delivery of
        // this record, whose move of the stage failed (Lambda tries the destination again). Its first bytes tell them apart: the failure text
        // still moves the stage below; a bundle keeps it pending, and agentd reads it and tells the ledger what it found. A read that fails
        // (the role may not read the key, the bucket does not answer) keeps the stage as it is, as a bundle does.
        Ok(false) => {
            let read = deps.blobs.read_prefix(&key, FAILURE_TEXT_BYTES).await;
            let ours = matches!(&read, Ok(Some(o)) if harness_protocol::messages::stage_object_of(&o.bytes).is_err());
            if !ours {
                let mut line =
                    serde_json::json!({"stageFailed": "kept", "runId": run, "messageId": message});
                if let Err(e) = &read {
                    line["readError"] = serde_json::Value::String(e.to_string());
                }
                println!("{line}");
                return Some(answer(false));
            }
        }
        // The error of the invocation: Lambda tries the destination again, and the stage is not moved before the text is there.
        Err(e) => return Some(unavailable(&run, &message, &e.to_string())),
    }
    Some(
        match deps.store.message_fail_stage(&run, &message, &reason).await {
            Ok(moved) => {
                println!(
                    "{}",
                    serde_json::json!({"stageFailed": if moved { "marked" } else { "unchanged" }, "runId": run, "messageId": message})
                );
                answer(moved)
            }
            Err(e) => unavailable(&run, &message, &e.to_string()),
        },
    )
}

/// A store that did not answer: logged, and the error of the invocation, so Lambda tries the destination again.
fn unavailable(run: &str, message: &str, error: &str) -> Result<Response<Body>, Error> {
    println!(
        "{}",
        serde_json::json!({"stageFailed": "unavailable", "runId": run, "messageId": message, "error": error})
    );
    Err(Error::from(error.to_string()))
}
