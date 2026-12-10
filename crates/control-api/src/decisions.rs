//! `GET /v1/decisions` (issue 1262, protocol 1.83.0): the open decision records of the caller's runs.
//!
//! The runs are the caller's own (`Store::list_runs` reads the owner's index, as `GET /v1/runs` does), at most
//! [`MAX_RUN_PAGES`] pages of them. For each run one read of the item that holds the newest records its agent posted
//! (`Store::decisions_of`, `RUN#<run>` / `DECISIONS#direct`), never a copy of the work tree. The rows are the open records
//! ([`open_rows`]) in [`sort_rows`] order, at most [`MAX_ROWS`]. A run whose item cannot be read is left out and the answer says
//! `partial`. A record is the engine's text: the route moves no run, writes nothing and derives no state from it.

use crate::handler::{Blobs, Deps, Execution, Reply, Store, StoreError, error, json, unavailable};
use harness_protocol::decisions::{
    DecisionsResponse, MAX_ROWS, MAX_RUN_PAGES, open_rows, sort_rows,
};

/// `GET /v1/decisions`.
pub(crate) async fn list<S: Store, B: Blobs, E: Execution>(
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    let mut out = DecisionsResponse::default();
    let mut logs: Vec<String> = Vec::new();
    let mut token: Option<String> = None;
    for page in 1..=MAX_RUN_PAGES {
        let (runs, next) = match deps.store.list_runs(caller, token.as_deref()).await {
            Ok(p) => p,
            Err(StoreError::BadCursor) => {
                return error(400, "bad-request", "the list of runs could not be read");
            }
            Err(e) => return unavailable(&e, "retry"),
        };
        for run in runs {
            // `list_runs` reads the caller's partition only; the owner is checked again so no other caller's run can reach a row.
            if run.owner_principal_arn != caller {
                continue;
            }
            match deps.store.decisions_of(&run.run_id).await {
                Ok(Some(item)) => {
                    out.decisions
                        .extend(open_rows(&run.run_id, run.status, &item.records));
                }
                Ok(None) => {}
                Err(e) => {
                    out.partial = true;
                    logs.push(format!("decisions of run {}: {e}", run.run_id));
                }
            }
        }
        token = next;
        if token.is_none() {
            break;
        }
        if page == MAX_RUN_PAGES {
            out.partial = true;
        }
    }
    sort_rows(&mut out.decisions);
    if out.decisions.len() > MAX_ROWS {
        out.decisions.truncate(MAX_ROWS);
        out.partial = true;
    }
    let (resp, mut more) = json(200, &out);
    more.splice(0..0, logs);
    (resp, more)
}
