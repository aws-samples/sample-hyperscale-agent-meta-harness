//! Issue 757: the ticket of a run on the command line. The harness reads no tracker; a ticket is the text `--ref` names.
//!
//! - [`ticket_rows`]: the caller's runs of a ticket, oldest first, from one list read: with one backend a read of `GET /v1/runs?q=<key>`
//!   (every page), with several backends the merged list of every backend (`Api::list_run_rows`, the rule of the several-backend code for
//!   a list). Either way each row is matched exactly on its `externalRef` (`ham_core::ticket::TicketRef::holds`), so a key that is a part of
//!   another never matches. With several backends the list also names each backend that did not answer it ([`TicketList::missed`]).
//! - [`before_start`]: what a start with `--ref` does first, from that list: the same-ticket check of `run.same_ticket` and the file of
//!   earlier runs. A list that a backend did not answer is a list that was not read whole: `refuse` starts nothing, `warn` says the check
//!   was incomplete and names the backend.
//! - [`newest_delivered`]: the run `ham continue --ref <key>` continues, never a review run; it picks none while a backend did not answer.

use crate::api::Api;
use crate::http::ControlPlane;
use ham_core::run_index::{RunFilter, RunRow};
use ham_core::ticket::{
    Earlier, SameTicket, TicketRef, refuse_line, unread_continue_line, unread_refuse_line,
    unread_warn_line, warn_line,
};
use harness_protocol::direct::Attachment;
use harness_protocol::goal::GoalStatus;

/// The caller's runs of one ticket from one read of the list, and the backends that did not answer that read.
#[derive(Clone, Debug, Default)]
pub struct TicketList {
    /// The runs of the ticket, oldest first.
    pub rows: Vec<RunRow>,
    /// Each backend that did not answer the read (a failure, a timeout, a lapsed login, or rows kept from an earlier read), in config order,
    /// with why: its runs are not in `rows`. Empty with one backend, whose failure fails the read.
    pub missed: Vec<(String, String)>,
}

/// The caller's runs of `ticket`, oldest first. One read of the list: `q` is the ticket's text with one backend; with several the client
/// reads the merged list of every backend, as `ham runs` does, and names each backend that did not answer it.
pub async fn ticket_rows<P: ControlPlane>(
    api: &Api<P>,
    ticket: &TicketRef,
) -> Result<TicketList, String> {
    // With several backends every backend is read, also for a start or a follow-up that `backends::aim` aimed at one of them: a run of the
    // ticket on another backend is a run of the ticket. The read goes through this Api without its aim.
    let multi = api.plane().backend_view().is_some();
    let every = api.unaimed();
    let (rows, failed) = if multi {
        every
            .every_backend_rows()
            .await
            .map_err(|e| format!("GET /v1/runs: {e}"))?
    } else {
        let filter = RunFilter {
            q: Some(ticket.query()),
            ..RunFilter::default()
        };
        let rows = api
            .run_rows_all(&filter)
            .await
            .map_err(|e| format!("GET /v1/runs: {e}"))?;
        (rows, Vec::new())
    };
    // Each backend whose read failed (any failure, also one its health does not show), then each other one that the health after this read
    // marks: a banner (it failed or ran out of time) or rows of an earlier read (none in a fresh process, a kept list in the terminal app).
    let mut missed = failed;
    if let Some(view) = api.plane().backend_view().filter(|_| multi) {
        for b in &view.backends {
            if missed.iter().any(|(alias, _)| alias == &b.alias) {
                continue;
            }
            let one = ham_core::backends::BackendView {
                backends: vec![b.clone()],
            };
            let why = match one.banners().into_iter().next() {
                Some(banner) => banner
                    .strip_prefix(&format!("{}: ", b.alias))
                    .unwrap_or(&banner)
                    .to_string(),
                None if b.stale => "its runs are from an earlier read".to_string(),
                None => continue,
            };
            missed.push((b.alias.clone(), why));
        }
    }
    let mut own: Vec<RunRow> = rows.into_iter().filter(|r| ticket.holds(r)).collect();
    own.sort_by(|a, b| {
        (&a.summary.created_at, &a.summary.run_id).cmp(&(&b.summary.created_at, &b.summary.run_id))
    });
    own.dedup_by(|a, b| a.summary.run_id == b.summary.run_id);
    Ok(TicketList { rows: own, missed })
}

/// The earlier runs of a ticket a start carries as a file: the ticket as shown, how many runs the list holds and the newest of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EarlierRuns {
    pub ticket: String,
    pub count: usize,
    pub runs: Vec<Earlier>,
}

impl EarlierRuns {
    /// The file of these runs under `name` (`ham_core::ticket::earlier_file_name` chooses it beside the files of `--attach`).
    pub fn file(&self, name: &str) -> Attachment {
        ham_core::ticket::earlier_runs_file_named(name, &self.ticket, &self.runs)
    }
}

/// What a start with a ticket does before it sends anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Before {
    /// Start, with these lines on standard error first, and these earlier runs as a file among the run's attachments (none for a ticket
    /// without earlier runs). The caller names the file and places it in the request, and says so.
    Start {
        lines: Vec<String>,
        earlier: Option<EarlierRuns>,
    },
    /// Start nothing: `run.same_ticket = refuse` and a run of the ticket is active. The sentence of the usage error.
    Refuse(String),
    /// Start nothing: `run.same_ticket = refuse` and a backend did not answer the list, so no list shows that no run of the ticket is
    /// active. The sentence of the error.
    Unread(String),
}

/// The same-ticket check and the earlier runs of a start of `ticket`, from one list read: `listed` when the command read it already
/// (`ham continue --ref`, which found its run in it), otherwise read here. An active run of the ticket is named by `warn`, stops the start
/// under `refuse` and is not named under `allow`. A backend that did not answer the read makes the list unread for the check: `refuse`
/// stops the start and names it, `warn` says the check was incomplete and names it, `allow` says nothing. The earlier runs are every run of
/// the ticket in the list; for each of the newest five that delivered, its head route adds the delivered commit and the engine's last
/// message (a route that cannot be read leaves them out). A list that cannot be read at all stops the start.
pub async fn before_start<P: ControlPlane>(
    api: &Api<P>,
    ticket: &TicketRef,
    setting: SameTicket,
    listed: Option<TicketList>,
) -> Result<Before, String> {
    let TicketList { rows, missed } = match listed {
        Some(l) => l,
        None => ticket_rows(api, ticket).await?,
    };
    let shown = ticket.query();
    let active: Vec<String> = rows
        .iter()
        .rev()
        .filter(|r| r.summary.status == GoalStatus::Active)
        .map(|r| r.summary.run_id.clone())
        .collect();
    let mut lines = Vec::new();
    match setting {
        SameTicket::Refuse if !active.is_empty() => {
            return Ok(Before::Refuse(refuse_line(&shown, &active)));
        }
        SameTicket::Refuse if !missed.is_empty() => {
            return Ok(Before::Unread(unread_refuse_line(&shown, &missed)));
        }
        // Both lines when both hold: an active run seen on one backend does not make the check whole on the one that did not answer.
        SameTicket::Warn => {
            if !active.is_empty() {
                lines.push(warn_line(&shown, &active));
            }
            if !missed.is_empty() {
                lines.push(unread_warn_line(&shown, &missed));
            }
        }
        _ => {}
    }
    if rows.is_empty() {
        return Ok(Before::Start {
            lines,
            earlier: None,
        });
    }
    let mut earlier: Vec<Earlier> = rows.iter().map(Earlier::of_row).collect();
    // The newest five are the ones the file describes; only they are read again.
    for e in earlier
        .iter_mut()
        .rev()
        .take(ham_core::ticket::EARLIER_RUNS_SHOWN)
    {
        let delivered = rows
            .iter()
            .find(|r| r.summary.run_id == e.run_id)
            .is_some_and(|r| r.summary.status.is_delivered());
        if !delivered {
            continue;
        }
        // The backend that holds the run: the list taught the plane where each run is.
        if let Ok(head) = api
            .unaimed()
            .owner_of(&e.run_id)
            .delivered_head(&e.run_id)
            .await
        {
            e.head_sha = Some(head.head_sha.clone());
            e.message = head.message();
        }
    }
    Ok(Before::Start {
        lines,
        earlier: Some(EarlierRuns {
            ticket: shown,
            count: rows.len(),
            runs: earlier,
        }),
    })
}

/// The run `ham continue --ref` continues: the newest run of the ticket whose status says it delivered and that is no review run, with the
/// ticket as that run names it (its tracker included, so the follow-up carries the same `externalRef`), and the list it was found in, which
/// the start reads again for nothing. A review run (`ham continue <runId> --review`) carries the ticket of the run it reviews and is listed
/// under it, but it delivers findings in a zip: continuing it would put the ticket's next run on the zip-only target over a tree with
/// `review/FINDINGS.md`. The inner `Err` is the sentence that names the key and the runs found when no change run delivered; the outer one
/// is a list that could not be read, a backend that did not answer it (its newest delivered run may be the one that is missing), or a run
/// whose record could not be read to tell whether it is a review run.
pub async fn newest_delivered<P: ControlPlane>(
    api: &Api<P>,
    ticket: &TicketRef,
) -> Result<Result<(String, TicketRef, TicketList), String>, String> {
    let list = ticket_rows(api, ticket).await?;
    if !list.missed.is_empty() {
        return Err(unread_continue_line(&ticket.query(), &list.missed));
    }
    let mut reviews: Vec<String> = Vec::new();
    let mut found = None;
    for r in list
        .rows
        .iter()
        .rev()
        .filter(|r| r.summary.status.is_delivered())
    {
        if is_review_run(api, r).await? {
            reviews.push(r.summary.run_id.clone());
            continue;
        }
        let named = r
            .summary
            .external_ref
            .as_deref()
            .map_or_else(|| ticket.clone(), TicketRef::of);
        found = Some((r.summary.run_id.clone(), named));
        break;
    }
    Ok(match found {
        Some((run, named)) => Ok((run, named, list)),
        None if !reviews.is_empty() => Err(ham_core::ticket::only_reviews_delivered(
            &ticket.query(),
            &reviews,
        )),
        None => Err(ham_core::ticket::none_delivered(
            &ticket.query(),
            &list.rows,
        )),
    })
}

/// Whether a delivered run of the list is a review run: the fact is the run's record, the stored prompt (`GET /v1/runs/{id}`, its
/// `objective`) whose first line is the fixed header of `ham_core::review::parse_header` naming the run the row continues, as
/// `ham pull --artifact findings` reads it. A row that continues no run is no review run and costs no read. A record that cannot be read
/// stops `ham continue --ref`: the run it would pick may be a review run.
async fn is_review_run<P: ControlPlane>(api: &Api<P>, row: &RunRow) -> Result<bool, String> {
    let Some(from) = row.summary.continue_from.as_deref() else {
        return Ok(false);
    };
    let run = &row.summary.run_id;
    let detail = api
        .unaimed()
        .owner_of(run)
        .get_run(run)
        .await
        .map_err(|e| ham_core::ticket::unread_record_line(run, &e.to_string()))?;
    Ok(detail
        .objective
        .as_deref()
        .and_then(ham_core::review::parse_header)
        .is_some_and(|h| h.run_id == from))
}
