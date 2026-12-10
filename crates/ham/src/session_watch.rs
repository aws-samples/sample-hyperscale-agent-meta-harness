//! `ham watch --session <name>` (issue 1245): one watch for every run a coordinator started with `--session <name>`. It reads the stage
//! alone, so every start and every reconnect reconciles from the stage's own records, and a reader that was away sees what it missed:
//!
//! - at its start, every page of the run list, the runs whose summary names the session, and for each its own `GET /v1/runs/{runId}` and
//!   its harness shard from its start (EVT1, paging when the shard holds more than one page; each page retried like the GET); `--once`
//!   reads every run, a follow at most [`MAX_RUN_READS`] a read;
//! - each later cycle of a follow, the list back to [`LIST_LAG_MARGIN_S`] seconds before the newest run the previous read listed, at most
//!   [`MAX_LIST_PAGES`] pages (a read that the bound cuts short makes the next read list every page), and the GET and harness shard of at
//!   most [`MAX_RUN_READS`] runs of the session, the runs read longest ago first. A run whose status is terminal (`complete`, `cleared`:
//!   [`GoalStatus::is_terminal`]) and whose outstanding transitions were all printed, each with every record or [`LATE_RECORD_WAITS`]
//!   settle times after it was first seen, is not read again; every other run is, so a `blocked` run that a cancel clears later prints its
//!   `cleared`.
//!
//! The list reads the owner index, which can be a moment behind the table: a run's status, `watchSession` and `watchAcks` come from its
//! own GET (a consistent read), never from the list, and a run started in the last seconds shows on the next read. Each outstanding
//! transition ([`ham_core::session_watch`]) is printed once per process, and once more, once, when it was printed while a record was not
//! there yet and that record has come ([`Printed::offer`]). A heartbeat line every `heartbeat` names the time of the last complete read,
//! the counts and the runs whose session the stage calls silent, also while a read waits for the stage; when no read has completed for
//! `stale_after`, the watch says it is stale and exits 1 at that moment, whether a read is still waiting or the last one failed. A
//! follow never exits 0 by itself.
//!
//! The watch only reads: its one write is the POST of `--ack`, after the run's own read shows that the id is one of its transitions. It
//! never downloads, resumes, retries, continues, cancels or answers, and a line asks for inspection only.

use crate::api::{Api, ApiError};
use crate::http::ControlPlane;
use ham_core::exit::ERROR;
use ham_core::session_watch::{
    Counts, Printed, Transition, ack_json, ack_plain, empty_sentence, heartbeat_json,
    heartbeat_plain, oldest_of, outstanding, registered_json, registered_plain, stale_json,
    stale_plain, summary_json, summary_plain, transitions,
};
use harness_protocol::api::v1::RunSummary;
use harness_protocol::goal::GoalStatus;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io::Write;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The seconds between two heartbeat lines when `--heartbeat` is not given.
pub const DEFAULT_HEARTBEAT: Duration = Duration::from_secs(60);
/// The seconds without a complete read after which a follow is stale when `--stale-after` is not given.
pub const DEFAULT_STALE_AFTER: Duration = Duration::from_secs(300);
/// The wait between two reads of a follow.
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(5);
/// The most runs of the session one read of a follow reads (each its GET and its harness shard, one after another).
pub const MAX_RUN_READS: usize = 20;
/// The most pages of the owner's run list (100 runs a page, newest first) a later read of a follow reads.
pub const MAX_LIST_PAGES: usize = 10;
/// How far before the newest run of the previous read a later read lists back: the lag of the owner index, with room to spare.
pub const LIST_LAG_MARGIN_S: i64 = 300;

/// How long a follow reads a terminal run for the records its printed transitions still name, in settle times after it first saw each
/// (20 times the 30 s settle: 10 minutes). A run that a cancel cleared gets no `run.completed`.
pub const LATE_RECORD_WAITS: u32 = 20;

/// How a follow runs. Tests shorten the intervals; `max_cycles` bounds a follow for a test (`None` follows until stale).
#[derive(Clone, Debug)]
pub struct SessionWatchOptions {
    pub session: String,
    pub json: bool,
    pub interval: Duration,
    pub heartbeat: Duration,
    pub stale_after: Duration,
    /// How long a follow holds back a status transition whose records have not come ([`crate::watch::COMPLETED_SETTLE`]).
    pub settle: Duration,
    pub max_cycles: Option<u32>,
}

impl SessionWatchOptions {
    /// The options of `ham watch --session <name>`.
    pub fn of(a: &ham_core::command::WatchSessionArgs, json: bool) -> Self {
        Self {
            session: a.session.clone(),
            json,
            interval: DEFAULT_INTERVAL,
            heartbeat: a
                .heartbeat_s
                .map_or(DEFAULT_HEARTBEAT, |s| Duration::from_secs(u64::from(s))),
            stale_after: a
                .stale_after_s
                .map_or(DEFAULT_STALE_AFTER, |s| Duration::from_secs(u64::from(s))),
            settle: crate::watch::COMPLETED_SETTLE,
            max_cycles: None,
        }
    }
}

fn now_text() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    harness_protocol::common::rfc3339_of_unix(i64::try_from(secs).unwrap_or(i64::MAX))
}

/// What one read of the session found.
struct Read {
    /// Every run of the session that was read in this process, by id: its summary from its latest GET.
    runs: BTreeMap<String, RunSummary>,
    /// The outstanding transitions of those runs, as a read that does not wait gives them.
    open: Vec<Transition>,
    /// The transitions of the runs read now that are ready to print: the same with the transitions whose records have not come held
    /// back until the settle time passed.
    settled: Vec<Transition>,
    /// The runs read now.
    fresh: Vec<String>,
    /// The runs the session holds, read or not yet.
    count: usize,
}

/// The words of a failed read: what could not be read.
fn read_error(what: &str, e: &ApiError) -> String {
    format!(
        "{what} could not be read: {}",
        ham_core::sanitize::sanitize_line(&e.to_string())
    )
}

/// The state a follow keeps between reads, in memory only (root invariant 5).
#[derive(Default)]
struct Known {
    /// The runs of the session, from the list and the runs' own reads.
    runs: BTreeSet<String>,
    /// When the follow first saw a status transition whose records had not come.
    first_seen: BTreeMap<(String, String), Instant>,
    /// Each run's latest read: its summary and its outstanding transitions as they are.
    last: BTreeMap<String, (RunSummary, Vec<Transition>)>,
    /// The number of the read that read each run last.
    read_in: BTreeMap<String, u64>,
    /// The runs that are terminal and whose transitions were all printed with every record: not read again.
    finished: BTreeSet<String>,
    /// The newest `createdAt` the previous list held, in Unix seconds; `None` lists every page.
    newest: Option<i64>,
    /// The reads so far.
    reads: u64,
}

fn is_open(s: &RunSummary) -> bool {
    s.status == GoalStatus::Active
}

/// One read: the ids of the session's runs from the list, then each run's own GET and harness shard. `bound` is a follow's: the list back
/// to the previous read (with [`LIST_LAG_MARGIN_S`]) and at most that many runs, those read longest ago first; `None` (`--once`) lists
/// every page and reads every run. Any read that fails fails the whole read: what was read so far is never a result.
async fn read<P: ControlPlane>(
    api: &Api<P>,
    session: &str,
    known: &mut Known,
    bound: Option<usize>,
    settle: Duration,
) -> Result<Read, String> {
    known.reads += 1;
    let mark = bound.and(known.newest).map(|n| n - LIST_LAG_MARGIN_S);
    let (list, cut) = api
        .runs_back_to(mark, MAX_LIST_PAGES)
        .await
        .map_err(|e| read_error("the list of runs", &e))?;
    for r in &list {
        if r.watch_session.as_deref() == Some(session) {
            known.runs.insert(r.run_id.clone());
        }
    }
    let newest = list
        .iter()
        .filter_map(|r| harness_protocol::common::parse_utc_unix(&r.created_at))
        .max();
    // A list that the page bound cut short is read whole next time, so no run is left behind it.
    known.newest = if cut { None } else { newest.max(known.newest) };
    let mut due: Vec<String> = known
        .runs
        .iter()
        .filter(|r| !known.finished.contains(*r))
        .cloned()
        .collect();
    due.sort_by_key(|r| (known.read_in.get(r).copied().unwrap_or(0), r.clone()));
    if let Some(n) = bound {
        due.truncate(n);
    }
    let mut settled = Vec::new();
    let mut fresh = Vec::new();
    for run_id in due {
        let detail = api
            .get_run(&run_id)
            .await
            .map_err(|e| read_error(&format!("run {run_id}"), &e))?;
        let summary = detail.summary;
        // The run's own read is the stage's record of its session: a run that does not name it (any more) is left out.
        if summary.watch_session.as_deref() != Some(session) {
            known.runs.remove(&run_id);
            known.last.remove(&run_id);
            known.read_in.remove(&run_id);
            continue;
        }
        let events = api
            .events_all(&run_id, 0)
            .await
            .map_err(|e| read_error(&format!("the harness events of run {run_id}"), &e))?;
        let all = outstanding(&summary, transitions(&summary, &events, true));
        let waited = outstanding(&summary, transitions(&summary, &events, false));
        for t in &all {
            let key = (t.run_id.clone(), t.transition_id.clone());
            let seen = *known.first_seen.entry(key).or_insert_with(Instant::now);
            let ready = waited.iter().any(|w| w.transition_id == t.transition_id)
                || seen.elapsed() >= settle;
            if ready {
                settled.push(t.clone());
            }
        }
        known.read_in.insert(run_id.clone(), known.reads);
        known.last.insert(run_id.clone(), (summary, all));
        fresh.push(run_id);
    }
    let mut out = Read {
        runs: BTreeMap::new(),
        open: Vec::new(),
        settled,
        fresh,
        count: known.runs.len(),
    };
    for (id, (summary, all)) in &known.last {
        out.runs.insert(id.clone(), summary.clone());
        out.open.extend(all.iter().cloned());
    }
    Ok(out)
}

fn counts(r: &Read) -> Counts {
    Counts {
        runs: r.count,
        open: r.runs.values().filter(|s| is_open(s)).count(),
        outstanding: r.open.len(),
    }
}

fn silent(r: &Read) -> Vec<(String, String)> {
    r.runs
        .values()
        .filter_map(|s| {
            s.session_silent_since
                .as_deref()
                .map(|at| (s.run_id.clone(), ham_core::sanitize::sanitize_line(at)))
        })
        .collect()
}

fn emit(out: &mut impl Write, json: bool, v: serde_json::Value, plain: String) {
    let line = if json { v.to_string() } else { plain };
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn registered(out: &mut impl Write, o: &SessionWatchOptions, s: &RunSummary) {
    emit(
        out,
        o.json,
        registered_json(&o.session, &s.run_id, s.status),
        registered_plain(&o.session, &s.run_id, s.status),
    );
}

fn transition(out: &mut impl Write, o: &SessionWatchOptions, t: &Transition) {
    emit(out, o.json, t.json(&o.session), t.plain(&o.session));
}

/// `ham watch --session <name> --once`: one complete read, the runs, their outstanding transitions and a last line with the counts. Exit
/// 0 only for a session with at least one run whose reads all succeeded; 1 for an empty session and for any read that failed.
pub async fn once<P: ControlPlane>(
    api: &Api<P>,
    o: &SessionWatchOptions,
    mut out: impl Write,
) -> i32 {
    let mut known = Known::default();
    match read(api, &o.session, &mut known, None, Duration::ZERO).await {
        Err(why) => {
            emit(
                &mut out,
                o.json,
                stale_json(&o.session, None, &why),
                format!(
                    "session {}: {why}; nothing here says the runs are fine",
                    o.session
                ),
            );
            ERROR
        }
        Ok(r) if r.runs.is_empty() => {
            let words = empty_sentence(&o.session);
            emit(
                &mut out,
                o.json,
                serde_json::json!({"session": o.session, "empty": {"message": words}}),
                words.clone(),
            );
            ERROR
        }
        Ok(r) => {
            for s in r.runs.values() {
                registered(&mut out, o, s);
            }
            for t in &r.open {
                transition(&mut out, o, t);
            }
            let c = counts(&r);
            emit(
                &mut out,
                o.json,
                summary_json(&o.session, c),
                summary_plain(&o.session, c),
            );
            0
        }
    }
}

/// What the heartbeat and the stale line of a follow say: the last complete read and what it found, and the error of the last read.
#[derive(Default)]
struct Beat {
    last_read: Option<(Instant, String)>,
    last_beat: Option<Instant>,
    counts: Counts,
    silent: Vec<(String, String)>,
    last_error: Option<String>,
}

impl Beat {
    /// When the next heartbeat is due; `None` before the first complete read.
    fn due(&self, every: Duration) -> Option<Instant> {
        self.last_read.as_ref()?;
        Some(self.last_beat.map_or_else(Instant::now, |b| b + every))
    }

    fn beat(&mut self, out: &mut impl Write, o: &SessionWatchOptions) {
        if let Some((_, at)) = &self.last_read {
            emit(
                out,
                o.json,
                heartbeat_json(&o.session, at, self.counts, &self.silent),
                heartbeat_plain(&o.session, at, self.counts, &self.silent),
            );
            self.last_beat = Some(Instant::now());
        }
    }

    /// When the follow is stale: `stale_after` after the last complete read, or after the start.
    fn stale_at(&self, started: Instant, stale_after: Duration) -> Instant {
        self.last_read.as_ref().map_or(started, |(at, _)| *at) + stale_after
    }

    fn stale(&self, out: &mut impl Write, o: &SessionWatchOptions) {
        let why = self.last_error.clone().unwrap_or_else(|| {
            format!(
                "the stage did not answer a read within {} seconds",
                o.stale_after.as_secs()
            )
        });
        let at = self.last_read.as_ref().map(|(_, t)| t.as_str());
        emit(
            out,
            o.json,
            stale_json(&o.session, at, &why),
            stale_plain(&o.session, at, &why),
        );
    }
}

/// Runs `fut` (a read, or the wait between reads) while the heartbeats come on time; `None` when the follow became stale first, after
/// its stale line.
async fn tend<F: Future>(
    out: &mut impl Write,
    o: &SessionWatchOptions,
    beat: &mut Beat,
    started: Instant,
    fut: F,
) -> Option<F::Output> {
    tokio::pin!(fut);
    loop {
        let stale_at = tokio::time::Instant::from_std(beat.stale_at(started, o.stale_after));
        let due = beat.due(o.heartbeat);
        let beat_at = tokio::time::Instant::from_std(due.unwrap_or_else(Instant::now));
        tokio::select! {
            biased;
            v = &mut fut => return Some(v),
            () = tokio::time::sleep_until(stale_at) => {
                beat.stale(out, o);
                return None;
            }
            () = tokio::time::sleep_until(beat_at), if due.is_some() => beat.beat(out, o),
        }
    }
}

/// `ham watch --session <name>`: the follow. The first read lists every page; later reads list back to the previous one and read the runs
/// that may still change, at most [`MAX_RUN_READS`] a read. Each outstanding transition is printed once (by run and id), and once more
/// when its missing records came; a heartbeat line every `heartbeat`, also while a read waits; when no read completed for `stale_after`,
/// one stale line and exit 1. It never returns 0: it ends stale, or (a test) after `max_cycles` reads with 1.
pub async fn follow<P: ControlPlane>(
    api: &Api<P>,
    o: &SessionWatchOptions,
    mut out: impl Write,
) -> i32 {
    let mut known = Known::default();
    let mut printed = Printed::default();
    let mut registered_runs: BTreeSet<String> = BTreeSet::new();
    let mut beat = Beat::default();
    let started = Instant::now();
    let mut cycle: u32 = 0;
    loop {
        cycle += 1;
        let reading = read(api, &o.session, &mut known, Some(MAX_RUN_READS), o.settle);
        let Some(got) = tend(&mut out, o, &mut beat, started, reading).await else {
            return ERROR;
        };
        match got {
            Ok(r) => {
                for s in r.runs.values() {
                    if registered_runs.insert(s.run_id.clone()) {
                        registered(&mut out, o, s);
                    }
                }
                for t in &r.settled {
                    if printed.offer(t) {
                        transition(&mut out, o, t);
                    }
                }
                // A run that is terminal is not read again once each of its transitions was printed with every record, or was printed and
                // has waited [`LATE_RECORD_WAITS`] settle times for the records it names (a run a cancel cleared gets no `run.completed`).
                for id in &r.fresh {
                    if let Some((s, all)) = known.last.get(id)
                        && s.status.is_terminal()
                        && all.iter().all(|t| {
                            printed.done(t)
                                || (printed.was(t)
                                    && known
                                        .first_seen
                                        .get(&(t.run_id.clone(), t.transition_id.clone()))
                                        .is_some_and(|at| {
                                            at.elapsed() >= o.settle * LATE_RECORD_WAITS
                                        }))
                        })
                    {
                        known.finished.insert(id.clone());
                    }
                }
                beat.counts = counts(&r);
                beat.silent = silent(&r);
                beat.last_read = Some((Instant::now(), now_text()));
                beat.last_error = None;
            }
            Err(why) => {
                beat.last_error = Some(why.clone());
                if Instant::now() >= beat.stale_at(started, o.stale_after) {
                    beat.stale(&mut out, o);
                    return ERROR;
                }
                eprintln!("ham: session {}: {why}; reading again", o.session);
            }
        }
        if beat.due(o.heartbeat).is_some_and(|t| t <= Instant::now()) {
            beat.beat(&mut out, o);
        }
        if o.max_cycles.is_some_and(|m| cycle >= m) {
            return ERROR;
        }
        let waiting = tokio::time::sleep(o.interval);
        if tend(&mut out, o, &mut beat, started, waiting)
            .await
            .is_none()
        {
            return ERROR;
        }
    }
}

/// `ham watch --session <name> --oldest` (issue 1251): the waiter of a coordinator. It reads the stage as a follow does (the same reads, the
/// same bounds, the same heartbeats and stale line) and prints nothing of a run but, once, the oldest outstanding transition of the
/// session, as the one `transition` line a follow prints, then returns 0. It picks only once every run of the session that the list names
/// was read in this call, so a run that one read's bound left out cannot hide an older transition, and it prints the oldest only when it
/// is settled (its records came, or `settle` passed since this call first saw it): until then it waits and prints no newer one, so a
/// transition whose zip lands late cannot be passed by a newer one. Every call starts afresh from the stage: a call before the `--ack` of
/// that transition prints it again, a call after it the next oldest. It never acknowledges; it ends stale with 1 as a follow does, or (a test) after
/// `max_cycles` reads with 1.
pub async fn oldest<P: ControlPlane>(
    api: &Api<P>,
    o: &SessionWatchOptions,
    mut out: impl Write,
) -> i32 {
    let mut known = Known::default();
    // The settled outstanding transitions of each run, from the run's latest read in this call.
    let mut settled: BTreeMap<String, Vec<Transition>> = BTreeMap::new();
    let mut beat = Beat::default();
    let started = Instant::now();
    let mut cycle: u32 = 0;
    loop {
        cycle += 1;
        let reading = read(api, &o.session, &mut known, Some(MAX_RUN_READS), o.settle);
        let Some(got) = tend(&mut out, o, &mut beat, started, reading).await else {
            return ERROR;
        };
        match got {
            Ok(r) => {
                for id in &r.fresh {
                    let of_run = r.settled.iter().filter(|t| &t.run_id == id).cloned();
                    settled.insert(id.clone(), of_run.collect());
                }
                settled.retain(|id, _| known.last.contains_key(id));
                let every_run_read = known.runs.iter().all(|id| known.read_in.contains_key(id));
                // The oldest of every outstanding transition, settled or not; printed once it is settled, in its settled form.
                let open: Vec<Transition> = known
                    .last
                    .values()
                    .flat_map(|(_, all)| all.iter().cloned())
                    .collect();
                let ready = oldest_of(&open).and_then(|first| {
                    settled
                        .get(&first.run_id)?
                        .iter()
                        .find(|t| t.transition_id == first.transition_id)
                });
                if every_run_read && let Some(t) = ready {
                    transition(&mut out, o, t);
                    return 0;
                }
                beat.counts = counts(&r);
                beat.silent = silent(&r);
                beat.last_read = Some((Instant::now(), now_text()));
                beat.last_error = None;
            }
            Err(why) => {
                beat.last_error = Some(why.clone());
                if Instant::now() >= beat.stale_at(started, o.stale_after) {
                    beat.stale(&mut out, o);
                    return ERROR;
                }
                eprintln!("ham: session {}: {why}; reading again", o.session);
            }
        }
        if beat.due(o.heartbeat).is_some_and(|t| t <= Instant::now()) {
            beat.beat(&mut out, o);
        }
        if o.max_cycles.is_some_and(|m| cycle >= m) {
            return ERROR;
        }
        let waiting = tokio::time::sleep(o.interval);
        if tend(&mut out, o, &mut beat, started, waiting)
            .await
            .is_none()
        {
            return ERROR;
        }
    }
}

/// Whether `transition_id` is a transition of `run_id` as the stage answers it now: the run's own read and its harness shard, every
/// transition counted, the acknowledged ones included.
async fn is_transition<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    transition_id: &str,
) -> Result<bool, ApiError> {
    let summary = api.get_run(run_id).await?.summary;
    let events = api.events_all(run_id, 0).await?;
    Ok(transitions(&summary, &events, true)
        .iter()
        .any(|t| t.transition_id == transition_id))
}

/// `ham watch --session <name> --ack <runId>:<transitionId>`: the run's own read first, then one POST. An id that is no transition of the
/// run as the stage answers it is refused before the POST, so a typo uses none of the run's slots. Exit 0 on the stage's 200 (the line says
/// whether the id was new), 1 with the stage's sentence otherwise.
pub async fn ack<P: ControlPlane>(
    api: &Api<P>,
    session: &str,
    a: &ham_core::command::WatchAck,
    json: bool,
    mut out: impl Write,
) -> i32 {
    match is_transition(api, &a.run_id, &a.transition_id).await {
        Ok(true) => {}
        Ok(false) => {
            eprintln!(
                "ham: {} is no transition of run {} as the stage answers it; nothing was recorded (ham watch --session {session} --once lists the ids)",
                a.transition_id, a.run_id
            );
            return ERROR;
        }
        Err(ApiError::Http { error, .. }) => {
            eprintln!("ham: {}", ham_core::sanitize::sanitize_line(&error.message));
            return ERROR;
        }
        Err(e) => {
            eprintln!(
                "ham: the run could not be read, so nothing was recorded: {}",
                ham_core::sanitize::sanitize_line(&e.to_string())
            );
            return ERROR;
        }
    }
    match api.ack_watch(&a.run_id, session, &a.transition_id).await {
        Ok(answer) => {
            emit(
                &mut out,
                json,
                ack_json(session, &answer),
                ack_plain(session, &answer),
            );
            0
        }
        Err(ApiError::Http { error, .. }) => {
            eprintln!("ham: {}", ham_core::sanitize::sanitize_line(&error.message));
            ERROR
        }
        Err(e) => {
            eprintln!("ham: the acknowledgment was not recorded: {e}");
            ERROR
        }
    }
}

/// The refusal of a session watch with several backends and no `--backend`: a session lives on one stage.
pub const SEVERAL_BACKENDS: &str =
    "with several backends, name the backend of the session with --backend <alias>";
