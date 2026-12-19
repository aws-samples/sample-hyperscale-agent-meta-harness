//! Issue 1346: the question and the notice of a session-disk stop name the folders that hold the space.
//!
//! A run stopped with `the session disk is read-only or full, workspace 245 MiB against a stop mark of 960 MiB, root 0 MiB free`, and its
//! question named no folder: the person had to guess what to ask the engine to free (a detached copy of the checkout, the npm cache and
//! temp files held the space). A disk stop now measures the checkout, the engine's npm cache, the engine's temp folder and `/tmp`, and its
//! question and notice name each measured folder with its MiB, largest first, within the 300 characters of the question. A stop with no
//! folder measured keeps its words byte for byte.
//!
//! The word tests build `DiskFull` directly; the probe tests walk folders in the test's own scratch folder; the driven run goes through the
//! real driver over in-memory streams with a scripted engine, a scripted disk and a paused clock, as `direct_disk_stop.rs` does.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::BoxFuture;
use agentd::acp::{AcpClient, Activity};
use agentd::direct::collector::DirectCollector;
use agentd::direct::context::ContextDir;
use agentd::direct::disk::{
    DiskCheck, DiskFull, DiskProbe, FolderUse, HostDisk, Limits, Reading, Signal, stop_folders,
};
use agentd::direct::driver::{
    DriverEnd, InputWiring, NoProbe, PromptPlan, Respawn, run_direct_stages,
};
use agentd::direct::failover::{FailoverPlan, ProbeAnswer, Route, RouteProbe};
use agentd::direct::input::{ChangedFiles, DigestSource, DigestSources, InputPolicy, TreeSource};
use agentd::direct::retry::RetryPolicy;
use agentd::engine::direct_words as words;
use agentd::events::{EventRecorder, Instruct};
use harness_protocol::direct::{InstructAction, InstructOrigin, MAX_NEEDS_INPUT_QUESTION_CHARS};
use harness_protocol::envelope::{Envelope, Payload};
use harness_protocol::planned::DISK_STOP_NOTICE_REASON;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use tokio::sync::{mpsc, watch};

const MODEL: &str = "us.anthropic.claude-opus-5-5";
const MODEL_B: &str = "global.anthropic.claude-opus-5-5";
const MODEL_C: &str = "us.anthropic.claude-sonnet-5-5";
const TOP: &str = "/mnt/workspace/run1/direct/repo";
const PROMPT: &str = "Add percent_change\nwith tests\n";

/// The folder sentence of the folders of [`measured`], largest first.
const HELD: &str =
    "In use: npm cache 700 MiB, checkout 245 MiB, /tmp at least 40 MiB, engine temp 3 MiB.";

// ---- the stops and the folders ---------------------------------------------------------------------------------------------

fn reading(root_free_mb: u64, workspace_used_mb: u64, writable: Option<bool>) -> Reading {
    Reading {
        root_free_mb: Some(root_free_mb),
        workspace_used_mb: Some(workspace_used_mb),
        workspace_partial: false,
        writable,
    }
}

/// The workspace is over its mark: 975 MiB of a 960 MiB mark.
fn full_stop() -> DiskFull {
    Limits::default().full(&reading(2400, 975, None)).unwrap()
}

/// The engine's text says read-only while both numbers show room.
fn read_only_stop() -> DiskFull {
    Limits::default()
        .full_with(&reading(2400, 245, None), Some(Signal::ReadOnly))
        .unwrap()
}

/// Issue 1375: the stop of the coordinator's note, the root volume with 0 MiB free; it takes no prompt.
fn no_room_stop() -> DiskFull {
    Limits::default()
        .full_with(&reading(0, 245, None), Some(Signal::ReadOnly))
        .unwrap()
}

/// The engine's text says no space left while both numbers show room.
fn refused_stop() -> DiskFull {
    Limits::default()
        .full_with(&reading(5343, 158, None), Some(Signal::NoSpace))
        .unwrap()
}

/// The four disk stops, each with its name and the commands its question must keep.
fn stops() -> Vec<(&'static str, DiskFull, &'static [&'static str])> {
    vec![
        ("full", full_stop(), &["`ham say`", "`ham finish`"]),
        (
            "read-only",
            read_only_stop(),
            &["`ham say`", "`ham finish`"],
        ),
        ("no room", no_room_stop(), &["`ham continue`"]),
        (
            "refused with room",
            refused_stop(),
            &["`ham say`", "`ham finish`"],
        ),
    ]
}

fn folder(name: &'static str, mib: u64, partial: bool) -> FolderUse {
    FolderUse { name, mib, partial }
}

/// The folders of the coordinator's note: the checkout, a large npm cache, the engine's temp folder and `/tmp`.
fn measured() -> Vec<FolderUse> {
    vec![
        folder("checkout", 245, false),
        folder("npm cache", 700, false),
        folder("engine temp", 3, false),
        folder("/tmp", 40, true),
    ]
}

fn with_folders(mut stop: DiskFull, engine: &str, folders: Vec<FolderUse>) -> DiskFull {
    stop.engine = engine.to_string();
    stop.folders = folders;
    stop
}

fn fits(q: &str) -> bool {
    q.chars().count() <= MAX_NEEDS_INPUT_QUESTION_CHARS
}

// ---- the words -------------------------------------------------------------------------------------------------------------

/// Each of the four disk stops names every measured folder with its MiB in the question and in the notice, largest first, `at least`
/// for a walk cut short, and keeps its commands within the 300 characters of the question.
#[test]
fn i1346q_each_disk_stop_names_each_folder_with_its_mib() {
    for (what, stop, commands) in stops() {
        let stop = with_folders(stop, "cline", measured());
        let q = stop.question();
        assert!(q.starts_with(HELD), "{what}: {q}");
        for command in commands {
            assert!(q.contains(command), "{what}: {command} in {q}");
        }
        assert!(q.contains("Cline"), "{what}: {q}");
        assert!(fits(&q), "{what}: {} characters: {q}", q.chars().count());
        let n = stop.notice();
        assert!(n.ends_with(&q), "{what}: {n}");
        assert!(n.contains(HELD), "{what}: {n}");
    }
}

/// The question of each kind, word for word, for a run of Cline with the folders of the coordinator's note.
#[test]
fn i1346q_the_question_of_each_disk_stop_reads_so() {
    let full = with_folders(full_stop(), "cline", measured());
    assert_eq!(
        full.question(),
        format!(
            "{HELD} Ask Cline with `ham say` to free space (Cline may not be able to answer while the disk is full), or end the run with `ham finish` and keep what exists."
        )
    );
    let read_only = with_folders(read_only_stop(), "cline", measured());
    assert_eq!(read_only.question(), full.question());
    let no_room = with_folders(no_room_stop(), "cline", measured());
    assert_eq!(
        no_room.question(),
        format!(
            "{HELD} No message can reach Cline while the root volume has no room, so the run ends with what exists; `ham continue` goes on from it in a new session on a fresh disk."
        )
    );
    let refused = with_folders(refused_stop(), "cline", measured());
    assert_eq!(
        refused.question(),
        format!(
            "{HELD} Send `ham say` to go on once the storage takes writes again (Cline may not be able to answer until then), or end the run with `ham finish` and keep what exists."
        )
    );
    // The notice of a full stop: its numbers, then the question.
    assert_eq!(
        full.notice(),
        format!(
            "The session disk is full, workspace 975 MiB against a stop mark of 960 MiB, root 2400 MiB free. Prompts fail until space is freed. {}",
            full.question()
        )
    );
}

/// The worst case: four folders, six-digit sizes and `at least` on each, for each engine the protocol names and for a run that names
/// none. Every folder is named and the question keeps its commands within 300 characters.
#[test]
fn i1346q_four_large_folders_cut_short_fit_the_question_with_its_commands() {
    let worst = vec![
        folder("checkout", 123_456, true),
        folder("npm cache", 123_456, true),
        folder("engine temp", 123_456, true),
        folder("/tmp", 123_456, true),
    ];
    for engine in ["cline", "opencode", "codex", ""] {
        for (what, stop, commands) in stops() {
            let stop = with_folders(stop, engine, worst.clone());
            let q = stop.question();
            assert!(
                fits(&q),
                "{what}/{engine}: {} characters: {q}",
                q.chars().count()
            );
            for name in ["checkout", "npm cache", "engine temp", "/tmp"] {
                assert!(
                    q.contains(&format!("{name} at least 123456 MiB")),
                    "{what}/{engine}: {name} in {q}"
                );
            }
            for command in commands {
                assert!(q.contains(command), "{what}/{engine}: {command} in {q}");
            }
            assert!(stop.notice().ends_with(&q), "{what}/{engine}");
        }
    }
}

/// A profile name of the longest form the protocol takes (32 characters) leaves no room for four large folders: the smallest go first,
/// the largest stays, and the commands are kept within 300 characters.
#[test]
fn i1346q_a_long_engine_name_drops_the_smallest_folders_and_keeps_the_commands() {
    let long = "a".repeat(32);
    let folders = vec![
        folder("checkout", 123_456, true),
        folder("npm cache", 223_456, true),
        folder("engine temp", 123_455, true),
        folder("/tmp", 123_454, true),
    ];
    let stop = with_folders(full_stop(), &long, folders);
    let q = stop.question();
    assert!(fits(&q), "{} characters: {q}", q.chars().count());
    assert!(
        q.starts_with("In use: npm cache at least 223456 MiB"),
        "{q}"
    );
    assert!(!q.contains("/tmp"), "{q}");
    assert!(q.contains("`ham say`") && q.contains("`ham finish`"), "{q}");
}

/// With no folder measured, every word of each stop is today's, byte for byte; and the folders change neither the error line, the
/// title, the cause nor the stop detail (and so not the run's label).
#[test]
fn i1346q_a_stop_with_no_folders_keeps_its_words_and_folders_keep_the_line() {
    let today = "Send a message with `ham say` that asks Cline to delete build output or temporary files (Cline may not be able to answer while the disk is full), or end the run with `ham finish` and keep what exists.";
    let full = with_folders(full_stop(), "cline", Vec::new());
    assert_eq!(full.question(), today);
    assert_eq!(
        full.notice(),
        format!(
            "The session disk is full, workspace 975 MiB against a stop mark of 960 MiB, root 2400 MiB free. Prompts fail until space is freed. {today}"
        )
    );
    let read_only = with_folders(read_only_stop(), "cline", Vec::new());
    assert_eq!(read_only.question(), words::disk_full_question("cline"));
    let no_room = with_folders(no_room_stop(), "cline", Vec::new());
    assert_eq!(no_room.question(), words::disk_full_no_room("cline"));
    let refused = with_folders(refused_stop(), "cline", Vec::new());
    assert_eq!(refused.question(), words::storage_refused_question("cline"));
    for (what, stop, _) in stops() {
        let bare = with_folders(stop.clone(), "cline", Vec::new());
        let named = with_folders(stop, "cline", measured());
        assert_eq!(named.line(), bare.line(), "{what}");
        assert_eq!(named.title(), bare.title(), "{what}");
        assert_eq!(named.cause(), bare.cause(), "{what}");
        assert_eq!(named.detail(), bare.detail(), "{what}");
        let head = bare.notice();
        let head = head.strip_suffix(&bare.question()).unwrap();
        assert!(named.notice().starts_with(head), "{what}");
    }
}

/// The engine's failure on every route with nothing naming the disk names no folder, whatever the caller gave it.
#[test]
fn i1346q_the_engine_fault_stop_names_no_folder() {
    let mut fault = Limits::default().engine_fault(&reading(5700, 40, None));
    fault.engine = "cline".to_string();
    let bare = fault.clone();
    fault.folders = measured();
    assert_eq!(fault.question(), words::engine_fault_question("cline"));
    assert_eq!(fault.notice(), bare.notice());
}

/// Folders of the same size keep the order they were measured in.
#[test]
fn i1346q_folders_of_one_size_keep_their_order() {
    let stop = with_folders(
        full_stop(),
        "cline",
        vec![
            folder("checkout", 5, false),
            folder("npm cache", 9, false),
            folder("engine temp", 5, false),
        ],
    );
    let q = stop.question();
    assert!(
        q.starts_with("In use: npm cache 9 MiB, checkout 5 MiB, engine temp 5 MiB. "),
        "{q}"
    );
}

// ---- the folders a session measures -----------------------------------------------------------------------------------------

/// A session names four folders: the checkout the probe walks, the npm cache in the engine's home, the engine's temp folder and `/tmp`.
#[test]
fn i1346q_a_session_names_the_checkout_the_npm_cache_the_engine_temp_and_tmp() {
    let got = stop_folders(
        Path::new("/mnt/workspace"),
        Path::new("/var/lib/agentd/run1/direct/home"),
        Path::new("/var/lib/agentd/run1/direct/tmp"),
    );
    assert_eq!(
        got,
        vec![
            ("checkout", PathBuf::from("/mnt/workspace")),
            (
                "npm cache",
                PathBuf::from("/var/lib/agentd/run1/direct/home/.npm")
            ),
            (
                "engine temp",
                PathBuf::from("/var/lib/agentd/run1/direct/tmp")
            ),
            ("/tmp", PathBuf::from("/tmp")),
        ]
    );
}

fn write_mib(path: &Path, mib: usize) {
    std::fs::write(path, vec![7u8; mib << 20]).unwrap();
}

/// The real probe walks each folder it was given: a folder with a known file reads at least that many MiB, a nearly empty one reads 0,
/// and a folder that is missing or is a link is left out. Nothing is deleted.
#[tokio::test]
async fn i1346q_the_host_disk_measures_its_folders_and_leaves_out_a_missing_one_and_a_link() {
    let dir = common::scratch("i1346q-folders");
    let (ws, cache, tmp) = (dir.join("ws"), dir.join("home/.npm"), dir.join("tmp"));
    for d in [&ws, &cache, &tmp] {
        std::fs::create_dir_all(d).unwrap();
    }
    write_mib(&cache.join("blob"), 3);
    let link = dir.join("linked");
    std::os::unix::fs::symlink(&cache, &link).unwrap();
    let disk = HostDisk::new(dir.clone(), ws.clone()).with_folders([
        ("checkout", ws.clone()),
        ("missing", dir.join("not-there")),
        ("npm cache", cache.clone()),
        ("linked", link),
        ("engine temp", tmp.clone()),
    ]);
    let got = disk.folders().await;
    let names: Vec<&str> = got.iter().map(|f| f.name).collect();
    assert_eq!(names, ["checkout", "npm cache", "engine temp"], "{got:?}");
    let npm = &got[1];
    assert!((3..10).contains(&npm.mib), "{npm:?}");
    assert!(!npm.partial, "{npm:?}");
    assert_eq!(got[0].mib, 0, "{got:?}");
    assert!(cache.join("blob").exists());
}

/// A real probe that was given no folders, and a probe that does not say, name none.
#[tokio::test]
async fn i1346q_a_probe_with_no_folders_names_none() {
    let dir = common::scratch("i1346q-none");
    assert!(HostDisk::new(dir.clone(), dir).folders().await.is_empty());
    assert!(Quiet.folders().await.is_empty());
}

#[derive(Debug)]
struct Quiet;

impl DiskProbe for Quiet {
    fn measure(&self) -> BoxFuture<'_, Reading> {
        Box::pin(async { Reading::default() })
    }
}

// ---- a driven run --------------------------------------------------------------------------------------------------------------

/// A disk that answers the readings in order, then the last one again, and names the folders it was given.
#[derive(Debug)]
struct Scripted {
    readings: Mutex<VecDeque<Reading>>,
    last: Mutex<Reading>,
    folders: Vec<FolderUse>,
}

impl Scripted {
    fn new(readings: Vec<Reading>, folders: Vec<FolderUse>) -> Arc<Self> {
        Arc::new(Self {
            readings: Mutex::new(readings.into()),
            last: Mutex::new(Reading::default()),
            folders,
        })
    }
}

impl DiskProbe for Scripted {
    fn measure(&self) -> BoxFuture<'_, Reading> {
        Box::pin(async move {
            let mut q = self.readings.lock().unwrap();
            let mut last = self.last.lock().unwrap();
            if let Some(next) = q.pop_front() {
                *last = next;
            }
            *last
        })
    }

    fn folders(&self) -> BoxFuture<'_, Vec<FolderUse>> {
        let folders = self.folders.clone();
        Box::pin(async move { folders })
    }
}

#[derive(Clone, Debug)]
enum Step {
    Update(Value),
    Finish(&'static str),
    ErrorWith(i64, &'static str, Value),
}

fn end_turn(text: &str) -> Vec<Step> {
    vec![
        Step::Update(
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}),
        ),
        Step::Finish("end_turn"),
    ]
}

fn frame(v: Value) -> String {
    format!("{v}\n")
}

struct Proc {
    r: DuplexStream,
    w: DuplexStream,
}

/// One engine process; `prompts` holds the steps of each `session/prompt` of its one session, in order. With `refuse_switch` it refuses
/// `session/set_config_option` with the bare error -32603, as the engine did whose machine had stopped taking writes.
fn spawn_engine(prompts: Vec<Vec<Step>>, refuse_switch: bool) -> Proc {
    let (client_w, engine_r) = tokio::io::duplex(1 << 16);
    let (mut out, client_r) = tokio::io::duplex(1 << 16);
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        while let Ok(Some(raw)) = lines.next_line().await {
            let _ = tx.send(serde_json::from_str::<Value>(&raw).unwrap());
        }
    });
    tokio::spawn(async move {
        let mut prompt_no = 0usize;
        while let Some(msg) = rx.recv().await {
            let id = msg.get("id").cloned();
            let reply = |result: Value| json!({"jsonrpc": "2.0", "id": id, "result": result});
            match msg["method"].as_str().unwrap_or_default() {
                "initialize" => out
                    .write_all(frame(reply(json!({"protocolVersion": 1}))).as_bytes())
                    .await
                    .unwrap(),
                "session/new" => {
                    let options = json!([{"id": "model", "currentValue": MODEL, "options": []}]);
                    out.write_all(
                        frame(reply(json!({"sessionId": "s-1", "configOptions": options})))
                            .as_bytes(),
                    )
                    .await
                    .unwrap();
                }
                "session/set_config_option" if refuse_switch => out
                    .write_all(
                        frame(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": "Internal error", "data": null}}))
                            .as_bytes(),
                    )
                    .await
                    .unwrap(),
                "session/set_config_option" => {
                    let value = msg["params"]["value"].clone();
                    let options = json!([{"id": "model", "currentValue": value, "options": []}]);
                    out.write_all(frame(reply(json!({"configOptions": options}))).as_bytes())
                        .await
                        .unwrap();
                }
                "session/prompt" => {
                    let steps = prompts.get(prompt_no).cloned().unwrap_or_default();
                    prompt_no += 1;
                    for step in steps {
                        let line = match step {
                            Step::Update(u) => frame(
                                json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s-1", "update": u}}),
                            ),
                            Step::Finish(reason) => frame(reply(json!({"stopReason": reason}))),
                            Step::ErrorWith(code, message, data) => frame(
                                json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message, "data": data}}),
                            ),
                        };
                        out.write_all(line.as_bytes()).await.unwrap();
                        out.flush().await.unwrap();
                    }
                }
                _ => {}
            }
            out.flush().await.unwrap();
        }
    });
    Proc {
        r: client_r,
        w: client_w,
    }
}

/// A run that never restarts its engine.
struct NoRestart;

impl Respawn for NoRestart {
    type R = DuplexStream;
    type W = DuplexStream;
    fn respawn(
        &mut self,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<(DuplexStream, DuplexStream), String>>
                + Send
                + '_,
        >,
    > {
        Box::pin(async { Err("no engine left to start".to_string()) })
    }
}

struct Tree;

impl TreeSource for Tree {
    fn changed_files(
        &self,
        _limit: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<ChangedFiles>> + Send + '_>>
    {
        Box::pin(async {
            Some(ChangedFiles {
                paths: vec!["src/lib.rs".into()],
                total: 1,
            })
        })
    }
}

struct Source;

impl DigestSource for Source {
    fn gather(
        &self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = DigestSources> + Send + '_>> {
        Box::pin(async {
            DigestSources {
                task: PROMPT.to_string(),
                ..DigestSources::default()
            }
        })
    }
}

/// Every route answers its small test request.
#[derive(Debug)]
struct Healthy;

impl RouteProbe for Healthy {
    fn probe<'a>(
        &'a self,
        _route: &'a Route,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ProbeAnswer> + Send + 'a>> {
        Box::pin(async { ProbeAnswer::Healthy })
    }
}

fn route(id: &str) -> Route {
    Route {
        id: id.into(),
        region: "us-east-1".into(),
        context_tokens: 200_000,
        max_output_tokens: 32_000,
    }
}

fn policy(wait_s: u64) -> InputPolicy {
    InputPolicy {
        wait: Duration::from_secs(wait_s),
        max_requests: 3,
        margin: Duration::from_secs(900),
        min_window: Duration::from_secs(300),
        max_auto_sessions: 1,
        max_user_sessions: 3,
    }
}

struct Live {
    tx: mpsc::Sender<Instruct>,
    _cancel: watch::Sender<bool>,
    rec: Arc<EventRecorder>,
    seen: Vec<Envelope>,
    handle: tokio::task::JoinHandle<DriverEnd>,
}

fn kind_of(e: &Envelope) -> Option<(String, Value)> {
    let Payload::Inline { value } = &e.payload else {
        return None;
    };
    value
        .get("kind")
        .and_then(Value::as_str)
        .map(|k| (k.to_string(), value.clone()))
}

/// A run of Cline on `prompts` whose disk is `disk`, with an answer window of `wait_s`. With `walk` the run has three routes whose small
/// test requests all answer and an engine that refuses every switch with the bare error; without, one route.
fn start(prompts: Vec<Vec<Step>>, disk: Arc<Scripted>, walk: bool, wait_s: u64) -> Live {
    let p0 = spawn_engine(prompts, walk);
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let (tx, rx) = mpsc::channel::<Instruct>(16);
    let rec = EventRecorder::new("run1", "direct");
    let activity = Activity::new();
    let client = AcpClient::new(p0.r, p0.w)
        .with_activity(activity.clone())
        .with_cancel(cancel_rx.clone(), Duration::from_secs(10));
    let failover = walk.then(|| {
        FailoverPlan::new(vec![route(MODEL), route(MODEL_B), route(MODEL_C)])
            .with_probe(Arc::new(Healthy))
    });
    let plan = PromptPlan {
        cwd: TOP.into(),
        engine: "cline".into(),
        model: MODEL.into(),
        prompt: PROMPT.into(),
        nudge: None,
        cancel: Some(cancel_rx.clone()),
        timeout: Duration::from_secs(30_000),
        silence: Duration::from_secs(900),
        retry: RetryPolicy::new(3, Duration::from_secs(1))
            .with_disk(DiskCheck::new(disk, Limits::default())),
        failover,
        engine_stop_resumes: 0,
    };
    let dir = common::scratch("i1346q-run");
    let wiring = InputWiring {
        delivery: None,
        starter: None,
        pushed: None,
        policy: policy(wait_s),
        instructions: rx,
        cancel: cancel_rx,
        tree: Arc::new(Tree),
        sources: Arc::new(Source),
        context: ContextDir::create(&dir).unwrap(),
        task: PROMPT.to_string(),
        engine_label: agentd::engine::direct::engine_label("cline").to_string(),
        routes: Vec::new(),
        rec: rec.clone(),
        audit: None,
        log: None,
        review: None,
        check: None,
    };
    let rec2 = rec.clone();
    let handle = tokio::spawn(async move {
        let mut client = client;
        let mut host = NoRestart;
        let mut collector = DirectCollector::new(rec2);
        run_direct_stages(
            &mut client,
            &mut collector,
            &activity,
            &plan,
            &NoProbe,
            Some(wiring),
            &mut host,
        )
        .await
    });
    Live {
        tx,
        _cancel: cancel_tx,
        rec,
        seen: Vec::new(),
        handle,
    }
}

impl Live {
    fn events(&mut self, kind: &str) -> Vec<Value> {
        self.seen.extend(self.rec.drain());
        self.seen
            .iter()
            .filter_map(kind_of)
            .filter(|(k, _)| k == kind)
            .map(|(_, v)| v)
            .collect()
    }

    async fn needs_input(&mut self) -> Value {
        for _ in 0..20_000 {
            if let Some(v) = self.events("needs-input").first() {
                return v.clone();
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let all: Vec<String> = self
            .seen
            .iter()
            .filter_map(kind_of)
            .map(|(k, v)| format!("{k}: {v}"))
            .collect();
        panic!(
            "no needs-input event: {all:#?} finished={}",
            self.handle.is_finished()
        );
    }

    /// Answers the question `request_id` with the end of the run and returns the end and the `notify` events.
    async fn finish_now(mut self, request_id: &str) -> (DriverEnd, Vec<Value>) {
        self.tx
            .send(Instruct {
                request_id: request_id.to_string(),
                action: InstructAction::Finish,
                text: None,
                model: None,
                origin: InstructOrigin::User,
                cancelled_in_batch: false,
            })
            .await
            .unwrap();
        let end = (&mut self.handle).await.unwrap();
        let notices = self.events("notify");
        (end, notices)
    }
}

/// The one `disk_stop` notice of a run: its text.
fn disk_notice(notices: &[Value]) -> String {
    let notes: Vec<&Value> = notices
        .iter()
        .filter(|v| v["reason"] == DISK_STOP_NOTICE_REASON)
        .collect();
    assert_eq!(notes.len(), 1, "{notices:?}");
    notes[0]["detail"].as_str().unwrap().to_string()
}

/// A driven run whose engine says no space left while the checkout is over its mark: the needs-input question (`disk_full`) and the
/// `disk_stop` notice name each folder the disk measured, with its MiB, and the stop the run records carries them.
#[tokio::test(start_paused = true)]
async fn i1346q_a_driven_disk_stop_asks_with_the_folders_named() {
    let disk = Scripted::new(
        vec![reading(5700, 40, None), reading(2400, 975, None)],
        measured(),
    );
    let mut live = start(
        vec![
            vec![Step::ErrorWith(
                -32603,
                "Internal error: No space left on device",
                Value::Null,
            )],
            end_turn("never"),
        ],
        disk,
        false,
        1800,
    );
    let q = live.needs_input().await;
    assert_eq!(q["reason"], "disk_full");
    assert_eq!(q["title"], "The session disk is full");
    let question = q["question"].as_str().unwrap().to_string();
    assert!(question.starts_with(&format!("{HELD} ")), "{question}");
    assert!(
        question.contains("`ham say`") && question.contains("`ham finish`"),
        "{question}"
    );
    let id = q["requestId"].as_str().unwrap().to_string();
    let (end, notices) = live.finish_now(&id).await;
    let notice = disk_notice(&notices);
    assert!(notice.ends_with(&question), "{notice}");
    let cause = end.disk_full.expect("the stop names the disk");
    assert_eq!(cause.folders, measured());
}

/// The same run on a disk whose probe names no folder asks today's question, byte for byte.
#[tokio::test(start_paused = true)]
async fn i1346q_a_driven_disk_stop_with_no_folders_asks_todays_question() {
    let disk = Scripted::new(
        vec![reading(5700, 40, None), reading(2400, 975, None)],
        Vec::new(),
    );
    let mut live = start(
        vec![
            vec![Step::ErrorWith(
                -32603,
                "Internal error: No space left on device",
                Value::Null,
            )],
            end_turn("never"),
        ],
        disk,
        false,
        1800,
    );
    let q = live.needs_input().await;
    assert_eq!(q["question"], words::disk_full_question("cline").as_str());
    let id = q["requestId"].as_str().unwrap().to_string();
    let (end, _) = live.finish_now(&id).await;
    assert!(end.disk_full.unwrap().folders.is_empty());
}

/// The walk: the engine answers the bare error -32603 on its prompt and refuses the switch to each other route the same way,
/// while every route answers its small test request. Every prompt fails the same way, as in `direct_local_fault.rs`.
fn bare_walk() -> Vec<Vec<Step>> {
    vec![vec![Step::ErrorWith(-32603, "Internal error", Value::Null)]; 12]
}

/// The walk ends on a measurement whose test write was refused while both numbers show room: the cause names the disk (read-only or
/// full), and its question and notice name the folders.
#[tokio::test(start_paused = true)]
async fn i1346q_a_walk_that_ends_on_the_disk_asks_with_the_folders_named() {
    // The measurement after each of the four bare errors shows room; the one at the end of the walk sees the refused test write.
    let (ample, refused) = (reading(5700, 40, None), reading(2400, 245, Some(false)));
    let disk = Scripted::new(vec![ample, ample, ample, ample, refused], measured());
    let mut live = start(bare_walk(), disk, true, 1800);
    let q = live.needs_input().await;
    assert_eq!(q["reason"], "disk_full", "{q}");
    assert_eq!(q["title"], "The session disk is read-only or full");
    let question = q["question"].as_str().unwrap().to_string();
    assert!(question.starts_with(&format!("{HELD} ")), "{question}");
    let id = q["requestId"].as_str().unwrap().to_string();
    let (end, notices) = live.finish_now(&id).await;
    assert!(disk_notice(&notices).ends_with(&question));
    let cause = end.disk_full.expect("the stop names the disk");
    assert!(cause.engine_fault && cause.unwritable, "{cause:?}");
    assert_eq!(cause.folders, measured());
}

/// The walk ends with room and every test write taken: the engine's failure alone, whose question names no folder although the probe
/// would name them.
#[tokio::test(start_paused = true)]
async fn i1346q_a_walk_that_names_no_disk_names_no_folder() {
    let disk = Scripted::new(vec![reading(5700, 40, Some(true))], measured());
    let mut live = start(bare_walk(), disk, true, 1800);
    let q = live.needs_input().await;
    assert_eq!(q["reason"], "engine_fault", "{q}");
    assert_eq!(
        q["question"],
        words::engine_fault_question("cline").as_str()
    );
    let id = q["requestId"].as_str().unwrap().to_string();
    let (end, _) = live.finish_now(&id).await;
    assert!(end.disk_full.unwrap().folders.is_empty());
}
