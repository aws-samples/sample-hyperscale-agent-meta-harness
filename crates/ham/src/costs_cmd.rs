//! `ham costs [--by run|model|day] [--since <day>] [--until <day>] [--json]`: the cost totals of the user's runs, as
//! `GET /v1/costs` answers them, printed as the table of [`ham_core::costs::answer_lines`] (one row per model, run or UTC day with tokens,
//! USD and the cache write and read USD, then the total). With several backends every backend is read and the answers merged
//! ([`crate::api::Api::costs_of_every_backend`]); `--backend <alias>` reads one. `--json` prints the answer as one document. A stage that
//! predates the route (404 `no such route`), or one of the protocol raise that declared it without serving it (422 `costs-not-served`),
//! gets one sentence that names `ham update`. The command reads and writes nothing on this machine.

use crate::api::{Api, ApiError};
use crate::http::ControlPlane;
use crate::output::Output;
use ham_core::costs::{CostsBy, answer_lines};

/// The sentence for a stage that does not serve `GET /v1/costs`.
pub const PREDATES: &str = "this stage does not serve the cost totals yet (GET /v1/costs): update it with ham update, or ask the person who runs the stage; ham pull and the card still show the cost of one run";

/// The code a stage of the protocol raise answers before it serves the route.
const NOT_SERVED: &str = "costs-not-served";

/// Whether the stage does not serve the route: an older stage (404 `no such route`) or one that declares it only (422 `costs-not-served`).
pub fn not_served(e: &ApiError) -> bool {
    crate::api::check_route_missing(e)
        || matches!(e, ApiError::Http { status: 422, error } if error.code == NOT_SERVED)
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
        Err(e) if not_served(&e) => return fail(out, PREDATES),
        Err(e) => return fail(out, format!("GET /v1/costs: {e}")),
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

fn fail(out: &Output, msg: impl std::fmt::Display) -> i32 {
    out.err_line(format!("ham: {msg}"));
    1
}
