//! The run index: the search item beside each run, the run list that joins it, the server-side filter, and the backfill for
//! runs created before the index existed. The shared pieces (the key, the item, the title, the filter) are `ham_core::run_index`.
//!
//! Where it sits: `PK = OWNER#<sha256 of the caller>`, `SK = SRCH#<createdAt>#<runId>`, with no `ownerPrincipalArn`, so GSI1 (the run
//! list's index, sparse on that attribute) never lists an item. The owner partition is derived from the authenticated caller on the
//! server and from nothing a request says.
//!
//! The list: GSI1 gives a page of up to 100 `RunItem`s, newest first, and one Query of the owner partition over the page's creation times
//! gives their items. The status, the target and the creation time of a row always come from the `RunItem`; the item adds the prompt
//! head, the model, the outcome label, the outcome word and the goal loop's stop (issue 1235) and the last activity. A filtered list scans GSI1 pages in order, applies the filter to the joined
//! rows in Rust (DynamoDB has no case-insensitive substring match, and a filter expression would read the same bytes), and stops after the
//! first page that brings it to [`FILTER_FILL`] matches. It never cuts a page, so the token is a plain GSI1 token.
//!
//! Two writers in `control-api`: the start writes the fields of a new item, and the backfill completes the items of runs that predate
//! the index. Both go through `Store::put_run_index`, which sets a field only where it is not set, so neither can overwrite what the end
//! of a run (`run-session`) wrote.

use crate::handler::{
    Blobs, Caller, Deps, Execution, Reply, Store, StoreError, V1Request, error, json, refused,
    run_summary, unavailable,
};
use crate::input;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ham_core::run_index::{
    BACKFILL_MAX_PAGES, BACKFILL_MAX_WRITES, BackfillReport, FILTER_FILL, FILTER_MAX_PAGES,
    MESSAGES_QUERY, RowMessages, RunFilter, RunIndexItem, RunRow, RunRowsPage,
};
use harness_protocol::api::v1::RunSummary;
use harness_protocol::common::parse_utc_unix;
use harness_protocol::direct::DIRECT_AGENT_ID;
use harness_protocol::goal::{GoalPhase, GoalStatus};
use harness_protocol::store::{AgentItem, RunItem};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::task::Poll;
use std::time::{Duration, Instant};

/// The time a filtered scan or a backfill call may spend reading pages; a GET ends after 14 s (`lambda::serve`) and the answer needs the rest.
pub const SCAN_BUDGET: Duration = Duration::from_secs(8);
/// The time the whole list call may take, the marks of active runs included, so the answer is built and sent before the 14 s of a GET.
pub const TOTAL_BUDGET: Duration = Duration::from_secs(12);

/// The time limits of one list call: reading pages (a scan that reaches it answers `partial`) and the call as a whole (the tail reads
/// that mark active runs stop at it).
#[derive(Clone, Copy, Debug)]
pub struct Budgets {
    pub scan: Duration,
    pub total: Duration,
}

impl Budgets {
    pub const DEFAULT: Budgets = Budgets {
        scan: SCAN_BUDGET,
        total: TOTAL_BUDGET,
    };
}
/// Tail reads of active runs in flight at once.
const TAIL_WIDTH: usize = 8;

/// Runs `futures` `width` at a time, in order, and returns their outputs in order. Hand-rolled because a new dependency would move the
/// worker image key; the futures borrow the store, so tasks (which need `'static`) do not fit.
pub(crate) async fn join_bounded<F: Future>(futures: Vec<F>, width: usize) -> Vec<F::Output> {
    let mut out = Vec::with_capacity(futures.len());
    let mut rest = futures.into_iter();
    loop {
        let mut chunk: Vec<Pin<Box<F>>> = rest.by_ref().take(width.max(1)).map(Box::pin).collect();
        if chunk.is_empty() {
            return out;
        }
        let mut done: Vec<Option<F::Output>> = chunk.iter().map(|_| None).collect();
        std::future::poll_fn(|cx| {
            let mut pending = false;
            for (f, slot) in chunk.iter_mut().zip(done.iter_mut()) {
                if slot.is_none() {
                    match f.as_mut().poll(cx) {
                        Poll::Ready(v) => *slot = Some(v),
                        Poll::Pending => pending = true,
                    }
                }
            }
            if pending {
                Poll::Pending
            } else {
                Poll::Ready(())
            }
        })
        .await;
        out.extend(done.into_iter().flatten());
    }
}

/// The index items of a page of runs, by run id: one Query of the owner partition from the page's oldest to its newest creation time.
/// Items of other runs in that window are read and dropped.
async fn join_items<S: Store>(
    store: &S,
    owner: &str,
    runs: &[RunItem],
) -> Result<HashMap<String, RunIndexItem>, StoreError> {
    let (Some(oldest), Some(newest)) = (
        runs.iter().map(|r| r.created_at.as_str()).min(),
        runs.iter().map(|r| r.created_at.as_str()).max(),
    ) else {
        return Ok(HashMap::new());
    };
    let wanted: std::collections::HashSet<&str> = runs.iter().map(|r| r.run_id.as_str()).collect();
    Ok(store
        .run_index_between(owner, oldest, newest)
        .await?
        .into_iter()
        .filter(|i| wanted.contains(i.run_id.as_str()))
        .map(|i| (i.run_id.clone(), i))
        .collect())
}

/// The rows of a page of runs: each `RunSummary` with the extras of its item. `Err` is the index read that failed; the rows are
/// then the bare summaries. `owner` is the partition of the caller's own list; `None` (issue 1396: a controller's list of every run of the
/// stage) joins each run with the items of its own owner's partition, one Query per owner of the page.
async fn rows_of<S: Store>(
    store: &S,
    owner: Option<&str>,
    runs: Vec<RunItem>,
) -> (Vec<RunRow>, Result<(), StoreError>) {
    let (items, status) = match owner {
        Some(owner) => match join_items(store, owner, &runs).await {
            Ok(m) => (m, Ok(())),
            Err(e) => (HashMap::new(), Err(e)),
        },
        None => join_each_owner(store, &runs).await,
    };
    let rows = runs
        .into_iter()
        .map(|r| {
            let item = items.get(&r.run_id);
            RunRow::new(run_summary(r), item)
        })
        .collect();
    (rows, status)
}

/// Issue 1396: [`join_items`] for a page of runs of several owners: the runs of each owner joined with that owner's partition. A read that
/// fails leaves the rows of its owner bare and is the result's `Err`.
async fn join_each_owner<S: Store>(
    store: &S,
    runs: &[RunItem],
) -> (HashMap<String, RunIndexItem>, Result<(), StoreError>) {
    let mut owners: Vec<&str> = runs
        .iter()
        .map(|r| r.owner_principal_arn.as_str())
        .collect();
    owners.sort_unstable();
    owners.dedup();
    let mut items = HashMap::new();
    let mut status = Ok(());
    for owner in owners {
        let of_owner: Vec<RunItem> = runs
            .iter()
            .filter(|r| r.owner_principal_arn == owner)
            .cloned()
            .collect();
        match join_items(store, owner, &of_owner).await {
            Ok(m) => items.extend(m),
            Err(e) => {
                // Issue 1548: a store that refuses reads for now gets no further one.
                let stop = refused(&e);
                status = Err(e);
                if stop {
                    break;
                }
            }
        }
    }
    (items, status)
}

/// Issue 1396: the runs of a controller's list in one page, as `GET /v1/runs` pages a caller's own (GSI1 gives 100 a page).
pub const STAGE_PAGE: usize = 100;

/// Issue 1396: every run of the stage, newest first (by creation time, then id), for a controller of the stage: every page of the Scan of
/// index GSI1 (`Store::scan_runs`, which hands them out by owner), read until `deadline`. A scan that has not ended by then is
/// unavailable, so the caller retries rather than reads a list that lacks runs.
async fn stage_runs<S: Store>(
    store: &S,
    caller: &str,
    deadline: Instant,
) -> Result<Vec<RunItem>, StoreError> {
    let mut all = Vec::new();
    let mut token: Option<String> = None;
    loop {
        let (runs, next) = store.scan_runs(caller, token.as_deref()).await?;
        all.extend(runs);
        match next {
            Some(t) if token.as_deref() != Some(t.as_str()) => token = Some(t),
            _ => break,
        }
        if Instant::now() >= deadline {
            return Err(StoreError::Unavailable(
                "the scan of the stage's runs did not end within the list's time".into(),
            ));
        }
    }
    all.sort_by(|a, b| (&b.created_at, &b.run_id).cmp(&(&a.created_at, &a.run_id)));
    Ok(all)
}

/// Issue 1396: the page token of a controller's list: the place in the stage's runs and the caller it was issued to, as base64url JSON.
#[derive(serde::Serialize, serde::Deserialize)]
struct StageToken {
    o: String,
    n: usize,
}

fn stage_token(caller: &str, at: usize) -> String {
    let json = serde_json::to_vec(&StageToken {
        o: caller.to_string(),
        n: at,
    })
    .unwrap_or_default();
    URL_SAFE_NO_PAD.encode(json)
}

/// The place a token of [`stage_token`] names, when it was issued to `caller`; a token of another caller, or none of this list, is
/// [`StoreError::BadCursor`].
fn stage_place(caller: &str, token: &str) -> Result<usize, StoreError> {
    let bytes = URL_SAFE_NO_PAD
        .decode(token)
        .map_err(|_| StoreError::BadCursor)?;
    let t: StageToken = serde_json::from_slice(&bytes).map_err(|_| StoreError::BadCursor)?;
    if t.o != caller {
        return Err(StoreError::BadCursor);
    }
    Ok(t.n)
}

/// One page of the list `who` reads after `token`: the caller's own runs (GSI1 by owner), or (issue 1396) for a controller every run of the
/// stage, read once per call into `stage` and cut into pages of [`STAGE_PAGE`].
async fn runs_page<S: Store>(
    store: &S,
    who: Caller<'_>,
    token: Option<&str>,
    stage: &mut Option<Vec<RunItem>>,
    deadline: Instant,
) -> Result<(Vec<RunItem>, Option<String>), StoreError> {
    if who.controller.is_none() {
        return store.list_runs(who.arn, token).await;
    }
    let at = token
        .map(|t| stage_place(who.arn, t))
        .transpose()?
        .unwrap_or(0);
    if stage.is_none() {
        *stage = Some(stage_runs(store, who.arn, deadline).await?);
    }
    let all = stage.as_deref().unwrap_or_default();
    let page: Vec<RunItem> = all.iter().skip(at).take(STAGE_PAGE).cloned().collect();
    let end = at + page.len();
    Ok((page, (end < all.len()).then(|| stage_token(who.arn, end))))
}

/// The interval at which a worker sends the service a heartbeat while its session lives (agentd's flusher), in seconds.
const WORKER_HEARTBEAT_S: u64 = 60;

/// The seconds without a heartbeat after which the service calls the session of an active run silent in the run list: the
/// client's own rule for a session that beats every minute (`ham_core::lost_session::notice_after_s`: two beats and half a minute).
pub fn silent_after_s() -> u64 {
    ham_core::lost_session::notice_after_s(WORKER_HEARTBEAT_S)
}

/// The time of the last heartbeat the service received from the run's session, when the service itself finds the session
/// silent at its own clock `now` (Unix seconds); `None` otherwise. All of these hold for a silent session: the run is `active`; it is
/// not delivering (a run that delivers has ended its session, and its Agent item keeps the heartbeat of the turn's end until the run
/// ends); it does not wait for the user's answer (`needsInput` of the row; a waiting session beats, and the row says the question);
/// its direct Agent item is neither `stopped` nor `failed`, and the generation it is at is not fenced;
/// the item holds a heartbeat (of the session in progress: the move to a new
/// session clears it, so a session that has not sent its first heartbeat is never called silent); and that heartbeat is at least
/// [`silent_after_s`] seconds old. The client compares nothing with its own clock.
pub fn session_silent_since(
    row: &harness_protocol::api::v1::RunSummary,
    agent: Option<&harness_protocol::store::AgentItem>,
    now: i64,
) -> Option<String> {
    use harness_protocol::goal::GoalPhase;
    use harness_protocol::store::AgentStatus;
    if row.status != GoalStatus::Active
        || row.phase == GoalPhase::Delivering
        || row.needs_input.is_some()
    {
        return None;
    }
    let agent = agent?;
    if matches!(agent.status, AgentStatus::Stopped | AgentStatus::Failed) {
        return None;
    }
    // A fenced session is one the service has taken off the run and decides about; the row calls no such session silent.
    if crate::controls::fenced(agent) {
        return None;
    }
    let heard = agent.heartbeat_at.as_deref()?;
    let at = harness_protocol::common::parse_utc_unix(heard)
        .filter(|_| harness_protocol::common::is_utc_timestamp(heard))?;
    let limit = i64::try_from(silent_after_s()).ok()?;
    (now.saturating_sub(at) >= limit).then(|| heard.to_string())
}

/// Issue 1350: the summary's `progress` at the service's clock `now` (Unix seconds): the newest event of the run's session (`event_id`, `ts`)
/// and its age in whole seconds, floored at 0, so a time in the future reads 0. Set only for a row that is `active`, is no probe, is not
/// delivering and does not wait for the user's answer (`needsInput` of the row: its session waits, and the question is the record) or for its
/// session to take one (issue 1375), and
/// only for an event whose id is a ULID and whose `ts` is a UTC time; `None` otherwise. It is set also while [`session_silent_since`] is:
/// the two are separate observations, and neither says the session is lost.
pub fn progress_of(
    row: &harness_protocol::api::v1::RunSummary,
    newest: Option<(&str, &str)>,
    now: i64,
) -> Option<Box<harness_protocol::api::v1::RunProgress>> {
    use harness_protocol::direct_input::AnswerState;
    use harness_protocol::goal::GoalPhase;
    if row.status != GoalStatus::Active
        || row.is_probe()
        || row.phase == GoalPhase::Delivering
        || row.needs_input.is_some()
        // Issue 1375: until a session takes the answer the newest event is the question, however long that waited.
        || row.answered_input.as_ref().is_some_and(|a| a.state != AnswerState::Taken.as_str())
    {
        return None;
    }
    let (event_id, ts) = newest?;
    if !harness_protocol::common::is_ulid(event_id)
        || !harness_protocol::common::is_utc_timestamp(ts)
    {
        return None;
    }
    let at = parse_utc_unix(ts)?;
    Some(Box::new(harness_protocol::api::v1::RunProgress {
        event_id: event_id.to_string(),
        age_s: u64::try_from(now.saturating_sub(at)).unwrap_or(0),
    }))
}

/// The direct agent's item among a run's Agent items.
pub(crate) fn direct_of(agents: &[AgentItem]) -> Option<&AgentItem> {
    agents.iter().find(|a| a.agent_id == DIRECT_AGENT_ID)
}

/// What the tail of an active run's events says of it: the question (`needsInput`, `answeredInput`), the newest event and its age (issue 1350)
/// and, when that event is newer, the last activity.
pub(crate) fn mark_active(
    row: &mut RunSummary,
    last_activity: &mut Option<String>,
    (asked, newest): input::Tail,
) {
    row.needs_input = asked.open.map(Box::new);
    row.answered_input = asked.answered.map(Box::new);
    let event = newest
        .as_ref()
        .map(|n| (n.event_id.as_str(), n.ts.as_str()));
    row.progress = progress_of(row, event, input::unix_now());
    *last_activity = last_activity.take().max(newest.map(|n| n.ts));
}

/// The tail of an active run's events and, for a run that could be silent, its Agent items: it does not deliver or wait, and neither its start
/// nor an event is younger than [`silent_after_s`] (issue 1548: every other run costs the one read).
async fn active_facts<S: Store>(
    store: &S,
    row: &RunSummary,
) -> Result<(input::Tail, Result<Vec<AgentItem>, StoreError>), StoreError> {
    let tail = input::active_tail(store, &row.run_id, false).await?;
    let heard = tail.1.as_ref().map_or(&row.created_at, |n| &n.ts);
    let limit = i64::try_from(silent_after_s()).unwrap_or(i64::MAX);
    let quiet = parse_utc_unix(heard).is_none_or(|at| input::unix_now() - at >= limit);
    let could_be = quiet && tail.0.open.is_none() && row.phase != GoalPhase::Delivering;
    let agents = if could_be {
        store.list_agents(&row.run_id).await
    } else {
        Ok(Vec::new())
    };
    Ok((tail, agents))
}

/// For each active, non-probe row: what the tail of its events says ([`mark_active`]), whether the service finds its session silent
/// and its tokens so far (issue 1335). The tails are read [`TAIL_WIDTH`] at a time beside one read of the Turn
/// items of all of them (issue 1548), until `deadline`. With `messages` the messages of the rows follow the tails ([`attach_messages`]),
/// beside that read too, so a late one leaves only `usage` out. A failed read, or the deadline, leaves the members of that read out and adds
/// a diagnostic; a read the store refuses for now is the `Err` of the page, and no further read is made.
async fn enrich_active<S: Store>(
    store: &S,
    rows: &mut [RunRow],
    logs: &mut Vec<String>,
    deadline: Instant,
    messages: bool,
) -> Result<(), StoreError> {
    let is_active = |r: &RunRow| r.summary.status == GoalStatus::Active && !r.summary.is_probe();
    let sessions: Vec<(String, u32)> = rows
        .iter()
        .filter(|r| is_active(r))
        .map(|r| (r.summary.run_id.clone(), r.summary.session.unwrap_or(1)))
        .collect();
    let turns = async {
        match tokio::time::timeout_at(deadline.into(), store.turns_of(&sessions)).await {
            Ok(Err(e)) if refused(&e) => Err(e),
            Ok(read) => Ok(read),
            Err(_) => Ok(Err(StoreError::Unavailable("time budget reached".into()))),
        }
    };
    let tails = async {
        let mut active: Vec<&mut RunRow> = rows.iter_mut().filter(|r| is_active(r)).collect();
        for chunk in active.chunks_mut(TAIL_WIDTH) {
            let reads = chunk
                .iter()
                .map(|r| active_facts(store, &r.summary))
                .collect();
            let read = tokio::time::timeout_at(deadline.into(), join_bounded(reads, TAIL_WIDTH));
            let Ok(results) = read.await else {
                logs.push(
                    "needsInput of the remaining active runs skipped: time budget reached".into(),
                );
                break;
            };
            for (row, facts) in chunk.iter_mut().zip(results) {
                let run = row.summary.run_id.clone();
                let agents = match facts {
                    Ok((tail, agents)) => {
                        mark_active(&mut row.summary, &mut row.last_activity, tail);
                        agents.map_err(|e| ("session", e))
                    }
                    Err(e) => Err(("needsInput", e)),
                };
                match agents {
                    Ok(agents) => {
                        row.summary.session_silent_since = session_silent_since(
                            &row.summary,
                            direct_of(&agents),
                            input::unix_now(),
                        );
                    }
                    Err((_, e)) if refused(&e) => return Err(e),
                    Err((what, e)) => logs.push(format!("{what} of run {run}: {e}")),
                }
            }
        }
        if messages {
            attach_messages(store, rows, logs, deadline).await?;
        }
        Ok(())
    };
    let (turns, ()) = tokio::try_join!(turns, tails)?;
    let turns = turns.map(|(turns, unread)| {
        logs.extend(unread);
        turns
    });
    for row in rows.iter_mut().filter(|r| is_active(r)) {
        let run = &row.summary.run_id;
        match &turns {
            Ok(turns) => {
                let own = turns.iter().filter(|t| t.run_id == *run);
                row.summary.usage = crate::cost::counted_sum(own).map(Box::new);
            }
            Err(e) => logs.push(format!("usage of run {run}: {e}")),
        }
    }
    Ok(())
}

/// Issue 1325: the messages of each non-probe row (one Query of the run's message items and its control item, as `GET
/// /v1/runs/{runId}/messages` reads them), [`TAIL_WIDTH`] runs at a time, until `deadline`. Each message is cut down to its state
/// ([`RowMessages`]: no text and no history), so the rows of a page stay within one Lambda answer however long the messages are. A row whose
/// run has no message, whose read failed or that the deadline left unread has no `messages` member; a failure and the deadline add a
/// diagnostic. A read the store refuses for now is the `Err` of the page (issue 1548).
async fn attach_messages<S: Store>(
    store: &S,
    rows: &mut [RunRow],
    logs: &mut Vec<String>,
    deadline: Instant,
) -> Result<(), StoreError> {
    let wanted: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| !r.summary.is_probe())
        .map(|(i, _)| i)
        .collect();
    for chunk in wanted.chunks(TAIL_WIDTH) {
        let left = deadline.saturating_duration_since(Instant::now());
        let ids: Vec<String> = chunk
            .iter()
            .map(|i| rows[*i].summary.run_id.clone())
            .collect();
        let reads = ids.iter().map(|id| store.message_list(id)).collect();
        let results = if left.is_zero() {
            None
        } else {
            tokio::time::timeout(left, join_bounded(reads, TAIL_WIDTH))
                .await
                .ok()
        };
        let Some(results) = results else {
            logs.push("messages of the remaining runs skipped: time budget reached".into());
            return Ok(());
        };
        for (i, page) in chunk.iter().copied().zip(results) {
            match page {
                Ok(p) if !p.messages.is_empty() => rows[i].messages = Some(RowMessages::of(&p)),
                Ok(_) => {}
                Err(e) if refused(&e) => return Err(StoreError::Unavailable(e.to_string())),
                Err(e) => logs.push(format!("messages of run {}: {e}", rows[i].summary.run_id)),
            }
        }
    }
    Ok(())
}

fn unindexed(rows: &[RunRow]) -> u32 {
    u32::try_from(
        rows.iter()
            .filter(|r| !r.summary.is_probe() && !r.is_indexed())
            .count(),
    )
    .unwrap_or(u32::MAX)
}

/// `GET /v1/runs`.
pub(crate) async fn list<S: Store, B: Blobs, E: Execution>(
    req: &V1Request,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    list_rows(req, caller, deps, Budgets::DEFAULT).await
}

/// `GET /v1/runs` within the given time limits.
pub async fn list_rows<S: Store, B: Blobs, E: Execution>(
    req: &V1Request,
    caller: &str,
    deps: &Deps<S, B, E>,
    budgets: Budgets,
) -> Reply {
    let filter = match RunFilter::from_params(&req.query) {
        Ok(f) => f,
        Err(e) => return error(400, "bad-request", &e.0),
    };
    let store = &deps.store;
    let mut token = req.query.get("nextToken").cloned();
    let started = Instant::now();
    let mut logs: Vec<String> = Vec::new();
    let mut rows: Vec<RunRow> = Vec::new();
    let mut partial = false;
    let mut index_ok = true;
    // Rows read that predate the index, counted before the filter: a `q` search cannot match them, and it is then that the client needs
    // to be told they exist.
    let mut unindexed_rows = 0u32;
    let since = filter.since.as_deref().and_then(parse_utc_unix);
    let mut pages = 0usize;
    // Issue 1396: a controller of the stage lists every run of the stage; anyone else its own runs, as before.
    let who = deps.caller(caller);
    let own = who.controller.is_none().then_some(caller);
    let mut stage: Option<Vec<RunItem>> = None;
    loop {
        let page = runs_page(
            store,
            who,
            token.as_deref(),
            &mut stage,
            started + budgets.scan,
        )
        .await;
        let (runs, next) = match page {
            Ok(page) => page,
            Err(StoreError::BadCursor) => {
                return error(400, "bad-request", "nextToken is not valid");
            }
            Err(e) => return unavailable(&e, "retry"),
        };
        pages += 1;
        // Rows are newest first: once one is older than `since`, no later row can match.
        let past_since = since.is_some_and(|s| {
            runs.iter()
                .any(|r| parse_utc_unix(&r.created_at).is_some_and(|c| c < s))
        });
        let (page_rows, joined) = rows_of(store, own, runs).await;
        if joined.is_ok() {
            unindexed_rows = unindexed_rows.saturating_add(unindexed(&page_rows));
        }
        if let Err(e) = joined {
            // A search on what only the index holds would answer "no such run" for a store that is merely slow.
            // Issue 1548: a store that refuses reads for now gets no further read of this page.
            if filter.q.is_some() || refused(&e) {
                return unavailable(&e, "retry");
            }
            index_ok = false;
            logs.push(format!("run index: {e}"));
        }
        if filter.is_empty() {
            rows = page_rows;
            token = next;
            break;
        }
        rows.extend(page_rows.into_iter().filter(|r| filter.matches(r)));
        token = next;
        if past_since {
            token = None;
        }
        if token.is_none() || rows.len() >= FILTER_FILL {
            break;
        }
        if pages >= FILTER_MAX_PAGES || started.elapsed() >= budgets.scan {
            partial = true;
            break;
        }
    }
    let deadline = started + budgets.total;
    // Issue 1325: each row's messages as the ledger holds them, only for a list asked with `messages=1` (`ham runs --json`).
    let messages = req.query.get(MESSAGES_QUERY).is_some_and(|v| v == "1");
    if let Err(e) = enrich_active(store, &mut rows, &mut logs, deadline, messages).await {
        return unavailable(&e, "retry");
    }
    let unindexed = if index_ok { unindexed_rows } else { 0 };
    let (resp, _) = json(
        200,
        &RunRowsPage {
            runs: rows,
            next_token: token,
            partial,
            unindexed,
        },
    );
    (resp, logs)
}

/// The index item `POST /v1/direct/runs` writes for a run it started or found: the run's own `createdAt`, so a retry addresses the same
/// key. A failure is a diagnostic, never a failed start; the backfill makes the item later.
pub(crate) async fn write_at_start<S: Store>(
    store: &S,
    owner: &str,
    run: &RunItem,
    prompt: &str,
    model: &str,
) -> Option<String> {
    // Issue 757: the run's ticket comes from the Run item the start just wrote, which holds the request's member.
    let item = RunIndexItem::at_start(
        &run.run_id,
        &run.created_at,
        prompt,
        Some(model),
        &run.target,
    )
    .with_external_ref(run.external_ref.as_deref());
    match store.put_run_index(owner, &item).await {
        Ok(_) => None,
        Err(e) => Some(format!("run index of {}: {e}", run.run_id)),
    }
}

/// `POST /v1/runs/index`: makes the index items of the caller's runs that lack one (or lack the prompt head). Makes at most
/// [`BACKFILL_MAX_WRITES`] write attempts (every attempt counts, whatever it found) and reads at most [`BACKFILL_MAX_PAGES`] pages of 100
/// runs per call, and stops between two runs when [`SCAN_BUDGET`] is spent (after at least one write, so every call makes progress);
/// `more` says to call again, with `nextToken` when there is one. A run with no goal item cannot be described and is skipped without
/// holding the scan back.
pub(crate) async fn backfill<S: Store, B: Blobs, E: Execution>(
    req: &V1Request,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Reply {
    backfill_rows(req, caller, deps, SCAN_BUDGET).await
}

/// [`backfill`] with the time it may spend.
pub async fn backfill_rows<S: Store, B: Blobs, E: Execution>(
    req: &V1Request,
    caller: &str,
    deps: &Deps<S, B, E>,
    budget: Duration,
) -> Reply {
    let store = &deps.store;
    let started = Instant::now();
    let mut report = BackfillReport::default();
    let mut writes = 0usize;
    let mut pages = 0usize;
    let mut page_token = req.query.get("nextToken").cloned();
    loop {
        let (runs, next) = match store.list_runs(caller, page_token.as_deref()).await {
            Ok(page) => page,
            Err(StoreError::BadCursor) => {
                return error(400, "bad-request", "nextToken is not valid");
            }
            Err(e) => return unavailable(&e, "retry"),
        };
        pages += 1;
        let items = match join_items(store, caller, &runs).await {
            Ok(m) => m,
            Err(e) => return unavailable(&e, "retry"),
        };
        for run in &runs {
            report.scanned += 1;
            if items.get(&run.run_id).is_some_and(|i| !i.is_partial()) {
                report.already_indexed += 1;
                continue;
            }
            // Time is checked between runs, not only between pages: one page is up to 100 runs of three requests each.
            if writes >= 1 && started.elapsed() >= budget {
                report.more = true;
                report.next_token = page_token;
                return json(200, &report);
            }
            let goal = match store.get_root_goal(&run.run_id).await {
                // A goal with no text cannot be searched, and an item with an empty prompt head would stay unfinished for ever.
                Ok(Some(g)) if !g.objective.trim().is_empty() => g,
                Ok(_) => {
                    report.skipped += 1;
                    continue;
                }
                Err(e) => return unavailable(&e, "retry"),
            };
            let model = match store.list_agents(&run.run_id).await {
                Ok(agents) => agents
                    .into_iter()
                    .find(|a| a.agent_id == DIRECT_AGENT_ID)
                    .map(|a| a.model_id),
                Err(e) => return unavailable(&e, "retry"),
            };
            let item = RunIndexItem::at_start(
                &run.run_id,
                &run.created_at,
                &goal.objective,
                model.as_deref(),
                &run.target,
            )
            .with_external_ref(run.external_ref.as_deref());
            writes += 1;
            match store.put_run_index(caller, &item).await {
                Ok(true) => report.indexed += 1,
                Ok(false) => report.already_indexed += 1,
                Err(e) => return unavailable(&e, "retry"),
            }
            if writes >= BACKFILL_MAX_WRITES {
                // Resume at this page: its finished rows are skipped by the join next time.
                report.more = true;
                report.next_token = page_token;
                return json(200, &report);
            }
        }
        match next {
            None => return json(200, &report),
            Some(t) => {
                if pages >= BACKFILL_MAX_PAGES || started.elapsed() >= budget {
                    report.more = true;
                    report.next_token = Some(t);
                    return json(200, &report);
                }
                page_token = Some(t);
            }
        }
    }
}
