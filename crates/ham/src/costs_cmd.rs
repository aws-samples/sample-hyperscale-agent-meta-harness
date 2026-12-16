//! `ham costs [--by run|model|day] [--since <day>] [--until <day>] [--json]`: the cost totals of the user's runs, as
//! `GET /v1/costs` answers them, printed as the table of [`ham_core::costs::answer_lines`] (one row per model, run or UTC day with tokens,
//! USD and the cache write and read USD, then the total). With several backends every backend is read and the answers merged
//! ([`crate::api::Api::costs_of_every_backend`]); `--backend <alias>` reads one. `--json` prints the answer as one document. A stage that
//! predates the route (404 `no such route`), or one of the protocol raise that declared it without serving it (422 `costs-not-served`),
//! gets one sentence that names `ham update`. The command reads and writes nothing on this machine.

use crate::api::{Api, ApiError};
use crate::http::ControlPlane;
use crate::json_error::JsonError;
use crate::output::Output;
use ham_core::costs::{CostsBy, answer_lines};

/// The sentence for a stage that does not serve `GET /v1/costs`.
pub const PREDATES: &str = "this stage does not serve the cost totals yet (GET /v1/costs): update it with ham update, or ask the person who runs the stage; ham pull and the card still show the cost of one run";

/// The code a stage of the protocol raise answers before it serves the route.
const NOT_SERVED: &str = "costs-not-served";

/// Whether the stage declares the route without serving it: the 422 `costs-not-served` of a stage of the protocol raise. A stage that
/// predates the route (404 `no such route`) is `crate::api::check_route_missing`, which [`run`] asks first; each arm gives its own JSON code.
pub fn not_served(e: &ApiError) -> bool {
    matches!(e, ApiError::Http { status: 422, error } if error.code == NOT_SERVED)
}

/// Runs the command.
pub async fn run<P: ControlPlane>(
    api: &Api<P>,
    by: CostsBy,
    since: Option<&str>,
    until: Option<&str>,
    json: bool,
    out: &Output,
) -> i32 {
    let answer = match api.costs_of_every_backend(since, until).await {
        Ok(a) => a,
        // Issue 1367, the costs finding: a stage without the route (404) is `stage-predates-route`; a stage that declares it without serving it keeps
        // its own code `costs-not-served` and its 422 under `--json`.
        Err(e) if crate::api::check_route_missing(&e) => {
            return fail_with(out, JsonError::predates_route(&e, PREDATES), PREDATES);
        }
        Err(e) if not_served(&e) => {
            return fail_with(out, JsonError::refused_as(&e, PREDATES), PREDATES);
        }
        Err(e) => {
            let words = format!("GET /v1/costs: {e}");
            return fail_with(out, JsonError::refused(&e, &words), words);
        }
    };
    if json {
        match serde_json::to_string(&answer) {
            Ok(line) => out.out_line(line),
            Err(e) => return fail(out, e),
        }
    } else {
        for line in answer_lines(&answer, by) {
            out.out_line(line);
        }
    }
    0
}

/// An error: `ham: <msg>` on standard error and exit 1; under `--json` also the object of [`crate::json_error`] (issue 1367), with the
/// code `error`.
fn fail(out: &Output, msg: impl std::fmt::Display) -> i32 {
    fail_with(out, JsonError::error(&msg), msg)
}

/// [`fail`] whose object under `--json` is `json`.
fn fail_with(out: &Output, json: JsonError, msg: impl std::fmt::Display) -> i32 {
    out.err_line(format!("ham: {msg}"));
    crate::json_error::write(out, &json);
    1
}
