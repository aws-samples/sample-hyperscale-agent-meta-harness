//! Prompt help: `POST /v1/prompt-help`. The New run form of the terminal app sends the prompt a person typed and gets a clearer
//! wording of it from the helper model, or none, with a state word (`PromptHelpResponse`). The person reads the suggestion beside the
//! typed text and chooses which of the two starts the run; this service applies a suggestion nowhere.
//!
//! The caller is checked as for every route (`crate::handler::handle_logged` refuses a request without an IAM caller before it comes
//! here). Then, in this order:
//!
//! 1. A body over the bound of a start request ([`MAX_REQUEST_BYTES`]), a body that is no `PromptHelpRequest` and a blank prompt are a
//!    400. Nothing the caller wrote is in the answer.
//! 2. A prompt the helper is not asked about (it holds a credential shape) or cannot read whole (over
//!    `ham_core::prompthelp::HELPER_INPUT_MAX_CHARS` characters) is answered `ok` with no suggestion, with no call: such a prompt
//!    starts as typed.
//! 3. Otherwise the port is asked once ([`Execution::help_prompt`]; the AWS adapter invokes the run-session function with the fixed op
//!    `help-prompt`). Its answer is the route's answer: a suggestion only beside `ok`, and a state word the contract does not hold is
//!    `failed`. A call that fails is a 200 with `failed`, so the client starts the run as typed and says so in one line.
//!
//! The route reads and writes no item and no object. Its one diagnostic line, written only when the call failed, holds a fixed reason
//! word and never a word of the prompt, of a suggestion or of the failed call's own text.

use crate::body::parse_body;
use crate::handler::{Blobs, Deps, Execution, Reply, Store, StoreError, V1Request, error, json};
use ham_core::prompthelp;
use harness_protocol::api::v1::{PromptHelpRequest, PromptHelpResponse};
use harness_protocol::direct::MAX_REQUEST_BYTES;

fn answer(suggestion: Option<String>, state: &str) -> PromptHelpResponse {
    PromptHelpResponse {
        suggestion,
        state: state.to_string(),
    }
}

/// The answer of a stage that serves no prompt help.
pub fn off() -> PromptHelpResponse {
    answer(None, PromptHelpResponse::OFF)
}

/// The port's answer as the route gives it: one of the three state words, and a suggestion only beside `ok`.
fn checked(a: PromptHelpResponse) -> PromptHelpResponse {
    match a.state.as_str() {
        PromptHelpResponse::OK => answer(
            a.suggestion.filter(|s| !s.trim().is_empty()),
            PromptHelpResponse::OK,
        ),
        PromptHelpResponse::OFF => off(),
        _ => answer(None, PromptHelpResponse::FAILED),
    }
}

/// The reason word of a failed call: a fixed set, so the line never holds the call's own text.
fn reason(e: &StoreError) -> &'static str {
    match e {
        StoreError::NotSetUp(_) => "not_set_up",
        StoreError::Unavailable(_) => "unavailable",
        StoreError::Conflict | StoreError::BadCursor | StoreError::Refused(_) => "error",
    }
}

/// `POST /v1/prompt-help`.
pub(crate) async fn help<S: Store, B: Blobs, E: Execution>(
    req: &V1Request,
    deps: &Deps<S, B, E>,
) -> Reply {
    if req.body.len() > MAX_REQUEST_BYTES {
        return error(
            400,
            "bad-request",
            &format!(
                "PromptHelpRequest: the body is larger than a request that starts a run may be ({MAX_REQUEST_BYTES} bytes)"
            ),
        );
    }
    let request: PromptHelpRequest = match parse_body("PromptHelpRequest", &req.body) {
        Ok(r) => r,
        Err(reply) => return reply,
    };
    if request.prompt.trim().is_empty() {
        return error(400, "bad-request", "prompt is empty");
    }
    if !prompthelp::worth_asking(&request.prompt) || !prompthelp::helper_can_read(&request.prompt) {
        return json(200, &answer(None, PromptHelpResponse::OK));
    }
    match deps.execution.help_prompt(&request.prompt).await {
        Ok(a) => json(200, &checked(a)),
        Err(e) => {
            let (out, _) = json(200, &answer(None, PromptHelpResponse::FAILED));
            (
                out,
                vec![format!(
                    "prompt-help: the helper call failed ({})",
                    reason(&e)
                )],
            )
        }
    }
}
