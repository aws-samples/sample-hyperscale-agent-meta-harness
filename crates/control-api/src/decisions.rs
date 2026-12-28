//! `GET /v1/decisions` (issue 1262, protocol 1.83.0): the open decision records of the caller's runs.
//!
//! The runs are the caller's own (`Store::list_runs` reads the owner's index, as `GET /v1/runs` does). For each run one read of the item
//! that holds the newest records its agent posted (`Store::decisions_of`, `RUN#<run>` / `DECISIONS#direct`), never a copy of the work
//! tree. The rows are the open records ([`open_rows`]) in [`sort_rows`] order. A call ends at the end of a page of runs, once it read
//! [`MAX_RUN_PAGES`] pages or holds [`MAX_ROWS`] rows, or after the [`WIDTH`] reads it is on, once it has worked for [`SCAN_BUDGET`], and its
//! `nextToken` reads on from there (issue 1536): no row is cut. A run whose item cannot be read is left out and the answer says `runsUnread`. `partial` is true in both cases. A record is the engine's text: the
//! route moves no run, writes nothing and derives no state from it.

use crate::handler::{
    Blobs, Deps, Execution, Reply, Store, StoreError, V1Request, error, json, unavailable,
};
use crate::run_index::{SCAN_BUDGET, join_bounded};
use ham_core::decisions::DecisionsAnswer;
use harness_protocol::decisions::{MAX_ROWS, MAX_RUN_PAGES, open_rows, sort_rows};
use std::time::Instant;

/// Reads of decision items in flight at once.
const WIDTH: usize = 8;

/// `GET /v1/decisions[?nextToken=<token>]`.
pub(crate) async fn list<S: Store, B: Blobs, E: Execution>(
    req: &V1Request,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    let started = Instant::now();
    let store = &deps.store;
    let mut out = DecisionsAnswer {
        next_token: req.query.get("nextToken").cloned(),
        ..DecisionsAnswer::default()
    };
    let mut logs: Vec<String> = Vec::new();
    for _ in 0..MAX_RUN_PAGES {
        let (mut runs, next) = match store.list_runs(caller, out.next_token.as_deref()).await {
            Ok(p) => p,
            Err(StoreError::BadCursor) => {
                return error(400, "bad-request", "nextToken is not valid");
            }
            Err(e) => return unavailable(&e, "retry"),
        };
        // `list_runs` reads the caller's partition only; the owner is checked again so no other caller's run can reach a row.
        runs.retain(|r| r.owner_principal_arn == caller);
        out.next_token = next;
        let mut done = None;
        for group in runs.chunks(WIDTH) {
            if started.elapsed() >= SCAN_BUDGET
                && let Some(rest) = done.and_then(|r| store.runs_after(r))
            {
                out.next_token = Some(rest);
                break;
            }
            let reads = group.iter().map(|r| store.decisions_of(&r.run_id));
            for (run, read) in group.iter().zip(join_bounded(reads.collect(), WIDTH).await) {
                match read {
                    Ok(item) => out.rows.decisions.extend(
                        item.iter()
                            .flat_map(|i| open_rows(&run.run_id, run.status, &i.records)),
                    ),
                    Err(e) => {
                        out.runs_unread = true;
                        logs.push(format!("decisions of run {}: {e}", run.run_id));
                    }
                }
            }
            done = group.last();
        }
        let full = out.rows.decisions.len() >= MAX_ROWS || started.elapsed() >= SCAN_BUDGET;
        if out.next_token.is_none() || full {
            break;
        }
    }
    out.rows.partial = out.runs_unread || out.next_token.is_some();
    sort_rows(&mut out.rows.decisions);
    let (resp, mut more) = json(200, &out);
    more.splice(0..0, logs);
    (resp, more)
}
