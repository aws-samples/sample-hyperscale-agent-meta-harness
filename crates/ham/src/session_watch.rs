//! `ham watch --session <name>` (issue 1245): one watch for every run a coordinator started with `--session <name>`. It reads each
//! stage alone (with several backends, each backend's stage on its own: see the end of this note), so every start and every reconnect
//! reconciles from the stage's own records, and a reader that was away sees what it missed:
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
//!
//! Several backends (issue 1271): with two backends or more and none named with `--backend`, one watch covers every backend. Each backend
//! is read on its own, as above, through an [`Api`] aimed at it (`Api::on`) and with its own state, at its own pace, so a backend that
//! fails or is slow fails its own read and holds up no other; every line about a run names its backend (`backend` in `--json`, ` on
//! <alias>` after the run id). A heartbeat names each backend's last complete read and counts and the backends whose last read failed; the
//! follow is stale, names each backend that had no complete read for `stale_after` and exits 1. `--once` reads every backend at once and
//! exits 0 only when every backend was read; `--oldest` picks only once every backend had a complete read that read every run its list
//! names. `--ack` goes to the backend that holds the run (the run map, else every backend is asked). With one backend, or `--backend`,
//! every line is what it is without backends. No route or member is new.

use crate::api::{Api, ApiError};
use crate::http::ControlPlane;
use ham_core::exit::{ERROR, TROUBLE};
use ham_core::session_watch::{
    BackendState, Counts, Printed, Transition, ack_json_on, ack_plain_on, empty_sentence,
    heartbeat_json, heartbeat_json_of, heartbeat_plain, heartbeat_plain_of, oldest_of, outstanding,
    registered_json, registered_json_on, registered_plain, registered_plain_on, stale_json,
    stale_json_of, stale_plain, stale_plain_of, summary_json, summary_json_of, summary_plain,
    summary_plain_of, transitions,
};
use ham_core::session_watch::{Kind, Readiness, progress_transition};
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
    /// Issue 1350: the age of a run's newest session event from which a read gives a `no_progress` transition (`--no-progress-after`);
    /// `None` gives none.
    pub no_progress_after: Option<Duration>,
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
            no_progress_after: a
                .no_progress_after_s
                .map(|s| Duration::from_secs(u64::from(s))),
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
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
    /// Issue 1304: the transitions, by run and id, whose status is past its settle time: this process first saw it at least that long ago,
    /// or its record is that old. A zip still missing then will not come, and the notice says the run ended without one.
    late: BTreeSet<(String, String)>,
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
    /// Issue 1304: the transitions past their settle time ([`Read::late`]); once late, a transition stays late.
    late: BTreeSet<(String, String)>,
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
    late_after: Duration,
    no_progress_after: Option<Duration>,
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
        // Issue 1350: the run's quiet session, when the watch has a threshold; it waits for no record, so both lists hold it. Only a
        // list that takes it is sorted again, so a watch without a threshold keeps the order `transitions` gives.
        let quiet = progress_transition(&summary, no_progress_after);
        let with_quiet = |mut ts: Vec<Transition>| {
            if let Some(q) = &quiet {
                ts.push(q.clone());
                ts.sort_by(|a, b| a.transition_id.cmp(&b.transition_id));
            }
            ts
        };
        let all = outstanding(&summary, with_quiet(transitions(&summary, &events, true)));
        let waited = outstanding(&summary, with_quiet(transitions(&summary, &events, false)));
        for t in &all {
            let key = (t.run_id.clone(), t.transition_id.clone());
            let seen = *known
                .first_seen
                .entry(key.clone())
                .or_insert_with(Instant::now);
            if seen.elapsed() >= late_after
                || ham_core::session_watch::record_older_than(
                    &t.transition_id,
                    now_ms(),
                    late_after,
                )
            {
                known.late.insert(key);
            }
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
        late: known.late.clone(),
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

/// Whether `t` is past its settle time in `r` (issue 1304).
fn is_late(r: &Read, t: &Transition) -> bool {
    r.late
        .contains(&(t.run_id.clone(), t.transition_id.clone()))
}

fn transition(out: &mut impl Write, o: &SessionWatchOptions, t: &Transition, late: bool) {
    emit(
        out,
        o.json,
        t.json_at(&o.session, None, late),
        t.plain_at(&o.session, None, late),
    );
}

/// `ham watch --session <name> --once`: one complete read, the runs, their outstanding transitions and a last line with the counts. Exit
/// 0 only for a session with at least one run whose reads all succeeded; 1 for an empty session and for any read that failed.
pub async fn once<P: ControlPlane>(
    api: &Api<P>,
    o: &SessionWatchOptions,
    mut out: impl Write,
) -> i32 {
    if let Some(aliases) = api.multi_aliases() {
        return once_all(api, o, &aliases, out).await;
    }
    let mut known = Known::default();
    match read(
        api,
        &o.session,
        &mut known,
        None,
        Duration::ZERO,
        o.settle,
        o.no_progress_after,
    )
    .await
    {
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
                transition(&mut out, o, t, is_late(&r, t));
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
    if let Some(aliases) = api.multi_aliases() {
        return follow_all(api, o, &aliases, out).await;
    }
    let mut known = Known::default();
    let mut printed = Printed::default();
    let mut registered_runs: BTreeSet<String> = BTreeSet::new();
    let mut beat = Beat::default();
    let started = Instant::now();
    let mut cycle: u32 = 0;
    loop {
        cycle += 1;
        let reading = read(
            api,
            &o.session,
            &mut known,
            Some(MAX_RUN_READS),
            o.settle,
            o.settle,
            o.no_progress_after,
        );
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
                        transition(&mut out, o, t, is_late(&r, t));
                    }
                }
                finish(&mut known, &printed, &r.fresh, o.settle);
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

/// A run that is terminal is not read again once each of its transitions was printed with every record, or was printed and has waited
/// [`LATE_RECORD_WAITS`] settle times for the records it names (a run a cancel cleared gets no `run.completed`).
fn finish(known: &mut Known, printed: &Printed, fresh: &[String], settle: Duration) {
    for id in fresh {
        if let Some((s, all)) = known.last.get(id)
            && s.status.is_terminal()
            && all.iter().all(|t| {
                printed.done(t)
                    || (printed.was(t)
                        && known
                            .first_seen
                            .get(&(t.run_id.clone(), t.transition_id.clone()))
                            .is_some_and(|at| at.elapsed() >= settle * LATE_RECORD_WAITS))
            })
        {
            known.finished.insert(id.clone());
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
    out: impl Write,
) -> i32 {
    waiter(api, o, None, out).await
}

/// `ham watch --session <name> --until <kind>[,<kind>...]` (issue 1350): [`oldest`] over the outstanding transitions whose kind `kinds`
/// names or whose notice is a blocker. It prints the oldest of them once it is settled and returns 0 when its kind is named (a named
/// blocker too) and [`TROUBLE`] when it is a blocker of a kind it was not told to wait for; a transition of neither kind (an `artifact_ready`
/// that was not named, a held run) never ends the wait. A stale watch returns 1 as [`oldest`] does. It never acknowledges.
pub async fn until<P: ControlPlane>(
    api: &Api<P>,
    o: &SessionWatchOptions,
    kinds: &[Kind],
    out: impl Write,
) -> i32 {
    waiter(api, o, Some(kinds), out).await
}

/// Whether `--until <kinds>` waits for `t`: its kind is named, or its notice (with `late`) is a blocker. Without kinds (`--oldest`), every
/// transition.
fn wanted(kinds: Option<&[Kind]>, t: &Transition, late: bool) -> bool {
    kinds.is_none_or(|k| k.contains(&t.kind) || t.notice(late).readiness == Readiness::Blocker)
}

/// The code a waiter returns for the transition it printed: 0, or [`TROUBLE`] for a blocker `--until` did not name.
fn code_of(kinds: Option<&[Kind]>, t: &Transition) -> i32 {
    match kinds {
        Some(k) if !k.contains(&t.kind) => TROUBLE,
        _ => 0,
    }
}

/// [`oldest`] and [`until`]: `kinds` is `None` for `--oldest`.
async fn waiter<P: ControlPlane>(
    api: &Api<P>,
    o: &SessionWatchOptions,
    kinds: Option<&[Kind]>,
    mut out: impl Write,
) -> i32 {
    if let Some(aliases) = api.multi_aliases() {
        return oldest_all(api, o, kinds, &aliases, out).await;
    }
    let mut known = Known::default();
    // The settled outstanding transitions of each run, from the run's latest read in this call.
    let mut settled: BTreeMap<String, Vec<Transition>> = BTreeMap::new();
    let mut beat = Beat::default();
    let started = Instant::now();
    let mut cycle: u32 = 0;
    loop {
        cycle += 1;
        let reading = read(
            api,
            &o.session,
            &mut known,
            Some(MAX_RUN_READS),
            o.settle,
            o.settle,
            o.no_progress_after,
        );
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
                    .filter(|t| wanted(kinds, t, is_late(&r, t)))
                    .collect();
                let ready = oldest_of(&open).and_then(|first| {
                    settled
                        .get(&first.run_id)?
                        .iter()
                        .find(|t| t.transition_id == first.transition_id)
                });
                if every_run_read && let Some(t) = ready {
                    transition(&mut out, o, t, is_late(&r, t));
                    return code_of(kinds, t);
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
    // Issue 1350: the id of a `no_progress` transition is the run's newest session event, whatever the threshold of the watch that showed it.
    if summary
        .progress
        .as_deref()
        .is_some_and(|p| p.event_id == transition_id)
    {
        return Ok(true);
    }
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
            // Issue 1271: with several backends and none named, the run's own read found its backend; the line names it.
            // Issue 1302: a run of one stage reached under several aliases names them all, as `ham runs` does.
            let backend = api
                .multi_aliases()
                .and_then(|_| api.plane().backend_field(&a.run_id));
            emit(
                &mut out,
                json,
                ack_json_on(session, &answer, backend.as_deref()),
                ack_plain_on(session, &answer, backend.as_deref()),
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

// ---- several backends (issue 1271) ----------------------------------------------------------------------------------------------------

/// What one read of one backend ends with: the backend's place, its [`Known`] back from the read, and the read.
type Ended = (usize, Known, Result<Read, String>);

/// One backend of a watch over several (issue 1271): its own [`Api`], aimed at it, and its own [`Known`], so a read that fails is that
/// backend's alone; and what the lines say of it.
struct Each<P> {
    alias: String,
    api: Api<P>,
    /// `None` while its read is in flight: the read holds it.
    known: Option<Known>,
    printed: Printed,
    registered: BTreeSet<String>,
    /// The time of its last complete read, and the time as the lines show it.
    last_read: Option<(Instant, String)>,
    counts: Counts,
    silent: Vec<(String, String)>,
    /// Why its last read failed; `None` once a read completed.
    error: Option<String>,
    /// Its outstanding transitions as its latest complete read gives them.
    open: Vec<Transition>,
    /// `--oldest`: the settled outstanding transitions of each run, from the run's latest read in this call.
    settled: BTreeMap<String, Vec<Transition>>,
    /// Issue 1304: its transitions past their settle time, as its latest complete read gives them.
    late: BTreeSet<(String, String)>,
    /// Every run of the session that its list names was read in this call.
    every_run_read: bool,
    /// When its next read starts.
    next_at: Instant,
    /// The reads of it that ended, complete or not.
    reads: u32,
}

impl<P: ControlPlane> Each<P> {
    fn new(api: &Api<P>, alias: &str, started: Instant) -> Self {
        Self {
            alias: alias.to_string(),
            api: api.on(alias),
            known: Some(Known::default()),
            printed: Printed::default(),
            registered: BTreeSet::new(),
            last_read: None,
            counts: Counts::default(),
            silent: Vec::new(),
            error: None,
            open: Vec::new(),
            settled: BTreeMap::new(),
            late: BTreeSet::new(),
            every_run_read: false,
            next_at: started,
            reads: 0,
        }
    }

    /// Since when it has gone without a complete read: its last one, or the start of the watch.
    fn since(&self, started: Instant) -> Instant {
        self.last_read.as_ref().map_or(started, |(at, _)| *at)
    }

    fn state(&self, started: Instant, now: Instant) -> BackendState {
        BackendState {
            alias: self.alias.clone(),
            last_read: self.last_read.as_ref().map(|(_, t)| t.clone()),
            counts: self.counts,
            silent: self.silent.clone(),
            error: self.error.clone(),
            quiet: now.saturating_duration_since(self.since(started)),
        }
    }

    /// What a complete read leaves for the lines.
    fn done(&mut self, r: &Read) {
        self.counts = counts(r);
        self.silent = silent(r);
        self.last_read = Some((Instant::now(), now_text()));
        self.error = None;
        self.open.clone_from(&r.open);
        self.late.clone_from(&r.late);
        if let Some(k) = &self.known {
            self.every_run_read = k.runs.iter().all(|id| k.read_in.contains_key(id));
        }
    }
}

fn states<P: ControlPlane>(each: &[Each<P>], started: Instant, now: Instant) -> Vec<BackendState> {
    each.iter().map(|e| e.state(started, now)).collect()
}

/// The reads of a follow or `--oldest` over several backends. Each backend is read on its own, at its own pace: its next read starts one
/// `interval` after its last one ended, whatever the others do, so a backend that is slow or fails holds up no other. `handle` takes each
/// complete read and returns `Some(code)` to end the watch. A heartbeat every `heartbeat` once one backend had a complete read; when one
/// backend had no complete read for `stale_after`, one stale line that names each such backend, and 1. With `max_cycles` (a test) it ends
/// with 1 once every backend's reads reached it.
async fn drive<P, W, H>(
    api: &Api<P>,
    o: &SessionWatchOptions,
    aliases: &[String],
    out: &mut W,
    mut handle: H,
) -> i32
where
    P: ControlPlane,
    W: Write,
    H: FnMut(&mut [Each<P>], usize, &Read, &mut W) -> Option<i32>,
{
    let started = Instant::now();
    let mut each: Vec<Each<P>> = aliases.iter().map(|a| Each::new(api, a, started)).collect();
    let mut set: tokio::task::JoinSet<Ended> = tokio::task::JoinSet::new();
    let mut last_beat: Option<Instant> = None;
    loop {
        let now = Instant::now();
        for (i, e) in each.iter_mut().enumerate() {
            if e.next_at <= now
                && let Some(mut known) = e.known.take()
            {
                let (api, session, settle) = (e.api.clone(), o.session.clone(), o.settle);
                let quiet = o.no_progress_after;
                set.spawn(async move {
                    let r = read(
                        &api,
                        &session,
                        &mut known,
                        Some(MAX_RUN_READS),
                        settle,
                        settle,
                        quiet,
                    )
                    .await;
                    (i, known, r)
                });
            }
        }
        let stale_at = each
            .iter()
            .map(|e| e.since(started))
            .min()
            .unwrap_or(started)
            + o.stale_after;
        let next_start = each
            .iter()
            .filter(|e| e.known.is_some())
            .map(|e| e.next_at)
            .min();
        // The first heartbeat follows the first read of every backend, as a watch of one backend beats after its first read; a backend whose
        // first read hangs holds it back one heartbeat at most.
        let due = each.iter().any(|e| e.last_read.is_some()).then(|| {
            last_beat.map_or_else(
                || {
                    if each.iter().all(|e| e.reads > 0) {
                        Instant::now()
                    } else {
                        started + o.heartbeat
                    }
                },
                |b| b + o.heartbeat,
            )
        });
        let at = |t: Option<Instant>| tokio::time::Instant::from_std(t.unwrap_or(now));
        tokio::select! {
            biased;
            Some(joined) = set.join_next() => {
                let Ok((i, known, got)) = joined else {
                    eprintln!("ham: session {}: a read of a backend ended without an answer", o.session);
                    return ERROR;
                };
                let e = &mut each[i];
                e.known = Some(known);
                e.reads += 1;
                e.next_at = Instant::now() + o.interval;
                match got {
                    Ok(r) => {
                        if let Some(code) = handle(&mut each, i, &r, out) {
                            return code;
                        }
                    }
                    Err(why) => {
                        eprintln!("ham: session {}: {}: {why}; reading again", o.session, e.alias);
                        e.error = Some(why);
                    }
                }
                if o.max_cycles.is_some_and(|m| each.iter().all(|e| e.reads >= m)) {
                    return ERROR;
                }
            }
            () = tokio::time::sleep_until(tokio::time::Instant::from_std(stale_at)) => {
                let s = states(&each, started, Instant::now().max(stale_at));
                emit(
                    out,
                    o.json,
                    stale_json_of(&o.session, &s, o.stale_after),
                    stale_plain_of(&o.session, &s, o.stale_after),
                );
                return ERROR;
            }
            () = tokio::time::sleep_until(at(due)), if due.is_some() => {
                let s = states(&each, started, Instant::now());
                emit(out, o.json, heartbeat_json_of(&o.session, &s), heartbeat_plain_of(&o.session, &s));
                last_beat = Some(Instant::now());
            }
            () = tokio::time::sleep_until(at(next_start)), if next_start.is_some() => {}
        }
    }
}

/// [`follow`] over several backends: every line about a run names its backend; each transition is printed once.
async fn follow_all<P: ControlPlane>(
    api: &Api<P>,
    o: &SessionWatchOptions,
    aliases: &[String],
    mut out: impl Write,
) -> i32 {
    drive(api, o, aliases, &mut out, |each, i, r, out| {
        let e = &mut each[i];
        let alias = Some(e.alias.as_str());
        for s in r.runs.values() {
            if e.registered.insert(s.run_id.clone()) {
                emit(
                    out,
                    o.json,
                    registered_json_on(&o.session, &s.run_id, s.status, alias),
                    registered_plain_on(&o.session, &s.run_id, s.status, alias),
                );
            }
        }
        for t in &r.settled {
            if e.printed.offer(t) {
                let late = is_late(r, t);
                emit(
                    out,
                    o.json,
                    t.json_at(&o.session, alias, late),
                    t.plain_at(&o.session, alias, late),
                );
            }
        }
        if let Some(known) = e.known.as_mut() {
            finish(known, &e.printed, &r.fresh, o.settle);
        }
        e.done(r);
        None
    })
    .await
}

/// [`oldest`] over several backends: the oldest outstanding transition of every backend, picked only once every backend had a complete
/// read in this call that read every run its list names, and printed only once it is settled; its line names its backend.
async fn oldest_all<P: ControlPlane>(
    api: &Api<P>,
    o: &SessionWatchOptions,
    kinds: Option<&[Kind]>,
    aliases: &[String],
    mut out: impl Write,
) -> i32 {
    drive(api, o, aliases, &mut out, |each, i, r, out| {
        let e = &mut each[i];
        for id in &r.fresh {
            let of_run = r.settled.iter().filter(|t| &t.run_id == id).cloned();
            e.settled.insert(id.clone(), of_run.collect());
        }
        if let Some(known) = &e.known {
            e.settled.retain(|id, _| known.last.contains_key(id));
        }
        e.done(r);
        if !each
            .iter()
            .all(|e| e.last_read.is_some() && e.every_run_read)
        {
            return None;
        }
        // The oldest of every outstanding transition of every backend, settled or not; printed once it is settled, in its settled form.
        let open: Vec<Transition> = each
            .iter()
            .flat_map(|e| {
                e.open.iter().filter(|t| {
                    let late = e
                        .late
                        .contains(&(t.run_id.clone(), t.transition_id.clone()));
                    wanted(kinds, t, late)
                })
            })
            .cloned()
            .collect();
        let first = oldest_of(&open)?;
        let (alias, t, late) = each.iter().find_map(|e| {
            e.settled
                .get(&first.run_id)?
                .iter()
                .find(|t| t.transition_id == first.transition_id)
                .map(|t| {
                    let late = e
                        .late
                        .contains(&(t.run_id.clone(), t.transition_id.clone()));
                    (e.alias.as_str(), t, late)
                })
        })?;
        emit(
            out,
            o.json,
            t.json_at(&o.session, Some(alias), late),
            t.plain_at(&o.session, Some(alias), late),
        );
        Some(code_of(kinds, t))
    })
    .await
}

/// [`once`] over several backends: one complete read of each, all at once. The `registered` lines of every backend that answered, in config
/// order, then their outstanding transitions, oldest first, each naming its backend, then the summary with each backend's counts and each
/// backend whose read failed. Exit 0 only when every backend was read and the session has a run; 1 otherwise.
async fn once_all<P: ControlPlane>(
    api: &Api<P>,
    o: &SessionWatchOptions,
    aliases: &[String],
    mut out: impl Write,
) -> i32 {
    let mut set = tokio::task::JoinSet::new();
    for (i, alias) in aliases.iter().enumerate() {
        let (api, session, settle) = (api.on(alias), o.session.clone(), o.settle);
        let quiet = o.no_progress_after;
        set.spawn(async move {
            let mut known = Known::default();
            (
                i,
                read(
                    &api,
                    &session,
                    &mut known,
                    None,
                    Duration::ZERO,
                    settle,
                    quiet,
                )
                .await,
            )
        });
    }
    let mut reads: Vec<Option<Result<Read, String>>> = aliases.iter().map(|_| None).collect();
    while let Some(joined) = set.join_next().await {
        if let Ok((i, r)) = joined {
            reads[i] = Some(r);
        }
    }
    let mut states: Vec<BackendState> = Vec::new();
    let mut transitions: Vec<(&str, &Transition, bool)> = Vec::new();
    let mut lines: Vec<(serde_json::Value, String)> = Vec::new();
    for (alias, r) in aliases.iter().zip(&reads) {
        let mut s = BackendState {
            alias: alias.clone(),
            ..BackendState::default()
        };
        match r {
            Some(Ok(r)) => {
                s.last_read = Some(now_text());
                s.counts = counts(r);
                for run in r.runs.values() {
                    lines.push((
                        registered_json_on(&o.session, &run.run_id, run.status, Some(alias)),
                        registered_plain_on(&o.session, &run.run_id, run.status, Some(alias)),
                    ));
                }
                transitions.extend(r.open.iter().map(|t| (alias.as_str(), t, is_late(r, t))));
            }
            Some(Err(why)) => s.error = Some(why.clone()),
            None => s.error = Some("the read ended without an answer".to_string()),
        }
        states.push(s);
    }
    let failed = states.iter().any(|s| s.error.is_some());
    if !failed && lines.is_empty() {
        let words = empty_sentence(&o.session);
        emit(
            &mut out,
            o.json,
            serde_json::json!({"session": o.session, "empty": {"message": words}}),
            words.clone(),
        );
        return ERROR;
    }
    transitions.sort_by(|a, b| {
        (&a.1.transition_id, &a.1.run_id, a.0).cmp(&(&b.1.transition_id, &b.1.run_id, b.0))
    });
    for (v, plain) in lines {
        emit(&mut out, o.json, v, plain);
    }
    for (alias, t, late) in transitions {
        emit(
            &mut out,
            o.json,
            t.json_at(&o.session, Some(alias), late),
            t.plain_at(&o.session, Some(alias), late),
        );
    }
    emit(
        &mut out,
        o.json,
        summary_json_of(&o.session, &states),
        summary_plain_of(&o.session, &states),
    );
    if failed || total_runs(&states) == 0 {
        return ERROR;
    }
    0
}

fn total_runs(states: &[BackendState]) -> usize {
    ham_core::session_watch::total(states).runs
}

/// `ham watch` without a run id over several backends and none named (issue 1271): before the follow, one line on standard error names
/// the run and its backend (none when `run_id` is empty: no backend held a run), then one line for each backend that did not answer, as
/// `ham runs` words it, since a newer run may be there. With one backend, or one named, it says nothing.
pub fn say_newest<P: ControlPlane>(api: &Api<P>, run_id: &str) {
    if api.multi_aliases().is_none() {
        return;
    }
    if !run_id.is_empty() {
        // Issue 1302: a run of one stage reached under several aliases names them all, as `ham runs` does.
        let alias = api
            .plane()
            .backend_field(run_id)
            .unwrap_or_else(|| "?".to_string());
        eprintln!("ham: watching {run_id}, the newest run, on backend {alias}");
    }
    if let Some(view) = api.plane().backend_view() {
        for banner in view.banners() {
            eprintln!("ham: {banner}; a newer run may be there");
        }
    }
}
