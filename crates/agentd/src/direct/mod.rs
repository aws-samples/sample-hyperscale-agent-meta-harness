//! The direct driver: one prompt, unchanged, to one engine session in one microVM.
//!
//! `POST /invocations` with `kind: "direct"` lands in [`run`]. The startup sequence of section 2.5 (credentials and events, the
//! request, the repository, the engine's configuration and the user's rules, the credential socket, the rules preflight, the
//! engine) runs first; then [`driver::run_direct_prompt`] sends ONE `session/prompt`; then the end sequence of section 2.7
//! commits what the tree holds, bundles it, writes and uploads `summary.json`, records `turn.ended`, posts
//! `/internal/turn-complete` and writes `result.json`. The harness records how the engine stopped ([`classify`]) and never
//! judges the work.
//!
//! Modules: [`classify`] (the stop table), [`collector`] (the ACP handler), [`driver`] (the wire sequence, the watchdogs and the
//! optional nudge), [`preflight`] and [`rules_place`] (the user's rules), [`request`] (`request.json`), [`snapshot`] (the
//! periodic safety copy) and [`summary`] (`summary.json`). [`hooks`] is the seam for the pieces that watch or steer a run and live in
//! their own directories: [`transcript`], [`messages`], [`goal`], [`research`], [`skills`] and [`continue_from`] (`AGENTS.md` of this
//! directory).

pub mod attachments;
pub mod cargo;
pub mod check_hold;
pub mod classify;
pub mod collector;
pub mod compaction;
pub mod compat;
pub mod context;
pub mod continue_from;
pub mod creds_fn;
pub mod decisions;
pub mod delivery_word;
pub mod disk;
pub mod dox;
pub mod driver;
pub mod earlier_records;
pub mod end_files;
pub mod engine_config;
pub mod engine_stop;
pub mod failover;
pub mod fetch_branches;
pub mod flow;
pub mod fresh;
pub mod git_settings;
pub mod goal;
pub mod hooks;
pub mod input;
pub mod kept_request;
pub mod kept_test_command;
pub mod local_fault;
pub mod loopback;
pub mod marker;
pub mod memory_guard;
pub mod memory_mounts;
pub mod memory_procs;
pub mod memory_words;
pub mod messages;
pub mod observe;
pub mod placement;
pub mod preflight;
pub mod probe;
pub mod prune;
pub mod recorder;
pub mod records;
pub mod recover;
pub mod report;
pub mod request;
pub mod research;
pub mod retry;
pub mod review;
pub mod rules_place;
mod session;
pub mod skills;
pub mod slice;
pub mod snapshot;
pub mod storage_watch;
pub mod summary;
pub mod test_extra;
pub mod tools;
pub mod transcript;
pub mod waiting;

use crate::BoxFuture;
use crate::acp::{AcpClient, AcpError, Activity, Watched};
use crate::creds::RefreshContext;
use crate::creds_socket::{Callers, serve_credentials_for};
use crate::direct::classify::{
    Classified, RawEnd, TreeFacts, classify, not_replaced_text, refine, scrub_detail,
    upload_conflict_payload, upload_conflict_text, upload_detail,
};
use crate::direct::collector::DirectCollector;
use crate::direct::context::ContextDir;
use crate::direct::driver::{
    AuditSink, DriverEnd, GitProbe, InputWiring, NoProbe, Nudge, PromptPlan, Respawn, TreeProbe,
    run_direct_stages,
};
use crate::direct::failover::{ChainRoute, FailoverPlan, Route};
use crate::direct::hooks::{EngineStop, Event, HookEnv, Hooks, RestoreCtx, StartupCtx};
use crate::direct::probe::BedrockProbe;
use crate::direct::request::{rule_refs, rules_digest, rules_manifest};
use crate::direct::retry::RetryPolicy;
use crate::direct::review::{GitRepo, ReviewPlan};
use crate::direct::snapshot::{
    BundleForm, COPY_LATE_AFTER, COPY_SPACING_CAP, COPY_SPACING_MAX, Cadence, CopyClock, CopyTimer,
    GitBudget, GitSource, GiveUp, STOP_COPY_BUDGET, STOP_COPY_RETRY, SnapshotMade, Snapshotter,
    TREE_ANSWER_LIMIT, TREE_ASK_EVERY, TreeAlive, cut_unix, failed_look_counts, late_after,
    snapshot_json, store_limit,
};
use crate::direct::summary::{
    SummaryExtras, SummaryInputs, build_summary_with, nudge_note, reclassify,
};
use crate::emit::{
    EmitContext, acp_model_value, aws_env, emit_aws_config, emit_engine_for, emit_profile,
};
use crate::engine::user_settings::{
    ReasoningLaunch, ReasoningSource, UserSettings, check_reasoning_launch,
};
use crate::engine::{
    EngineUsers, LaunchSpec, SystemUsers, chown_tree, kill_group, resolve_engine_identity,
    resolve_program, spawn_captured,
};
use crate::events::{
    EventRecorder, HttpEventSink, SHARD_TAIL_WAIT, TurnControls, seed_from_shard_tail,
    spawn_flusher_ending,
};
use crate::leave_out;
use crate::logging::LogSink;
use crate::s3::{PutNew, S3Objects};
use crate::sandbox::{
    HelperCheck, Identity, IdentityPreflight, LandlockEnforcer, Mode, Policy, Preflight, Sandbox,
    route_of_this_process, word_of_user,
};
use crate::secrets::SecretSet;
use crate::server::{App, EndingWatch};
use crate::time::{format_rfc3339, now_unix};
use crate::turn::{reap_engine, summary_of, turn_ended_payload, write_result};
use crate::workspace::{self, GitState, Hidden, Worktree};
use creds_fn::CredsFn;
use harness_core::engine_profile::{
    fixtures_dir, hidden_paths_union, load_profile, load_profiles, resolve_launch,
};
use harness_protocol::api::internal::{
    ProcessCredentials, ReportCompleteRequest, TurnCompleteRequest,
};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::bundle_header::{self, HEADER_BYTES_MAX};
use harness_protocol::common::{Engine, Transport};
use harness_protocol::direct::DirectInvocationRequest;
use harness_protocol::direct::{
    DEFAULT_SNAPSHOT_EVERY_S, DIRECT_AGENT_ID, DIRECT_TURN, DirectFlow, DirectGit, DirectLeftOut,
    DirectNudge, DirectOutcome, DirectPackages, DirectRuleRef, DirectRulesPreflight,
    DirectSnapshots, DirectTiming, NeedsInputModel, s3,
};
use harness_protocol::engine_profile::EngineProfile;
use harness_protocol::envelope::EventType;
use harness_protocol::output_pins::{OutputPin, OutputPins};
use harness_protocol::runtime::{
    InvocationResponse, PackagesToken, RepoSource, RulesManifest, TurnOutcome, turn_result_path,
};
use harness_protocol::store::CredsBinding;
use session::setup::{Asked, EngineDirs, EngineUser};
use session::{end, engine, inputs, launch, services, setup};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::atomic::{AtomicBool, AtomicU32};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::time::Instant;

/// Whom the harness's commits of a session name.
const AUTHOR: workspace::TurnAuthor<'static> = workspace::TurnAuthor {
    role: DIRECT_ROLE,
    agent: DIRECT_AGENT_ID,
    task: None,
};
/// `Ham-Role` of the harness commit and `role` of the events.
pub const DIRECT_ROLE: &str = "direct";
/// An engine that ignores `session/cancel` is stopped after this long.
pub const CANCEL_GRACE: Duration = Duration::from_secs(10);
/// How long past the deadline a hung startup step is waited for.
pub const SETUP_GUARD: Duration = Duration::from_secs(60);
/// The bundle, the summary and the snapshot uploads are tried again this many times.
pub const UPLOAD_RETRIES: u32 = 3;
/// The end-of-run objects agentd writes once (`If-None-Match: *`), named below `runs/<run>/agents/direct/` as the conflict label
/// names them.
pub const BUNDLE_OBJECT: &str = "turns/1/bundle";
pub const SUMMARY_OBJECT: &str = "turns/1/summary.json";
pub const TEST_REPORT_OBJECT: &str = "turns/1/test-report.json";

// ---- the package proxy seam --------------------------------------------------------------------------------------------------

/// What agentd hands the loopback package proxy.
// Debug is written by hand below: the token must never print.
pub struct ProxyStart {
    /// `<domain>-<owner>.d.codeartifact.<region>.amazonaws.com`.
    pub host: String,
    pub repository: String,
    /// The CodeArtifact token, as the wire type that carries it (`expose` is the one way to its text; the buffer is wiped when
    /// this struct is dropped). The proxy keeps its own `Secret` per credentialed upstream.
    pub token: PackagesToken,
    pub expires_at: Option<u64>,
    pub goproxy: Option<String>,
    pub log: Arc<dyn LogSink>,
}

impl std::fmt::Debug for ProxyStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProxyStart")
            .field("host", &self.host)
            .field("repository", &self.repository)
            .field("token", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .field("goproxy", &self.goproxy)
            .finish_non_exhaustive()
    }
}

/// A running proxy, as the driver uses it.
pub trait ProxyRun: Send {
    /// The environment variables the engine's package tools read.
    fn env(&self) -> BTreeMap<String, String>;
    /// The Maven settings file (a mirror of `*` to the proxy; no secret).
    fn maven_settings_xml(&self) -> String;
    /// The cargo `config.toml` (crates.io replaced by the proxy's registry; no secret).
    fn cargo_config_toml(&self) -> String;
    fn stats(&self) -> DirectPackages;
    fn stop(self: Box<Self>) -> BoxFuture<'static, ()>;
}

/// Starts the proxy; a seam so tests run a fake.
pub trait ProxyLauncher: Send + Sync {
    fn start(&self, start: ProxyStart) -> BoxFuture<'_, Result<Box<dyn ProxyRun>, String>>;
}

/// What a run needs from outside the process.
pub struct Deps {
    pub proxy: Arc<dyn ProxyLauncher>,
    /// The session's rootless container runtime (the seam below); a run goes on without it.
    pub containers: Arc<dyn ContainersLauncher>,
    /// The modules of the run (the module seam, [`hooks`]). `None` registers the product's own ([`Hooks::standard`]); tests put fake
    /// modules here.
    pub hooks: Option<Hooks>,
    /// Asked before a run in the `landlock` mode fetches or places anything: can this kernel give the Landlock domain.
    pub preflight: Arc<dyn Preflight>,
    /// Asked before a run on the nobody route (the `landlock` mode's default identity) fetches or places anything: can this machine make the user and IPC
    /// namespaces, and does the helper work.
    pub identity: Arc<dyn IdentityPreflight>,
    /// Who agentd is and who the engine user is: asked at step 1c, before anything is fetched or placed, so that a root agentd that cannot
    /// resolve the engine user ends the run and never starts the engine as root.
    pub engine_users: Arc<dyn EngineUsers>,
}

impl std::fmt::Debug for Deps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Deps").finish_non_exhaustive()
    }
}

impl Default for Deps {
    fn default() -> Self {
        Self {
            proxy: Arc::new(PkgProxyLauncher),
            containers: Arc::new(ShellContainersLauncher::from_env()),
            hooks: None,
            preflight: Arc::new(LandlockEnforcer),
            identity: Arc::new(HelperCheck),
            engine_users: Arc::new(SystemUsers),
        }
    }
}

struct ProxyLog(Arc<dyn LogSink>);

impl pkgproxy::Log for ProxyLog {
    fn line(&self, text: &str) {
        self.0.line(text);
    }
}

/// The real proxy (crate `pkgproxy`).
#[derive(Debug)]
pub struct PkgProxyLauncher;

struct PkgProxyRun(pkgproxy::Handle);

impl ProxyRun for PkgProxyRun {
    fn env(&self) -> BTreeMap<String, String> {
        self.0.env()
    }
    fn maven_settings_xml(&self) -> String {
        self.0.maven_settings_xml()
    }
    fn cargo_config_toml(&self) -> String {
        self.0.cargo_config_toml()
    }
    fn stats(&self) -> DirectPackages {
        let s = self.0.snapshot();
        DirectPackages {
            enabled: true,
            requests: s.requests,
            bytes: s.bytes,
            by_prefix: s.by_prefix,
            statuses: s.statuses,
            refused: s.refused,
        }
    }
    fn stop(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move { self.0.stop().await })
    }
}

impl ProxyLauncher for PkgProxyLauncher {
    fn start(&self, start: ProxyStart) -> BoxFuture<'_, Result<Box<dyn ProxyRun>, String>> {
        Box::pin(async move {
            // Port 3128, else any free port (`Handle::env` reports the real one).
            for port in [3128u16, 0] {
                let mut upstreams = pkgproxy::codeartifact_upstreams(
                    &start.host,
                    &start.repository,
                    pkgproxy::Secret::new(start.token.expose().to_string()),
                );
                if let Some(url) = &start.goproxy {
                    upstreams.push(pkgproxy::go_upstream(url));
                }
                let cfg = pkgproxy::Config {
                    listen: std::net::SocketAddr::from(([127, 0, 0, 1], port)),
                    upstreams,
                    expires_at_unix: start.expires_at,
                    max_connections: 64,
                    request_timeout: Duration::from_secs(900),
                    idle_timeout: Duration::from_secs(60),
                    max_redirects: 5,
                    log: Arc::new(ProxyLog(start.log.clone())),
                };
                match pkgproxy::start(cfg).await {
                    Ok(h) => return Ok(Box::new(PkgProxyRun(h)) as Box<dyn ProxyRun>),
                    Err(e) if port != 0 && e.kind() == std::io::ErrorKind::AddrInUse => {}
                    Err(e) => return Err(format!("package proxy: {e}")),
                }
            }
            Err("package proxy: no port".to_string())
        })
    }
}

// ---- the container runtime seam ------------------------------------------------------------------------------------------------

/// Where the engine finds the session's Docker endpoint (the front of the rootless runtime that `ham-containers up` starts; it is
/// also the default path Testcontainers and the `docker` command probe).
const DOCKER_SOCKET_URL: &str = "unix:///var/run/docker.sock";
/// `ham-containers`, the helper of the worker image that starts and stops the runtime.
const CONTAINERS_BIN: &str = "/opt/harness/bin/ham-containers";
/// `up` returns once the runtime is launched in the background; this is its limit.
const CONTAINERS_UP_TIMEOUT: Duration = Duration::from_secs(30);
/// `down` limit; an override can shorten it, never lengthen it.
const CONTAINERS_DOWN_TIMEOUT: Duration = Duration::from_secs(15);
/// The tail of what `up` or `down` printed that reaches the log.
const CONTAINERS_LOG_TAIL: usize = 2048;
/// How long the pipes of a finished `up` are read after it exited: a daemon it left behind may hold them open for good.
const CONTAINERS_PIPE_GRACE: Duration = Duration::from_millis(300);

/// What agentd hands the launcher of the session's container runtime.
#[derive(Debug)]
pub struct ContainersStart {
    /// The engine user (`AGENTD_ENGINE_USER`): the runtime's daemon runs as this user, never as root.
    pub user: String,
    pub log: Arc<dyn LogSink>,
}

/// A running container runtime, as the driver uses it.
pub trait ContainersRun: Send {
    /// The environment variables the engine's tests read to reach it.
    fn env(&self) -> BTreeMap<String, String>;
    /// The pids of the runtime's long-lived processes (the front socket's process and the supervisor), read right after the runtime was
    /// started and before the engine exists. The engine-stop sweep leaves them, and everything below them, alone. Empty when the
    /// launcher cannot name them.
    fn processes(&self) -> Vec<u32> {
        Vec::new()
    }
    fn stop(self: Box<Self>) -> BoxFuture<'static, ()>;
}

/// Starts the runtime; a seam so tests run a fake. A failure is never fatal to the run.
pub trait ContainersLauncher: Send + Sync {
    fn start(
        &self,
        start: ContainersStart,
    ) -> BoxFuture<'_, Result<Box<dyn ContainersRun>, String>>;
}

/// The four variables of a session with a container runtime: the Docker and Podman clients and Testcontainers find the endpoint,
/// Testcontainers connects to published ports on the loopback address and does not start its reaper container (the runtime has
/// no registry to pull it from, and the session ends with its containers).
pub fn containers_env() -> BTreeMap<String, String> {
    [
        ("CONTAINER_HOST", DOCKER_SOCKET_URL),
        ("DOCKER_HOST", DOCKER_SOCKET_URL),
        ("TESTCONTAINERS_HOST_OVERRIDE", "127.0.0.1"),
        ("TESTCONTAINERS_RYUK_DISABLED", "true"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect()
}

/// The real launcher: `ham-containers up --user <user>` as agentd's own user (root), `ham-containers down` at the end.
#[derive(Debug, Clone)]
pub struct ShellContainersLauncher {
    bin: PathBuf,
    up_timeout: Duration,
    down_timeout: Duration,
}

impl ShellContainersLauncher {
    pub fn new(bin: impl Into<PathBuf>, up_timeout: Duration, down_timeout: Duration) -> Self {
        Self {
            bin: bin.into(),
            up_timeout,
            down_timeout,
        }
    }

    /// `AGENTD_CONTAINERS_BIN` and `AGENTD_CONTAINERS_TIMEOUT_S`, else the image's helper and the 30 s / 15 s limits.
    pub fn from_env() -> Self {
        let (up, down) =
            Self::timeouts_from(std::env::var("AGENTD_CONTAINERS_TIMEOUT_S").ok().as_deref());
        Self::new(
            Self::bin_from(std::env::var("AGENTD_CONTAINERS_BIN").ok().as_deref()),
            up,
            down,
        )
    }

    pub fn bin_from(value: Option<&str>) -> PathBuf {
        match value.map(str::trim).filter(|v| !v.is_empty()) {
            Some(path) => PathBuf::from(path),
            None => PathBuf::from(CONTAINERS_BIN),
        }
    }

    /// `(up, down)`: a positive whole number of seconds sets `up` and shortens `down` to match; anything else keeps the defaults.
    pub fn timeouts_from(value: Option<&str>) -> (Duration, Duration) {
        match value
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|n| *n > 0)
        {
            Some(n) => (
                Duration::from_secs(n),
                Duration::from_secs(n).min(CONTAINERS_DOWN_TIMEOUT),
            ),
            None => (CONTAINERS_UP_TIMEOUT, CONTAINERS_DOWN_TIMEOUT),
        }
    }
}

struct ShellContainersRun {
    bin: PathBuf,
    down_timeout: Duration,
    log: Arc<dyn LogSink>,
    /// The pids `ham-containers up` named.
    processes: Vec<u32>,
}

/// The line `ham-containers up` prints to name the runtime's long-lived processes.
const CONTAINERS_PIDS_LINE: &str = "CONTAINERS PIDS ";

/// The pids the line `CONTAINERS PIDS front=<pid> supervisor=<pid> [holder=<pid>]` of `up`'s output names. The line is read from the
/// start of a line; a member that is not a number, and pid 0 and pid 1, are left out; no such line gives none.
fn runtime_pids(stdout: &str) -> Vec<u32> {
    stdout
        .lines()
        .find_map(|l| l.strip_prefix(CONTAINERS_PIDS_LINE))
        .map(|rest| {
            rest.split_whitespace()
                .filter_map(|member| member.split_once('='))
                .filter(|(name, _)| matches!(*name, "front" | "supervisor" | "holder"))
                .filter_map(|(_, pid)| pid.parse::<u32>().ok())
                .filter(|pid| *pid > 1)
                .collect()
        })
        .unwrap_or_default()
}

/// How a helper command ended.
enum Ended {
    /// It exited; `ok` is a zero status, `output` the tail of what it printed (standard output first).
    Exited {
        ok: bool,
        status: String,
        stdout: String,
        stderr: String,
    },
    TimedOut,
    Failed(String),
}

/// Keeps the last [`CONTAINERS_LOG_TAIL`] bytes a pipe delivers, until it closes.
async fn collect_tail<R>(mut pipe: R, into: Arc<Mutex<Vec<u8>>>)
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;
    let mut chunk = [0u8; 4096];
    while let Ok(n) = pipe.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        let mut buf = locked(&into);
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > CONTAINERS_LOG_TAIL {
            let cut = buf.len() - CONTAINERS_LOG_TAIL;
            buf.drain(..cut);
        }
    }
}

/// Runs `bin args...` with a limit. The child is killed when the limit passes or this future is dropped. The pipes are read after
/// the exit for a moment only: `ham-containers up` leaves daemons behind, and any of them may hold a pipe open.
async fn run_helper(bin: &Path, args: &[&str], limit: Duration) -> Ended {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Ended::Failed(format!("cannot run {}: {e}", bin.display())),
    };
    let (out, err) = (
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
    );
    let readers: Vec<tokio::task::JoinHandle<()>> = [
        child
            .stdout
            .take()
            .map(|p| tokio::spawn(collect_tail(p, out.clone()))),
        child
            .stderr
            .take()
            .map(|p| tokio::spawn(collect_tail(p, err.clone()))),
    ]
    .into_iter()
    .flatten()
    .collect();
    let waited = tokio::time::timeout(limit, child.wait()).await;
    let ended = match waited {
        Err(_) => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            None
        }
        Ok(Err(e)) => {
            for r in &readers {
                r.abort();
            }
            return Ended::Failed(format!("cannot wait for {}: {e}", bin.display()));
        }
        Ok(Ok(status)) => Some(status),
    };
    for r in readers {
        let abort = r.abort_handle();
        if tokio::time::timeout(CONTAINERS_PIPE_GRACE, r)
            .await
            .is_err()
        {
            abort.abort();
        }
    }
    let text = |m: &Arc<Mutex<Vec<u8>>>| String::from_utf8_lossy(&locked(m)).into_owned();
    match ended {
        None => Ended::TimedOut,
        Some(status) => Ended::Exited {
            ok: status.success(),
            status: status.to_string(),
            stdout: text(&out),
            stderr: text(&err),
        },
    }
}

/// The tail of what a helper printed, one log line per non-empty line.
fn log_output(log: &Arc<dyn LogSink>, label: &str, stdout: &str, stderr: &str) {
    let joined = format!("{stdout}{stderr}");
    let tail = harness_protocol::direct::tail_bytes(&joined, CONTAINERS_LOG_TAIL);
    for line in tail.lines().map(str::trim).filter(|l| !l.is_empty()) {
        log.line(&format!("direct turn containers {label}: {line}"));
    }
}

fn first_line(stderr: &str, stdout: &str) -> Option<String> {
    [stderr, stdout]
        .into_iter()
        .find_map(|s| s.lines().map(str::trim).find(|l| !l.is_empty()))
        .map(str::to_string)
}

impl ContainersLauncher for ShellContainersLauncher {
    fn start(
        &self,
        start: ContainersStart,
    ) -> BoxFuture<'_, Result<Box<dyn ContainersRun>, String>> {
        Box::pin(async move {
            if !self.bin.is_file() {
                return Err("containers: ham-containers is not installed".to_string());
            }
            match run_helper(&self.bin, &["up", "--user", &start.user], self.up_timeout).await {
                Ended::Exited {
                    ok,
                    status,
                    stdout,
                    stderr,
                } => {
                    log_output(&start.log, "up", &stdout, &stderr);
                    if ok {
                        let processes = runtime_pids(&stdout);
                        Ok(Box::new(ShellContainersRun {
                            bin: self.bin.clone(),
                            down_timeout: self.down_timeout,
                            log: start.log,
                            processes,
                        }) as Box<dyn ContainersRun>)
                    } else {
                        Err(format!(
                            "containers: {}",
                            first_line(&stderr, &stdout).unwrap_or_else(|| format!(
                                "ham-containers up exited with {status}"
                            ))
                        ))
                    }
                }
                Ended::TimedOut => Err(format!(
                    "containers: ham-containers up did not finish in {:?}",
                    self.up_timeout
                )),
                Ended::Failed(e) => Err(format!("containers: {e}")),
            }
        })
    }
}

impl ContainersRun for ShellContainersRun {
    fn env(&self) -> BTreeMap<String, String> {
        containers_env()
    }

    fn processes(&self) -> Vec<u32> {
        self.processes.clone()
    }

    fn stop(self: Box<Self>) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            match run_helper(&self.bin, &["down"], self.down_timeout).await {
                Ended::Exited {
                    ok,
                    status,
                    stdout,
                    stderr,
                } => {
                    log_output(&self.log, "stop", &stdout, &stderr);
                    if !ok {
                        self.log
                            .line(&format!("direct turn containers stop failed: {status}"));
                    }
                }
                Ended::TimedOut => self.log.line(&format!(
                    "direct turn containers stop failed: did not finish in {:?}",
                    self.down_timeout
                )),
                Ended::Failed(e) => self
                    .log
                    .line(&format!("direct turn containers stop failed: {e}")),
            }
        })
    }
}

// ---- the run -------------------------------------------------------------------------------------------------------------------

/// What the startup learned and the end sequence needs.
#[derive(Default)]
struct State {
    request_sha: String,
    prompt_bytes: u64,
    nudge_max: Option<u32>,
    /// A module that runs its own follow-up loop (the goal loop) switched the request's nudge off.
    nudge_off_by_loop: bool,
    rules: Vec<DirectRuleRef>,
    manifest: Option<RulesManifest>,
    digest: Option<String>,
    rules_preflight: Option<DirectRulesPreflight>,
    engine_version: Option<String>,
    engine_binary_sha256: Option<String>,
    reasoning_effort: Option<String>,
    reasoning_source: Option<String>,
    /// Who the engine ran as: `nobody`, `agentd` or the engine user's name; the run summary records it.
    engine_identity: Option<String>,
    wt: Option<Worktree>,
    /// The records folder the run chose when it started (COMPAT-CAH-DATA: one records folder per run); the locator in it is read when it is needed.
    records_folder: Option<&'static str>,
    /// The first line of the first prompt, when the run works in the earlier records folder.
    records_line: Option<String>,
    /// Issue 619: the line of the first prompt that names the exact path of the self-check script the run's skills placed.
    checker_line: Option<String>,
    /// The line of the first prompt about a declared Python test extra the session lacks.
    test_extra_line: Option<String>,
    /// Issue 1239: the line of the first prompt of a run with `--fetch-branch` and its records on: the step that merges a fetched branch and
    /// keeps the records of both runs (`fetch_branches::merged_records_line`).
    merged_records_line: Option<String>,
    /// Issue 1301: `task.md` of the context directory, when the run's prompt was written there before the engine started.
    task_file: Option<PathBuf>,
    /// Issue 1441: `test-command` of the context directory, when the request's test command file was written there before the engine
    /// started.
    test_command_file: Option<PathBuf>,
    /// The block on how the run delivers that was put before the first prompt of this session, as written, for the summary; `None`
    /// when the engine was told nothing about the delivery, which includes a session that ended before its first prompt was written.
    delivery_note: Option<String>,
    base: Option<String>,
    /// Issue 1111: the run's base (the head the run started from, `origin`), when `base` is the harness's own commit on it; the summary
    /// names it as `git.runBaseSha`.
    run_base: Option<String>,
    /// Issue 1456: `.hamignore` as the run's base commit (`origin`) holds it, read before the engine starts ([`hamignore_at_start`]).
    hamignore: Hamignore,
    /// Issue 1095: the DOX starter commit when it is `base` ([`dox::Settled::made`]): the engine is told of it, and the count of changed
    /// files leaves out a path that is as it was on the head the starter was made on.
    starter: Option<dox::Made>,
    /// The hidden paths set aside for the session. Issue 1354: shared with the check hold's port, which puts them back for the candidate's
    /// commit and sets them aside again.
    hidden: Arc<Mutex<Option<Hidden>>>,
    /// Issue 1354: the port of the check hold, when the request carries `checkWaitS`: the end reads which candidate it made.
    check_port: Option<Arc<RunCheckPort>>,
    git_state: Option<GitState>,
    /// The watch of the session's storage, when the session has one. The end sequence tells it what its own write of the git
    /// settings met.
    storage: Option<storage_watch::StorageWatch>,
    quarantined: Vec<String>,
    proxy: Option<Box<dyn ProxyRun>>,
    containers: Option<Box<dyn ContainersRun>>,
    started_recorded: bool,
    tool_calls: u64,
    prompt_s: Option<u64>,
    exit_note: Option<String>,
    snapshots: Arc<Mutex<DirectSnapshots>>,
    /// The copies of the work of this session (the private repository and where its copies go); `None` before the checkout exists
    /// and when the private repository could not be made.
    copies: Option<Copies>,
    /// Why the private repository of the copies could not be made. The run was told when it happened, and the end of the turn
    /// names it, because such a session saves no copy at all.
    copies_error: Option<String>,
    /// Issue 1512: the resumes on the run's model that the session before spent on a chain it left between two tries.
    resumes_used: slice::Spent,
}

/// Runs the invocation's turn and returns the result it wrote. The caller (the server) holds the turn slot and the `/ping`
/// busy guard until this returns.
pub async fn run(app: &App, req: DirectInvocationRequest) -> InvocationResponse {
    run_with(app, req, &Deps::default()).await
}

/// [`run`] with the outside world given.
pub async fn run_with(app: &App, req: DirectInvocationRequest, deps: &Deps) -> InvocationResponse {
    // Issue 774: a session's own random part of its ids, never the one a V2 snapshot holds for every session made from it.
    crate::time::session_start();
    let received = Instant::now();
    let started_unix = now_unix();
    app.log.line(&format!(
        "direct turn started: run={} agent={DIRECT_AGENT_ID} engine={} model={}",
        req.run_id, req.engine, req.model.id
    ));
    let api_url = app
        .cfg
        .internal_api_endpoint
        .clone()
        .unwrap_or_else(|| req.internal_api_url.clone());
    app.creds
        .install(
            RefreshContext {
                run_id: req.run_id.clone(),
                agent_id: DIRECT_AGENT_ID.to_string(),
                runtime_session_id: req.runtime_session_id.clone(),
                internal_api_url: api_url.clone(),
                region: req.region.clone(),
            },
            req.credentials.clone(),
            req.nonce.clone(),
        )
        .await;
    // The run's secret set, watched before the store's first `current()` of the run (the request fetch in `start_and_prompt`): a refresh
    // there, or at any later use, adds what it mints before anything can print it.
    let secrets = SecretSet::new(secret_values(&req));
    app.creds.watch_secrets(secrets.clone()).await;
    let rec = EventRecorder::new(&req.run_id, DIRECT_AGENT_ID);
    // The run's completion key is derived from the first nonce the invocation carries; worker-api requires it on events and turn-complete.
    let sink = Arc::new(
        HttpEventSink::new(app.creds.clone(), api_url, req.region.clone())
            .with_completion_key(CredsBinding::completion_key(&req.nonce)),
    );
    // Issue 308: before the first event of the session is named, its first heartbeat asks for the newest stored event id of this agent's
    // shard and the event id generator is raised above it, so a session whose clock is behind the one before it makes no id below a stored
    // one. An answer without the member, a failure and a wait over `SHARD_TAIL_WAIT` leave the generator as it was.
    seed_from_shard_tail(
        &rec,
        sink.as_ref(),
        req.turn,
        SHARD_TAIL_WAIT,
        app.log.as_ref(),
    )
    .await;
    // Controls from the internal API: a Cancel stops the running prompt (`ham stop`).
    let (controls, _) = TurnControls::new();
    // Issue 309: an answer to a question re-minted after a refusal `event-behind-shard` names its new id; it reaches the open window
    // under the id the window waits on.
    controls.follow_reminted(&rec);
    // The modules of the run, made before anything runs; with none registered this is an empty set that every call below skips.
    let hook_env = HookEnv::new(app, &req, &rec, &controls).with_secrets(secrets);
    // Issue 1169: a test may give the goal settings (`App::goal_settings`), so that its run does not depend on the host's plugin folder.
    let hooks = match (&deps.hooks, app.goal_settings.get()) {
        (Some(h), _) => h.clone().with_log(app.log.clone()),
        (None, Some(goal)) => Hooks::standard_with(&hook_env, goal.clone()),
        (None, None) => Hooks::standard(&hook_env),
    };
    controls.install_hooks(&hooks);
    // Issue 1335: the plain heartbeats carry the open turn's usage so far, the modules' part read from what they hold. The source holds
    // the modules weakly (the modules hold the recorder), and the end of the turn lets it go, so no module of the turn outlives it.
    if app.cfg.direct.live_usage {
        rec.send_live_usage(hooks.live_outside());
    }
    // A quiet beat interval leaves a beat in the run's events, and `turn.started` says how often. The interval is the heartbeat's,
    // and never shorter than a minute.
    rec.beat_when_quiet(app.cfg.direct.heartbeat_every.max(MIN_BEAT_EVERY));
    // The flusher also gives the service notice when agentd is asked to end while the engine works.
    let flusher = spawn_flusher_ending(
        rec.clone(),
        sink.clone(),
        app.cfg.direct.events_every,
        app.cfg.direct.heartbeat_every,
        req.turn,
        app.log.clone(),
        controls.clone(),
        Some(app.ending.clone()),
    );
    let mut st = State::default();
    // The prompt phase ends at the deadline by itself; this guard is for a startup step that hangs (a git, a download), and it
    // leaves time for the engine to be stopped. The engine and the snapshot task stop when their futures are dropped.
    let guard = received + Duration::from_secs(u64::from(req.timeout_s)) + SETUP_GUARD;
    let session = Session {
        app,
        req: &req,
        hooks: &hooks,
        hook_env: &hook_env,
    };
    let started =
        tokio::time::timeout_at(guard, start_and_prompt(session, deps, &mut st, received)).await;
    let end = match started {
        Ok(Ok(end)) => end,
        Ok(Err(e)) => end_without_engine(&e),
        Err(_) => end_without_engine("the run did not finish starting before its deadline"),
    };
    finish(session, st, end, &sink, flusher, received, started_unix).await
}

/// The end of a session whose engine got no prompt, because of `why`: a failed start.
fn end_without_engine(why: &str) -> DriverEnd {
    DriverEnd {
        raw: RawEnd {
            watched: Watched::Done(Err(AcpError::Protocol(why.to_string()))),
            setup_error: Some(why.to_string()),
            ..RawEnd::default()
        },
        ..DriverEnd::default()
    }
}

fn mkdirs(dirs: &[&Path]) -> Result<(), String> {
    for d in dirs {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    Ok(())
}

/// What `mutex` holds, also after a thread that held it panicked.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

/// The file at `path` as JSON of the form `T`; `None` when it cannot be read as one.
fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// The words of an error: `what` it was about, then the error.
fn named<E: std::fmt::Display>(what: &str) -> impl FnOnce(E) -> String {
    move |e| format!("{what}: {e}")
}

/// The bucket of the run's request, from which the start reads `what`.
fn request_bucket<'a>(req: &'a DirectInvocationRequest, what: &str) -> Result<&'a str, String> {
    s3::split_uri(&req.request.uri)
        .map(|(bucket, _)| bucket)
        .ok_or_else(|| format!("{what}: the request names no bucket"))
}

/// The first `max` bytes of the file at `path`, or fewer when the file is shorter; nothing when it cannot be read. For the header
/// of a bundle that this invocation downloaded.
fn file_prefix(path: &Path, max: u64) -> Vec<u8> {
    use std::io::Read as _;
    let mut prefix = Vec::new();
    if let Ok(file) = std::fs::File::open(path) {
        let _ = file.take(max).read_to_end(&mut prefix);
    }
    prefix
}

/// SHA-256 of a file, streamed (the engine binary is large); `None` when there is no such file.
fn sha256_file(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = std::io::Read::read(&mut file, &mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(
        hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect(),
    )
}

/// The secret values of the invocation: the session credentials, the refresh nonce and the package token. The engine is given
/// session credentials by design, so a model can print them; none may leave in a message, an error or an event. They seed the run's
/// [`SecretSet`]; what a credential refresh mints later joins them there (`CredStore::watch_secrets`).
fn secret_values(req: &DirectInvocationRequest) -> Vec<String> {
    let mut v = vec![
        req.credentials.secret_access_key.clone(),
        req.credentials.session_token.clone(),
        req.nonce.clone(),
        // The completion key made from the nonce: it stays out of every message, error and event like the nonce does.
        CredsBinding::completion_key(&req.nonce),
    ];
    v.extend(req.packages_token.as_ref().map(|t| t.expose().to_string()));
    v
}

/// `turn.started`, once: with the rules digest as soon as it is known, else (a run that failed earlier) without one just ahead of
/// `turn.ended`.
fn record_started(rec: &EventRecorder, req: &DirectInvocationRequest, st: &mut State) {
    if st.started_recorded {
        return;
    }
    st.started_recorded = true;
    let mut started = serde_json::json!({
        "turn": DIRECT_TURN,
        "engine": req.engine,
        "model": req.model.id,
        "role": DIRECT_ROLE,
    });
    if let Some(d) = &st.digest {
        started["rulesDigest"] = serde_json::json!(d);
    }
    // The number of the session (the turn of the invocation), and how often the session writes an event at least while it lives
    // (a beat for a quiet heartbeat interval).
    started["session"] = serde_json::json!(req.turn);
    if let Some(s) = rec.beat_s() {
        started["beatS"] = serde_json::json!(s);
    }
    rec.record_urgent(EventType::TurnStarted, started);
}

/// Issue 1095: the paths changed since the starter commit that differ from the head the starter was made on as well, which a delivery
/// compares with. A starter file the engine put back as it was there is not the run's change; a starter file it left untouched was never
/// in `set`. Without a starter, or when the second comparison cannot be read, `set` as it is.
async fn delivered_too(
    wt: &Worktree,
    set: BTreeSet<String>,
    starter: Option<&dox::Made>,
) -> BTreeSet<String> {
    let Some(made) = starter else { return set };
    match workspace::changed_between(wt, &made.origin).await {
        Ok(from_origin) => set.intersection(&from_origin).cloned().collect(),
        Err(_) => set,
    }
}

/// The base commit of the run's own work, settled once in step 4 before anything reads it, with the one commit the harness may make on
/// the restored head first. A first request gets the DOX starter. A follow-up gets the commit that takes the
/// earlier request's lifecycle records out of the work tree when the stored request asks for it
/// (`removeEarlierRecords: true`, which only the service writes); a follow-up without that member starts on the head it restored.
/// Returns the base and, for a follow-up, the commit the records step computes for the seed, whether or not this invocation made it.
async fn settle_base(
    app: &App,
    wt: &Worktree,
    start: &StartDirectRunRequest,
    folder: &str,
    agent_data: &Path,
    origin: &str,
    fresh: bool,
) -> Result<(String, Option<String>, Option<dox::Made>), String> {
    if let Some(from) = &start.continue_from {
        let outcome = earlier_records::settle(
            wt,
            &earlier_records::Request {
                head_sha: from.head_sha.as_deref(),
                remove: harness_protocol::direct::removes_earlier_records(
                    Some(from),
                    start.remove_earlier_records,
                ),
                folder,
                agent_data,
                follow_up: true,
            },
            origin,
            fresh,
        )
        .await
        .map_err(named("worktree"))?;
        if let Some(note) = &outcome.settled.note {
            app.log
                .line(&format!("direct turn earlier records: {note}"));
        }
        return Ok((outcome.settled.base, outcome.commit, None));
    }
    // Issue 888: a run with no link to the run that wrote the records (a branch into which an earlier run's pull request was merged, a
    // start on `harness/<runId>`) finds that run's goal card at the path the goal text names, as a follow-up does. The same step takes the
    // records only runs of the product committed out of the work tree, with the head the run started on as its seed; a file a person
    // committed, a squash merge among them, stays. The DOX starter is then settled on the base the step leaves.
    let records = earlier_records::settle(
        wt,
        &earlier_records::Request {
            head_sha: Some(origin),
            remove: harness_protocol::direct::removes_records_at_start(
                None,
                start.remove_earlier_records,
            ),
            folder,
            agent_data,
            follow_up: false,
        },
        origin,
        fresh,
    )
    .await
    .map_err(named("worktree"))?;
    if let Some(note) = &records.settled.note
        && !note.starts_with(&format!("not removed: {}", earlier_records::NO_RECORDS))
    {
        app.log
            .line(&format!("direct turn earlier records: {note}"));
    }
    // As in a follow-up, the commit that took the records out takes the place of the DOX starter: the earlier runs' tree holds their docs.
    if records.settled.base != origin {
        app.log.line(
            "direct turn DOX starter: not written: the run starts on the commit that took the earlier records out",
        );
        return Ok((records.settled.base, records.commit, None));
    }
    let starter = dox::settle(
        wt,
        &dox::Request {
            skills: &start.skills,
            prompt: &start.prompt,
            continue_run: start.continue_from.is_some(),
            agent_data,
        },
        origin,
        fresh,
    )
    .await
    .map_err(named("worktree"))?;
    if let Some(note) = &starter.note {
        app.log.line(&format!("direct turn DOX starter: {note}"));
    }
    Ok((starter.base, None, starter.made))
}

/// The failover plan of the run: the model the user chose, then the routes of the invocation; `None` for a run with one route.
/// Issue 1281: a route of a model the run's approved list does not hold is no route of the run: the ladder never moves to it, a
/// question never offers it and a request for it is refused. Without a list every route stays, in the request's order.
/// Issue 1502: so is a route of another Region: the engine reads its Region once, at its start, and the run stays there.
fn failover_plan(Session { app, req, .. }: Session<'_>, asked: &Asked) -> Option<FailoverPlan> {
    let cfg = &app.cfg.direct;
    let start = &asked.start;
    if !cfg.failover {
        return None;
    }
    let here = |m: &harness_protocol::direct::DirectModelSpec| m.region == req.model.region;
    let routes: Vec<Route> = std::iter::once(&req.model)
        .chain(
            req.failover
                .iter()
                .filter(|m| here(m))
                .filter(|m| harness_protocol::model_choice::allows(&asked.allowed, &m.id)),
        )
        .map(Route::from)
        .collect();
    if routes.len() < 2 {
        return None;
    }
    let mut f = FailoverPlan::new(routes);
    f.fallback_retries = cfg.failover_retries;
    f.spent_retries = cfg.spent_retries;
    f.idle_timeout_retries = asked.idle_retries;
    // Issue 1151: the move to another model of the same vendor after a content filter, unless the request switched it off.
    f.content_filter_switch = request::content_filter_switch(start);
    // Issue 277: the step to the next vendor's model after the filter blocked every model of the first, unless the request switched it off.
    f.other_vendor = request::content_filter_other_vendor(start);
    // Issue 277: the ladder moves to the chain's routes only after a content filter, but the engine's settings carry one window and one
    // output limit for the run, so the chain's routes count for them too (`FailoverPlan::effective_limits`).
    f.chain = req
        .content_filter_chain
        .iter()
        .filter(|c| here(&c.route))
        .map(|c| ChainRoute {
            route: Route::from(&c.route),
            leaves_out: c.leaves_out.clone(),
        })
        .collect();
    f.allowed_models = asked.allowed.clone();
    f.return_dwell = cfg.failover_dwell;
    f.wait_base = cfg.failover_wait;
    f.wait_cap = cfg.failover_wait_cap;
    f.notice_after = cfg.outage_notice;
    if cfg.failover_probe {
        let creds = app.creds.clone();
        let creds_fn: CredsFn = Arc::new(move || {
            let creds = creds.clone();
            Box::pin(async move { creds.current().await.map_err(|e| e.to_string()) })
        });
        f = f.with_probe(Arc::new(BedrockProbe::new(creds_fn)));
    }
    Some(f)
}

/// The work tree a session starts on, and the commits its work is measured from.
struct Checkout {
    wt: Worktree,
    /// This invocation restored the tree; an earlier one of the session left it otherwise.
    fresh: bool,
    /// The first bytes of the bundle the run started from, when this invocation downloaded that bundle ([`Copies::open`]).
    base_header: Option<Vec<u8>>,
    /// The earlier session this one goes on from.
    restored: Option<slice::Restored>,
    /// The commit the run started on.
    origin: String,
    /// The commit the checkout was at before the harness made one of its own.
    found_head: String,
    /// The commit the run's work is measured from.
    base: String,
    earlier_records_commit: Option<String>,
    disk_check: Option<disk::DiskCheck>,
}

/// Step 4: the repository on branch harness/<run>/direct, ready for the engine.
async fn check_out(
    reads: &StartReads<'_>,
    start: &StartDirectRunRequest,
    dirs: &EngineDirs,
    st: &mut State,
) -> Result<Checkout, String> {
    let Session {
        app, req, hook_env, ..
    } = reads.session;
    let run = req.run_id.as_str();
    let agent_data = &hook_env.agent_data;
    let RestoredRepo {
        uri: repo_uri,
        version: restored_version,
        base_header,
        tree: (wt, fresh),
    } = restore_repo(reads, start).await?;
    st.wt = Some(wt.clone());
    let folder = ready_tree(app, start, dirs, &wt, st).await?;
    // A slice after the first starts on the work an earlier slice left and measures everything (the changed files, the no-changes label,
    // the review round, the summary) against the run's original base, or against the DOX starter commit made on it; the first slice's
    // base is the head it restored, or the DOX starter commit made on it.
    let restored = slice::Restored::of(req);
    let origin = match &restored {
        Some(r) => {
            slice::check_restored(&wt.repo, r).await?;
            r.base_sha.clone()
        }
        None => workspace::head(&wt).await.map_err(named("worktree"))?,
    };
    let marker = inputs::start_marker(req, &wt, restored.as_ref(), &origin).await;
    let disk_check = storage_checks(reads.session, dirs, st);
    inputs::write_start_marker(
        reads,
        run,
        st.storage.as_ref(),
        &marker,
        restored.as_ref(),
        &repo_uri,
        restored_version,
    )
    .await;
    // The one commit the harness may make before the base is read ([`settle_base`]): the DOX starter of a first request, or the
    // commit that takes the earlier request's lifecycle records out of the work tree of a follow-up. Either is made before the base is read, so
    // it is not the run's own change. A later slice finds the commit in the history it restored and measures from it. Best effort: a refusal
    // leaves the tree as it was and the run goes on. The head the checkout had before is kept for the `continue_from` tripwire, which accepts
    // the seed and exactly the commit the harness computes for it.
    let found_head = workspace::head(&wt).await.map_err(named("worktree"))?;
    let (base, earlier_records_commit, starter_made) =
        settle_base(app, &wt, start, folder, agent_data, &origin, fresh).await?;
    st.run_base = (base != origin).then(|| origin.clone());
    st.base = Some(base.clone());
    st.starter = starter_made;
    // Issue 1456: the patterns of the end commit, read from the run's base once, before the engine starts; never from the work tree.
    st.hamignore = hamignore_at_start(&wt, &origin).await;
    // Issue 1148, root invariant 9: a later session puts back the files an earlier session's end commit left out, from that session's copy of
    // the end, before the engine starts and before this session saves a copy ([`carry_left_out`]). A session that cannot do it writes no
    // commit, no bundle and no copy (`finish` gets no work tree): the service starts it again from the same bundle, or delivers the earlier
    // session's work, whose copy then stays the run's newest.
    if let Some(r) = &restored
        && let Err(e) = carry_left_out(reads, run, r, &repo_uri, &wt.repo, agent_data).await
    {
        st.wt = None;
        return Err(e);
    }
    // Issue 1512: the session before ended between two tries of its prompt: this session's first prompt goes on with what its summary lists.
    if let Some(r) = &restored
        && let Some(left) = slice::chain_left(&agent_data.join(CARRY_SUMMARY), r, &req.model.id)
    {
        st.resumes_used = left.unwrap_or_default();
        app.log.line(&slice::chain_line(r.turn - 1, left));
    }
    st.merged_records_line = inputs::fetch_named_branches(reads, start, &wt, folder).await?;
    fetch_branches::seal_origin(&wt)
        .await
        .map_err(named("worktree"))?;
    st.git_state = Some(GitState::snapshot(&wt).map_err(named("worktree"))?);
    Ok(Checkout {
        wt,
        fresh,
        base_header,
        restored,
        origin,
        found_head,
        base,
        earlier_records_commit,
        disk_check,
    })
}

/// What step 4 restored.
struct RestoredRepo {
    /// The object the tree was restored from, with its version when the bucket keeps versions.
    uri: String,
    version: Option<String>,
    /// [`Checkout::base_header`].
    base_header: Option<Vec<u8>>,
    /// The tree, and whether this invocation made it.
    tree: (Worktree, bool),
}

/// Step 4: restores the bundle of the session.
async fn restore_repo(
    reads: &StartReads<'_>,
    start: &StartDirectRunRequest,
) -> Result<RestoredRepo, String> {
    let Session {
        app,
        req,
        hooks,
        hook_env,
    } = reads.session;
    let cfg = &app.cfg;
    let run = req.run_id.as_str();
    let agent_data = &hook_env.agent_data;
    let RepoSource::S3Bundle { uri: repo_uri } = &req.repo else {
        return Err("repo: a direct run restores an S3 bundle".to_string());
    };
    // A module of the seam may name another bundle (a run seeded from an earlier run's delivered head).
    let mut repo_uri = repo_uri.clone();
    hooks
        .restore(&mut RestoreCtx {
            env: hook_env,
            request: start,
            repo_uri: &mut repo_uri,
        })
        .await?;
    let bundle_file = agent_data.join("input.bundle");
    // The answer of this download names the version of the object that was read, when the bucket keeps versions.
    let restored_version = reads
        .get("the bundle to restore", &repo_uri, &bundle_file)
        .await
        .map_err(named("worktree"))?;
    // A copy of the work may hold what the run changed and need what the bundle the run started from holds; its header says
    // so. The base is then fetched too and the restore takes it first. A restore object that names no commit it needs is restored
    // as before, with no read of the base.
    let base_uri = s3::split_uri(&req.request.uri)
        .map(|(bucket, _)| s3::uri(bucket, &s3::repo_bundle_key(run)));
    let restores_base = base_uri.as_deref() == Some(repo_uri.as_str());
    let restore_header = file_prefix(&bundle_file, HEADER_BYTES_MAX);
    let restore_needs = bundle_header::needs(&restore_header)
        .map(|commits| !commits.is_empty())
        .unwrap_or(false);
    let base_file = agent_data.join("base.bundle");
    // A checkout that an earlier invocation of the run left on this machine is returned as it is (`prepare_from_bundle_state`):
    // nothing is restored, so the base is not downloaded for it, and a bucket that cannot give the base ends no setup that needs
    // no restore.
    let checkout_left = workspace::checkout_left(&cfg.workspace_root, run, DIRECT_AGENT_ID);
    if restore_needs && restores_base {
        return Err("worktree: the run's base bundle needs commits it does not hold".to_string());
    }
    let fetches_base = restore_needs && !checkout_left;
    if fetches_base {
        let base_uri = base_uri.as_deref().ok_or(
            "worktree: the copy to restore needs the run's base bundle: the request names no bucket",
        )?;
        reads
            .get("the run's base bundle", base_uri, &base_file)
            .await
            .map_err(|e| {
                format!("worktree: the copy to restore needs the run's base bundle: {e}")
            })?;
    }
    // The header of the base, when this invocation holds the base as a file: what the copies of this session leave out is read from
    // it ([`Copies::open`]); a session that holds no such file asks the bucket for the first bytes of the object.
    let base_header = if restores_base {
        Some(restore_header)
    } else {
        fetches_base.then(|| file_prefix(&base_file, HEADER_BYTES_MAX))
    };
    let tree = workspace::prepare_from_bundle_state(
        &cfg.workspace_root,
        run,
        DIRECT_AGENT_ID,
        &bundle_file,
        fetches_base.then_some(base_file.as_path()),
    )
    .await
    .map_err(named("worktree"))?;
    Ok(RestoredRepo {
        uri: repo_uri,
        version: restored_version,
        base_header,
        tree,
    })
}

/// Step 4a: the records folder of the run, which it returns, the identity git commits with and what no commit takes in.
async fn ready_tree(
    app: &App,
    start: &StartDirectRunRequest,
    dirs: &EngineDirs,
    wt: &Worktree,
    st: &mut State,
) -> Result<&'static str, String> {
    // 4a. the records folder of the run (COMPAT-CAH-DATA): chosen once, from the repository as restored. State in both `.ham` and `.cah` is refused here,
    // before any model call; a repository whose state is in `.cah` is worked there, and the first line of the first prompt says so.
    let folder = records::choose(&wt.repo).map_err(named("records"))?;
    st.records_folder = Some(folder);
    st.records_line = records::prompt_line(folder);
    // The engine commits in this repository with no git configuration of its own.
    workspace::set_repo_identity(wt)
        .await
        .map_err(named("worktree"))?;
    // The same agent is the engine's global git identity, in its home: an engine that looks up `git config --global` and finds none can
    // commit as an identity it copies, such as the newest commit's author, which can be the harness's DOX starter. The same file names the
    // run's repository, what is inside it and what is inside the temp folder as git's safe folders: in the file and
    // not in `GIT_` variables, which simple-git 4.1 refuses in a task's `.env()`.
    let safe = crate::engine::launch::git_safe_directories(&wt.repo, &dirs.tmp);
    match workspace::write_engine_gitconfig(&crate::checked_write::Host, &dirs.home, &safe)
        .map_err(named("engine home"))?
    {
        workspace::GlobalIdentity::Written => {}
        workspace::GlobalIdentity::Kept => {
            app.log
                .line("direct engine git identity: the engine's home keeps its own .gitconfig");
            app.log.line(
                "direct engine git safe folders: they come from the engine's own .gitconfig as it stands",
            );
        }
    }
    // The user's build member (protocol 1.48.0): `target/` is listed unless `excludeTargetDir` is false.
    let build = start.build.unwrap_or_default();
    workspace::exclude_generated_with(wt, build.exclude_target_dir()).map_err(named("worktree"))?;
    // Issue 1345: install and build output (`node_modules/`, and the root `build/` when the head tracks nothing under it) is listed as well,
    // whatever `excludeTargetDir` says, so neither the end commit nor a copy of the work takes it in. The log says what was listed.
    let listed = workspace::exclude_install_output(wt)
        .await
        .map_err(named("worktree"))?;
    app.log.line(&listed.log_line());
    Ok(folder)
}

/// Step 4: the check of the two disks and, in the state, the watch of the session's storage.
fn storage_checks(
    Session {
        app, req, hook_env, ..
    }: Session<'_>,
    dirs: &EngineDirs,
    st: &mut State,
) -> Option<disk::DiskCheck> {
    let cfg = &app.cfg;
    let run = req.run_id.as_str();
    let agent_data = &hook_env.agent_data;
    // The session's two disks: measured at each prompt boundary and, fresh, after a -32603. Both settings at 0 switch
    // the measurement off.
    // The run's own two folders lose a write bit for group or others that the worker's umask left them, so the test write
    // below does not depend on that umask.
    for dir in disk::run_write_dirs(agent_data, &cfg.workspace_root, run) {
        disk::keep_run_dir_own(&dir);
    }
    let disk_check = (cfg.direct.disk_low_mb > 0 || cfg.direct.workspace_limit_mb > 0).then(|| {
        disk::DiskCheck::new(
            // The test write goes to the run's own folder on each of the two disks, besides the two roots: folders
            // the worker makes and does not hand to the engine's user.
            Arc::new(
                disk::HostDisk::new(cfg.data_root.clone(), cfg.workspace_root.clone())
                    .with_write_dirs(disk::run_write_dirs(agent_data, &cfg.workspace_root, run))
                    // Issue 1346: the folders a disk stop names in its question and notice.
                    .with_folders(disk::stop_folders(
                        &cfg.workspace_root,
                        &dirs.home,
                        &dirs.tmp,
                    ))
                    .with_log(app.log.clone()),
            ),
            disk::Limits {
                root_low_mb: cfg.direct.disk_low_mb,
                workspace_limit_mb: cfg.direct.workspace_limit_mb,
            },
        )
    });
    // The watch of the session's storage is built where the disk check is, so a deployment that switches both checks off has
    // neither. Its test write goes to the run's own folder on the storage, which agentd makes and the engine cannot write. It says
    // when the storage refuses a write while the files leave room; it stops nothing and tells the engine nothing. It is built before
    // the session's first marker is written, because every write of the marker goes through it: the marker is a write the worker
    // makes on the session's storage anyway, and its result counts like a test write's.
    st.storage = disk_check.as_ref().map(|check| {
        storage_watch::StorageWatch::new(storage_watch::WatchSetup {
            // A test gives its own writes; the product never does.
            writes: match app.storage_writes.get() {
                Some(own) => own.clone(),
                None => Arc::new(storage_watch::HostWrites),
            },
            probe: check.probe.clone(),
            rec: hook_env.rec.clone(),
            log: app.log.clone(),
            run_id: run.to_string(),
            session: req.turn,
            run_dir: cfg.workspace_root.join(run),
            limits: check.limits,
            test_refusal: cfg.direct.storage_test_refusal,
        })
        // Issue 1129: the root volume's early warning is said once per crossing by the watch or by the prompt loop.
        .with_root_latch(check.root_latch())
    });
    disk_check
}

/// Step 7: the environment the engine starts with, before the modules add to it. `proxy_env` and `containers_env` are what the package proxy
/// and the container runtime name.
fn engine_env(
    Session {
        app, req, hook_env, ..
    }: Session<'_>,
    asked: &Asked,
    user: EngineUser,
    dirs: &EngineDirs,
    configured: &launch::Configured,
    [proxy_env, containers_env]: [BTreeMap<String, String>; 2],
    st: &mut State,
) -> BTreeMap<String, String> {
    let agent_data = &hook_env.agent_data;
    let launch = &configured.launch;
    let mut env = crate::engine::launch::base_env(crate::engine::launch::BaseEnv {
        home: &dirs.home,
        tmp: &dirs.tmp,
        engine: &req.engine,
        profile_env: &launch.env,
        built_in: configured.built_in.clone(),
        settings: &asked.user_settings,
        aws: aws_env(&configured.ectx, &configured.aws_config),
        env_remove: &launch.env_remove,
        silence: Some(configured.silence),
    });
    // mypy 2.x keeps its incremental cache in SQLite databases under ./.mypy_cache, which in a session is the repository on the session
    // storage (/mnt/workspace): it crashed there and ran once its cache moved to /tmp. The engine's
    // temp directory is on the VM's local disk.
    env.insert(
        "MYPY_CACHE_DIR".into(),
        dirs.tmp.join("mypy-cache").display().to_string(),
    );
    // The package tools reach the proxy; no offline switch is set, the engine installs what its tests need.
    env.extend(proxy_env);
    // The build switches for a small session hold nothing of the network, so cargo gets them with or without a proxy.
    env.extend(cargo::build_env_with(
        app.cfg.direct.cargo_jobs,
        &asked.start.build.unwrap_or_default(),
    ));
    // The target folder is on the root volume, outside the checkout: the checkout is on the session's managed storage, which holds
    // 1 GiB and reports no use, and a cargo `target/` there fills it unseen. A folder that cannot be made safely is logged and the run goes on
    // with cargo's own default, as it does without a cargo config.
    if let Some(dir) = cargo::target_dir(&app.cfg.direct.cargo_target, agent_data) {
        match cargo::place_target_dir(&dir, user.owner) {
            Ok(vars) => env.extend(vars),
            Err(e) => app
                .log
                .line(&format!("direct turn cargo target folder not placed: {e}")),
        }
    }
    env.extend(containers_env);
    launch::keep_request_files(app, &asked.start, agent_data, &mut env, st);
    if let Some(k) = &launch.model_env {
        env.insert(k.clone(), acp_model_value(&req.engine, &req.model.id));
    }
    // The `landlock` mode: the engine is agentd's own user, so a Java program takes `user.home` from a password database that names a folder no
    // grant covers, and `java.io.tmpdir` from `/tmp`. The run's own home and temp folder are named for it.
    if user.mode == Mode::Landlock {
        let names = crate::sandbox::tool_env(&env, &dirs.home, &dirs.tmp);
        env.extend(names);
    }
    env
}

/// The paragraphs of the first prompt that name the kept request and the kept test command file.
fn kept_file_lines(app: &App, restored: bool, st: &State) -> [Option<String>; 2] {
    // Issue 1301: the first session's first prompt names the file that keeps the request, in one paragraph before the user's text,
    // unless the stage switched the line off. A later session's first prompt names it in its own words.
    let task_line = st
        .task_file
        .as_deref()
        .filter(|_| !restored && app.cfg.direct.task_line)
        .map(kept_request::first_prompt_line);
    // Issue 1441: the first prompt of every session (the first one and a restored slice) names the kept test command file in one
    // paragraph, after the task's paragraph where there is one (the first session), unless the stage switched the line off.
    let test_command_line = st
        .test_command_file
        .as_deref()
        .filter(|_| app.cfg.direct.test_command_line)
        .map(kept_test_command::first_prompt_line);
    [task_line, test_command_line]
}

/// Steps 2 to 13 of the startup sequence. An `Err` is a failure before the prompt (`stopped_setup_failed`).
async fn start_and_prompt(
    session @ Session {
        app, req, hook_env, ..
    }: Session<'_>,
    deps: &Deps,
    st: &mut State,
    received: Instant,
) -> Result<DriverEnd, String> {
    let agent_data = &hook_env.agent_data;
    let user = setup::engine_user(app, deps, st).await?;
    mkdirs(&[&agent_data.join("input")])?;

    // 2. the request: fetched, checked against its hash, parsed, its rules checked again
    let reads = StartReads {
        session,
        creds: app.creds.current().await.map_err(|e| e.to_string())?,
        s3: S3Objects::new(req.region.clone(), app.cfg.s3_endpoint.clone()),
    };
    let asked = setup::read_request(&reads, st).await?;
    let profile = setup::engine_profile(session, st).await?;
    let dirs = setup::engine_dirs(req, agent_data)?;
    let mut checkout = check_out(&reads, &asked.start, &dirs, st).await?;
    inputs::fetch_read_repos(&reads, &asked.start, &checkout.wt).await?;
    inputs::fetch_uploads(&reads, &asked.start).await?;
    setup::set_hooks_aside(app, &checkout.wt, &profile, st)?;

    // The files agentd places for the engine are given to it as they are written (step 8 gives it the rest).

    let (proxy_env, cargo_config_text) =
        services::start_proxy(session, deps, &dirs.home, user.owner, st).await?;
    let (containers_env, runtime_pids) = services::start_containers(app, deps, st).await;

    // 7. the engine's configuration
    let mut configured =
        launch::configure_engine(session, &asked, &dirs, &profile, &checkout.wt, st)?;
    let mut env = engine_env(
        session,
        &asked,
        user,
        &dirs,
        &configured,
        [proxy_env, containers_env],
        st,
    );

    setup::give_to_engine(user.owner, &dirs, &checkout.wt).await;
    let confined = launch::confine_engine(session, user, &dirs, &checkout.wt)?;
    let placed = launch::place_rules(session, &asked, &dirs, user.owner, &mut env).await?;

    // The launch of the engine. The modules add to its environment; the checks before it start their programs in its place: its folder,
    // its user, its sandbox, its environment.
    let mut spec = LaunchSpec {
        argv: std::mem::take(&mut configured.launch.argv),
        env,
        cwd: checkout.wt.repo.clone(),
        path: app.cfg.engine_path.clone(),
        stderr_log: dirs.data_dir.join("engine-stderr.log"),
        run_as: user.owner,
        sandbox: confined,
    };

    // 10. the credential socket
    let server = serve_credentials_for(
        &configured.ectx.socket,
        app.creds.clone(),
        user.owner,
        Callers::for_mode(user.mode),
    )
    .await
    .map_err(named("credential socket"))?;
    let result = async {
        let modules = engine::start_modules(
            session,
            &asked.start,
            &checkout,
            &dirs,
            &configured,
            &profile,
            cargo_config_text.as_deref(),
            &runtime_pids,
            &mut spec,
        )
        .await?;
        if checkout.restored.as_ref().is_some_and(|r| r.report_only) {
            return Ok(engine::report_session_end(app));
        }
        engine::check_launch(
            session, &asked, &dirs, &checkout, &profile, &placed, &mut spec, st,
        )
        .await?;
        prompt_engine(
            session,
            &asked,
            &mut checkout,
            &mut configured,
            spec,
            &runtime_pids,
            modules,
            received,
            st,
        )
        .await
    }
    .await;
    if !matches!(&result, Ok(end) if end.prompt_started.is_some())
        && checkout.fresh
        && checkout.restored.is_none()
        && let Some(copies) = &st.copies
    {
        copies.snapshotter.lock().await.nobody_worked();
    }
    server.abort();
    let _ = std::fs::remove_file(&configured.ectx.socket);
    result
}

/// Steps 11 and 13: starts the engine, sends it the first prompt and the follow-ups of the stage loop, and winds the engine down.
#[allow(clippy::too_many_arguments)]
async fn prompt_engine(
    session @ Session {
        app,
        req,
        hooks,
        hook_env,
    }: Session<'_>,
    asked: &Asked,
    checkout: &mut Checkout,
    configured: &mut launch::Configured,
    spec: LaunchSpec,
    runtime_pids: &[u32],
    (session_cwd, loop_runs): (Option<String>, bool),
    received: Instant,
    st: &mut State,
) -> Result<DriverEnd, String> {
    // The session's cwd is the git top level of the worktree; the nudge, when asked for, and the review round need a probe of the tree.
    let top = workspace::toplevel(&checkout.wt)
        .await
        .map_err(named("worktree"))?;
    let top = session_cwd.unwrap_or(top);
    let (nudge, review_plan, probe) =
        engine::follow_ups(session, &asked.start, checkout, loop_runs, st).await;
    engine::open_copies(session, checkout, st).await;

    // The bound of one wait this launch carries, as the engine will read it (a module may have lowered it).
    let guard_wait = crate::engine::direct::guard_wait_bound(&req.engine, &spec.env);
    let (mut host, stdin, stdout) = start_engine(session, spec).await?;
    let audit = host.audit.clone();
    let activity = Activity::new();
    // A cancel read from here on is noted with what the driver holds the run for.
    hook_env.controls.install_activity(&activity);
    let memory_guard = engine::start_memory_guard(
        session,
        asked.memory_guard,
        &host.spec,
        runtime_pids,
        &activity,
    );
    let mut client = engine::connect(session, (stdin, stdout), &activity);
    // The copies of the work. The private repository is made before the engine starts, the copy of the end is made in
    // `finish`, and the task below looks at the tree on the timer and when a tool call ended.
    let tree_wake = Arc::new(tokio::sync::Notify::new());
    // The session's two disks and the watch of its storage were built before the session's first marker.
    // The task that makes the watch's test writes starts here and ends after the stage loop.
    let storage_task = st.storage.as_ref().map(storage_watch::StorageWatch::start);
    let mut collector =
        engine::collector(session, &asked.user_settings, guard_wait, &tree_wake, st);
    let snapshots = st
        .copies
        .as_ref()
        .and_then(|copies| start_snapshots(app, req, copies.clone(), tree_wake));
    // Stale cargo build output is pruned while a prompt runs: the look stops with the stage loop, below.
    let pruning = start_prune(app, &hook_env.agent_data, &hook_env.rec);
    let FirstPrompt {
        text: prompt,
        delivery,
        pushed,
        delivery_note,
    } = first_prompt(session, asked, checkout, st).await;
    let plan = PromptPlan {
        cwd: top,
        engine: req.engine.clone(),
        model: req.model.id.clone(),
        prompt,
        nudge,
        cancel: Some(hook_env.controls.subscribe()),
        // What is left of the deadline now that everything before the prompt is done; it counts from the moment the invocation was
        // accepted, whatever setup cost.
        timeout: (received + Duration::from_secs(u64::from(req.timeout_s)))
            .saturating_duration_since(Instant::now()),
        silence: configured.silence,
        retry: engine::retry_policy(
            session,
            &asked.start,
            configured.silence,
            st.resumes_used,
            &audit,
            checkout.disk_check.as_ref(),
            st.storage.as_ref(),
        ),
        // The retry setting at 0 means one prompt, as before the failover slices: the engine-stop resume follows it.
        engine_stop_resumes: if app.cfg.direct.provider_retries == 0 {
            0
        } else {
            app.cfg.direct.engine_stop_resumes
        },
        failover: configured.failover.take(),
    };
    // The stage loop: the automatic remedies of the recovery ladder always run (one fresh session for a history the
    // provider refuses or a dead engine, one resume of a silence); a run that was given a wait also asks its user what to do when it
    // would otherwise end, and is the run of today until a stop that cannot be mended.
    let input = input_wiring(
        session,
        checkout,
        &asked.start,
        plan.failover.as_ref().map_or(&[], |f| &f.routes),
        audit,
        review_plan,
        delivery,
        pushed,
        st,
    )
    .await;
    let mut end = run_direct_stages(
        &mut client,
        &mut collector,
        &activity,
        &plan,
        probe.as_ref(),
        input,
        &mut host,
    )
    .await;
    stop_watchers(
        memory_guard,
        snapshots,
        pruning,
        st.storage.as_ref(),
        storage_task,
    )
    .await;
    drop(client); // closes stdin: ACP engines exit on EOF
    let grace = if end.raw.setup_error.is_some() {
        0
    } else {
        u64::from(configured.launch.cancel.kill_after_s)
    };
    let exit = reap_engine(&mut host.child, grace).await;
    hooks.event(&Event::EngineStopped(EngineStop::Reaped));
    engine::note_engine_end(session, &collector, &exit, &host.capture, &mut end, st);
    // The summary records the block only when the first prompt of the session was written. An engine that failed in the stages
    // before it (`initialize`, `session/new`, the model pin) read nothing, and the records of the run must not say it was told.
    st.delivery_note = delivery_note.filter(|_| end.prompt_started.is_some());
    Ok(end)
}

/// Step 11: starts the engine; a fresh session on a dead or hung engine starts the same launch again.
async fn start_engine(
    session @ Session {
        app,
        req,
        hooks,
        hook_env,
    }: Session<'_>,
    spec: LaunchSpec,
) -> Result<
    (
        EngineHost,
        tokio::process::ChildStdin,
        tokio::process::ChildStdout,
    ),
    String,
> {
    app.log.line("direct turn engine starting");
    let (mut child, stderr_capture) = spawn_captured(&spec).map_err(named("engine start"))?;
    let (stdin, stdout) = engine_pipes(&mut child).await?;
    // The brake inside a round leaves the engine's own CPU out of the session's; a fresh session's engine is told in `respawn`.
    hook_env.ctl.set_engine_pid(child.id().unwrap_or(0));
    // The engine process of the run, restartable: a fresh session on a dead or hung engine starts the same launch again.
    let host = EngineHost {
        engine: req.engine.clone(),
        log: app.log.clone(),
        spec,
        child,
        capture: stderr_capture,
        audit: audit_sink(session),
        hooks: hooks.clone(),
        pid: hook_env.ctl.engine_pid_cell(),
        session_load: app.cfg.direct.session_load,
    };
    Ok((host, stdin, stdout))
}

/// The first prompt of the session, and what it tells the engine about the delivery.
struct FirstPrompt {
    text: String,
    delivery: Option<harness_protocol::direct::DirectDelivery>,
    pushed: Option<delivery_word::Pushed>,
    /// The block about the delivery as the engine reads it.
    delivery_note: Option<String>,
}

/// Step 13: puts the first prompt together: the block about the delivery, the harness's paragraphs, then the user's text.
async fn first_prompt(
    Session {
        app, req, hook_env, ..
    }: Session<'_>,
    asked: &Asked,
    checkout: &Checkout,
    st: &mut State,
) -> FirstPrompt {
    // The first prompt of a slice after the first is the harness's: the task, the work tree's facts and the earlier session's last message.
    let first = match &checkout.restored {
        Some(r) => {
            slice::first_prompt(
                &hook_env.agent_data,
                &checkout.wt,
                &checkout.base,
                &asked.start.prompt,
                r,
                hook_env.secrets.hidden(),
                &req.engine,
            )
            .await
        }
        None => asked.start.prompt.clone(),
    };
    let [task_line, test_command_line] = kept_file_lines(app, checkout.restored.is_some(), st);
    // What the engine is told about the delivery: the delivery of the stored request's target, unless the user switched the
    // block off (`deliveryNote: false`) or the invocation carries a member that differs from that target.
    let delivery = delivery_word::for_run(req.delivery.as_ref(), &asked.start);
    if req.delivery.is_some() && delivery.is_none() && asked.start.delivery_note != Some(false) {
        app.log.line(
            "direct turn delivery: the invocation's member differs from the stored request's target; the engine is told nothing about the delivery",
        );
    }
    // The block as the engine reads it, for the summary: the run's records say what the engine was told. It becomes a member of the
    // summary only once the first prompt was written (`prompt_engine`, after the stage loop).
    // Issues 1120 and 1121: the branch the delivery pushes, and the run a follow-up continues.
    // Issue 1319: a pull request that takes workflow files (the stored request's `deliveryWorkflowFiles`) is said in its own words; the
    // fact rides in `Pushed`, which reaches the first prompt here and the first prompt of a fresh session (`InputWiring.pushed`).
    let pushed = delivery_word::Pushed::of(
        &req.run_id,
        asked
            .start
            .continue_from
            .as_ref()
            .map(|c| c.run_id.as_str()),
    )
    .map(|p| p.with_workflow_files(delivery_word::takes_workflow_files(&asked.start)));
    let delivery_note =
        delivery_word::block_all(delivery.as_ref(), st.starter.as_ref(), pushed.as_ref());
    // The user's text as typed; a run in the earlier records folder gets one line before it (COMPAT-CAH-DATA). The
    // harness's word on how the run delivers comes first, in every session of the run; a run that switched the block off
    // gets nothing before its text.
    let prompt = [
        delivery_note.as_deref(),
        st.records_line.as_deref(),
        st.checker_line.as_deref(),
        st.merged_records_line.as_deref(),
        task_line.as_deref(),
        test_command_line.as_deref(),
        st.test_extra_line.as_deref(),
        Some(first.as_str()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n\n");
    FirstPrompt {
        text: prompt,
        delivery,
        pushed,
        delivery_note,
    }
}

/// Stops what worked beside the engine, in this order, before the engine is reaped.
async fn stop_watchers(
    memory_guard: Option<memory_guard::Running>,
    snapshots: Option<SnapshotTask>,
    pruning: Option<prune::PruneTask>,
    storage: Option<&storage_watch::StorageWatch>,
    storage_task: Option<storage_watch::WatchTask>,
) {
    // The memory guard stops with the stage loop: what follows is the worker's own work, and the engine is reaped.
    if let Some(guard) = memory_guard {
        let _ = tokio::task::spawn_blocking(move || guard.stop()).await;
    }
    // The snapshot task stops before the engine is reaped and the tree is committed: no git of its own may overlap them.
    if let Some(mut h) = snapshots {
        h.0.abort();
        let _ = (&mut h.0).await;
    }
    if let Some(task) = pruning {
        task.stop().await;
    }
    // A test write that the last tool result asked for is given the time one write may take; then the task ends.
    if let (Some(watch), Some(task)) = (storage, storage_task) {
        let _ = tokio::time::timeout(TREE_ANSWER_LIMIT, watch.idle()).await;
        task.stop().await;
    }
}

// ---- the answer window --------------------------------------------------------------------------------------------

/// The two pipes to a started engine; an engine without them is stopped.
async fn engine_pipes(
    child: &mut tokio::process::Child,
) -> Result<(tokio::process::ChildStdin, tokio::process::ChildStdout), String> {
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        kill_group(child).await;
        return Err("engine start: no stdio".to_string());
    };
    Ok((stdin, stdout))
}

/// The engine process of a run. A fresh session on a dead or hung engine stops it and starts the same launch again.
struct EngineHost {
    /// The engine's profile name: which sign of the launch to look for ([`Respawn::confirm`]).
    engine: String,
    log: Arc<dyn LogSink>,
    spec: LaunchSpec,
    child: tokio::process::Child,
    capture: crate::engine::StderrCapture,
    /// Where the digest of every stop goes.
    audit: Arc<dyn AuditSink>,
    /// The modules of the run: told when the process is stopped and started again.
    hooks: Hooks,
    /// The process id of the engine for the modules (`DriverCtl::engine_pid_cell`): set again when the process is started again.
    pid: Arc<AtomicU32>,
    /// Issue 277: `AGENTD_DIRECT_SESSION_LOAD` (`Respawn::loads_sessions`).
    session_load: bool,
}

impl Respawn for EngineHost {
    type R = tokio::process::ChildStdout;
    type W = tokio::process::ChildStdin;

    fn respawn(&mut self) -> BoxFuture<'_, Result<(Self::R, Self::W), String>> {
        Box::pin(async move {
            // The old process and everything its tools started.
            kill_group(&mut self.child).await;
            let _ = tokio::time::timeout(Duration::from_secs(5), self.child.wait()).await;
            self.hooks
                .event(&Event::EngineStopped(EngineStop::Restarted));
            // The files of the launch that the engine's user could change since the last start are put back first.
            let (mut child, capture) = crate::engine::spawn_again(&self.engine, &self.spec)
                .map_err(named("engine start"))?;
            let (stdin, stdout) = engine_pipes(&mut child).await?;
            self.pid.store(child.id().unwrap_or(0), SeqCst);
            self.child = child;
            self.capture = capture;
            Ok((stdout, stdin))
        })
    }

    fn audit(&self) -> Option<Arc<dyn AuditSink>> {
        Some(self.audit.clone())
    }

    fn loads_sessions(&self) -> bool {
        self.session_load
    }

    fn stderr_tail(&self) -> Option<String> {
        let tail = self.capture.tail().ok()?;
        // The read is the last bytes of a longer log when `cut`: it begins inside a line, which is left out (whole lines only).
        let bytes = match (tail.cut, tail.bytes.iter().position(|b| *b == b'\n')) {
            (true, Some(i)) => &tail.bytes[i + 1..],
            (true, None) => &[][..],
            (false, _) => &tail.bytes[..],
        };
        engine_words(bytes)
    }

    fn confirm(&mut self) -> BoxFuture<'_, Option<String>> {
        use crate::engine::config::{CONFIRM_WAIT, Confirm, confirm_launch, limit_not_confirmed};
        Box::pin(async move {
            match confirm_launch(&self.engine, &self.spec.env, &self.capture, CONFIRM_WAIT).await {
                Confirm::NotAsked => None,
                Confirm::Confirmed => {
                    let line = crate::engine::config::ready_line(&self.engine, &self.spec.env);
                    self.log.line(&format!(
                        "direct turn command limit confirmed by the engine: {} ms",
                        line.as_deref()
                            .and_then(|l| l.rsplit(' ').next())
                            .unwrap_or("?")
                    ));
                    None
                }
                Confirm::Missing { headline } => {
                    self.log.line(&format!(
                        "direct turn command limit not confirmed by the engine: {}",
                        headline.as_deref().unwrap_or("its log holds no line")
                    ));
                    limit_not_confirmed(&self.engine, &self.spec.env)
                }
            }
        })
    }
}

/// The harness facts a digest is made of that the driver does not hold itself: the git half comes from the private repository
/// ([`GitSource`], never `git` in the engine's repository), the rest from the engine's error output; the driver adds the attempts, the
/// tool notes and the messages.
struct RunSources {
    git: Arc<GitSource>,
    /// The paths moved aside at launch (repository hooks, plugins, agents): their absence is the harness's, not a change of the work.
    hidden: Vec<String>,
    task: String,
    /// The run's secret set; a digest is redacted with what it holds when the digest is gathered.
    secrets: SecretSet,
    stderr_log: PathBuf,
}

/// True when `path` is one of the paths agentd moved aside at launch, or is under one of them.
fn is_hidden(hidden: &[String], path: &str) -> bool {
    hidden.iter().any(|h| {
        path == h
            || path
                .strip_prefix(h.as_str())
                .is_some_and(|r| r.starts_with('/'))
    })
}

/// The work tree as the user will receive it: what [`GitSource`] measures, less the paths agentd moved aside at launch (they are put
/// back before the end commit, so their absence now is not a change; counting them would make an untouched tree look touched and
/// hide a stop that changed no file).
struct VisibleTree {
    git: Arc<GitSource>,
    hidden: Vec<String>,
}

impl input::TreeSource for VisibleTree {
    fn changed_files(&self, limit: usize) -> BoxFuture<'_, Option<input::ChangedFiles>> {
        Box::pin(async move {
            let all = self
                .git
                .changed_files(limit.max(snapshot::MAX_FACT_ITEMS))
                .await?;
            let kept: Vec<String> = all
                .paths
                .iter()
                .filter(|p| !is_hidden(&self.hidden, p))
                .cloned()
                .collect();
            let removed = u32::try_from(all.paths.len() - kept.len()).unwrap_or(0);
            Some(input::ChangedFiles {
                total: all.total.saturating_sub(removed),
                paths: kept.into_iter().take(limit).collect(),
            })
        })
    }
}

/// The last `max` bytes of a regular file the engine can write to, read without following a link and without blocking: a link or a
/// FIFO the engine planted there is not read.
fn tail_of_file(path: &Path, max: usize) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(
            rustix::fs::OFlags::NOFOLLOW.bits() as i32 | rustix::fs::OFlags::NONBLOCK.bits() as i32,
        )
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    let len = meta.len();
    let max_u64 = u64::try_from(max).unwrap_or(u64::MAX);
    file.seek(SeekFrom::Start(len.saturating_sub(max_u64)))
        .ok()?;
    let mut bytes = Vec::new();
    file.take(max_u64).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// The tail of the engine's error output as the stop digest carries it: the last `max` bytes of the log ([`tail_of_file`]) without the
/// lines the harness's own plugin writes, which are not the engine's words. `None` when nothing else is left.
pub fn engine_error_tail(path: &Path, max: usize) -> Option<String> {
    engine_words(tail_of_file(path, max)?.as_bytes())
}

/// The lines of `log` that are the engine's own, trimmed; `None` when nothing is left.
fn engine_words(log: &[u8]) -> Option<String> {
    let own =
        crate::engine::without_lines_starting(log, crate::engine::config::HARNESS_LINE_PREFIX);
    let text = String::from_utf8_lossy(&own).trim().to_string();
    (!text.is_empty()).then_some(text)
}

impl input::DigestSource for RunSources {
    fn gather(&self) -> BoxFuture<'_, input::DigestSources> {
        Box::pin(async move {
            let mut src = input::DigestSources {
                task: self.task.clone(),
                secrets: self.secrets.hidden(),
                stderr_tail: engine_error_tail(&self.stderr_log, 3 * 1024),
                ..input::DigestSources::default()
            };
            self.git.facts().await.fill(&mut src);
            // A path agentd moved aside at launch is put back before the delivered tree is committed: it is no change of the work.
            let before = src.changed_files.len();
            src.changed_files.retain(|p| !is_hidden(&self.hidden, p));
            let removed = u32::try_from(before - src.changed_files.len()).unwrap_or(0);
            src.files_total = src.files_total.saturating_sub(removed);
            if src.changed_files.is_empty() && src.files_total == 0 {
                src.diff_stat = None;
            }
            src
        })
    }
}

/// The audit copies under the run's `agents/direct/turns/1/` prefix: written to a file in agentd's own directory first, then uploaded
/// with the same retries as the bundle.
struct S3Audit {
    s3: S3Objects,
    creds: Arc<crate::creds::CredStore>,
    bucket: String,
    run: String,
    turn: u32,
    dir: PathBuf,
    pause: Duration,
    log: Arc<dyn LogSink>,
}

/// The S3 key of an audit copy: `runs/<run>/agents/direct/turns/1/<file>` (`stop-digest-<n>.json`, `fresh-session-<n>.md`).
pub fn audit_key(run_id: &str, file: &str) -> String {
    audit_key_t(run_id, DIRECT_TURN, file)
}

/// [`audit_key`] for slice `turn`.
pub fn audit_key_t(run_id: &str, turn: u32, file: &str) -> String {
    format!("{}{file}", s3::turn_prefix_t(run_id, turn))
}

impl AuditSink for S3Audit {
    fn put<'a>(&'a self, file: &'a str, bytes: Vec<u8>) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let done = async {
                // Issue 1428: when the root volume refuses the folder or the file (`end_files::refused_by_storage`), the same bytes go
                // up from a file in memory that lives through the upload, under the same key and with the same retries.
                let path = self.dir.join(file);
                let wrote = std::fs::create_dir_all(&self.dir)
                    .map_err(|e| (self.dir.clone(), e))
                    .and_then(|()| std::fs::write(&path, &bytes).map_err(|e| (path.clone(), e)));
                let memory = match wrote {
                    Ok(()) => None,
                    Err((_, e)) if end_files::refused_by_storage(&e) => Some(
                        end_files::MemoryFile::with(file, &bytes)
                            .map_err(|m| format!("{}: {e}; in memory: {m}", path.display()))?,
                    ),
                    Err((at, e)) => return Err(format!("{}: {e}", at.display())),
                };
                let from = memory.as_ref().map_or(path.as_path(), |m| m.path());
                let creds = self.creds.current().await.map_err(|e| e.to_string())?;
                let uri = s3::uri(&self.bucket, &audit_key_t(&self.run, self.turn, file));
                upload_file(&self.s3, &uri, &creds, from, self.pause).await
            }
            .await;
            // An audit copy is never worth the run: the failure is logged and the caller goes on.
            if let Err(e) = &done {
                self.log.line(&format!(
                    "direct turn audit copy {file} not uploaded: {}",
                    upload_detail(e)
                ));
            }
            done
        })
    }
}

/// The sink of the audit copies of a run (the digest of every stop, the digest of a fresh session).
fn audit_sink(
    Session {
        app, req, hook_env, ..
    }: Session<'_>,
) -> Arc<dyn AuditSink> {
    Arc::new(S3Audit {
        s3: S3Objects::new(req.region.clone(), app.cfg.s3_endpoint.clone()),
        creds: app.creds.clone(),
        bucket: hook_env.bucket.clone(),
        run: req.run_id.clone(),
        turn: req.turn,
        dir: hook_env.agent_data.join("audit"),
        pause: app.cfg.direct.upload_retry_pause,
        log: app.log.clone(),
    })
}

/// The wiring of the stage loop, or `None` when the run is the run of today: the instruction channel already taken, or a part that cannot
/// be made (logged). With no wait asked for (the request's `inputWaitS`, else `AGENTD_DIRECT_INPUT_WAIT_S`, default 0) or no question
/// allowed, the policy waits zero: the loop never asks, but the automatic remedies of the recovery ladder still run (one fresh session for
/// a history the provider refuses or a dead engine, one resume of a silence), as the whole-agent tests of package A5 require.
#[allow(clippy::too_many_arguments)]
async fn input_wiring(
    session @ Session {
        app, req, hook_env, ..
    }: Session<'_>,
    checkout: &Checkout,
    start: &StartDirectRunRequest,
    routes: &[Route],
    audit: Arc<dyn AuditSink>,
    review: ReviewPlan,
    delivery: Option<harness_protocol::direct::DirectDelivery>,
    pushed: Option<delivery_word::Pushed>,
    st: &mut State,
) -> Option<InputWiring> {
    let d = &app.cfg.direct;
    let check = check_wiring(session, &checkout.wt, st);
    let agent_data = &hook_env.agent_data;
    let limits = start.limits.unwrap_or_default();
    let wait = req
        .input_wait_s
        .map_or(d.input_wait, |s| Duration::from_secs(u64::from(s)));
    // The request's `limits` member replaces the stage's counts for this run; a member left out keeps the stage's.
    let max_requests = limits.questions.unwrap_or(d.input_max_requests);
    let asks = !wait.is_zero() && max_requests > 0;
    let instructions = hook_env.controls.take_instructions()?;
    let off = |e: String| {
        app.log
            .line(&format!("direct turn stage loop off: {}", scrub_detail(&e)));
    };
    let context = ContextDir::create(agent_data)
        .map_err(off)
        .ok()?
        // Issue 1441: a fresh session's prompt names the kept test command file, unless the stage switched the line off.
        .with_named_test_command(st.test_command_file.clone().filter(|_| d.test_command_line))
        // Issue 1518: a fresh engine session in a session that restored earlier work is told the base again.
        .with_checker_line(
            st.checker_line
                .clone()
                .filter(|_| checkout.restored.is_some()),
        );
    let git = Arc::new(
        GitSource::open(agent_data, &checkout.wt.repo, &checkout.base)
            .await
            .map_err(off)
            .ok()?,
    );
    if asks {
        app.log.line(&format!(
            "direct turn answer window on: wait {} s, {} question(s) at most",
            wait.as_secs(),
            max_requests
        ));
    } else {
        app.log
            .line("direct turn automatic recovery on, no answer window");
    }
    Some(InputWiring {
        policy: input::InputPolicy {
            wait: if asks { wait } else { Duration::ZERO },
            max_requests: d.input_max_requests,
            margin: d.input_margin,
            min_window: d.input_min_window,
            max_auto_sessions: d.auto_sessions_max,
            max_user_sessions: d.user_sessions_max,
        }
        .with_limits(&limits),
        instructions,
        cancel: hook_env.controls.subscribe(),
        tree: Arc::new(VisibleTree {
            git: git.clone(),
            hidden: st.quarantined.clone(),
        }),
        sources: Arc::new(RunSources {
            hidden: st.quarantined.clone(),
            git,
            task: start.prompt.clone(),
            secrets: hook_env.secrets.clone(),
            stderr_log: agent_data.join("data").join("engine-stderr.log"),
        }),
        context,
        task: start.prompt.clone(),
        delivery,
        starter: st.starter.clone(),
        pushed,
        engine_label: crate::engine::direct::engine_label(&req.engine).to_string(),
        routes: routes
            .iter()
            .take(harness_protocol::direct::MAX_NEEDS_INPUT_MODELS)
            .map(|r| NeedsInputModel {
                id: r.id.clone(),
                name: r.id.clone(),
                context_tokens: r.context_tokens,
            })
            .collect(),
        rec: hook_env.rec.clone(),
        audit: Some(audit),
        log: Some(app.log.clone()),
        review: Some(review),
        check,
    })
}

// ---- the prune of stale cargo output -------------------------------------------------------------------------------------

/// Starts the look that prunes the cargo target folder while a prompt runs ([`prune`]); `None` when a setting switches it off or cargo keeps its
/// target folder in the checkout (`AGENTD_CARGO_TARGET_DIR=checkout`: that folder is on the session's managed storage, which `statvfs` of the
/// root volume does not describe). Each prune that removes something is one `notify` event with the reason `disk_pruned` and one log line.
fn start_prune(app: &App, agent_data: &Path, rec: &Arc<EventRecorder>) -> Option<prune::PruneTask> {
    let cfg = &app.cfg;
    let Some(settings) = prune::PruneSettings::from_config(&cfg.direct) else {
        app.log
            .line("direct turn disk prune off: a setting switches it off");
        return None;
    };
    let Some(target) = cargo::target_dir(&cfg.direct.cargo_target, agent_data) else {
        app.log
            .line("direct turn disk prune off: cargo keeps its target folder in the checkout");
        return None;
    };
    let (log, rec) = (app.log.clone(), rec.clone());
    Some(prune::start(
        settings,
        target,
        Arc::new(prune::StatvfsFree::new(cfg.data_root.clone())),
        Arc::new(move |pruned, free_after| {
            let text = prune::notice(pruned, free_after);
            log.line(&format!("direct turn disk pruned: {text}"));
            rec.record(EventType::TurnProgress, notice("disk_pruned", &text));
        }),
    ))
}

// ---- the snapshot loop ----------------------------------------------------------------------------------------------------------

/// The snapshot task; dropping it (an early return, the safety timeout) stops it.
struct SnapshotTask(tokio::task::JoinHandle<()>);

impl Drop for SnapshotTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The copies of the work that a session keeps in the bucket: agentd's private repository under one lock, where a copy goes, and what
/// the run is told. The copy task ([`start_snapshots`]) and the copy of the end ([`Copies::save_final`]) use the same handle, so they never
/// run at once and they count in one place.
#[derive(Clone)]
struct Copies {
    snapshotter: Arc<tokio::sync::Mutex<Snapshotter>>,
    creds: Arc<crate::creds::CredStore>,
    log: Arc<dyn LogSink>,
    region: String,
    endpoint: Option<String>,
    bucket: String,
    run: String,
    /// Slice n keeps its snapshots under its own turn, so a later slice never overwrites the one an earlier slice's restore names.
    turn: u32,
    pause: Duration,
    stats: Arc<Mutex<DirectSnapshots>>,
    rec: Arc<EventRecorder>,
    /// A copy failed and none has been stored since: the run was told once.
    failing: Arc<AtomicBool>,
    /// A look was late and no copy has been stored since, and no look has found the tree unchanged since: the run was
    /// told once. It has a flag of its own, so that the look that is
    /// then given up still says that the copy could not be saved.
    late_said: Arc<AtomicBool>,
    /// Issue 921: the copy of the end was stored before the wait on a refused write of the git settings, as the tree was. A copy of
    /// the end after it that is not stored lacks only the harness's commit, and the run is told so ([`END_COPY_WITHOUT_COMMIT`]).
    end_stored_before_commit: Arc<AtomicBool>,
    /// Whether this agentd ends once the copy that a request to end asked for is saved (`server::ends_after_the_copy`). The first
    /// process of its machine runs on: a request to end cuts none of its looks short, and a copy of a stop that failed is tried again.
    ends_after_copy: bool,
    /// The longest the copy of the end may take (`final_copy_budget`).
    final_budget: Duration,
    /// The number of the newest copy the run saved before this session; the session's own copies go on counting from it.
    before: u32,
    /// The limits of a look of the copy task.
    limits: CopyLimits,
    /// What the look in progress is doing ([`STEP_TREE`], [`STEP_STORE`]), for the words of a look that is late.
    step: Arc<std::sync::atomic::AtomicU8>,
    /// Asks the file system of the work tree whether it answers, before a look and while its git works.
    tree: TreeAlive,
    /// The root of the session's storage, where the marker of the copies is written (`marker::write`).
    marker_root: PathBuf,
    /// The marker could not be written after a copy and that was logged; it is logged again only after a marker was written.
    marker_failing: Arc<AtomicBool>,
    /// The watch of the session's storage, when the session has one: the marker of each stored copy is written through it,
    /// with the copy and the version the bucket gave its bundle.
    storage: Option<storage_watch::StorageWatch>,
    /// The log line of a look whose keep has not ended; it is written with what came of the keep
    /// ([`Copies::keep_between_looks`]).
    keep_line: Arc<Mutex<Option<KeepLine>>>,
    /// A keep has the private repository and has not ended: it is in flight ([`Copies::keep_between_looks`]).
    keep_in_flight: Arc<AtomicBool>,
    /// The line of the look that stored its copy last waits for a keep at once
    /// (`Snapshotter::keep_at_once_may_follow`): that keep starts also in the wait that follows a taken wake of a tool call
    /// ([`start_snapshots`]). Every look that stores a copy sets it with its line ([`Copies::stored_line`]), so it says what
    /// the line that waits is for; without such a line no keep starts, whatever it says.
    keep_at_once_waits: Arc<AtomicBool>,
    /// Issue 1428: where the copies go when the root volume refuses a write of their private repository: `<workspace root>/<run>/
    /// copies.git`, in the run's own folder on the checkout's mount ([`Copies::move_off_root`]).
    moved_to: PathBuf,
    /// Issue 1428: why the copies moved, until the first copy made in the moved repository is stored and the line that says so is
    /// written (once a session); `None` before the move and after that line.
    move_said: Arc<Mutex<Option<String>>>,
}

/// Issue 1428: the private repository the copies move to when the root volume refuses them: `<workspace root>/<run>/copies.git`, in
/// the run's own folder on the checkout's mount, beside the end bundle (`end_files::checkout_bundle`) and never under the engine's folder.
pub fn moved_copies_dir(workspace_root: &Path, run: &str) -> PathBuf {
    workspace_root.join(run).join(MOVED_COPIES)
}

/// Issue 1428: the name of the private repository of the copies on the checkout's mount ([`moved_copies_dir`]).
pub const MOVED_COPIES: &str = "copies.git";

/// Issue 1428: the words that begin the one line that says the copies moved to the checkout's mount, with why after them.
pub const COPIES_MOVED: &str = "direct turn copies moved to the checkout's mount: ";

/// Writes `marker` as the marker of `run`: through the watch of the session's storage when the session has one
/// (`storage_watch::StorageWatch::marker_write_for`, which reads the result as it reads a test write's), else as before the watch
/// (`marker::write`). The error has the words `marker::write` gives it, for the caller's log line.
async fn write_marker(
    storage: Option<&storage_watch::StorageWatch>,
    workspace_root: &Path,
    run: &str,
    marker: &harness_protocol::direct::CopyMarker,
    marked: storage_watch::Marked,
) -> Result<(), String> {
    let Some(watch) = storage else {
        return marker::write(workspace_root, run, marker).await;
    };
    let bytes = serde_json::to_vec(marker).map_err(named("marker"))?;
    watch.marker_write_for(bytes, marked).await.map_err(|e| {
        if e.errno.is_none() && e.text.starts_with("the storage did not answer") {
            format!("marker: {}", e.text)
        } else {
            format!("marker: {e}")
        }
    })
}

/// The limits of one look of the copy task. No look is waited for without them: a session that was stopped from outside lived on
/// for a minute and stored no copy, because one look never returned.
#[derive(Clone, Copy, Debug)]
struct CopyLimits {
    /// A look that has run this long without storing its copy is said to the run (`snapshot::COPY_LATE_AFTER`, `snapshot::late_after`).
    late: Duration,
    /// While the git of a look works, the file system of the work tree is asked this often whether it still answers
    /// (`snapshot::TREE_ASK_EVERY`; a test that sets the late limit sets this with it).
    ask_every: Duration,
    /// What a test set for the git work of one look; `None` is `snapshot::git_limit`, which follows the last stored copy
    /// (`snapshot::GitBudget`). The git work of a look, and its file calls on the work tree, are given up after it whatever the file
    /// system answers.
    git: Option<Duration>,
    /// What a test set for storing one copy; `None` is `snapshot::store_limit` of the bundle's size.
    store: Option<Duration>,
    /// What the copy has that is saved when agentd is asked to end (`snapshot::STOP_COPY_BUDGET`), in a process that ends after it.
    stop: Duration,
}

/// The copy task is between two looks.
const STEP_IDLE: u8 = 0;
/// The look in progress reads the work tree and makes its copy with git.
const STEP_TREE: u8 = 1;
/// The look in progress stores its copy.
const STEP_STORE: u8 = 2;

/// The times one look ends at.
#[derive(Clone, Debug)]
struct LookBound {
    /// The git work of the look and its file calls on the work tree.
    git: GiveUp,
    /// The whole of the look, once a process that ends after the copy was asked to end.
    stop: GiveUp,
    /// When the git work of the look has run for its own limit.
    git_at: Instant,
    /// Issue 915: when the look began, on the clock of the late rule; its `savedCopy` event says how long the look took from here.
    began: Instant,
    /// agentd was asked to end before this look ended: what the run is told when it fails is said for the request ([`Copies::stop_done`]).
    asked: Arc<AtomicBool>,
    /// The look was given up because the file system of the work tree did not answer.
    silent: Arc<AtomicBool>,
    /// The git work of the look ended within its limit; what follows is the store of the copy.
    git_ended: Arc<AtomicBool>,
    /// When the git work of the look began: after the file system of the tree answered and the copy before it had ended. Unset for a look
    /// that never got that far.
    git_started_at: Arc<std::sync::OnceLock<std::time::Instant>>,
    /// When that git work ended.
    git_ended_at: Arc<std::sync::OnceLock<std::time::Instant>>,
    /// What started the look, for the worker's log line of the look.
    by: LookBy,
    /// What the look did so far, for that line ([`LookNote`]).
    note: Arc<Mutex<LookNote>>,
    /// For a look that the timer or a tool call started, the rule of the looks and when
    /// this look started, as the copy clock will count it ([`Self::leaves_the_timer`]); `None` for every other look: the
    /// look that a request to end asks for, and a look that tries the copy of a stop again.
    spaced: Option<(Cadence, std::time::Instant)>,
}

impl LookBound {
    /// A look that starts now, whose git work has `git`.
    fn new(git: Duration) -> Self {
        let began = Instant::now();
        let git_at = began + git;
        Self {
            git: GiveUp::at(Some(git_at)),
            stop: GiveUp::at(None),
            git_at,
            began,
            asked: Arc::default(),
            silent: Arc::default(),
            git_ended: Arc::default(),
            git_started_at: Arc::default(),
            git_ended_at: Arc::default(),
            by: LookBy::Timer,
            note: Arc::default(),
            spaced: None,
        }
    }

    /// Whether this look is one a keep at once may follow, as far as the copy task knows: the timer or a tool call
    /// started it and agentd was not asked to end before now.
    fn is_spaced(&self) -> bool {
        self.spaced.is_some() && !self.was_asked_to_end()
    }

    /// Whether the spacing holds the look after this one past its tick, when the git work of this look ended at
    /// `git_ended` (`Cadence::holds_past_tick`); `false` for a look that is neither the timer's nor a tool call's
    /// ([`Self::is_spaced`]). The tick is the timer's next one: every look arms the timer again when it starts.
    fn leaves_the_timer(&self, git_ended: std::time::Instant) -> bool {
        !self.was_asked_to_end()
            && self
                .spaced
                .is_some_and(|(cadence, started)| cadence.holds_past_tick(started, git_ended))
    }

    /// Changes what the worker's log line of this look will say.
    fn note(&self, change: impl FnOnce(&mut LookNote)) {
        change(&mut locked(&self.note));
    }

    /// The worker's log line of this look up to its store ([`save_line`]), with what started the look and what it found of the
    /// engine's head.
    fn line(&self, stored: bool) -> KeepLine {
        self.line_as(if stored { Saved::Stored } else { Saved::Failed })
    }

    /// The line of this look with `saved` as what came of it.
    fn line_as(&self, saved: Saved) -> KeepLine {
        let note = locked(&self.note).clone();
        let by = match self.by {
            _ if note.for_a_stop => "stop",
            LookBy::Timer => "timer",
            LookBy::Tool => "tool",
            LookBy::Retry => "retry",
        };
        save_line_as(&note, by, note.steps.engine.word(), saved)
    }

    /// The git work of this look starts now.
    fn git_starts(&self) {
        let _ = self.git_started_at.set(std::time::Instant::now());
    }

    /// The git work of this look has ended and made a copy: the look goes on to store it.
    fn git_has_ended(&self) {
        let _ = self.git_ended_at.set(std::time::Instant::now());
        self.git_ended.store(true, SeqCst);
    }

    /// What the spacing counts of this look, which started at `started`, asked when the look has failed (`snapshot::failed_look_counts`):
    /// its git work, to its end or to now when the git was given up, and nothing for a look that never started git (the tree did not
    /// answer, or the copy before it had not ended).
    fn counted(&self, started: std::time::Instant) -> (std::time::Instant, std::time::Instant) {
        failed_look_counts(
            started,
            self.git_started_at.get().copied(),
            self.git_ended_at.get().copied(),
            std::time::Instant::now(),
        )
    }

    /// agentd was asked to end. With `end_by` (a process that ends after the copy) nothing of this look runs after that time; without
    /// (the first process of its machine, which runs on) the look keeps its own limits.
    fn asked_to_end(&self, end_by: Option<Instant>) {
        self.asked.store(true, SeqCst);
        if let Some(at) = end_by {
            self.git.no_later_than(at);
            self.stop.no_later_than(at);
        }
    }

    /// Whether agentd was asked to end before this look ended.
    fn was_asked_to_end(&self) -> bool {
        self.asked.load(SeqCst)
    }

    /// The file system of the work tree did not answer: the git work of this look ends now.
    fn tree_is_silent(&self) {
        self.silent.store(true, SeqCst);
        self.git.no_later_than(Instant::now());
    }

    /// Whether the git work of this look, which failed, ran for its own limit: no silent tree ended it, and it had not ended when the
    /// limit passed (`snapshot::git_limit_gave_up`). A look whose copy could not be stored after its git had ended did not.
    fn git_limit_reached(&self) -> bool {
        crate::direct::snapshot::git_limit_gave_up(
            self.silent.load(SeqCst),
            self.git_ended.load(SeqCst),
            Instant::now() >= self.git_at,
        )
    }
}

/// The worker's save line of a look of the copy task, and of a copy of the end, up to its store: `stored`, or `failed`
/// with the step that failed as `why`, what started the save as `by`, what it found of the engine's head as `engine`, the wall time up
/// to now and the times of its steps in milliseconds. What came of the keep, the bytes of the bundle and the bytes of the kept pack
/// follow it ([`KeepLine::text`]).
fn save_line(note: &LookNote, by: &str, engine: &str, stored: bool) -> KeepLine {
    save_line_as(
        note,
        by,
        engine,
        if stored { Saved::Stored } else { Saved::Failed },
    )
}

/// What came of a save, for its line ([`save_line_as`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Saved {
    /// The copy is stored: `stored`.
    Stored,
    /// The save failed in the step it was in: `failed why=<step>`.
    Failed,
    /// Issue 953: the end of the copy task cut the look in the step it was in (`ended why=<step>`, [`StoreCut`]). The look does
    /// not know whether the bucket took its copy: the copy of the end that follows has the next number.
    Ended,
}

/// [`save_line`] with `saved` as what came of the save.
fn save_line_as(note: &LookNote, by: &str, engine: &str, saved: Saved) -> KeepLine {
    let outcome = match saved {
        Saved::Stored => "stored".to_string(),
        Saved::Failed => format!("failed why={}", note.step),
        Saved::Ended => format!("ended why={}", note.step),
    };
    KeepLine {
        head: format!(
            "direct turn copy look n={} {outcome} by={by} engine={engine} ms total={} tidy={} tree={} head={} commit={} bundle={} \
             hash={} store={}",
            note.n,
            note.began.map_or(0, |began| began.elapsed().as_millis()),
            note.steps.tidy.as_millis(),
            note.steps.tree.as_millis(),
            note.steps.head.as_millis(),
            note.steps.commit.as_millis(),
            note.steps.bundle.as_millis(),
            note.hash.as_millis(),
            note.store.as_millis(),
        ),
        bytes: note.bytes,
        kept: note.kept,
    }
}

/// What started a look of the copy task, for the worker's log line of the look. A look that a request to end asked for is
/// told by the request itself ([`LookBound::was_asked_to_end`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LookBy {
    /// The timer of the copies.
    Timer,
    /// A tool call that ended.
    Tool,
    /// The timer while the copy of a stop that could not be saved is tried again.
    Retry,
}

/// What the worker's log line of a look says, gathered while the look runs ([`LookBound::line`]).
#[derive(Clone, Debug, Default)]
struct LookNote {
    /// When the look began.
    began: Option<std::time::Instant>,
    /// agentd had been asked to end when the look began: the look is the one of a stop.
    for_a_stop: bool,
    /// What the look was doing last: `tree` (the question to the file system), `lock` (the wait for the private repository),
    /// `git`, `hash` or `store`. A look that failed names it as why.
    step: &'static str,
    /// The number of the copy the look made; 0 before it has made one.
    n: u32,
    /// The times of the steps of its git work, and what it found of the engine's head.
    steps: crate::direct::snapshot::LookSteps,
    /// The hash of the bundle.
    hash: Duration,
    /// The store of the copy.
    store: Duration,
    /// The bytes of the bundle; 0 before the look has made one.
    bytes: u64,
    /// The bytes of the kept pack when the git work of the look had ended.
    kept: u64,
    /// When the store of a copy of the end began, for the line of one that was given up in its store; looks leave it unset.
    store_began: Option<std::time::Instant>,
}

/// The worker's log line of one look that stored a copy, failed or was cut in its store, without what came of the
/// keep that may follow the look: one line per such look, and none for a look at an unchanged tree.
#[derive(Clone, Debug)]
struct KeepLine {
    /// The line up to the time of the store ([`LookBound::line`]).
    head: String,
    /// The bytes of the bundle.
    bytes: u64,
    /// The bytes of the kept pack when the look ended.
    kept: u64,
}

impl KeepLine {
    /// The whole line. `keep` is `0` when no keep followed the look, the milliseconds the keep took when it ran to its end, `ended`
    /// when what started the next look cut it, and `missed` when it could not be made; `kept` is the bytes of the kept pack then.
    fn text(&self, keep: &str, kept: u64) -> String {
        format!("{} keep={keep} bytes={} kept={kept}", self.head, self.bytes)
    }
}

/// The line of a look whose keep is in flight. It is written when the keep ends ([`Self::done`]); when the keep is dropped
/// first (the next look started, agentd was asked to end, the copy task is over), it is written here, and says
/// that the keep was ended, or that none started.
struct KeepEnding {
    log: Arc<dyn LogSink>,
    line: Option<KeepLine>,
    /// The keep has the private repository and may have started its git.
    started: bool,
    /// Set while the keep has the private repository and has not ended (`Copies::keep_in_flight`).
    in_flight: Arc<AtomicBool>,
}

impl KeepEnding {
    /// The keep has the private repository.
    fn starts(&mut self) {
        self.started = true;
        self.in_flight.store(true, SeqCst);
    }

    fn done(&mut self, keep: &str, kept: u64) {
        self.in_flight.store(false, SeqCst);
        if let Some(line) = self.line.take() {
            self.log.line(&line.text(keep, kept));
        }
    }
}

impl Drop for KeepEnding {
    fn drop(&mut self) {
        self.in_flight.store(false, SeqCst);
        if let Some(line) = self.line.take() {
            self.log
                .line(&line.text(if self.started { "ended" } else { "0" }, line.kept));
        }
    }
}

/// Issue 953: a look that waits for the store's answer. The end of the engine's turn aborts the copy task, and that drops the
/// look where it waits, so the look returns nothing and writes no line of its own. This guard writes it then:
/// `ended why=store`, with the time the store had, because the look does not know whether the bucket took its copy. A store
/// that returns disarms it ([`Self::returned`]): the look writes its own line, stored or failed, as before.
struct StoreCut {
    log: Arc<dyn LogSink>,
    bound: Option<LookBound>,
    /// When the store began.
    began: std::time::Instant,
}

impl StoreCut {
    /// The store returned: the look writes its own line.
    fn returned(mut self) {
        self.bound = None;
    }
}

impl Drop for StoreCut {
    fn drop(&mut self) {
        if let Some(bound) = self.bound.take() {
            let began = self.began;
            bound.note(|n| n.store = began.elapsed());
            let line = bound.line_as(Saved::Ended);
            self.log.line(&line.text("0", line.kept));
        }
    }
}

/// A request to end that the copy task has taken up.
#[derive(Clone, Copy, Debug)]
struct Stop {
    /// The number of the request (`server::Ending`).
    n: u64,
    /// When the time its copy has in a process that ends after the copy is over.
    at: Instant,
    /// Issue 885: when the request came, in Unix seconds. The notice of a stop copy that failed names it (`askedAt`): the notice
    /// itself is written when the copy has failed, up to the copy's budget later.
    asked_unix: i64,
}

/// What a look at the tree did.
enum Looked {
    /// The tree had not changed.
    Same,
    /// A copy was stored: the size of its bundle, and when git had made it (the uploads came after).
    Stored {
        bytes: u64,
        git_ended: std::time::Instant,
    },
    /// A copy could not be made or stored.
    Failed,
}

/// Issue 1129: why a copy of the work failed, read from its error text, for the summary's record of the last failed copy.
pub fn copy_failure_reason(e: &str) -> harness_protocol::direct::DirectCopyFailure {
    use harness_protocol::direct::DirectCopyFailure as F;
    let t = e.to_ascii_lowercase();
    if copy_named_no_space(e) {
        F::NoSpace
    } else if t.contains("read-only file system") || t.contains("os error 30") {
        F::ReadOnly
    } else if [
        "not stored within",
        "not confirmed within",
        "no answer within",
        "given up",
    ]
    .iter()
    .any(|w| t.contains(w))
    {
        F::TimeLimit
    } else {
        F::Other
    }
}

/// Issue 1129: counts a copy that failed and records when the first and the last did and why the last one did, for the summary.
fn note_failed(stats: &Mutex<DirectSnapshots>, e: &str) {
    // The time the failure was counted. It is no copy's time: a stored copy names the second before its look began to read the tree.
    let failed_at = format_rfc3339(now_unix());
    let mut s = locked(stats);
    s.failures += 1;
    s.first_failed_at.get_or_insert_with(|| failed_at.clone());
    s.last_failed_at = Some(failed_at);
    s.last_failure = Some(copy_failure_reason(e));
}

/// Issue 1129: whether the error of a copy says that no space was left on its disk, in git's or the system's words. It is not
/// `disk::names_no_space`, whose count of searched texts belongs to the tool results.
fn copy_named_no_space(e: &str) -> bool {
    let t = e.to_ascii_lowercase();
    t.contains("no space left on device") || t.contains("os error 28")
}

/// The sentence the run is told when a copy cannot be saved, once per streak of failures.
pub const COPY_NOT_SAVED: &str = "A copy of the work could not be saved; ham keeps trying.";

/// The sentence the run is told when a look has run for the late limit and still reads the work tree, once until a copy is stored
/// again or a look finds the tree as the last copy has it. The look goes on; when it is given up after all, the run is told
/// that too ([`COPY_NOT_SAVED`]).
pub const COPY_LATE_TREE: &str =
    "A copy of the work is taking long: reading the work tree has not ended. ham keeps trying.";

/// The sentence the run is told when a look has run for the late limit and still stores its copy.
pub const COPY_LATE_STORE: &str =
    "A copy of the work is taking long: storing it has not ended. ham keeps trying.";

/// The sentence the run is told when the copy of the end cannot be saved and no earlier failure was said: nothing tries again
/// after the end, so it promises nothing.
pub const END_COPY_NOT_SAVED: &str = "The last copy of the work could not be saved.";

/// The sentence the run is told when the copy of the end with the harness's commit cannot be saved after the copy of the end from
/// before the wait on the git settings was stored: `ham pull <runId> --snapshot` downloads that earlier copy, which holds
/// the same files without the commit.
pub const END_COPY_WITHOUT_COMMIT: &str = "The last copy of the work, with the harness's commit, could not be saved. The copy saved just before it holds the same files without that commit.";

/// The sentence the run is told when the copy that a request to end asked for cannot be saved, once for each request and whatever
/// was said before. The session is ending, so it promises no further try: a process that ends after the copy makes none, and the first
/// process of its machine tries again only for as long as the machine lives. Issue 864, point N3: it is also what a process that ends after
/// the copy says when only the look in flight at the request answered it, because that look ended after the time the copy has: no look
/// began after the request ([`Copies::stop_done`]).
pub const STOP_COPY_NOT_SAVED: &str =
    "The session was asked to end, and a copy of the work could not be saved.";

/// Issue 864, point N3: the sentence the run is told when the copy that a request to end asked for was stored, or was not needed because
/// the work had not changed (`Looked::Same`: the tree and the engine's head are those of the session's last stored copy, or, before the
/// session stored one, those of the commit it started on, so a run that never saved a copy can get it too). Once for each request, with
/// its own reason word ([`STOP_WORK_SAVED_REASON`]) and the time of the request (`askedAt`); the event of a stored copy comes before it.
/// It ends no streak of failures and starts none. It is said only for a look that began at or after the request ([`Copies::stop_done`]).
pub const STOP_WORK_SAVED: &str = "The session was asked to end, and the work as it was then is kept in the newest saved copy or the files it started from.";

/// Issue 864, point N3: the reason word of the notice [`STOP_WORK_SAVED`]. The copy notices keep `copy_not_saved`; a client older than
/// this word shows the sentence after "Notice from the run (stop_work_saved)".
pub const STOP_WORK_SAVED_REASON: &str = "stop_work_saved";

/// The sentence the run is told when a session cannot make the private repository of its copies: it saves none, so nothing is
/// promised but the delivery.
pub const COPIES_OFF: &str = "Copies of the work cannot be saved in this session. The work is kept only if the run delivers it.";

/// The private repository of the copies could not be made: counted as a failed copy, logged, and the run is told (`COPIES_OFF`).
fn copies_off(app: &App, stats: &Mutex<DirectSnapshots>, rec: &EventRecorder, e: &str) {
    note_failed(stats, e);
    app.log
        .line(&format!("direct turn snapshots off: {}", scrub_detail(e)));
    rec.record(
        EventType::TurnProgress,
        notice("copy_not_saved", COPIES_OFF),
    );
}

/// The `notify` event with the reason word `reason` and the sentence `detail`.
fn notice(reason: &str, detail: &str) -> serde_json::Value {
    serde_json::json!({
        "turn": DIRECT_TURN,
        "kind": "notify",
        "reason": reason,
        "outageMinutes": null,
        "detail": detail,
    })
}

/// The least time between two beats of a quiet session ([`EventRecorder::beat_when_quiet`]). The product's heartbeat interval is
/// this minute; a shorter heartbeat interval (a test's) does not fill the run's events with beats.
pub const MIN_BEAT_EVERY: Duration = Duration::from_secs(60);

/// How often the record of an earlier session's newest copy is asked for before the count goes on without it.
const COPIES_BEFORE_TRIES: u32 = 3;

/// The number `n` of a commit whose subject is `harness: snapshot <n>`: a copy agentd made while an engine worked.
fn copy_number(subject: &str) -> Option<u32> {
    subject
        .trim()
        .strip_prefix("harness: snapshot ")?
        .parse()
        .ok()
}

/// The most bytes of the record of a copy that are read for the copy a session started from. A record is a few hundred.
const STARTED_FROM_RECORD_BYTES: u64 = 4096;

/// Issue 1148: the start of the log line of a later session that put files back from an earlier session's copy of the end
/// ([`carry_left_out`]).
pub const CARRIED: &str = "direct turn carried from the copy of an earlier session's end: ";
/// Issue 1148: the start of the setup error of a later session that could not put those files back.
pub const CARRY_FAILED: &str = "carry: ";

/// The file the summary of the earlier session is read into ([`carry_left_out`]); [`slice::chain_left`] reads it too.
const CARRY_SUMMARY: &str = "carry-summary.json";

/// Issue 1148, root invariant 9: the files an earlier session's end commit left out (untracked files the secret scan flags, and, issue 1456,
/// untracked files that match `.hamignore` at the run's base) are in that session's copy of the end only. A later session that restored that session's final bundle (`turns/<k>/bundle`) puts them back into
/// its work tree, untracked, after the restore check and before the engine starts or a copy of this session is saved
/// ([`slice::carry_into_tree`]). Each copy of this session then holds them, and its own end commit leaves them out again and names them.
///
/// That session's summary (`turns/<k>/summary.json`) says whether anything is to be carried: its `leftOut` with `copied` (the copy of the
/// end was saved after the commit and holds the files). A summary without `leftOut`, and one whose copy was not saved, carry nothing, and
/// the copy is then not read. A missing summary carries nothing only when the record of that session's newest copy shows no copy of its
/// end on another commit than the restored head ([`end_copy_off_the_head`]); otherwise it ends the setup, because the summary's upload can
/// fail after the copy of the end was stored. Once the summary names files left out and copied, every further step must work: an `Err` ends
/// the setup, and the caller keeps this session from writing a commit, a bundle or a copy, so the service starts the session again from
/// the same bundle or delivers the earlier session's work, whose copy is then still the run's newest. The copy's own commit decides what
/// is carried: the entries it adds to the restored head. A copy that is not on top of exactly that head, or adds nothing to it, is not the
/// copy the summary names, and it ends the setup too: a session that started would let its own copies replace the one that holds the files.
async fn carry_left_out(
    reads: &StartReads<'_>,
    run: &str,
    restored: &slice::Restored,
    repo_uri: &str,
    repo: &Path,
    agent_data: &Path,
) -> Result<(), String> {
    let (bucket, key) = s3::split_uri(repo_uri).unwrap_or(("", ""));
    let Some(k) = (1..restored.turn)
        .rev()
        .find(|k| key == s3::bundle_key_t(run, *k))
    else {
        return Ok(());
    };
    let summary_file = agent_data.join(CARRY_SUMMARY);
    let summary_uri = s3::uri(bucket, &s3::summary_key_t(run, k));
    match reads
        .get(
            "the summary of an earlier session",
            &summary_uri,
            &summary_file,
        )
        .await
    {
        Ok(_) => {}
        // The worker's role may list the bucket only under its own prefixes, and S3 answers 403 for an absent key to a caller that may not
        // list it, so a 403 is a missing summary too ([`copies_before`]). A missing summary does not show that nothing was left out: its
        // upload can fail after the bundle and the copy of the end were stored, and the service hands the run over all the same. The
        // record of that session's newest copy then decides ([`end_copy_off_the_head`]).
        Err(e) if e.contains(" returned 404") || e.contains(" returned 403") => {
            return if end_copy_off_the_head(
                reads,
                bucket,
                run,
                k,
                &restored.restore_head,
                agent_data,
            )
            .await?
            {
                Err(format!(
                    "{CARRY_FAILED}the summary of session {k} is missing, and its copy of the end is of another commit than the one this session started on, so that copy may hold files the session left out"
                ))
            } else {
                Ok(())
            };
        }
        Err(e) => {
            return Err(format!(
                "{CARRY_FAILED}the summary of session {k} could not be read: {}",
                scrub_detail(&e)
            ));
        }
    }
    let summary = read_json::<harness_protocol::direct::DirectSummary>(&summary_file)
        .filter(|s| s.run_id == run)
        .ok_or_else(|| {
            format!("{CARRY_FAILED}the summary of session {k} is no summary of this run")
        })?;
    let Some(left) = summary.left_out.filter(|l| l.copied) else {
        return Ok(());
    };
    let bundle_file = agent_data.join("carry-snapshot.bundle");
    let bundle_uri = s3::uri(bucket, &s3::snapshot_bundle_key_t(run, k));
    reads
        .get(
            "the copy of an earlier session's end",
            &bundle_uri,
            &bundle_file,
        )
        .await
        .map_err(|e| {
            format!(
                "{CARRY_FAILED}the copy of session {k}'s end could not be read: {}",
                scrub_detail(&e)
            )
        })?;
    let copy = slice::bring_copy(repo, &bundle_file)
        .await
        .map_err(|e| format!("{CARRY_FAILED}{e}"))?;
    match slice::carry_into_tree(repo, &restored.restore_head, &copy)
        .await
        .map_err(|e| format!("{CARRY_FAILED}{e}"))?
    {
        slice::Carry::Nothing => Err(format!(
            "{CARRY_FAILED}the summary of session {k} names {} file(s) left out, and its copy of the end adds none to the commit this session started on",
            left.files
        )),
        slice::Carry::NotOnHead => Err(format!(
            "{CARRY_FAILED}the copy of session {k}'s end is not on top of the commit this session started on, so the {} file(s) its summary names cannot be put back",
            left.files
        )),
        slice::Carry::Carried { written, there } => {
            reads.session.app.log.line(&format!(
                "{CARRIED}{} file(s) that the commit of session {k} left out are in the work tree, untracked ({written} written, {there} there already); the end of this session scans them again",
                written.saturating_add(there)
            ));
            Ok(())
        }
    }
}

/// Issue 1148, root invariant 9: whether the newest copy of session `k`, whose summary is missing, is a copy of its end on another commit
/// than `head`, the commit the later session restored from that session's final bundle. A copy of the end that left nothing out is that
/// head itself, unless the copy of the head failed and the end saved its fallback copy (`final_copy(None)`): that copy is a new commit on
/// the parent of the last periodic copy, or the base commit itself when nothing changed (issue 1541), whose record says `final` with another `headSha` although nothing was left out, so a later
/// session whose earlier summary is missing too stops its setup (it fails closed: nothing is lost, and the run may end early). A copy
/// that left files out is a commit on top of the head, and only that one can hold a file no bundle holds. The copy's record
/// (`turns/<k>/snapshot.json`) says which: `"final": true` and its `headSha`. No record (404, or 403 to a role that may not list the
/// bucket) and a record without `"final"` (a periodic copy: the copy of the end was not stored, and the files left out were then committed
/// after all) are `false`. A record that cannot be read, or not read as the record of a copy, is an `Err`: it does not show that nothing
/// was left out.
async fn end_copy_off_the_head(
    reads: &StartReads<'_>,
    bucket: &str,
    run: &str,
    k: u32,
    head: &str,
    agent_data: &Path,
) -> Result<bool, String> {
    let file = agent_data.join("carry-record.json");
    let uri = s3::uri(bucket, &s3::snapshot_json_key_t(run, k));
    match reads
        .get("the record of an earlier session's copy", &uri, &file)
        .await
    {
        Ok(_) => {}
        Err(e) if e.contains(" returned 404") || e.contains(" returned 403") => return Ok(false),
        Err(e) => {
            return Err(format!(
                "{CARRY_FAILED}the summary of session {k} is missing, and the record of its copy of the end could not be read: {}",
                scrub_detail(&e)
            ));
        }
    }
    let unreadable = || {
        format!(
            "{CARRY_FAILED}the summary of session {k} is missing, and the record of its copy of the end cannot be read as one"
        )
    };
    let record = read_json::<serde_json::Value>(&file)
        .filter(serde_json::Value::is_object)
        .ok_or_else(unreadable)?;
    match record.get("final") {
        None | Some(serde_json::Value::Bool(false)) => Ok(false),
        Some(serde_json::Value::Bool(true)) => record
            .get("headSha")
            .and_then(serde_json::Value::as_str)
            .map(|sha| sha != head)
            .ok_or_else(unreadable),
        Some(_) => Err(unreadable()),
    }
}

/// How long the start of a session waits for what names the copy it started from: the time the watch of the storage waits
/// for an answer (`snapshot::TREE_ANSWER_LIMIT`). A start from a saved copy reads that copy's record; a start from a final bundle
/// reads the record and then the first bytes of the saved copy, with one limit for both reads. These reads are the one place
/// where naming the copy can hold the start of a session.
const STARTED_FROM_RECORD_LIMIT: Duration = crate::direct::snapshot::TREE_ANSWER_LIMIT;

/// The copy a later session started from, as a notice of the storage watch names it (`storage_watch::Marked::StartFrom`).
/// The object the session restored (`repo_uri`) is one of two objects of an earlier session `k` of the run:
///
/// * its newest saved copy (`turns/<k>/snapshot.bundle`), as after a lost session. The version is the one the bucket answered
///   for the restore's own download (`version`), and the copy's own record (`turns/<k>/snapshot.json`) must name the commit the
///   session restored;
/// * its final bundle (`turns/<k>/bundle`), as after a session that ended in order. That session saved its copy of the end
///   before it wrote the bundle (root invariant 9), from the same commit. The record must name the commit the session
///   restored. Then the first bytes of the saved copy are read once: the version is the one the bucket answers for that read,
///   and the header in those bytes must name the same commit, which is what the download route requires of the version.
///
/// The record gives the copy's number and its time, which is from before the copy's tree was read; the commit's own
/// date is later. Anything else is `None`, and the log says why: a bucket that keeps no versions answers none, a session that
/// ended between the two uploads of a copy left the record of the copy before, and a session whose copy of the end was not
/// stored left the record of another commit beside its bundle. The files read back from a stopped session are no numbered copy
/// of the run: they are `None` without a line and without a read. The reads are waited for [`STARTED_FROM_RECORD_LIMIT`] at
/// the most, one limit for both; the session starts whatever they come to.
///
/// A copy that was found is said in one line of the log for each invocation of the session, in the form of the line of the
/// first reading of the tree: the copy's number, the session that saved it and the time the reads took. The reads are made at
/// the start of every later session, so the log of any such session shows that the worker's own reads worked and what they
/// cost the start. They are made at every start, so a later session that is invoked a second time writes the line again: two
/// such lines in the log of one session mean two invocations. A session that names no copy has the line that says why, and
/// not this one.
async fn started_from(
    reads: &StartReads<'_>,
    run: &str,
    restored: &slice::Restored,
    repo_uri: &str,
    version: Option<String>,
) -> Option<storage_watch::CopyRef> {
    const CANNOT: &str = "a notice of a refused write cannot name it";
    let app = reads.session.app;
    let (bucket, key) = s3::split_uri(repo_uri)?;
    // The newest saved copy of an earlier session (`false`), or the final bundle of one (`true`).
    let (session, final_bundle) = (1..restored.turn).rev().find_map(|k| {
        if key == s3::snapshot_bundle_key_t(run, k) {
            Some((k, false))
        } else if key == s3::bundle_key_t(run, k) {
            Some((k, true))
        } else {
            None
        }
    })?;
    let line = |text: String| app.log.line(&format!("direct turn storage: {text}"));
    if !final_bundle && version.is_none() {
        line(format!(
            "the bucket answered no version for the copy this session started from; {CANNOT}"
        ));
        return None;
    }
    // The copy the reads are about, in the log's words.
    let copy_words = if final_bundle {
        format!("the newest saved copy of session {session}")
    } else {
        "the copy this session started from".to_string()
    };
    // What a read answered; none is one line of the log.
    type Read = Result<Result<(Vec<u8>, Option<String>), String>, tokio::time::error::Elapsed>;
    let answer = |what: &str, read: Read| match read {
        Ok(Ok(got)) => Some(got),
        Ok(Err(e)) => {
            line(format!(
                "{what} could not be read; {CANNOT}: {}",
                scrub_detail(&e)
            ));
            None
        }
        Err(_) => {
            line(format!(
                "{what} got no answer within {} s; {CANNOT}",
                STARTED_FROM_RECORD_LIMIT.as_secs()
            ));
            None
        }
    };
    let reads_began = std::time::Instant::now();
    let deadline = tokio::time::Instant::now() + STARTED_FROM_RECORD_LIMIT;
    let uri = s3::uri(bucket, &s3::snapshot_json_key_t(run, session));
    let read = tokio::time::timeout_at(
        deadline,
        reads
            .s3
            .get_prefix(&uri, &reads.creds, STARTED_FROM_RECORD_BYTES),
    )
    .await;
    let read = read.map(|r| r.map(|bytes| (bytes, None)));
    let (record, _) = answer(&format!("the record of {copy_words}"), read)?;
    let record = serde_json::from_slice::<serde_json::Value>(&record).ok();
    let named = record.as_ref().and_then(|r| {
        let count = u32::try_from(r.get("count")?.as_u64()?).ok()?;
        let at = r.get("at")?.as_str()?;
        (r.get("headSha")?.as_str()? == restored.restore_head
            && count >= 1
            && harness_protocol::common::parse_utc_unix(at).is_some())
        .then(|| (count, at.to_string()))
    });
    let Some((count, at)) = named else {
        line(if final_bundle {
            format!(
                "the record of session {session} does not name the commit this session started on; a notice of a refused write names no copy"
            )
        } else {
            format!(
                "the record of session {session} does not name the copy this session started from; {CANNOT}"
            )
        });
        return None;
    };
    let version_id = if final_bundle {
        // The saved copy was not downloaded. Its first bytes are read for the version the bucket holds of it and for its header.
        let uri = s3::uri(bucket, &s3::snapshot_bundle_key_t(run, session));
        let read = tokio::time::timeout_at(
            deadline,
            reads
                .s3
                .get_prefix_with_version(&uri, &reads.creds, bundle_header::HEADER_BYTES),
        )
        .await;
        let (bytes, version_id) = answer(&copy_words, read)?;
        let Some(version_id) = version_id else {
            line(format!(
                "the bucket answered no version for {copy_words}; {CANNOT}"
            ));
            return None;
        };
        if bundle_header::bundle_head(&bytes).ok().as_deref()
            != Some(restored.restore_head.as_str())
        {
            line(format!(
                "{copy_words} is not the commit this session started on; {CANNOT}"
            ));
            return None;
        }
        version_id
    } else {
        version?
    };
    line(format!(
        "this session started from copy {count} of session {session}; {} took {} ms",
        if final_bundle {
            "the two reads"
        } else {
            "the read"
        },
        reads_began.elapsed().as_millis()
    ));
    Some(storage_watch::CopyRef {
        session,
        count,
        at,
        head_sha: restored.restore_head.clone(),
        version_id,
    })
}

/// The number of the newest copy the run saved before the session of `req` (0 for a run that saved none). The copies of a run are
/// numbered within the run, so that a number names one copy: a session after the first reads the record of the newest earlier session
/// that left one (`turns/<k>/snapshot.json`, in the worker's own prefix) and goes on from its `count`. A session that ended between its two
/// uploads leaves the bundle of its newest copy without that copy's record; the bundle is what this session restored, so the larger of the
/// record's number and the restored commit's counts ([`copies_counted`]). A session that left no record answers 404, or 403 where the role may
/// not list the bucket, and the session before it is asked. A record that cannot be read after [`COPIES_BEFORE_TRIES`] tries leaves the
/// number of the restored commit, and without one the count starts again: the session goes on either way, and the client tells two copies
/// of one number apart by their commits.
///
/// Issue 939: `again` is a session that is invoked a second time on the same machine (the checkout of its first invocation was left,
/// [`workspace::prepare_from_bundle_state`]). Its first invocation stored its copies under this session's own key, so that record is
/// asked first, in a first session too, and the copies of the second invocation go on after the copy of the end of the first.
async fn copies_before(
    app: &App,
    req: &DirectInvocationRequest,
    hook_env: &HookEnv,
    repo: &Path,
    again: bool,
) -> u32 {
    let restored = workspace::git_with_env(repo, &["log", "-1", "--format=%s"], &[])
        .await
        .ok()
        .and_then(|subject| copy_number(&subject));
    let s3_objects = S3Objects::new(req.region.clone(), app.cfg.s3_endpoint.clone());
    let dest = hook_env.agent_data.join("earlier-snapshot.json");
    let mut recorded: Option<u32> = None;
    let newest = if again {
        req.turn
    } else {
        req.turn.saturating_sub(1)
    };
    'sessions: for k in (1..=newest).rev() {
        let uri = s3::uri(&hook_env.bucket, &s3::snapshot_json_key_t(&req.run_id, k));
        for attempt in 1..=COPIES_BEFORE_TRIES {
            let got = match app.creds.current().await {
                Ok(c) => s3_objects.get_to_file(&uri, &c, &dest).await,
                Err(e) => Err(e.to_string()),
            };
            match got {
                Ok(()) => {
                    recorded = read_json::<serde_json::Value>(&dest)
                        .and_then(|v| v.get("count")?.as_u64())
                        .and_then(|n| u32::try_from(n).ok());
                    if recorded.is_some() {
                        break 'sessions;
                    }
                    // A record that is not one: the session before it is asked.
                    continue 'sessions;
                }
                // That session left no record: the one before it is asked. The worker's role may list the bucket only under its own
                // prefixes, and S3 answers 403 for an absent key to a caller that may not list it, so a 403 is a missing record too.
                Err(e) if e.contains(" returned 404") || e.contains(" returned 403") => {
                    continue 'sessions;
                }
                Err(e) if attempt == COPIES_BEFORE_TRIES => {
                    app.log.line(&format!(
                        "direct turn copy count: the record of session {k} could not be read: {}",
                        scrub_detail(&e)
                    ));
                    break 'sessions;
                }
                Err(_) => tokio::time::sleep(app.cfg.direct.upload_retry_pause).await,
            }
        }
    }
    copies_counted(recorded, restored)
}

/// The number the copies of a session go on from: the larger of the number the newest record of an earlier session names
/// (`recorded`) and the number of the commit the session restored (`restored`, `None` for a commit that is no copy). A session can
/// leave bundles without their records (it ended between the two uploads of one copy, or the upload of an earlier copy failed and it
/// ended before the record of a later one), so the restored commit can be any number ahead of the record, and no number names two copies.
pub fn copies_counted(recorded: Option<u32>, restored: Option<u32>) -> u32 {
    recorded.unwrap_or(0).max(restored.unwrap_or(0))
}

/// How often the first bytes of the bundle the run started from are asked for before the copies of the session are whole.
const BASE_HEADER_TRIES: u32 = 3;

/// The commits the copies of this session leave out: the heads that the bundle the run started from names in its own header
/// (`runs/<run>/input/repo.bundle`), of which the private repository of the copies can read each. Nothing is taken from the checkout
/// and nothing from the invocation's `baseSha`: a checkout that an earlier invocation left stands at a commit of the engine, which the
/// base object does not hold, and a copy above such a commit could not be restored from the base.
///
/// `header` is the first bytes of that bundle when this invocation downloaded it. Without them the bucket is asked for the first
/// [`HEADER_BYTES_MAX`] bytes of the object, [`BASE_HEADER_TRIES`] times with the upload pause. The error says why there is no floor:
/// the header could not be read, it is no bundle header that ends inside those bytes, it names a commit the bundle itself needs, or
/// it names no commit this repository can read.
async fn floors_of_the_base(
    app: &App,
    req: &DirectInvocationRequest,
    bucket: &str,
    header: Option<Vec<u8>>,
    snapshotter: &Snapshotter,
) -> Result<Vec<String>, String> {
    let header = match header {
        Some(bytes) => bytes,
        None => {
            let uri = s3::uri(bucket, &s3::repo_bundle_key(&req.run_id));
            let s3_objects = S3Objects::new(req.region.clone(), app.cfg.s3_endpoint.clone());
            let mut got = Err("not asked".to_string());
            for attempt in 1..=BASE_HEADER_TRIES {
                got = match app.creds.current().await {
                    Ok(c) => s3_objects.get_prefix(&uri, &c, HEADER_BYTES_MAX).await,
                    Err(e) => Err(e.to_string()),
                };
                if got.is_ok() || attempt == BASE_HEADER_TRIES {
                    break;
                }
                tokio::time::sleep(app.cfg.direct.upload_retry_pause).await;
            }
            got.map_err(named(
                "the header of the run's base bundle could not be read",
            ))?
        }
    };
    let heads =
        bundle_header::heads(&header).map_err(named("the header of the run's base bundle"))?;
    let mut floors = Vec::new();
    for head in heads {
        if snapshotter.has_commit(&head).await {
            floors.push(head);
        }
    }
    if floors.is_empty() {
        return Err(
            "the run's base bundle names no commit that the private repository of the copies can read"
                .to_string(),
        );
    }
    Ok(floors)
}

impl Copies {
    /// Makes the private repository of the session's copies for the work tree at `wt`; the error says why it cannot be made
    /// ([`copies_off`] tells the run). `again`: the checkout is the one an earlier invocation of this session left.
    async fn open(
        Session {
            app, req, hook_env, ..
        }: Session<'_>,
        wt: &Worktree,
        base: &str,
        base_header: Option<Vec<u8>>,
        stats: Arc<Mutex<DirectSnapshots>>,
        storage: Option<storage_watch::StorageWatch>,
        again: bool,
    ) -> Result<Self, String> {
        let mut snapshotter = Snapshotter::new(&hook_env.agent_data, &wt.repo, base).await?;
        // The tree was read once while the repository was made, before the engine starts, so that the first look of the copy
        // task does not read every file in front of a tool call. A reading that was given up fails nothing: that look reads the files.
        // What the check of the checksums of a kept pack cost the start of the turn is said in the same line.
        let check = snapshotter
            .take_kept_check()
            .map(|(bytes, took)| {
                format!(
                    "; the check of the kept pack of {bytes} bytes took {} ms",
                    took.as_millis()
                )
            })
            .unwrap_or_default();
        match snapshotter.take_prime_note() {
            Some(Ok(took)) => app.log.line(&format!(
                "direct turn copies: the first reading of the tree took {} ms{check}",
                took.as_millis()
            )),
            Some(Err(e)) => app.log.line(&format!(
                "direct turn copies: the first reading of the tree was given up: {}{check}",
                scrub_detail(&e)
            )),
            None => {}
        }
        // The pack an earlier worker kept is adopted only after the check of its checksums has passed. One that
        // did not pass is gone, and this is the line that says so.
        if let Some(why) = snapshotter.take_kept_note() {
            app.log
                .line(&format!("direct turn copy keep: {}", scrub_detail(&why)));
        }
        // A copy leaves out what the bundle the run started from holds, when the form of the copies says so and that bundle's
        // own header names commits this repository can read. With no such commit, for any reason, the copies of the session are whole.
        let form = app.cfg.direct.copy_form;
        snapshotter.set_form(form);
        snapshotter.set_keep_commits(app.cfg.direct.keep_commits);
        // In a session restored from a saved copy the kept pack is made by release 5.28's keep alone: most of a look's
        // bundle then stands in the engine's packs, and the form pays for the whole bundle.
        snapshotter.set_session_restored(slice::Restored::of(req).is_some());
        if form == BundleForm::AboveFloor {
            match floors_of_the_base(app, req, &hook_env.bucket, base_header, &snapshotter).await {
                Ok(floors) => snapshotter.set_floors(floors),
                Err(why) => app.log.line(&format!(
                    "direct turn copies are whole in this session: {}",
                    scrub_detail(&why)
                )),
            }
        }
        // The copies of a run are numbered within the run, so a session after the first goes on from the newest earlier copy.
        // Issue 939: a session that is invoked again goes on from the copies of its own first invocation.
        let before = if req.turn > 1 || again {
            copies_before(app, req, hook_env, &wt.repo, again).await
        } else {
            0
        };
        snapshotter.count_from(before);
        Ok(Self {
            snapshotter: Arc::new(tokio::sync::Mutex::new(snapshotter)),
            creds: app.creds.clone(),
            log: app.log.clone(),
            region: req.region.clone(),
            endpoint: app.cfg.s3_endpoint.clone(),
            bucket: hook_env.bucket.clone(),
            run: req.run_id.clone(),
            turn: req.turn,
            pause: app.cfg.direct.upload_retry_pause,
            stats,
            rec: hook_env.rec.clone(),
            failing: Arc::new(AtomicBool::new(false)),
            late_said: Arc::new(AtomicBool::new(false)),
            end_stored_before_commit: Arc::new(AtomicBool::new(false)),
            ends_after_copy: crate::server::ends_after_the_copy(
                std::process::id(),
                crate::first::behind_first(),
            ),
            final_budget: app.cfg.direct.final_copy_budget,
            before,
            limits: CopyLimits {
                late: app.cfg.direct.copy_late.unwrap_or(COPY_LATE_AFTER),
                ask_every: app.cfg.direct.copy_late.unwrap_or(TREE_ASK_EVERY),
                git: app.cfg.direct.copy_git_limit,
                store: app.cfg.direct.copy_store_limit,
                stop: app.cfg.direct.stop_copy_budget.unwrap_or(STOP_COPY_BUDGET),
            },
            step: Arc::new(std::sync::atomic::AtomicU8::new(STEP_IDLE)),
            tree: TreeAlive::new(&wt.repo),
            marker_root: app.cfg.workspace_root.clone(),
            marker_failing: Arc::new(AtomicBool::new(false)),
            storage,
            keep_line: Arc::default(),
            keep_in_flight: Arc::default(),
            keep_at_once_waits: Arc::default(),
            moved_to: moved_copies_dir(&app.cfg.workspace_root, &req.run_id),
            move_said: Arc::default(),
        })
    }

    /// Uploads `made` (the bundle, then the record, so a reader that sees the record finds the bundle), counts it and tells the run: one
    /// `turn.progress` event with a `savedCopy` member and no `kind`, which a client that does not know the member ignores.
    ///
    /// `request` is the whole-time limit of one request; `None` is the client's own. A look sets the limit of its store, and the first
    /// try of the copy of the end sets the copy's budget. A request also ends when nothing of it moved for `s3::NO_PROGRESS`.
    ///
    /// `look_began` is when the look that made `made` began: its event then says how long the look took, from that moment
    /// to the moment the copy was stored, in whole milliseconds (`lookMs`). The copy of the end is no look and has no such member.
    async fn store(
        &self,
        made: &SnapshotMade,
        request: Option<Duration>,
        look_began: Option<Instant>,
    ) -> Result<(), String> {
        let s3_objects = S3Objects::new(self.region.clone(), self.endpoint.clone());
        let s3_objects = match request {
            Some(limit) => s3_objects.with_request_timeout(limit),
            None => s3_objects,
        };
        let c = self.creds.current().await.map_err(|e| e.to_string())?;
        let bundle_uri = s3::uri(
            &self.bucket,
            &s3::snapshot_bundle_key_t(&self.run, self.turn),
        );
        // The bundle is hashed once. A look has hashed it as part of its own work (`snapshot::hash_bundle`); the copy of the
        // end comes without a hash, and it is made here.
        let digest = match &made.digest {
            Some(digest) => digest.clone(),
            None => crate::s3::digest_file(&made.bundle).await?,
        };
        // The version the bucket gave this bundle is in the answer of the upload that is read anyway. The watch of the storage
        // keeps it with the copy, so that a notice can name this copy after a newer one replaced it at the same key.
        let version_id = s3_objects
            .put_file_retrying_with_version(
                &bundle_uri,
                &c,
                &made.bundle,
                &digest,
                UPLOAD_RETRIES,
                self.pause,
            )
            .await?;
        // The time the copy names is from before its tree was read, not the time it was stored.
        let at = format_rfc3339(cut_unix(made.read_unix));
        // The bundle is in the bucket, so the storage now stands at this copy: the marker says so before the record is uploaded. A
        // bundle that was not stored never reaches this line, and a marker that cannot be written does not fail the copy.
        self.mark(made, &at, version_id).await;
        let json_path = made.bundle.with_file_name("snapshot.json");
        std::fs::write(&json_path, snapshot_json(made, &at)).map_err(|e| e.to_string())?;
        let json_uri = s3::uri(&self.bucket, &s3::snapshot_json_key_t(&self.run, self.turn));
        upload_file(&s3_objects, &json_uri, &c, &json_path, self.pause).await?;
        {
            let mut s = locked(&self.stats);
            // The summary counts the copies of this session; the record and the event carry the number within the run.
            s.count = made.count.saturating_sub(self.before);
            s.last_at = Some(at.clone());
        }
        self.failing.store(false, SeqCst);
        self.late_said.store(false, SeqCst);
        let mut saved = serde_json::json!({
            "at": at,
            "count": made.count,
            "headSha": made.commit,
            "session": self.turn,
        });
        if made.final_copy {
            saved["final"] = serde_json::json!(true);
        }
        if let Some(began) = look_began {
            saved["lookMs"] =
                serde_json::json!(u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX));
        }
        self.rec.record(
            EventType::TurnProgress,
            serde_json::json!({"turn": DIRECT_TURN, "savedCopy": saved}),
        );
        Ok(())
    }

    /// Writes the marker of the storage for the copy `made`, whose bundle is stored (`marker::write`). What it could not do is
    /// logged once until a marker is written again; the copy is not affected. The write goes through the watch of the
    /// session's storage when the session has one, with the copy as a notice would name it: its time `at` and the version
    /// `version_id` the bucket gave its bundle. A copy without a version cannot be named, and the log says so.
    async fn mark(&self, made: &SnapshotMade, at: &str, version_id: Option<String>) {
        let marker = harness_protocol::direct::CopyMarker {
            schema_version: marker::SCHEMA_VERSION,
            session: self.turn,
            count: made.count,
            head_sha: made.commit.clone(),
        };
        let marked = match version_id {
            Some(version_id) => storage_watch::Marked::Copy(storage_watch::CopyRef {
                session: self.turn,
                count: made.count,
                at: at.to_string(),
                head_sha: made.commit.clone(),
                version_id,
            }),
            None => {
                if self.storage.is_some() {
                    self.log.line(&format!(
                        "direct turn storage: the bucket gave copy {} no version; a notice of a refused write cannot name it",
                        made.count
                    ));
                }
                storage_watch::Marked::Unnamed
            }
        };
        match write_marker(
            self.storage.as_ref(),
            &self.marker_root,
            &self.run,
            &marker,
            marked,
        )
        .await
        {
            Ok(()) => self.marker_failing.store(false, SeqCst),
            Err(e) => {
                if !self.marker_failing.swap(true, SeqCst) {
                    self.log
                        .line(&format!("direct turn copy marker: {}", scrub_detail(&e)));
                }
            }
        }
    }

    /// What the clean-up of the private repository after a look could not do is logged; the copy itself is not affected.
    /// And why a copy holds the whole tree when it does because its tree could not be staged (`Snapshotter::take_whole_note`):
    /// the run is told that such a copy was stored, so the log is where its difference is said.
    fn log_tidy(&self, snapshotter: &mut Snapshotter) {
        if let Some(e) = snapshotter.take_tidy_error() {
            self.log.line(&format!(
                "direct turn copy repository clean-up failed: {}",
                scrub_detail(&e)
            ));
        }
        if let Some(why) = snapshotter.take_whole_note() {
            self.log.line(&format!(
                "direct turn copy of the whole tree: {}",
                scrub_detail(&why)
            ));
        }
        // Issue 1345: the step that puts in what the engine's index tracks under a listed folder failed; the copy was made without those
        // files, and the next look and the copy of the end try the step again. Said once for each streak of failures.
        if let Some(why) = snapshotter.take_listed_note() {
            self.log.line(&format!(
                "direct turn copy of the tracked files under a listed folder failed, tried again at the next copy: {}",
                scrub_detail(&why)
            ));
        }
    }

    /// A look of the copy task failed: it is counted and logged, and the run is told ([`COPY_NOT_SAVED`]) when it is the first failure
    /// since a copy was stored. When agentd was asked to end before the look ended, nothing is said here: the copy of that request says
    /// what came of it ([`Copies::stop_done`]).
    fn look_failed(&self, bound: &LookBound, e: &str) -> Looked {
        self.count_failed("snapshot", e);
        // The look's own line: which step failed, and what the steps before it took.
        let line = bound.line(false);
        self.log.line(&line.text("0", line.kept));
        if !bound.was_asked_to_end() {
            self.tell_failed(COPY_NOT_SAVED);
        }
        Looked::Failed
    }

    /// Issue 1428: a copy failed with `e`. When the step that failed writes the private repository on the root volume (its index,
    /// objects, refs or bundle) and its error says that the storage refused that write (`Snapshotter::take_refused_write`, which each
    /// such step tags with `snapshot::refused_own_write`, beside `end_files::storage_refusal_text`), and the copies are still on the root
    /// volume, they move to [`moved_copies_dir`] for the rest of the session (`Snapshotter::move_to`): `Some(Ok(()))`, and the caller
    /// makes the copy again at once, under the lock it holds. `Some(Err(why))` when the move itself failed; `None` when no such write
    /// was refused (a read of a file of the work tree that met an I/O error, an upload, a look that was given up) or the copies moved
    /// already (a copy that fails there goes on with the timer and never returns to the root volume).
    ///
    /// Whatever comes of the move and of the copy made again, an `e` whose refusal was taken here and that names no space left has the
    /// root volume looked at, as a copy that failed for want of room has ([`Self::count_failed`], issue 1129): after a move the copy made
    /// again replaces `e`, and a copy of the end that fails here can still be stored by its copy of the tree, so the look and its notice
    /// are the one sign that the root volume, which also holds the engine's temp folder, refused a write. When no refusal is taken, `e`
    /// goes on to [`Self::count_failed`], which asks for the look itself.
    async fn move_off_root(
        &self,
        snapshotter: &mut Snapshotter,
        e: &str,
    ) -> Option<Result<(), String>> {
        let refused = snapshotter.take_refused_write(e);
        let part = refused.filter(|_| !snapshotter.is_moved())?;
        self.look_for_room(e);
        let moved = snapshotter.move_to(self.moved_to.clone()).await;
        if moved.is_ok() {
            *locked(&self.move_said) = Some(format!("{}: {}", part.word(), scrub_detail(e)));
        }
        Some(moved)
    }

    /// Issue 1428: one copy of the end (`head` and `whole` as [`Copies::save_final_unbounded`] has them, [`Snapshotter::final_copy`] or
    /// [`Snapshotter::final_copy_whole`]), and when the root volume refused a write of it, the move ([`Self::move_off_root`]) and the
    /// same copy once more in the moved repository.
    async fn final_copy_moving(
        &self,
        snapshotter: &mut Snapshotter,
        head: Option<&str>,
        whole: bool,
    ) -> Result<SnapshotMade, String> {
        match final_copy_of(snapshotter, head, whole).await {
            Err(e) => match self.move_off_root(snapshotter, &e).await {
                Some(Ok(())) => final_copy_of(snapshotter, head, whole).await,
                Some(Err(why)) => Err(format!("{e}; the copies could not move: {why}")),
                None => Err(e),
            },
            made => made,
        }
    }

    /// Issue 1428: the one line that says the copies moved, written after the first copy made in the moved repository is stored.
    fn say_moved(&self, snapshotter: &Snapshotter) {
        if !snapshotter.is_moved() {
            return;
        }
        let why = locked(&self.move_said).take();
        if let Some(why) = why {
            self.log.line(&format!(
                "{COPIES_MOVED}{} after the root volume refused a write of a copy ({why})",
                snapshotter.git_dir().display()
            ));
        }
    }

    /// Has the storage looked at when the copy that failed with `e` found no space left.
    fn look_for_room(&self, e: &str) {
        if copy_named_no_space(e)
            && let Some(watch) = &self.storage
        {
            watch.wake_after_failed_copy();
        }
    }

    /// A copy failed: it is counted and logged. The run is not told here.
    fn count_failed(&self, what: &str, e: &str) {
        note_failed(&self.stats, e);
        self.log
            .line(&format!("direct turn {what} failed: {}", upload_detail(e)));
        // Issue 1129: a copy that failed for want of room has the disk of the copies looked at; nothing waits for the look.
        self.look_for_room(e);
    }

    /// The run is told (`sentence`) that a copy could not be saved, when it is the first failure since a copy was stored.
    fn tell_failed(&self, sentence: &str) {
        if !self.failing.swap(true, SeqCst) {
            self.notify(sentence);
        }
    }

    /// One notice about the copies of the work (`reason` `copy_not_saved`).
    fn notify(&self, sentence: &str) {
        self.notify_reason("copy_not_saved", sentence, None);
    }

    /// One `notify` event with the reason word `reason` and the worker's `sentence`, and `askedAt` when it is given.
    fn notify_reason(&self, reason: &str, sentence: &str, asked_at: Option<String>) {
        let mut payload = notice(reason, sentence);
        if let (Some(at), Some(o)) = (asked_at, payload.as_object_mut()) {
            o.insert("askedAt".into(), serde_json::json!(at));
        }
        self.rec.record(EventType::TurnProgress, payload);
    }

    /// One look of the copy task: a copy when the tree changed since the last one, or when the engine's head is another commit
    /// than the one the session's last copy stands on. Every part of it ends within `bound`: the wait
    /// for the private repository, the git work and the file calls on the work tree at the time `bound.git` names, storing the copy
    /// within `snapshot::store_limit`, and all of it at the time `bound.stop` names once a process that ends after the copy was asked to
    /// end. A part that is given up is a failed look: counted, logged, and said to the run ([`Copies::look_failed`]).
    async fn look(&self, bound: &LookBound) -> Looked {
        self.step.store(STEP_TREE, SeqCst);
        let looked = self.look_within(bound).await;
        self.step.store(STEP_IDLE, SeqCst);
        looked
    }

    async fn look_within(&self, bound: &LookBound) -> Looked {
        // The line of the look before this one, when the keep that was to follow it never started.
        self.keep_line_now("0");
        bound.note(|n| {
            n.began = Some(std::time::Instant::now());
            n.for_a_stop = bound.was_asked_to_end();
            n.step = "tree";
        });
        // A tree whose file system does not answer is named as that within seconds, before any git is started on it.
        if let Err(e) = self.tree.answers(TREE_ANSWER_LIMIT).await {
            bound.tree_is_silent();
            return self.look_failed(bound, &e);
        }
        bound.note(|n| n.step = "lock");
        let Some(mut snapshotter) = bound.git.run(self.snapshotter.lock()).await else {
            return self.look_failed(bound, "the copy before it had not ended");
        };
        // A keep that was in flight was cut by what started this look (`Snapshotter::keep_cut`).
        snapshotter.keep_cut(bound.by == LookBy::Timer && !bound.was_asked_to_end());
        // Only a look of the timer or of a tool call reads what a keep at once asks about.
        snapshotter.look_is_spaced(bound.is_spaced());
        bound.note(|n| n.step = "git");
        // What the spacing counts of a look that fails starts here: a look that never got this far ran no git.
        bound.git_starts();
        let looked = snapshotter.snapshot_until(&bound.git).await;
        // Issue 1428: a step of the look that writes the private repository was refused by the storage it is on: the copies move to
        // the checkout's mount for the rest of the session, and the look makes its copy again there at once, under the same lock.
        let looked = match looked {
            Err(e) => match self.move_off_root(&mut snapshotter, &e).await {
                Some(Ok(())) => snapshotter.snapshot_until(&bound.git).await,
                Some(Err(why)) => Err(format!("{e}; the copies could not move: {why}")),
                None => Err(e),
            },
            looked => looked,
        };
        self.log_tidy(&mut snapshotter);
        let (steps, kept) = (snapshotter.take_look_steps(), snapshotter.kept_bytes());
        bound.note(|n| {
            n.steps = steps;
            n.kept = kept;
        });
        let mut made = match looked {
            Ok(Some(made)) => made,
            Ok(None) => {
                // Issue 915: the tree is as the stored copy has it, so a streak of a late copy has ended: the next look that is
                // late is said to the run again. A failure that was said stays said until a copy is stored.
                self.late_said.store(false, SeqCst);
                return Looked::Same;
            }
            Err(e) => return self.look_failed(bound, &e),
        };
        bound.note(|n| {
            n.n = made.count;
            n.bytes = made.bundle_bytes;
            n.step = "hash";
        });
        let hash_began = std::time::Instant::now();
        // The hash of the bundle is processor time of the copy, so it is part of the look's work: made within the look's limit
        // and before that work ends, where the spacing counts it. The upload sends the bundle under this hash and does not hash again.
        // Issue 1358: a hash that fails, or that the end of the copy task cuts, has sent nothing: the copy's number is given back and
        // the next look copies the tree again, changed or not (`Snapshotter::before_send`).
        let hashed = snapshotter
            .before_send(crate::direct::snapshot::hash_bundle(&mut made, &bound.git))
            .await;
        if let Err(e) = hashed {
            return self.look_failed(bound, &e);
        }
        bound.note(|n| {
            n.hash = hash_began.elapsed();
            n.step = "store";
        });
        // What the spacing counts ends here: the uploads cost the engine nothing, and one that hangs must not hold the next look back.
        let git_ended = std::time::Instant::now();
        bound.git_has_ended();
        self.step.store(STEP_STORE, SeqCst);
        let limit = self
            .limits
            .store
            .unwrap_or_else(|| store_limit(made.bundle_bytes));
        // Issue 953: a look that the end of the copy task cuts in its store still writes its line.
        let cut = StoreCut {
            log: self.log.clone(),
            bound: Some(bound.clone()),
            began: git_ended,
        };
        let stored = bound
            .stop
            .run(tokio::time::timeout(
                limit,
                self.store(&made, Some(limit), Some(bound.began)),
            ))
            .await;
        cut.returned();
        bound.note(|n| n.store = git_ended.elapsed());
        let e = match stored {
            Some(Ok(Ok(()))) => {
                // The copy is stored. A look of the timer or of a tool call whose git work puts the next look past
                // its tick has left the timer; the keep that may follow it at once asks its questions in the wait that
                // follows, never here.
                snapshotter.look_left_the_timer(bound.leaves_the_timer(git_ended));
                self.stored_line(bound, &snapshotter);
                return Looked::Stored {
                    bytes: made.bundle_bytes,
                    git_ended,
                };
            }
            Some(Ok(Err(e))) => e,
            Some(Err(_)) => format!("not stored within {} s", limit.as_secs_f32()),
            None => "not stored in the time agentd had left".to_string(),
        };
        // The tree has no stored copy yet: the next look copies it again, changed or not.
        snapshotter.forget_last();
        self.look_failed(bound, &e)
    }

    /// The look in progress has run for the late limit and has not stored its copy: it is logged with what the look is doing, and
    /// the run is told, once until a copy is stored again or a look finds the tree unchanged, and not after a failure was
    /// said. Nothing is counted: the look goes on and may still store its copy, which the run then sees as the copy's `savedCopy`
    /// event. The late notice has a flag of its own (`late_said`): when the look is given up after all, the run is told that the copy
    /// could not be saved.
    ///
    /// The line states the worker's own numbers: how long the look had taken when its late timer fired (`taken`), the
    /// limit that was applied, the limit that was set, and what the last look that stored a copy took when the limit was made (`limit`).
    fn late(&self, taken: Duration, limit: LateLimit) {
        let (what, sentence) = match self.step.load(SeqCst) {
            STEP_STORE => ("storing the copy", COPY_LATE_STORE),
            _ => ("reading the work tree", COPY_LATE_TREE),
        };
        let last = limit.last.map_or_else(
            || "no copy was stored before".to_string(),
            |took| format!("the last stored copy took {:.3} s", took.as_secs_f64()),
        );
        self.log.line(&format!(
            "direct turn snapshot late: {what} has taken {:.3} s so far; its limit was {:.3} s (the set limit is {:.3} s, {last})",
            taken.as_secs_f64(),
            limit.after.as_secs_f64(),
            self.limits.late.as_secs_f64()
        ));
        if !self.failing.load(SeqCst) && !self.late_said.swap(true, SeqCst) {
            self.notify(sentence);
        }
    }

    /// Whether the look in progress reads the work tree (its git works).
    fn reads_tree(&self) -> bool {
        self.step.load(SeqCst) == STEP_TREE
    }

    /// The git of the look in progress works, and the file system of the work tree is asked whether it still answers. When it does
    /// not, the look is given up now: its git is ended, the look fails, and the next tick asks the file system first.
    async fn tree_check(&self, bound: &LookBound) {
        if let Err(e) = self.tree.answers(TREE_ANSWER_LIMIT).await {
            self.log.line(&format!(
                "direct turn snapshot: {}; the look in progress is given up",
                scrub_detail(&e)
            ));
            bound.tree_is_silent();
        }
    }

    /// The limits of a look that starts now: its git work has what a test set, else what `git` gives it (`snapshot::git_limit`).
    fn bound(&self, git: &GitBudget) -> LookBound {
        LookBound::new(self.limits.git.unwrap_or_else(|| git.limit()))
    }

    /// agentd was asked to end, request `n`: logged before the copy is made. `bound` is the look that runs or starts now. In a
    /// process that ends after the copy, nothing of it runs after the time the copy has (`CopyLimits::stop`), counted from now, but
    /// for `snapshot::TREE_ANSWER_LIMIT` at the most while a question to the tree is under way then ([`watched_look`]); the first
    /// process of its machine runs on, so a look of it keeps its own limits: a copy that needs longer than that time is still stored.
    fn stop_asked(&self, n: u64, bound: &LookBound) -> Stop {
        let at = Instant::now() + self.limits.stop;
        self.log
            .line("direct turn session ending: a copy of the work is saved at once");
        bound.asked_to_end(self.ends_after_copy.then_some(at));
        Stop {
            n,
            at,
            asked_unix: now_unix(),
        }
    }

    /// The worker's log line of a look that stored its copy. When a keep follows the look, the line waits for what
    /// comes of the keep ([`Self::keep_between_looks`]); else it is written now. A keep follows a look that the timer started,
    /// while agentd was not asked to end, when the keep is due by the rule of the second look (`Snapshotter::keep_is_due`).
    /// A keep at once follows a look that the timer or a tool call started, while agentd
    /// was not asked to end, when it may (`Snapshotter::keep_at_once_may_follow`). The rule of the second look follows no
    /// look of a tool call, as before.
    fn stored_line(&self, bound: &LookBound, snapshotter: &Snapshotter) {
        self.say_moved(snapshotter);
        let line = bound.line(true);
        let by_timer = bound.by == LookBy::Timer && !bound.was_asked_to_end();
        // Whether the line waits for a keep at once, which starts also after a taken wake.
        let at_once = bound.is_spaced() && snapshotter.keep_at_once_may_follow();
        self.keep_at_once_waits.store(at_once, SeqCst);
        if (by_timer && snapshotter.keep_is_due()) || at_once {
            *locked(&self.keep_line) = Some(line);
        } else {
            self.log.line(&line.text("0", line.kept));
        }
    }

    /// Writes the line of a look that still waits for its keep, with `keep` as what came of the keep.
    fn keep_line_now(&self, keep: &str) {
        let line = locked(&self.keep_line).take();
        if let Some(line) = line {
            self.log.line(&line.text(keep, line.kept));
        }
    }

    /// The keep of the run's commits (`Snapshotter::keep_commits`), as an arm of the copy task's wait for its next look
    /// ([`start_snapshots`]). It never ends that wait. When the look before it asked for a keep, the keep runs here, after that
    /// look has stored its copy and after the task has counted the look: nothing of a keep is part of a look, of its limits, of
    /// its late notice or of the spacing of the looks. The tick of the timer, a tool call's wake and a request to end are arms of
    /// the same wait, as in release 5.25, and the task takes each of them when it comes. What ends a keep is the start of
    /// the next look. The task drops this future when that look starts, after it has waited out the floor and the spacing with
    /// the keep still running; the drop ends the keep's git with its group and removes what it wrote, and the look takes the
    /// private repository at once. A request to end starts its look at once, so it ends a keep at once. The task yields once
    /// before the keep takes the repository, so a tool call's wake that is already there (it came during the look) is taken
    /// first. After a taken wake the task goes on with this future only for a keep that is in flight
    /// ([`Self::keep_is_in_flight`]) and for a keep at once,
    /// which then starts in the wait for the floor and the spacing: a keep by the rule of the second look that is not in
    /// flight when a wake is taken is not started, as before. The look that the wake asked for starts when it would start
    /// without a keep, and its start ends the keep.
    /// The copy of the end begins after the copy task was aborted, which drops a keep in flight the same way.
    ///
    /// What came of the keep goes into the look's log line; why a keep was missed is logged once, in a line of its own.
    /// So is what came of the form at a due keep (`direct turn copy keep form: `, [`Snapshotter::take_form_note`]):
    /// that it made the pack, with the time of its two git calls, that it gave way and why, or that it was off and why.
    async fn keep_between_looks(&self) -> std::convert::Infallible {
        let line = locked(&self.keep_line).take();
        if let Some(line) = line {
            let mut ending = KeepEnding {
                log: self.log.clone(),
                line: Some(line),
                started: false,
                in_flight: self.keep_in_flight.clone(),
            };
            tokio::task::yield_now().await;
            let mut snapshotter = self.snapshotter.lock().await;
            let began = std::time::Instant::now();
            let give_up = GiveUp::at(Some(Instant::now() + crate::direct::snapshot::KEEP_LIMIT));
            // The two questions of a keep at once (the engine's head and its packs, once more) are asked here, after
            // the copy of the look is stored and the look is counted. They end with this future, and until they are answered
            // no keep has started: a look that starts then finds none in flight.
            snapshotter.keep_at_once(&give_up).await;
            ending.starts();
            let keep = snapshotter.keep_commits(&give_up).await;
            // What came of the form at this keep, in a line of its own: the save line stays as it is. A keep that the
            // start of the next look cut never comes here, and a keep that the form's own read ended left no note.
            if let Some(form) = snapshotter.take_form_note() {
                self.log.line(&format!(
                    "direct turn copy keep form: {}",
                    scrub_detail(&form)
                ));
            }
            let took = began.elapsed().as_millis().max(1).to_string();
            let word = match &keep {
                crate::direct::snapshot::Keep::Kept { .. }
                | crate::direct::snapshot::Keep::Nothing => took.as_str(),
                crate::direct::snapshot::Keep::NotDue => "0",
                crate::direct::snapshot::Keep::Missed(why) => {
                    self.log.line(&format!(
                        "direct turn copy keep missed: {}",
                        scrub_detail(why)
                    ));
                    "missed"
                }
            };
            ending.done(word, snapshotter.kept_bytes());
        }
        std::future::pending().await
    }

    /// Whether a keep has the private repository and has not ended.
    fn keep_is_in_flight(&self) -> bool {
        self.keep_in_flight.load(SeqCst)
    }

    /// Whether the line of the look that stored its copy last waits, or waited, for a keep
    /// at once. While that line waits, its keep has not ended: it has not started, it asks its questions, or it runs.
    fn keep_at_once_is_waiting(&self) -> bool {
        self.keep_at_once_waits.load(SeqCst)
    }

    /// What the copy that a request to end asked for came to: logged, and when no copy could be saved the run is told
    /// ([`STOP_COPY_NOT_SAVED`]), once for the request and whatever was said before; no later failure of the streak is said after it.
    /// Issue 864, point N3: when the copy was stored or the work had not changed, the run is told that too ([`STOP_WORK_SAVED`], reason
    /// [`STOP_WORK_SAVED_REASON`]), once for the request; the flag of a streak of failures is left as it is. That sentence is said only
    /// for a look that began at or after the request (`after_request`): the look that asked for it, or the look that follows a look in
    /// flight. A look in flight began before the request and may have read the tree before it, so a file written between that reading and
    /// the request can be in no copy; where it answers the request alone (a process that ends after the copy, whose look in flight ended
    /// after the time the copy has), the run is told [`STOP_COPY_NOT_SAVED`], as for a copy that failed: no look began after the request.
    fn stop_done(&self, looked: &Looked, asked: &Stop, after_request: bool) {
        self.log.line(match looked {
            Looked::Stored { .. } => "direct turn session ending: a copy of the work was stored",
            Looked::Same => {
                "direct turn session ending: the work had not changed since its last copy"
            }
            Looked::Failed => "direct turn session ending: no copy of the work could be saved",
        });
        if !matches!(looked, Looked::Failed) && !after_request {
            self.log.line(
                "direct turn session ending: that look began before the request, and no look began after it",
            );
        }
        let asked_at = Some(format_rfc3339(asked.asked_unix));
        if matches!(looked, Looked::Failed) || !after_request {
            self.failing.store(true, SeqCst);
            self.notify_reason("copy_not_saved", STOP_COPY_NOT_SAVED, asked_at);
        } else {
            self.notify_reason(STOP_WORK_SAVED_REASON, STOP_WORK_SAVED, asked_at);
        }
    }

    /// The copy of the end, made when the engine and everything it started have stopped and the copy task is over: the final
    /// `head` when the end commit was made, else the tree as it is (no git call reads the engine's repository then). It is tried a second
    /// time as the tree when the head cannot be copied. `Some(text)` is what the turn's error says when no copy could be stored.
    ///
    /// The whole of it (the wait for a copy in flight, git, both uploads) has `final_budget`: the delivery that follows must not wait on
    /// a copy that does not come. Giving up drops the work in flight: git is killed with its future and an upload is abandoned. An
    /// upload whose bytes were sent can still be stored after that, so the words are "not confirmed"; a bundle that went up without its
    /// record is served by the route from the bundle's own commit once it is old enough.
    ///
    /// This is the first try. One request of it has the whole budget as its whole-time limit: an upload that moves is not cut,
    /// however large its bundle. Before, a request had a quarter of the budget (30 s of the default 120 s), which a bundle of 812 MB
    /// meets only at 27 MB a second. A request that gets no answer ends when nothing moved for `s3::NO_PROGRESS` (the same 30 s), so
    /// it still leaves room for the tries after it: three fit with their pauses (30 + 2 + 30 + 4 + 30 s). A failure is counted and
    /// logged; the run is told by [`Copies::save_final_again`] or [`Copies::end_copy_not_saved`], once it is known that no later try
    /// stored the copy.
    async fn save_final(&self, head: Option<&str>) -> Option<String> {
        self.save_final_within(head, Some(self.final_budget), false)
            .await
    }

    /// Issue 1148: [`Copies::save_final`] after an end commit that left untracked files out of `head`: the copy holds the whole tree on top
    /// of the head ([`Snapshotter::final_copy_whole`]), so the files the commit left out are in the run's newest copy.
    async fn save_final_whole(&self, head: Option<&str>) -> Option<String> {
        self.save_final_within(head, Some(self.final_budget), true)
            .await
    }

    /// The copy of the end once more, for a first try that said `first`: the session's own bundle went up after it, so the
    /// bucket answers. A request has the client's own limit this time, and the try has a budget of the same length as the first. `None`
    /// when the copy is stored now; else what the turn's error says, and the run is told.
    async fn save_final_again(
        &self,
        head: Option<&str>,
        first: &str,
        whole: bool,
    ) -> Option<String> {
        let said = self.save_final_within(head, None, whole).await;
        match &said {
            None => self.log.line(&format!(
                "direct turn final copy stored at the second try; the first said: {}",
                upload_detail(first)
            )),
            Some(_) => self.end_copy_not_saved(),
        }
        said
    }

    /// The end state of the work has no copy and nothing tries again: the run is told, unless an earlier failure was said already.
    /// Issue 921: when the copy of the end was stored before the wait on the git settings, the end state has that copy without the
    /// harness's commit, and the run is told that.
    fn end_copy_not_saved(&self) {
        if self.end_stored_before_commit.load(SeqCst) {
            self.tell_failed(END_COPY_WITHOUT_COMMIT);
        } else {
            self.tell_failed(END_COPY_NOT_SAVED);
        }
    }

    /// Issue 1354: the number within the run of the newest copy this session stored (the `count` of its `savedCopy` event), 0 before the
    /// first.
    fn newest_count(&self) -> u32 {
        let s = locked(&self.stats);
        if s.count == 0 {
            0
        } else {
            s.count + self.before
        }
    }

    /// Issue 921: the copy of the end before the wait on the git settings was stored.
    fn note_end_stored_before_commit(&self) {
        self.end_stored_before_commit.store(true, SeqCst);
    }

    /// A try of the copy of the end within `final_budget`. Each try that stored a copy or failed writes the worker's save line
    /// ([`Self::end_line`]), also a try that was given up at the budget, with the step it was in as `why`.
    async fn save_final_within(
        &self,
        head: Option<&str>,
        request: Option<Duration>,
        whole: bool,
    ) -> Option<String> {
        let note = Mutex::new(LookNote {
            began: Some(std::time::Instant::now()),
            step: "lock",
            ..LookNote::default()
        });
        match tokio::time::timeout(
            self.final_budget,
            self.save_final_unbounded(head, request, &note, whole),
        )
        .await
        {
            Ok(said) => said,
            Err(_) => {
                let e = format!("not confirmed within {} s", self.final_budget.as_secs_f32());
                self.count_failed("final copy", &e);
                {
                    let mut n = locked(&note);
                    if let Some(began) = n.store_began {
                        n.store = began.elapsed();
                    }
                }
                self.end_line(&note, false);
                Some(format!("final copy: {e}"))
            }
        }
    }

    /// The worker's save line of a try of the copy of the end, as a look writes its own ([`save_line`]): `by=final`, the save
    /// whose record says `"final": true`, and `engine=unread`, because the copy of the end reads no head of the engine. Its store hashes
    /// the bundle, so `hash` is 0, and no keep follows it. A try that failed also has the line that names its error
    /// (`direct turn final copy failed: ...`, [`Self::count_failed`]).
    fn end_line(&self, note: &Mutex<LookNote>, stored: bool) {
        let note = locked(note).clone();
        let line = save_line(&note, "final", "unread", stored);
        self.log.line(&line.text("0", line.kept));
    }

    async fn save_final_unbounded(
        &self,
        head: Option<&str>,
        request: Option<Duration>,
        note: &Mutex<LookNote>,
        whole: bool,
    ) -> Option<String> {
        fn set(note: &Mutex<LookNote>, change: impl FnOnce(&mut LookNote)) {
            change(&mut locked(note));
        }
        // The line of the last look, when the copy task ended before the keep that was to follow it started.
        self.keep_line_now("0");
        let mut snapshotter = self.snapshotter.lock().await;
        set(note, |n| n.step = "git");
        // Issue 1428: the copy of the end can make the move too: a refusal first met here moves the copies and the copy of the end is
        // made again there, as it was asked for. So can its copy of the tree after a copy of the head that failed for another reason
        // (a head this repository cannot read): that copy is made again in the moved repository.
        let made = match self.final_copy_moving(&mut snapshotter, head, whole).await {
            Ok(made) => Ok(made),
            Err(e) if head.is_some() => {
                self.log_tidy(&mut snapshotter);
                self.log.line(&format!(
                    "direct turn final copy of the head failed, copying the tree: {}",
                    scrub_detail(&e)
                ));
                self.final_copy_moving(&mut snapshotter, None, false).await
            }
            Err(e) => Err(e),
        };
        self.log_tidy(&mut snapshotter);
        let (steps, kept) = (snapshotter.take_look_steps(), snapshotter.kept_bytes());
        set(note, |n| {
            n.steps = steps;
            n.kept = kept;
        });
        let stored = match made {
            Ok(made) => {
                let store_began = std::time::Instant::now();
                set(note, |n| {
                    n.n = made.count;
                    n.bytes = made.bundle_bytes;
                    n.step = "store";
                    n.store_began = Some(store_began);
                });
                let stored = self.store(&made, request, None).await;
                set(note, |n| n.store = store_began.elapsed());
                stored
            }
            Err(e) => Err(e),
        };
        match stored {
            Ok(()) => {
                self.say_moved(&snapshotter);
                self.end_line(note, true);
                None
            }
            Err(e) => {
                self.count_failed("final copy", &e);
                self.end_line(note, false);
                Some(format!("final copy: {}", upload_detail(&e)))
            }
        }
    }
}

/// The timer of the copy task: what a test set, else the invocation's `snapshotEveryS` (`DEFAULT_SNAPSHOT_EVERY_S`); `None` when the
/// invocation switched the copies off (0).
fn copy_timer(app: &App, req: &DirectInvocationRequest) -> Option<Duration> {
    match app.cfg.direct.snapshot_interval {
        Some(d) => Some(d),
        None => match req.snapshot_every_s.unwrap_or(DEFAULT_SNAPSHOT_EVERY_S) {
            0 => None,
            s => Some(Duration::from_secs(u64::from(s))),
        },
    }
}

/// Why the copy task looks at the tree.
#[derive(Clone, Copy)]
enum Why {
    Timer,
    ToolCall,
    /// agentd was asked to end: the number of the request.
    Ending(u64),
}

/// The copy clock after a look that ran under `bound`.
fn note_look(
    clock: &mut CopyClock,
    started: std::time::Instant,
    bound: &LookBound,
    looked: &Looked,
) {
    match looked {
        Looked::Stored { bytes, git_ended } => clock.looked(started, *git_ended, Some(*bytes)),
        Looked::Same => clock.looked(started, std::time::Instant::now(), None),
        // A look that failed counts with the time its git work took, as a look that stored a copy does. The store that failed
        // is not counted, so a bucket that does not answer holds no look back; neither is the wait of a look that never started git.
        Looked::Failed => {
            let (from, to) = bound.counted(started);
            clock.failed(from, to);
        }
    }
}

/// One try of the copy of the end: of the head with the whole tree, or as [`Snapshotter::final_copy`] makes it.
async fn final_copy_of(
    snapshotter: &mut Snapshotter,
    head: Option<&str>,
    whole: bool,
) -> Result<SnapshotMade, String> {
    match head {
        Some(h) if whole => snapshotter.final_copy_whole(h).await,
        _ => snapshotter.final_copy(head).await,
    }
}

/// The git budget after a look that started at `started` under `bound`: what the git work of a stored copy took, a look that its own git
/// limit gave up, or a git work that ended in time.
fn note_git(git: &mut GitBudget, started: std::time::Instant, bound: &LookBound, looked: &Looked) {
    match looked {
        Looked::Stored { git_ended, .. } => {
            git.stored(git_ended.saturating_duration_since(started));
        }
        Looked::Failed if bound.git_limit_reached() => git.gave_up(),
        Looked::Same | Looked::Failed => git.ended(),
    }
}

/// The late limit of one look and what it came from: `after` is `snapshot::late_after` of the set limit and of `last`,
/// what the last look that stored a copy took when the limit was made. The worker's late line states both ([`Copies::late`]).
#[derive(Clone, Copy)]
struct LateLimit {
    after: Duration,
    last: Option<Duration>,
}

impl LateLimit {
    /// The late limit of a look that starts now, made from the set limit `set` and from what the last look that stored a copy took
    /// (`last`). Every look makes its own: the look that follows a look which a request to end overtook too, after the copy
    /// that look may have stored.
    fn made(set: Duration, last: Option<Duration>) -> Self {
        Self {
            after: late_after(set, last),
            last,
        }
    }
}

/// One look of the copy task, watched while it runs. The run is told when the look has run for `limit.after` ([`Copies::late`],
/// `snapshot::late_after`). While its git works, the file system of the work tree is asked every `snapshot::TREE_ASK_EVERY` whether it
/// still answers, from the first period on and whatever the late limit, and the look is given up when it does not
/// ([`Copies::tree_check`]). The question is waited for, `snapshot::TREE_ANSWER_LIMIT` at the most, and the late line, a request to end
/// and the end of the look wait with it. A request to end that comes while the look runs is taken up ([`Copies::stop_asked`]): `stop`
/// then holds it. Only in a process that ends after the copy does it bring the end of the look forward.
async fn watched_look(
    copies: &Copies,
    bound: &LookBound,
    limit: LateLimit,
    ending: &mut EndingWatch,
    stop: &mut Option<Stop>,
) -> Looked {
    // The clock of the late line starts before the late timer is armed: the time the line states is never below the limit.
    let began = Instant::now();
    let look = copies.look(bound);
    tokio::pin!(look);
    let late = tokio::time::sleep(limit.after);
    tokio::pin!(late);
    let mut said = false;
    let period = copies.limits.ask_every;
    let mut check = tokio::time::interval_at(Instant::now() + period, period);
    check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        // The arms are polled in this order: the end of the look, its late line, a request to end, the question to the tree; at a
        // late limit equal to the period of the question the late line comes first. The question's arm is on from the first pass and
        // asks only while the look reads the tree: a condition of the arm is read before the look is first polled, when it reads nothing
        // yet, so the arm stayed off until the late timer or a request to end woke the loop. The arm waits for the answer, for
        // `snapshot::TREE_ANSWER_LIMIT` at the most, and the late line, a request to end and the end of the look wait with it.
        tokio::select! {
            biased;
            looked = &mut look => return looked,
            () = &mut late, if !said => {
                said = true;
                copies.late(began.elapsed(), limit);
            }
            n = ending.asked(), if stop.is_none() => {
                *stop = Some(copies.stop_asked(n, bound));
            }
            _ = check.tick() => {
                if copies.reads_tree() {
                    copies.tree_check(bound).await;
                }
            }
        }
    }
}

/// Starts the copy task: it looks at the tree every `snapshotEveryS` seconds, counted from the start of one look to the start of
/// the next, and when a tool call ended ([`Cadence`]), and stores a copy when the tree changed. The looks take a tenth of the time at the
/// most (`Cadence::delay` has the formula). After a copy that failed the timer is `snapshot::COPY_RETRY` when that is shorter.
/// With the copies switched off (0) it looks on no timer and after no tool call; the copy of the end is made all the same.
///
/// When agentd is asked to end (`server::Ending`) the task saves a copy at once, with no floor and no spacing, whatever the timer: a look
/// that is in flight ends first, because its copy may be all but stored, and one more look follows it, because the look in flight read
/// the tree before the request came; that look makes its late limit from the last stored copy, as every look does ([`LateLimit::made`]).
/// In a process that ends after the copy, both end within `snapshot::STOP_COPY_BUDGET` of the request, later by
/// `snapshot::TREE_ANSWER_LIMIT` at the most for each question to the tree that is under way when the request comes or when that
/// time is up, because a request to end and the end of a look wait for the question ([`watched_look`]):
/// what is not stored by then is lost with the process. The first process of its machine runs on, so there the request cuts nothing
/// short: the look in flight keeps its own limits, the look that follows it has the limits of any look, and when it could not be saved
/// the task looks again every `snapshot::STOP_COPY_RETRY` until a copy is stored. A look that a request to end asked for leaves the tick
/// of the timer where it is (`snapshot::CopyTimer`). Then the task goes on as before: while the process lives, the timer keeps saving
/// copies.
///
/// No look is waited for without a limit ([`Copies::look`], [`watched_look`]): a look that does not return is given up, said to the run,
/// and the next tick looks again. The git work of a look has `snapshot::git_limit`, which follows the last stored copy.
///
/// Between two looks the task keeps the run's commits, when the look before it asks for that
/// ([`Copies::keep_between_looks`]). The keep is one more arm of the wait for the next look and never ends that wait: the tick of
/// the timer, a tool call's wake and a request to end are taken as before. The start of the next look ends the keep, not
/// the tick and not a wake: the keep runs on while the task waits out the floor and the spacing, and the look starts when it
/// would start without a keep. A keep never stands between a look and its copy, and a look counts nothing of it.
///
/// A keep follows a look of the timer that stored its copy and found the head of the look before, and it follows a look
/// of the timer or of a tool call at once when the spacing holds the next look past its tick while the engine's head and packs
/// stood still during the look (`Snapshotter::keep_at_once`). After a burst of commits that nothing packed, one look pays for
/// the loose objects, not two, whichever of the two starts the first look after the burst.
fn start_snapshots(
    app: &App,
    req: &DirectInvocationRequest,
    copies: Copies,
    wake: Arc<tokio::sync::Notify>,
) -> Option<SnapshotTask> {
    let every = copy_timer(app, req);
    let mut cadence = Cadence::new(every);
    if let Some(floor) = app.cfg.direct.snapshot_floor {
        cadence = cadence.with_floor(floor);
    }
    if let Some(retry) = app.cfg.direct.snapshot_retry {
        cadence = cadence.with_retry(retry);
    }
    if let Some(test_timer) = app.cfg.direct.snapshot_interval {
        // A timer that a test set keeps the cap the spacing had while the default timer was one minute: five of its periods.
        cadence = cadence.with_space_max((test_timer * COPY_SPACING_CAP).min(COPY_SPACING_MAX));
    }
    let mut ending = app.ending.watch();
    Some(SnapshotTask(tokio::spawn(async move {
        // The cadence counts in real time (`std`); the sleeps are tokio's.
        let mut clock = CopyClock::default();
        let mut timer = CopyTimer::new(every, Instant::now());
        // What the last look that stored a copy took, git and uploads: a look is late against it. It is read on the clock of the
        // runtime (`look_started`), the clock that times the late limit and the limits that give a look up: the late rule
        // rests on one clock, and a test that pauses that clock drives all of it.
        let mut last_took: Option<Duration> = None;
        // What the git work of the last stored copy took: the git work of a look is given up against it.
        let mut git = GitBudget::default();
        // The copy that a request to end asked for could not be saved and this process runs on: the task looks again soon.
        let mut trying_again = false;
        loop {
            // The timer, a tool call that ended while the bundles are small, or a request to end.
            let tick = async {
                match timer.next() {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            // The keep of the run's commits runs while the task waits for its next look. It never ends that wait,
            // and what ends it is the start of the look: the future lives through the wait for what starts a look and through
            // the floor and the spacing that follow, and it is dropped where this block ends.
            let (mut why, wait) = {
                let keep = copies.keep_between_looks();
                tokio::pin!(keep);
                let mut why = tokio::select! {
                    () = tick => Why::Timer,
                    () = wake.notified(), if cadence.wakes_now(&clock, trying_again) => Why::ToolCall,
                    n = ending.asked() => Why::Ending(n),
                    never = &mut keep => match never {},
                };
                // A look that a request to end asked for has no floor and no spacing, and neither has a look that tries its copy
                // again: only the retry tick and a request to end start one then, no tool call (`Cadence::wakes_now`).
                let mut wait = Duration::ZERO;
                if !matches!(why, Why::Ending(_)) && !trying_again {
                    wait = cadence.delay(
                        &clock,
                        matches!(why, Why::ToolCall),
                        std::time::Instant::now(),
                    );
                    // The tick does not end a keep, and neither does a tool call's wake: the keep runs on while the task
                    // waits out the floor and the spacing, and a keep that is due after a look that outlasted its tick starts
                    // here. So does a keep at once after a taken wake: a tool call that ended
                    // while the slow look ran leaves its wake behind, and the keep that follows that look is not lost to it.
                    // A keep by the rule of the second look that is not in flight when a tool call's wake is taken is not
                    // started, as before: the wait below is then the task's alone. Either way the look starts when this
                    // wait is over, as it would without a keep, and its start ends the keep.
                    if !wait.is_zero()
                        && (matches!(why, Why::Timer)
                            || copies.keep_is_in_flight()
                            || copies.keep_at_once_is_waiting())
                    {
                        tokio::select! {
                            () = tokio::time::sleep(wait) => {}
                            n = ending.asked() => why = Why::Ending(n),
                            never = &mut keep => match never {},
                        }
                        wait = Duration::ZERO;
                    }
                }
                (why, wait)
            };
            if !wait.is_zero() {
                tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    n = ending.asked() => why = Why::Ending(n),
                }
            }
            let mut started = std::time::Instant::now();
            let asked_first = matches!(why, Why::Ending(_));
            // A look that a request to end asked for leaves the tick that was due where it is.
            let mut look_started = Instant::now();
            timer.look_starts(look_started, asked_first);
            // The bound of the look that ran last: what the copy clock counts of a look that failed ends with it.
            let mut bound = copies.bound(&git);
            bound.by = match why {
                Why::ToolCall => LookBy::Tool,
                Why::Timer if trying_again => LookBy::Retry,
                Why::Timer | Why::Ending(_) => LookBy::Timer,
            };
            if matches!(why, Why::Timer | Why::ToolCall) && !trying_again {
                // A look of the timer or of a tool call knows the rule that places the look after it.
                bound.spaced = Some((cadence, started));
            }
            let late = LateLimit::made(copies.limits.late, last_took);
            let mut stop = match why {
                Why::Ending(n) => Some(copies.stop_asked(n, &bound)),
                Why::Timer | Why::ToolCall => None,
            };
            let mut looked = watched_look(&copies, &bound, late, &mut ending, &mut stop).await;
            note_git(&mut git, started, &bound, &looked);
            if matches!(looked, Looked::Stored { .. }) {
                last_took = Some(look_started.elapsed());
            }
            // Issue 864, point N3: whether the look whose result answers the request began at or after it.
            let mut after_request = asked_first;
            if let (false, Some(asked)) = (asked_first, stop)
                && (!copies.ends_after_copy || Instant::now() < asked.at)
            {
                // The request to end came while that look ran: what was written after it had read the tree is in no copy yet.
                note_look(&mut clock, started, &bound, &looked);
                started = std::time::Instant::now();
                look_started = Instant::now();
                bound = copies.bound(&git);
                bound.asked_to_end(copies.ends_after_copy.then_some(asked.at));
                let late = LateLimit::made(copies.limits.late, last_took);
                looked = watched_look(&copies, &bound, late, &mut ending, &mut stop).await;
                after_request = true;
                note_git(&mut git, started, &bound, &looked);
                if matches!(looked, Looked::Stored { .. }) {
                    last_took = Some(look_started.elapsed());
                }
            }
            if let Some(asked) = stop {
                copies.stop_done(&looked, &asked, after_request);
                ending.saved(asked.n);
                // A process that ends after the copy tries nothing more; the first process of its machine runs on.
                trying_again |= !copies.ends_after_copy && matches!(looked, Looked::Failed);
            }
            note_look(&mut clock, started, &bound, &looked);
            // The tick after a look that failed comes after the retry time at the latest, counted from its start, whatever the
            // timer of the run (`Cadence::period`); a tick of the timer that comes sooner stays.
            if matches!(looked, Looked::Failed)
                && let Some(retry) = cadence.period(true)
            {
                timer.try_again(look_started, retry);
            }
            if trying_again {
                if matches!(looked, Looked::Failed) {
                    timer.try_again(Instant::now(), STOP_COPY_RETRY);
                } else {
                    trying_again = false;
                }
            }
        }
    })))
}

/// What the steps of a session work with and never change.
#[derive(Clone, Copy)]
struct Session<'a> {
    app: &'a App,
    req: &'a DirectInvocationRequest,
    hooks: &'a Hooks,
    hook_env: &'a HookEnv,
}

/// The objects a session reads from the run's bucket on the way to its start, with the credentials it starts on.
struct StartReads<'a> {
    session: Session<'a>,
    creds: ProcessCredentials,
    s3: S3Objects,
}

impl StartReads<'_> {
    /// GETs `uri` into `dest` on the way to a run's start, with the bounds of the uploads ([`S3Objects::get_to_file_retrying`]): an
    /// answer of the storage service that may be another one a moment later is asked for again [`UPLOAD_RETRIES`] times with the upload
    /// pause, which doubles; an object that is not there and a refused access end the read at once. `what` names the object in the log
    /// line of a read that needed more than one GET. Returns the version of the object that was read, when the answer named one.
    async fn get(&self, what: &str, uri: &str, dest: &Path) -> Result<Option<String>, String> {
        let done = self
            .s3
            .get_to_file_retrying(
                uri,
                &self.creds,
                dest,
                UPLOAD_RETRIES,
                self.session.app.cfg.direct.upload_retry_pause,
            )
            .await?;
        if done.tries > 1 {
            self.session.app.log.line(&format!(
                "direct turn start read: {what} was read at try {}",
                done.tries
            ));
        }
        Ok(done.version_id)
    }
}

/// PUTs `file` to `uri`, trying again [`UPLOAD_RETRIES`] times with a pause that doubles. For the objects that are rewritten or
/// numbered by design (the snapshot, the stop digests, the audit copies) and for the object that replaces a foreign one at an
/// end-of-run key; the bundle and `summary.json` use [`EndCreds::put_new`] first.
async fn upload_file(
    s3_objects: &S3Objects,
    uri: &str,
    creds: &ProcessCredentials,
    file: &Path,
    pause: Duration,
) -> Result<(), String> {
    s3_objects
        .put_file_retrying(uri, creds, file, UPLOAD_RETRIES, pause)
        .await
}

/// The session's credentials for the uploads of the end sequence ([`finish`]). The end sequence takes them once, before it
/// commits; every other step of the end asks the store when it needs them (the copy of the end, the final flush, turn-complete).
/// Before a refresh that failed at that one take left the bundle and `summary.json` without credentials, although the store
/// answered the step after it: the run had no delivery, and the saved copy held the work.
///
/// An upload whose last answer was a refresh that failed and may be another answer a moment later
/// ([`crate::creds::CredError::temporary`]) asks the store once more, at once ([`Self::for_upload`]). The commit and the copy of the
/// end lie between the take and the first upload, and the copy of the end asks the store itself, so in most sessions the store
/// answers from what that ask brought. A failure that stays what it is (a refusal) keeps its one ask, and an upload that has
/// credentials asks nothing. So one end sequence asks at most three times for its uploads: the take, once more for the bundle and
/// once more for `summary.json`.
///
/// No pause is added, and no ask is given up before its answer: an ask that is left after the service replaced the nonce would lose
/// the next nonce for the rest of the session. The bound of these asks is their form: at most two further asks. Each is one call of
/// the store, which sends at most one request to the service, and the answer to that request must begin within 120 s
/// (`REQUEST_TIMEOUT` in `src/http.rs`). When both further asks fail slowly, their two requests put turn-complete up to 240 s later
/// than. Like every ask, a further ask first waits for the store's lock while another ask is under way. The flusher
/// asks the store for each of its posts, so a further ask can wait up to 120 s more behind an ask of the flusher that fails slowly
/// too. [`finish`] stops the flusher after these asks and before turn-complete, as before, so the flusher goes on with the events
/// and the heartbeat during them. Every limit that ends the session is wider than those 240 s: the service waits 600 s for the
/// session's heartbeat (`HeartbeatSeconds`) and 28,500 s for the session (`TimeoutSeconds`; both in
/// `statemachines/direct.asl.json`). The held credentials have up to 600 s left when a refresh is first asked
/// ([`crate::creds::REFRESH_WINDOW_S`]).
struct EndCreds<'a> {
    app: &'a App,
    s3: S3Objects,
    /// What the store answered last to the end sequence.
    last: Result<ProcessCredentials, crate::creds::CredError>,
}

/// How the log line of a further ask of the end sequence starts; what the upload is of and how the ask ended follow.
const END_CREDS_ASKED_AGAIN: &str = "direct turn end credentials: asked again for the upload of";

impl<'a> EndCreds<'a> {
    /// The one take of the end sequence.
    async fn take(app: &'a App, req: &DirectInvocationRequest) -> Self {
        Self {
            app,
            // Issue 605: an upload of the end has 120 s and one second more for each MiB of its file, up to the stage's ceiling.
            s3: S3Objects::new(req.region.clone(), app.cfg.s3_endpoint.clone())
                .with_upload_time(app.cfg.direct.upload_time()),
            last: app.creds.current().await,
        }
    }

    /// The credentials for the upload of `what` (`the bundle`, `summary.json`), or the sentence of the refresh that failed. Asks
    /// the store once more when the last answer may be another one a moment later, and logs how that ask ended.
    async fn for_upload(&mut self, what: &str) -> Result<ProcessCredentials, String> {
        if self.last.as_ref().is_err_and(|e| e.temporary()) {
            self.last = self.app.creds.current().await;
            self.app.log.line(&match &self.last {
                Ok(_) => format!("{END_CREDS_ASKED_AGAIN} {what}: answered"),
                Err(e) => format!(
                    "{END_CREDS_ASKED_AGAIN} {what}: {}",
                    upload_detail(&e.to_string())
                ),
            });
        }
        self.held()
    }

    /// What the end sequence holds, with nothing asked: for the write of the worker's own object over a foreign one, which
    /// follows an upload that had credentials.
    fn held(&self) -> Result<ProcessCredentials, String> {
        self.last.clone().map_err(|e| e.to_string())
    }

    /// PUTs `file` to `uri` create-only (`If-None-Match: *`, [`S3Objects::put_file_new_retrying`]), trying again [`UPLOAD_RETRIES`] times
    /// with a pause that doubles when the request fails. A 412 on the first try is a key that another writer took (`PutNew::Exists`),
    /// answered at once. A 412 after a try whose answer was lost is checked against the checksum agentd sent: agentd's own object counts as
    /// stored, another one is `PutNew::Exists` (the end sequence then records the conflict and writes its own object over it).
    async fn put_new(
        &mut self,
        what: &str,
        uri: &str,
        file: &Path,
    ) -> Result<(PutNew, Option<OutputPin>), String> {
        let creds = self.for_upload(what).await?;
        let pause = self.app.cfg.direct.upload_retry_pause;
        self.s3
            .put_file_new_retrying_receipt(uri, &creds, file, UPLOAD_RETRIES, pause)
            .await
    }

    /// Writes the worker's own `what` over a foreign one ([`upload_file`]), says how that went, and returns the record of the write that
    /// stored it: the SHA-256 of the bytes and the version id of that write's answer. `file` is the error of a file that was not made.
    async fn replace(
        &self,
        what: &str,
        uri: &str,
        file: Result<&Path, String>,
    ) -> Result<OutputPin, String> {
        let pause = self.app.cfg.direct.upload_retry_pause;
        let done = match (self.held(), file) {
            (Ok(creds), Ok(file)) => {
                self.s3
                    .put_file_retrying_receipt(uri, &creds, file, UPLOAD_RETRIES, pause)
                    .await
            }
            (Err(e), _) | (_, Err(e)) => Err(e),
        };
        self.app.log.line(&match &done {
            Ok(_) => format!(
                "direct turn {what} replaced: agentd's own {what} was written over the object that was there"
            ),
            Err(e) => format!("direct turn {what} not replaced: {}", upload_detail(e)),
        });
        done
    }
}

/// How the end sequence's error starts when the git settings were not put back (`git_settings::put_back`).
const SETTINGS_NOT_BACK: &str = "restore git settings: ";

/// Issue 605: the upload error of an end-of-run object that agentd could not write over the foreign one: `upload: <object>: agentd's own
/// object could not be written over it: <why>`. The conflict's own sentence is the classification's detail and is not repeated here.
fn not_replaced_upload(object: &str, why: &str) -> String {
    format!("upload: {object}: {}", not_replaced_text(why))
}

/// Issue 605: the upload error after a bundle conflict once a summary conflict takes the detail: the bundle's conflict sentence, then
/// what the upload error said already (why the bundle was not replaced), so each conflict is said once in the final error.
fn bundle_conflict_kept(earlier: Option<String>) -> String {
    let bundle = format!("upload: {}", upload_conflict_text(BUNDLE_OBJECT));
    match earlier {
        Some(e) => format!("{bundle}; {}", e.trim_start_matches("upload: ")),
        None => bundle,
    }
}

/// The turn's `error`: the stop's detail (a stop that is not "reported done"), the upload failure and what the end sequence could
/// not do, on one scrubbed line without the session's secrets; `None` when there is nothing to say.
fn compose_error(
    classified: &Classified,
    upload_error: &Option<String>,
    errors: &[String],
    secrets: &SecretSet,
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if classified.outcome != DirectOutcome::ReportedDone
        && let Some(d) = &classified.detail
    {
        parts.push(d.clone());
    }
    parts.extend(upload_error.clone());
    parts.extend(errors.iter().cloned());
    (!parts.is_empty()).then(|| scrub_detail(&secrets.redact(&join_error_parts(&parts))))
}

/// The parts of a turn's error joined as run-session joins the parts of a detail: one space after a part that ends a
/// sentence (a period, an exclamation mark or a question mark), "; " after any other. A sentence end is never followed by a semicolon.
fn join_error_parts(parts: &[String]) -> String {
    let mut joined = String::new();
    for part in parts {
        if !joined.is_empty() {
            joined.push_str(if joined.ends_with(['.', '!', '?']) {
                " "
            } else {
                "; "
            });
        }
        joined.push_str(part);
    }
    joined
}

fn outcome_word(o: TurnOutcome) -> &'static str {
    match o {
        TurnOutcome::Completed => "completed",
        TurnOutcome::Failed => "failed",
        TurnOutcome::Cancelled => "cancelled",
        TurnOutcome::TimedOut => "timed_out",
    }
}

/// Whether the modules' report step is asked at the end of a run that ended as `outcome`. A run the user cancelled and a run that ran into
/// its deadline are wound up without it: the report can take minutes, and a user who sent `ham cancel` waits for the run to end.
/// Every other end, the engine's own stops included, is asked; a cancel that comes once the step has begun is read by the
/// report module itself, which stops its commands within seconds (issue 1494).
pub fn report_step_applies(outcome: DirectOutcome) -> bool {
    !matches!(
        outcome,
        DirectOutcome::StoppedByUser | DirectOutcome::StoppedTimeout
    )
}

/// The words that begin every line the end sequence writes about [`workspace::reattach_head`].
pub const HEAD_BACK: &str = "direct turn head back on the run's branch: ";

/// The words that begin the line the end sequence writes when the bundle's branch had to be set to the head (issue 1230).
pub const BUNDLE_AT_HEAD: &str = "direct turn bundle at the head: ";

/// Issue 1230: [`workspace::write_bundle_at`] for the end of a run, with one log line when the run's branch did not stand at `head`.
async fn bundle_of_head(
    app: &App,
    wt: &Worktree,
    head: Option<&str>,
    file: &Path,
    agent_data: &Path,
) -> Result<(), workspace::WsError> {
    match workspace::write_bundle_at(wt, head, file, agent_data).await? {
        workspace::BundledHead::OnBranch => {}
        workspace::BundledHead::Moved { from } => app.log.line(&format!(
            "{BUNDLE_AT_HEAD}the run's branch stood at {}; it was moved forward to the head {}",
            from.as_deref().unwrap_or("no commit"),
            head.unwrap_or_default()
        )),
        workspace::BundledHead::Named { kept, why } => app.log.line(&format!(
            "{BUNDLE_AT_HEAD}the run's branch stays at {} in the checkout ({}); the bundle names it at the head {}",
            kept.as_deref().unwrap_or("no commit"),
            scrub_detail(&why),
            head.unwrap_or_default()
        )),
    }
    Ok(())
}

/// Issue 879: [`workspace::reattach_head`] at the end of a run, with one log line when HEAD was elsewhere. A failure is logged and the end
/// sequence goes on as before: the end commit is made on HEAD as it is, and the saved copy holds the tree either way.
async fn reattach_head(log: &dyn LogSink, wt: &Worktree) {
    match workspace::reattach_head(wt).await {
        Ok(workspace::HeadPlace::OnBranch) => {}
        Ok(workspace::HeadPlace::Moved {
            left_on,
            at,
            branch_at,
            carried,
        }) => log.line(&if carried {
            format!(
                "{HEAD_BACK}the engine left {left_on} at {at}, which descends from the run's branch; the branch now stands there"
            )
        } else {
            format!(
                "{HEAD_BACK}the engine left {left_on} at {at}; the branch keeps {branch_at}, and the end commit records the tree the \
                 engine left on top of it"
            )
        }),
        Err(e) => log.line(&format!(
            "{HEAD_BACK}not done: {}; the end commit is made where HEAD stands",
            scrub_detail(&e.to_string())
        )),
    }
}

/// The words that begin every line the end sequence writes about [`workspace::commit_missed_edits`] (issue 1119).
const BY_CONTENT: &str = "direct turn commit by content: ";

/// Issue 1119: [`workspace::commit_missed_edits`] after the turn commit `head`. Returns the head to deliver: the commit of the edits the
/// engine's index did not show when one was made, else `head`. The worker's log names the files committed and the files left; a check
/// that failed keeps `head` and says that the tree was not compared with it.
async fn commit_by_content(p: &EndParts, head: String, except: &BTreeSet<Vec<u8>>) -> String {
    let log = &p.log;
    let state = p.git_state.as_ref();
    match workspace::commit_missed_edits_except(
        &p.wt,
        p.turn,
        &AUTHOR,
        state,
        &p.agent_data,
        except,
    )
    .await
    {
        Ok(found) => {
            if let Some(sha) = &found.commit {
                let n = found.committed.len();
                log.line(&format!(
                    "{BY_CONTENT}{n} {} that the engine's index showed as unchanged committed in {sha}: {}",
                    if n == 1 { "file" } else { "files" },
                    escaped_names(&found.committed)
                ));
            }
            if !found.left.is_empty() {
                log.line(&format!(
                    "{BY_CONTENT}left as the commit holds them: {}",
                    escaped_names(&found.left)
                ));
            }
            found.commit.unwrap_or(head)
        }
        Err(e) => {
            log.line(&format!(
                "{BY_CONTENT}the tree was not compared with the commit {head}: {}",
                scrub_detail(&e.to_string())
            ));
            head
        }
    }
}

/// Issue 1148: the prefix of the worker's log lines about the scan of the end commit.
const LEFT_OUT: &str = "direct turn commit left out: ";
const SCAN_CLEAN: &str = "direct turn commit secret scan: ";
const SCAN_NOT_RUN: &str = "direct turn commit secret scan not run: ";

/// The names of `files` as a log line gives them.
fn escaped_names(files: &[String]) -> String {
    let names: Vec<String> = files.iter().map(|f| f.escape_debug().to_string()).collect();
    names.join(", ")
}

/// Issue 1148: what the scan of the end commit found, on the worker's log: the files it left out with the rules, that it flagged none, or
/// why it did not run. Nothing when the commit staged no untracked file.
fn say_scanned(log: &dyn LogSink, found: &leave_out::Scanned) {
    let files = |n: usize| if n == 1 { "file" } else { "files" };
    match found {
        leave_out::Scanned::Nothing => {}
        leave_out::Scanned::Clean { files: n } => log.line(&format!(
            "{SCAN_CLEAN}{n} untracked {} staged, none flagged",
            files(*n)
        )),
        leave_out::Scanned::LeftOut { files: names, rules } => log.line(&format!(
            "{LEFT_OUT}{} untracked {} the engine never added to git, which the secret scan flags ({}): {}",
            names.len(),
            files(names.len()),
            rules.join(", "),
            escaped_names(names)
        )),
        leave_out::Scanned::NotRun(why) => {
            log.line(&format!("{SCAN_NOT_RUN}{}", scrub_detail(why)));
        }
    }
}

/// Issue 1456: the prefixes of the worker's log lines about `.hamignore` in the end commit.
const HAMIGNORE_LEFT_OUT: &str = "direct turn commit .hamignore: ";
const HAMIGNORE_NOT_APPLIED: &str = "direct turn commit .hamignore not applied: ";

/// Issue 1456: what `.hamignore` did in the end commit, on the worker's log: the files it left out, named by folder where a whole folder
/// was left out, or why it was not applied. Nothing when it matched nothing.
fn say_ignored(log: &dyn LogSink, ignored: &leave_out::Ignored) {
    match ignored {
        leave_out::Ignored::Nothing => {}
        leave_out::Ignored::LeftOut { files, entries } => {
            let n = files.len();
            log.line(&format!(
                "{HAMIGNORE_LEFT_OUT}{n} untracked {} the engine never added to git matched .hamignore and {} left out: {}",
                if n == 1 { "file" } else { "files" },
                if n == 1 { "is" } else { "are" },
                escaped_names(entries)
            ));
        }
        leave_out::Ignored::NotApplied(why) => {
            log.line(&format!("{HAMIGNORE_NOT_APPLIED}{}", scrub_detail(why)));
        }
    }
}

/// Issue 1148: why a session that saves no copies is not scanned: a file left out of its end commit would be kept nowhere.
const NO_COPIES_TO_KEEP: &str = "this session saves no copies, so the commit holds every file";
/// Issue 1148: the prefixes of the worker's log lines when the files left out are committed after all ([`commit_left_out_back`]).
const PUT_BACK: &str = "direct turn commit left out undone: ";
const PUT_BACK_FAILED: &str = "direct turn commit left out not undone: ";

/// Issue 1354: the check hold of the driver, when the request carries `checkWaitS`: the hold the message module shares and the port over
/// the run's work tree. The port is kept in the state, so the end knows the candidate it made.
fn check_wiring(
    session @ Session { app, hook_env, .. }: Session<'_>,
    wt: &Worktree,
    st: &mut State,
) -> Option<driver::CheckWiring> {
    let hold = hook_env.checks.clone().filter(|h| h.asked())?;
    let port = Arc::new(RunCheckPort {
        parts: EndParts::of(session, wt, st),
        hidden: st.hidden.clone(),
        last: Mutex::new(None),
    });
    st.check_port = Some(port.clone());
    Some(driver::CheckWiring {
        hold,
        port,
        margin: app.cfg.direct.input_margin,
    })
}

/// Issue 1354: what the end preparation ([`prepare_end`]) needs: owned, so the check hold's port can make the same candidate.
#[derive(Clone)]
struct EndParts {
    log: Arc<dyn LogSink>,
    gitleaks: Option<PathBuf>,
    scan_budget: Duration,
    wt: Worktree,
    turn: u32,
    git_state: Option<GitState>,
    agent_data: PathBuf,
    copies: Option<Copies>,
    /// Issue 1456: `.hamignore` as the run's base commit holds it, read before the engine started.
    hamignore: Hamignore,
    /// Issue 1456: the records folder the run chose when it started and the run's base, which name the records never left out.
    records_folder: Option<&'static str>,
    base: Option<String>,
}

impl EndParts {
    fn of(
        Session {
            app, req, hook_env, ..
        }: Session<'_>,
        wt: &Worktree,
        st: &State,
    ) -> Self {
        Self {
            log: app.log.clone(),
            gitleaks: app.cfg.direct.gitleaks_bin.clone(),
            scan_budget: app.cfg.direct.final_copy_budget,
            wt: wt.clone(),
            turn: req.turn,
            git_state: st.git_state.clone(),
            agent_data: hook_env.agent_data.clone(),
            copies: st.copies.clone(),
            hamignore: st.hamignore.clone(),
            records_folder: st.records_folder,
            base: st.base.clone(),
        }
    }
}

/// Issue 1354: what [`prepare_end`] made.
struct Prepared {
    head: Option<String>,
    scanned: leave_out::Scanned,
    final_copy_tried: bool,
    final_copy_said: Option<String>,
    errors: Vec<String>,
    no_git: Option<git_settings::NotPutBack>,
    /// Issue 1456: what `.hamignore` left out of the files in `scanned`.
    matched_out: leave_out::Ignored,
}

/// The end preparation, one function for the end of the run and the check hold (issue 1354): the end commit with its scan (issue 1148),
/// the content commit (issue 1119), and the copy of the end with its head. HEAD is back on the run's branch before, as
/// the caller put it. An unchanged tree makes no commit, so a second call on the candidate gives the same head.
async fn prepare_end(p: &EndParts) -> Prepared {
    let mut out = Prepared {
        head: None,
        scanned: leave_out::Scanned::Nothing,
        final_copy_tried: false,
        final_copy_said: None,
        errors: Vec::new(),
        no_git: None,
        matched_out: leave_out::Ignored::Nothing,
    };
    // Issue 1148: the end commit scans the untracked files it is about to add with the delivery's scanner and leaves out each one the
    // scan flags; the file stays in the tree and in the copy of the end. The scan may take as long as the copy of the end may take
    // (`final_copy_budget`): both run in the reserve a session keeps after its prompt deadline, so a session that stopped on its
    // deadline or hands the run over is scanned too. A session that saves no copies is not scanned: a file left out would be kept nowhere.
    let scan = match (&p.gitleaks, &p.copies) {
        (Some(bin), Some(_)) => Some(leave_out::Scan {
            gitleaks: bin.clone(),
            scratch: p.agent_data.clone(),
            limit: p.scan_budget,
        }),
        (Some(_), None) => {
            p.log.line(&format!("{SCAN_NOT_RUN}{NO_COPIES_TO_KEEP}"));
            None
        }
        (None, _) => None,
    };
    // Issue 1456: the untracked files that match `.hamignore` at the run's base are left out too, with or without a scanner; only a
    // session that saves copies leaves them out, because a file left out would otherwise be kept nowhere. The records the run chose
    // when it started are never left out.
    let records_now = match (p.records_folder, p.base.as_deref()) {
        (Some(f), Some(base)) => records_at_start(&p.wt, base, f).await,
        _ => None,
    }
    .unwrap_or_else(|| {
        records::Records::from_committed(p.records_folder.unwrap_or(records::DEFAULT_BASE), None)
    });
    let ignore = match (&p.hamignore, &p.copies) {
        (Hamignore::File(bytes), Some(_)) => Some(leave_out::CommitIgnore {
            patterns: bytes,
            scratch: &p.agent_data,
            records: &records_now,
        }),
        (Hamignore::File(_), None) => {
            p.log
                .line(&format!("{HAMIGNORE_NOT_APPLIED}{NO_COPIES_TO_KEEP}"));
            None
        }
        (Hamignore::NotApplied(why), _) => {
            p.log
                .line(&format!("{HAMIGNORE_NOT_APPLIED}{}", scrub_detail(why)));
            None
        }
        (Hamignore::Absent, _) => None,
    };
    // Issue 1354: no look of the copy task runs git beside the commits. At the end the task is stopped and the lock is free; during the
    // check hold the task still runs, and the next look waits for the candidate.
    let looks = match &p.copies {
        Some(c) => Some(c.snapshotter.lock().await),
        None => None,
    };
    let (scan, ignore) = (scan.as_ref(), ignore.as_ref());
    let committed = match &p.git_state {
        Some(state) => {
            workspace::commit_turn_verified_ignoring(&p.wt, p.turn, &AUTHOR, state, scan, ignore)
                .await
        }
        None => workspace::commit_turn_as_ignoring(&p.wt, p.turn, &AUTHOR, scan, ignore).await,
    };
    let committed = committed.map(|(sha, found, ignored)| {
        say_ignored(p.log.as_ref(), &ignored);
        say_scanned(p.log.as_ref(), &found);
        out.scanned = leave_out::left_out_of(&found, &ignored);
        out.matched_out = ignored;
        sha
    });
    // Issue 1119: a file whose edit the engine's index did not show is committed in a commit of its own, before the copy of the end
    // and the bundle read the head.
    out.head = match committed {
        Ok(sha) => Some(commit_by_content(p, sha, &left_out_names(&out.scanned)).await),
        Err(e) => {
            out.errors.push(format!("commit: {e}"));
            if matches!(e, workspace::WsError::Untrusted(_)) {
                out.no_git = Some(git_settings::NotPutBack::Other(e));
            }
            None
        }
    };
    drop(looks);
    // The copy of the end, before the session's own bundle is written and before anything that can refuse a delivery. Without a
    // head (the commit failed) it is the tree as it is.
    if let Some(copies) = &p.copies {
        // Issue 1148: files the end commit left out are in the copy of the end, on top of the head.
        out.final_copy_said = if matches!(out.scanned, leave_out::Scanned::LeftOut { .. }) {
            copies.save_final_whole(out.head.as_deref()).await
        } else {
            copies.save_final(out.head.as_deref()).await
        };
        out.final_copy_tried = true;
    }
    out
}

/// Issue 1354: the port of the check hold over the run's work tree. It makes the candidate with the end preparation: the hidden paths
/// are put back first, so the commit holds what the end's commit would hold, and set aside again after, while the engine may work on.
/// The git settings are not put back here: the end sequence alone does that, and the commit checks them as it does at the end
/// (`GitState::verify`), so a repository whose settings the engine changed makes no candidate.
struct RunCheckPort {
    parts: EndParts,
    hidden: Arc<Mutex<Option<Hidden>>>,
    /// The candidate of the newest hold and the head the engine left before it.
    last: Mutex<Option<(String, Option<String>)>>,
}

impl RunCheckPort {
    /// The newest candidate and the head the engine left before the hold committed it.
    fn last(&self) -> Option<(String, Option<String>)> {
        locked(&self.last).clone()
    }

    async fn candidate(&self) -> Result<crate::direct::check_hold::Candidate, String> {
        let wt = &self.parts.wt;
        let names = {
            let mut hidden = locked(&self.hidden);
            let names = hidden.as_ref().map(Hidden::names);
            if let Some(hidden) = hidden.take() {
                workspace::restore_hidden(wt, hidden).map_err(named("restore hidden paths"))?;
            }
            names
        };
        reattach_head(self.parts.log.as_ref(), wt).await;
        let engine_head = workspace::head(wt).await.ok();
        let prepared = prepare_end(&self.parts).await;
        if let Some(names) = names {
            let again = workspace::hide_paths(wt, &names).map_err(named("hide paths again"))?;
            *locked(&self.hidden) = Some(again);
        }
        if let Some(e) = prepared.errors.first() {
            return Err(e.clone());
        }
        if let Some(e) = prepared.final_copy_said {
            return Err(e);
        }
        let head = prepared.head.ok_or("no head")?;
        *locked(&self.last) = Some((head.clone(), engine_head));
        let copy = self.parts.copies.as_ref().map_or(0, Copies::newest_count);
        let left_out = left_out_files(&prepared.scanned).len();
        Ok(crate::direct::check_hold::Candidate {
            head,
            copy,
            left_out: u32::try_from(left_out).unwrap_or(u32::MAX),
        })
    }
}

impl crate::direct::check_hold::CheckPort for RunCheckPort {
    fn prepare(&self) -> BoxFuture<'_, Result<crate::direct::check_hold::Candidate, String>> {
        Box::pin(self.candidate())
    }
}

/// Issue 1148: when the first try of the copy of the end, which should hold the files the end commit left out, was not saved, they are
/// committed after all (`git add -A` with no scan, as before the scan existed), so no file of the run is kept nowhere; the delivery judges
/// them as before. Returns the new head; `None` when nothing was left out, or when that commit failed (logged: the files stay out, and the
/// copy of the end is tried again after the bundle).
async fn commit_left_out_back(
    p: &EndParts,
    found: &leave_out::Scanned,
    ignored: &leave_out::Ignored,
) -> Option<String> {
    let leave_out::Scanned::LeftOut { files, .. } = found else {
        return None;
    };
    let (matched, entries): (usize, &[String]) = match ignored {
        leave_out::Ignored::LeftOut { files, entries } => (files.len(), entries),
        _ => (0, &[]),
    };
    let committed = match &p.git_state {
        Some(state) => {
            workspace::commit_turn_verified_scanned(&p.wt, p.turn, &AUTHOR, state, None).await
        }
        None => workspace::commit_turn_as_scanned(&p.wt, p.turn, &AUTHOR, None).await,
    };
    match committed {
        Ok((sha, _)) => {
            let n = files.len();
            let names = put_back_names(files, entries);
            let file_s = if n == 1 { "file" } else { "files" };
            let is = if n == 1 { "is" } else { "are" };
            if matched == 0 {
                p.log.line(&format!(
                    "{PUT_BACK}the copy of the end was not saved, so {n} {file_s} the secret scan flags {is} committed after all: {names}"
                ));
            } else {
                // Issue 1456: files that matched `.hamignore` are among them.
                let flagged = n.saturating_sub(matched);
                let also = if flagged == 0 {
                    String::new()
                } else {
                    format!(", {flagged} the secret scan flags")
                };
                p.log.line(&format!(
                    "{PUT_BACK}the copy of the end was not saved, so {n} {file_s} left out ({matched} matched .hamignore{also}) {is} committed after all: {names}"
                ));
            }
            Some(sha)
        }
        Err(e) => {
            p.log.line(&format!(
                "{PUT_BACK_FAILED}{}",
                scrub_detail(&e.to_string())
            ));
            None
        }
    }
}

/// Issues 1148 and 1456: the names the line of [`commit_left_out_back`] gives for the files left out (`files`, in git's order), each
/// escaped and joined with ", ". When they all fit the length rule of the issue 1148 record (`MAX_OBSERVATION_CHARS`, 300 characters),
/// each file is named as before. Otherwise (the review of issue 1456: thousands of scratch files) the files `.hamignore` matched are named by
/// the entries of its log line (`matched_entries`: a folder `name/` when every untracked file under it was left out), each other file by
/// its name, in git's order; the names are cut after the last one that fits those 300 characters and end with ` and <k> more entries`, or
/// with ` and <k> more` when no `.hamignore` entry is among them and k counts files. A first name longer than the rule alone is cut and
/// ends with `...`.
pub fn put_back_names(files: &[String], matched_entries: &[String]) -> String {
    use harness_protocol::direct::MAX_OBSERVATION_CHARS;
    let all = escaped_names(files);
    if all.chars().count() <= MAX_OBSERVATION_CHARS {
        return all;
    }
    // One look-up per `/` prefix of a name, so thousands of files and entries cost time in their number, not in its square.
    let entries: std::collections::HashSet<&str> =
        matched_entries.iter().map(String::as_str).collect();
    let covered = |f: &String| {
        entries.contains(f.as_str())
            || f.match_indices('/')
                .any(|(i, _)| entries.contains(&f[..=i]))
    };
    let mut items: Vec<&String> = matched_entries
        .iter()
        .chain(files.iter().filter(|f| !covered(f)))
        .collect();
    items.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    let mut shown = String::new();
    let mut count = 0;
    for item in &items {
        let name = item.escape_debug().to_string();
        let sep = if count == 0 { "" } else { ", " };
        if shown.chars().count() + sep.len() + name.chars().count() > MAX_OBSERVATION_CHARS {
            if count == 0 {
                let cut: String = name
                    .chars()
                    .take(MAX_OBSERVATION_CHARS.saturating_sub(3))
                    .collect();
                shown = format!("{cut}...");
                count = 1;
            }
            break;
        }
        shown.push_str(sep);
        shown.push_str(&name);
        count += 1;
    }
    let rest = items.len() - count;
    if rest > 0 {
        // The rest counts entries when the names hold the entries of the `.hamignore` line (a folder is one entry), else files.
        let what = if matched_entries.is_empty() {
            ""
        } else {
            " entries"
        };
        shown.push_str(&format!(" and {rest} more{what}"));
    }
    shown
}

/// The mode, the kind and the blob that `git ls-tree -z` lists for `path`, as one text; `None` when it lists no such entry.
fn listed_entry(listing: &[u8], path: &str) -> Option<String> {
    listing
        .split(|b| *b == 0)
        .filter_map(|e| std::str::from_utf8(e).ok())
        .find_map(|e| {
            let (meta, name) = e.split_once('\t')?;
            (name == path).then(|| meta.to_string())
        })
}

/// Issue 1174: the records of the run as they were when it started: the locator of `folder` (the folder the run chose) read from the run's
/// base commit, never from the work tree the engine may have changed. `None` when the commit cannot be read: the count is then left out.
async fn records_at_start(wt: &Worktree, base: &str, folder: &str) -> Option<records::Records> {
    let path = format!("{folder}/records");
    let listing = dox::git_bytes(&wt.repo, &["ls-tree", "-z", base, "--", &path])
        .await
        .ok()?;
    let Some(meta) = listed_entry(&listing, &path) else {
        return Some(records::Records::from_committed(folder, None));
    };
    let mut parts = meta.split(' ');
    let (Some(mode), Some(kind), Some(blob)) = (parts.next(), parts.next(), parts.next()) else {
        return None;
    };
    if kind != "blob" || !matches!(mode, "100644" | "100755") {
        return Some(records::Records::from_committed(folder, None));
    }
    let size = dox::git_text(&wt.repo, &["cat-file", "-s", blob], &[], None)
        .await
        .ok()?;
    if !size
        .parse::<usize>()
        .is_ok_and(|n| n <= records::Records::MAX_BYTES)
    {
        return Some(records::Records::too_long_locator());
    }
    let bytes = dox::git_bytes(&wt.repo, &["cat-file", "blob", blob])
        .await
        .ok()?;
    Some(records::Records::from_committed(folder, Some(&bytes)))
}

/// Issue 1456: `.hamignore` at the run's base commit.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Hamignore {
    /// The base holds no entry at that path: nothing changes.
    #[default]
    Absent,
    /// The bytes of the regular file.
    File(Vec<u8>),
    /// The base holds something else there, or it could not be read: the file is not applied, and the end sequence logs why.
    NotApplied(String),
}

/// Issue 1456: reads `.hamignore` from the run's base commit `base`, the way [`records_at_start`] reads the locator: `git ls-tree` of the
/// path, then the blob of a regular file (`100644`, `100755`). A link, a folder or a submodule's commit there is not applied. A test hook
/// too: a test reads each case of a base it made.
pub async fn hamignore_at_start(wt: &Worktree, base: &str) -> Hamignore {
    let path = leave_out::HAMIGNORE;
    let listing = match dox::git_bytes(&wt.repo, &["ls-tree", "-z", base, "--", path]).await {
        Ok(l) => l,
        Err(e) => {
            return Hamignore::NotApplied(format!(
                "the base commit could not be read: {}",
                scrub_detail(&e.to_string())
            ));
        }
    };
    let Some(meta) = listed_entry(&listing, path) else {
        return Hamignore::Absent;
    };
    let mut parts = meta.split(' ');
    let (Some(mode), Some(kind), Some(blob)) = (parts.next(), parts.next(), parts.next()) else {
        return Hamignore::NotApplied(format!(
            "the base commit lists {path} in a form that is not read"
        ));
    };
    match (mode, kind) {
        ("100644" | "100755", "blob") => {}
        ("120000", _) => {
            return Hamignore::NotApplied(format!(
                "the base commit holds {path} as a symbolic link, not as a file"
            ));
        }
        ("040000", _) => {
            return Hamignore::NotApplied(format!(
                "the base commit holds {path} as a folder, not as a file"
            ));
        }
        ("160000", _) => {
            return Hamignore::NotApplied(format!(
                "the base commit holds {path} as a submodule's commit, not as a file"
            ));
        }
        _ => {
            return Hamignore::NotApplied(format!(
                "the base commit holds {path} with mode {mode}, not as a file"
            ));
        }
    }
    match dox::git_bytes(&wt.repo, &["cat-file", "blob", blob]).await {
        Ok(bytes) => Hamignore::File(bytes),
        Err(e) => Hamignore::NotApplied(format!(
            "the file could not be read from the base commit: {}",
            scrub_detail(&e.to_string())
        )),
    }
}

/// Issue 1174: whether the run still ends with the stop a module voted (`hook_stop`): the outcome and the telemetry outcome are those of
/// `classify::stopped_by_module`. Every end the sequence puts in its place (an upload conflict, a repository agentd runs no git in) is
/// `failed`. `false` without such a stop.
fn ends_as_hook_stop(hook_stop: Option<&str>, classified: &Classified) -> bool {
    let Some(words) = hook_stop else {
        return false;
    };
    let module = classify::stopped_by_module(words);
    classified.outcome == module.outcome && classified.turn_outcome == module.turn_outcome
}

/// The untracked files the end commit left out.
fn left_out_files(found: &leave_out::Scanned) -> &[String] {
    match found {
        leave_out::Scanned::LeftOut { files, .. } => files,
        _ => &[],
    }
}

/// Issue 1148: the names the end commit left out, as the reading by content compares them.
fn left_out_names(found: &leave_out::Scanned) -> BTreeSet<Vec<u8>> {
    let files = left_out_files(found).iter();
    files.map(|f| f.as_bytes().to_vec()).collect()
}

/// Issue 1148: the summary's record of the files the end commit left out ([`DirectLeftOut`]): their count, the first name escaped and cut to
/// the length of an observation, the rules that fit that length, and whether the copy of the end was saved. `None` when none was left out.
pub fn left_out_record(found: &leave_out::Scanned, copied: bool) -> Option<DirectLeftOut> {
    use harness_protocol::direct::MAX_OBSERVATION_CHARS;
    let leave_out::Scanned::LeftOut { files, rules } = found else {
        return None;
    };
    let first: String = files
        .first()?
        .escape_debug()
        .to_string()
        .chars()
        .take(MAX_OBSERVATION_CHARS)
        .collect();
    let mut kept: Vec<String> = Vec::new();
    // Issue 1456: the room of `commit-ignore` is taken first, so the rule id of files that matched `.hamignore` is never cut; the scanner's
    // rules fill the rest while they fit, and the list is sorted again. A record without it is cut as before.
    let ignored = rules.iter().any(|r| r == leave_out::COMMIT_IGNORE);
    if ignored {
        kept.push(leave_out::COMMIT_IGNORE.to_string());
    }
    for r in rules
        .iter()
        .filter(|r| !ignored || *r != leave_out::COMMIT_IGNORE)
    {
        kept.push(r.clone());
        if kept.join(", ").chars().count() > MAX_OBSERVATION_CHARS {
            kept.pop();
            break;
        }
    }
    kept.sort();
    let record = DirectLeftOut {
        files: u32::try_from(files.len()).unwrap_or(u32::MAX),
        first,
        rules: kept,
        copied,
    };
    record.is_valid().then_some(record)
}

/// A file of the end of the session in agentd's own data directory.
fn end_file(agent_data: &Path, name: &str) -> PathBuf {
    agent_data
        .join("turns")
        .join(DIRECT_TURN.to_string())
        .join(name)
}

/// What `read` finds in the run's records in the work tree the engine left; `None` for a session without a checkout.
async fn read_records<T: Send + 'static>(
    wt: Option<&Worktree>,
    chosen: Option<&'static str>,
    read: fn(&Path, &records::Records) -> Option<T>,
) -> Option<T> {
    let repo = wt?.repo.clone();
    tokio::task::spawn_blocking(move || {
        // The records the run chose when it started (COMPAT-CAH-DATA); a run that stopped before the choice reads the tree as it is.
        let records = match chosen {
            Some(folder) => records::Records::read_in(&repo, folder),
            None => records::Records::read(&repo),
        };
        read(&repo, &records)
    })
    .await
    .ok()?
}

/// The end sequence and the result.
async fn finish(
    session @ Session {
        app,
        req,
        hooks,
        hook_env,
    }: Session<'_>,
    mut st: State,
    mut end: DriverEnd,
    sink: &Arc<HttpEventSink>,
    flusher: crate::events::Flusher,
    received: Instant,
    started_unix: i64,
) -> InvocationResponse {
    let run = req.run_id.as_str();
    // Nothing the engine said may carry the session's secrets out: the invocation's and every one a refresh minted since (the set the
    // credential store grew for the whole run), read at each redaction.
    let HookEnv { rec, secrets, .. } = hook_env;
    let mut classified = end::classify_end(&mut end, st.exit_note.as_deref(), run, secrets);
    let mut errors: Vec<String> = Vec::new();
    // The engine is gone and nothing writes the tree any more: the modules stop what ran for it, whatever the ending was.
    hooks.shutdown(hook_env, &classified).await;

    // 2. hidden paths and git settings back
    // A repository whose settings could not be put back (or whose `.git` is not its own directory any more) gets no git call of agentd's: the
    // engine's settings could name a program, and it would start in agentd's `git add` with agentd's rights.
    let mut no_git: Option<git_settings::NotPutBack> = None;
    // The copy of the end was stored before a wait on the storage.
    let mut early_copy_stored = false;
    if let Some(wt) = &st.wt {
        let taken = locked(&st.hidden).take();
        if let Some(h) = taken
            && let Err(e) = workspace::restore_hidden(wt, h)
        {
            errors.push(format!("restore hidden paths: {e}"));
        }
        let (calls, repeat) = end::settings_writes(app, st.storage.as_ref());
        // Root invariant 9: a refused write is repeated for minutes, and the session can end in that wait. The copy of the end
        // is saved before it, as the tree is: no git call reads the engine's repository for that copy. When the write works in the end,
        // the commit step (`deliver_work`) saves the copy of the end again, with the head.
        if let Some(g) = &st.git_state
            && let Err(e) = git_settings::put_back(
                g,
                wt,
                calls,
                repeat,
                &app.log,
                st.storage.as_ref(),
                async || {
                    if let Some(copies) = &st.copies {
                        early_copy_stored = end::copy_before_wait(app, copies).await;
                    }
                },
            )
            .await
        {
            errors.push(format!("{SETTINGS_NOT_BACK}{e}"));
            no_git = Some(e);
        }
    }

    // The one take of the end sequence; an upload asks again only after a refresh that may be answered a moment later.
    let mut end_creds = EndCreds::take(app, req).await;
    let (git, mut done) = deliver_work(
        session,
        &mut st,
        &mut end,
        &mut end_creds,
        early_copy_stored,
        &mut no_git,
        &mut errors,
    )
    .await;
    classified = settle_label(
        classified,
        done.tree_files,
        no_git.as_ref(),
        done.conflict,
        run,
        &mut errors,
    );
    let (observations, self_check_not_run) =
        end::facts_of_records(session, st.wt.as_ref(), st.records_folder, &classified).await;

    // The package proxy's counters are read now; the proxy and the container runtime go on running until the report step below is over.
    let packages = st
        .proxy
        .as_ref()
        .map_or_else(DirectPackages::default, |p| p.stats());
    // 5. summary.json
    let stop_reason = classify::stop_reason(&end.raw);
    let mut summary = end::summary(
        session,
        &st,
        &end,
        &classified,
        &git,
        packages,
        observations,
        compose_error(&classified, &done.upload_error, &errors, secrets),
        started_unix,
        received,
    );
    // The flow the run declared: a fact read from the commits, never a part of the classification.
    summary.flow = done.flow;
    // Issue 1148: the files the end commit left out, a fact the harness recorded; run-session names them in `run.completed`.
    summary.left_out = done.left_out.take();
    // Issue 1240: the self-check did not run before the time limit; run-session names it in `run.completed`.
    summary.self_check_not_run = self_check_not_run;
    // The modules add their members to the summary; it is checked and written after.
    hooks
        .summary(hook_env, &classified, &mut summary, done.work_files)
        .await;
    // Issue 1174: the goal loop's stop holds only while the run still ends with the module's own stop. An end the sequence put in its
    // place (an object of the end of the run that another writer had stored first) is the end the summary names, and no goal stop.
    if !ends_as_hook_stop(end.hook_stop.as_deref(), &classified) {
        summary.goal_stop = None;
    }
    summary::fit_summary(&mut summary);
    if let Err(e) = summary.validate() {
        app.log.line(&format!("direct turn summary invalid: {e}"));
    }
    done.pins.summary = end::store_summary(
        session,
        &mut end_creds,
        &mut summary,
        &mut classified,
        &mut done.conflict,
        &mut done.upload_error,
        &errors,
    )
    .await;

    let ends_first = end::turn_ends_first(
        session,
        classified.outcome,
        Work::of(&git, &done).as_ref(),
        &done.pins,
        time_left(req, received),
    )
    .await;
    let mut owed = false;
    if !ends_first {
        let reported = report_and_stop(session, &mut st, &classified, &git, &done, received, false);
        let reported = reported.await;
        owed = reported.owed;
        done.pins.test_report = reported.pin;
        if let Some(object) = reported.conflict {
            // The report module already recorded the one conflict event. Make the refused create-only write the hard final result,
            // without rewriting the summary that was made durable before the report step. The classification detail is the final
            // error's single source for this conflict; bundle and summary upload errors keep their existing composition.
            classified = classify::upload_conflict(object);
        }
    }

    // 6. turn.ended, then the final flush
    record_started(rec, req, &mut st);
    let end_label = end::record_ended(
        session,
        &classified,
        stop_reason.as_deref(),
        git.head_sha.as_deref(),
    );
    // An answer that reached the run after its last stop is told that the run is over, in the events of this final flush.
    if let Some(late) = end.late_answers.as_mut() {
        late.drain();
    }
    // Issue 1527: with the report still to run, the flusher goes on with the heartbeats and the report's events.
    let reporting = if ends_first {
        flusher.flush().await;
        Some(flusher)
    } else {
        flusher.stop().await;
        note_cancel_read(session);
        None
    };
    // Issue 1335: the turn's use is final: the live usage source goes with the turn.
    rec.stop_live_usage();
    app.log.line(&format!(
        "direct turn ended: run={run} outcome={} label={:?}",
        classified.outcome.as_str(),
        end_label
    ));

    // 7. turn-complete (its error also names a summary upload that failed)
    let resp = end::response(
        req,
        &st,
        &end,
        &classified,
        stop_reason,
        &git,
        compose_error(&classified, &done.upload_error, &errors, secrets),
    );
    let pins = std::mem::take(&mut done.pins);
    let complete = end::turn_complete(session, &resp, &classified, owed, pins, ends_first).await;
    let told = end::tell(app, "turn-complete", || sink.turn_complete(&complete)).await;
    if let Some(flusher) = reporting {
        let reported = report_and_stop(session, &mut st, &classified, &git, &done, received, true);
        let reported = reported.await;
        if let Some(late) = end.late_answers.as_mut() {
            late.drain();
        }
        flusher.stop().await;
        note_cancel_read(session);
        if !told {
            end::tell(app, "turn-complete", || sink.turn_complete(&complete)).await;
        }
        // The label was said: a foreign object that came since drops the report and changes nothing else.
        let word = ReportCompleteRequest {
            run_id: req.run_id.clone(),
            agent_id: DIRECT_AGENT_ID.to_string(),
            turn: req.turn,
            report: reported.pin.filter(|_| reported.conflict.is_none()),
        };
        end::tell(app, "report-complete", || sink.report_complete(&word)).await;
    }

    // 8. result.json, by rename
    let path = turn_result_path(&app.cfg.data_root, run, DIRECT_AGENT_ID, req.turn);
    if let Err(e) = write_result(&path, &resp) {
        app.log
            .line(&format!("direct turn result not written: {e}"));
    }
    hooks.event(&Event::RunEnded);
    resp
}

/// What the end of a session made of its work.
#[derive(Default)]
struct Delivered {
    /// The flow the run declared; `None` when the checkout cannot be read (untrusted), as the summary leaves the member out.
    flow: Option<DirectFlow>,
    /// The changed files, measured against a head the commit step produced.
    tree_files: Option<u32>,
    /// Issue 1174: the delivered files outside the harness's own records, for the summary's `goalStop`.
    work_files: Option<u32>,
    left_out: Option<DirectLeftOut>,
    /// What S3 answered to agentd's own write of each end-of-run object (the SHA-256 of the bytes and the version id). They go to the
    /// service in `turn-complete`, which the engine cannot send, so delivery reads exactly these versions and not whatever is at the key later.
    pins: OutputPins,
    /// The bundle of the end as a file. Issue 1406: when the root volume refused it, it is in the run's own folder on the checkout's mount, and
    /// removed once the end no longer reads it (after the report step).
    bundle_file: Option<PathBuf>,
    /// The end-of-run object that another writer had stored first.
    conflict: Option<&'static str>,
    upload_error: Option<String>,
}

/// Steps 3 and 4 of the end: commits what the tree holds, bundles it, uploads it, and saves the copy of the end.
async fn deliver_work(
    session @ Session { app, hook_env, .. }: Session<'_>,
    st: &mut State,
    end: &mut DriverEnd,
    end_creds: &mut EndCreds<'_>,
    early_copy_stored: bool,
    no_git: &mut Option<git_settings::NotPutBack>,
    errors: &mut Vec<String>,
) -> (DirectGit, Delivered) {
    let mut git = DirectGit {
        base_sha: st.base.clone(),
        run_base_sha: st.run_base.clone(),
        head_sha: None,
        committed_by_harness: false,
        files_changed: 0,
        bundle_uri: None,
        bundle_bytes: None,
    };
    let mut out = Delivered::default();
    // Whether the copy of the end was tried in the commit step below.
    let mut final_copy_tried = false;
    // Issue 1148: what the scan of the end commit found, and whether the copy of the end was saved after it (it then holds what was left out).
    let mut scanned = leave_out::Scanned::Nothing;
    let mut end_copy_saved = false;
    if let Some(wt) = st.wt.as_ref().filter(|_| no_git.is_none()) {
        // Issue 879: HEAD back on the run's branch before anything reads it, so the end commit lands on the branch the bundle holds.
        // Issue 1354: the end preparation is one function, which the check hold calls first: the candidate the hold named is what the end
        // delivers, and an unchanged tree makes no second commit (the end commit of an unchanged tree makes none).
        reattach_head(app.log.as_ref(), wt).await;
        // Read before the harness makes its own commit below: `before` is the commit the engine left last, the newest of the run's own.
        // Issue 1354: when HEAD is still the candidate the check hold committed, the commit the engine left last is the one the hold read.
        let before = workspace::head(wt).await.ok();
        let before = match st.check_port.as_ref().and_then(|p| p.last()) {
            Some((candidate, engine_head)) if before.as_deref() == Some(candidate.as_str()) => {
                engine_head
            }
            _ => before,
        };
        out.flow =
            Some(flow::of_run(wt, before.as_deref(), st.base.as_deref(), &end.raw.message).await);
        let parts = EndParts::of(session, wt, st);
        let prepared = prepare_end(&parts).await;
        if prepared.no_git.is_some() {
            *no_git = prepared.no_git;
        }
        errors.extend(prepared.errors);
        let final_copy_at = errors.len();
        scanned = prepared.scanned;
        // Issue 1456: what `.hamignore` left out of the files in `scanned`, which a commit of them after all names.
        let matched_out = prepared.matched_out;
        let mut head = prepared.head;
        let final_copy_said = prepared.final_copy_said;
        final_copy_tried = prepared.final_copy_tried;
        end_copy_saved = final_copy_said.is_none() && final_copy_tried;
        // Issue 1148: a copy of the end that was not saved would leave the files the end commit left out kept nowhere (the work tree ends
        // with the session): they are committed after all, before the bundle, and the delivery judges them as before.
        if final_copy_said.is_some()
            && let Some(sha) = commit_left_out_back(&parts, &scanned, &matched_out).await
        {
            head = Some(sha);
            scanned = leave_out::Scanned::Nothing;
        }
        let final_head = head.clone();
        git.committed_by_harness = head.is_some() && head != before;
        if let Some(base) = &st.base
            && let Ok(set) = workspace::changed_between(wt, base).await
        {
            let set = delivered_too(wt, set, st.starter.as_ref()).await;
            git.files_changed = u32::try_from(set.len()).unwrap_or(u32::MAX);
            // Measured only against a head the commit step produced: after a failed commit HEAD can lag the tree, and a count of
            // zero would then name a stop by a fact that is not true.
            if head.is_some() {
                out.tree_files = Some(git.files_changed);
                out.work_files = end::count_work(wt, base, st.records_folder, set, &scanned).await;
            }
        }
        // The paths outside `.ham/` that differ between the head when the review round began and the delivered head, which the pull request
        // and EVIDENCE.md name: only for a round that ran and changed the work tree, and only against a head the commit step produced. A
        // comparison that fails leaves the record without them, never with a count of zero.
        // Issue 1321: the card's line about the goal checks of the delivered head waits for the bundle. `record_delivered` fills the
        // count only into a record that has none (`review::wants_delivered`), so a filled count here is this call's.
        if let Some(rv) = end.review.as_mut() {
            review::record_delivered(rv, wt, head.is_some()).await;
        }
        // Issue 1230: the bundle's run's branch is at the head the summary names, also when HEAD could not be put back on the branch above.
        // An end-of-run object that was in the bucket before agentd's create-only write (S3's 412, or a retry's HEAD showing another writer's
        // checksum): the run ends as a conflict, named by the object. agentd records it, then writes its own object over the foreign one; if
        // that fails the final error says so (not_replaced_text).
        end::deliver_bundle(session, wt, head, end_creds, &mut git, &mut out, errors).await;
        // Issue 1321: the card's line about the goal checks of the delivered head, once (the end sequence runs once), and only when the
        // bundle of that head is stored. A head that is delivered from a snapshot has no such line in EVIDENCE.md or the pull request header
        // (run-session's `review_line` is `None` for it), so the card gets none either.
        if git.bundle_uri.is_some()
            && let Some(payload) = end.review.as_ref().and_then(review::delivered_event)
        {
            hook_env.rec.record(EventType::TurnProgress, payload);
        }
        // The first try of the copy of the end was not stored. When the session's own bundle went up after it the bucket answers,
        // so the copy is tried once more; without that sign nothing more is tried and the end sequence goes on. Either way the run is
        // told when its end state has no copy.
        if let (Some(copies), Some(first)) = (&st.copies, final_copy_said) {
            let whole = matches!(scanned, leave_out::Scanned::LeftOut { .. });
            let said = if git.bundle_uri.is_some() {
                copies
                    .save_final_again(final_head.as_deref(), &first, whole)
                    .await
            } else {
                copies.end_copy_not_saved();
                Some(first)
            };
            match said {
                Some(e) => errors.insert(final_copy_at.min(errors.len()), e),
                None => end_copy_saved = true,
            }
        }
    }
    out.left_out = left_out_record(&scanned, end_copy_saved);

    // A checkout agentd runs no git in still has its end state copied: the tree as it is, hashed in agentd's own repository, which
    // has its own configuration and reads nothing but files from the checkout. When the engine removed or replaced `.git` the copy holds
    // the whole tree, without the history it can no longer read. No session bundle follows it, so there is one try.
    // When that copy was stored before the wait on the storage, it holds this tree: nothing has written it since.
    if !final_copy_tried
        && !early_copy_stored
        && let Some(copies) = &st.copies
        && let Some(e) = copies.save_final(None).await
    {
        copies.end_copy_not_saved();
        errors.push(e);
    }
    // A session that could not make the private repository saved no copy at all: the end of the turn says so.
    if st.copies.is_none()
        && let Some(e) = &st.copies_error
    {
        errors.push(format!("final copy: {}", upload_detail(e)));
    }
    (git, out)
}

/// The label of the session once its work is delivered or not.
fn settle_label(
    mut classified: Classified,
    tree_files: Option<u32>,
    no_git: Option<&git_settings::NotPutBack>,
    conflict: Option<&'static str>,
    run: &str,
    errors: &mut [String],
) -> Classified {
    // Row 16: the engine's end_turn with a message is "reported done" only when the delivered tree differs from the base.
    classified = refine(
        classified,
        TreeFacts {
            files_changed: tree_files,
        },
    );
    // A repository agentd would not run git in: a done the harness cannot deliver is not one it claims. Any other end keeps its label, and the
    // error text carries the reason (the same rule as a summary that cannot be written).
    if let Some(why) = no_git {
        if classified.outcome == DirectOutcome::ReportedDone {
            classified = classify::no_git(why, run);
        } else if matches!(
            why,
            git_settings::NotPutBack::Refused { .. } | git_settings::NotPutBack::NoAnswer { .. }
        ) && let Some(said) = errors.iter_mut().find(|e| e.starts_with(SETTINGS_NOT_BACK))
        {
            // The engine's label stays, so the harness's detail with the command of the newest copy is not said. The error
            // names the command itself, once.
            *said = format!(
                "{said}; ham pull {run} --snapshot downloads the newest copy, if one was saved"
            );
        }
    }
    // A bundle that was there before agentd's write: the run ends on row 14 with the harness's sentence naming the object, whatever
    // the engine's last prompt said; the summary carries it.
    if let Some(object) = conflict {
        classified = classify::upload_conflict(object);
    }
    classified
}

/// The stored work a report is made of.
struct Work<'a> {
    head: &'a str,
    uri: &'a str,
    bundle: &'a Path,
}

impl<'a> Work<'a> {
    /// `None` without a delivered head, and after a conflict: the run already ends `stopped_other` and a failed replacement may have left a
    /// foreign bundle or summary under the key.
    fn of(git: &'a DirectGit, done: &'a Delivered) -> Option<Self> {
        done.conflict.is_none().then_some(())?;
        Some(Self {
            head: git.head_sha.as_deref()?,
            uri: git.bundle_uri.as_deref()?,
            bundle: done.bundle_file.as_deref()?,
        })
    }
}

/// What is left before the session's deadline.
fn time_left(req: &DirectInvocationRequest, received: Instant) -> Duration {
    Duration::from_secs(u64::from(req.timeout_s)).saturating_sub(received.elapsed())
}

/// The first read of the user's cancel, noted at a fixed place of the log, after the flusher's last post: what the driver held the run for
/// at that read, and when. A read can come at any moment of a run; its line stands here so that the log's order is the same from run to run. It
/// is a note: nothing reads it.
fn note_cancel_read(Session { app, hook_env, .. }: Session<'_>) {
    if let Some(read) = hook_env.controls.cancel_read() {
        app.log.line(&read.line());
    }
}

/// The modules' report step and the stop of what ran for it; `after_the_turn` (issue 1527): the turn was reported complete before it.
async fn report_and_stop(
    session @ Session { app, hook_env, .. }: Session<'_>,
    st: &mut State,
    classified: &Classified,
    git: &DirectGit,
    done: &Delivered,
    received: Instant,
    after_the_turn: bool,
) -> hooks::ReportOutcome {
    let reported = report_step(session, classified, git, done, received, after_the_turn).await;
    // Issue 1406: nothing of the end reads the bundle on the checkout's mount after the report step; it is in the bucket or not, and the
    // copy of the end holds the work either way.
    if let Some(file) = &done.bundle_file
        && *file != end_file(&hook_env.agent_data, "bundle")
        && let Err(e) = std::fs::remove_file(file)
    {
        app.log.line(&format!(
            "direct turn bundle on the checkout's mount not removed: {}: {e}",
            file.display()
        ));
    }
    // The proxy and the container runtime stop once the engine is gone, the tree is delivered and the report step is over; best effort,
    // bounded by their launchers.
    if let Some(p) = st.proxy.take() {
        p.stop().await;
    }
    if let Some(c) = st.containers.take() {
        c.stop().await;
    }
    reported
}

/// The modules' report step; what it left for the end.
async fn report_step(
    Session {
        app,
        req,
        hooks,
        hook_env,
    }: Session<'_>,
    classified: &Classified,
    git: &DirectGit,
    done: &Delivered,
    received: Instant,
    after_the_turn: bool,
) -> hooks::ReportOutcome {
    let conflict = done.conflict;
    // The modules' report step: the head is delivered (committed, bundled, uploaded) and `summary.json` is in the bucket, so the
    // pre-report label and the head are durable whatever happens next. The package proxy and the container runtime still run and the
    // flusher goes on with the heartbeat, so a module can work on the head for a while (the clean-checkout test report). Bounded by
    // `Limits::report`; ordinary report results change nothing, while a refused create-only report write replaces the final
    // classification after the module records its conflict event. After an earlier conflict the run already ends stopped_other and a
    // failed replacement may have left a foreign bundle or summary under the key, so the step is skipped.
    if conflict.is_some() {
        app.log
            .line("direct turn report step skipped: an object of the run already existed");
    } else if report_step_applies(classified.outcome)
        && let Some(work) = Work::of(git, done)
    {
        // Issue 1339: the invocation said the run has time for one more session after this one (`slice.reportSessionOk`, which run-session
        // sets for an engine session and for the repair session after a secret-scan refusal alike; review finding 2), so a report its own
        // time is too short for is owed to a report session of the run, not skipped. `last` is not read here: the repair session is the
        // run's last and may still have run time after it.
        // Issue 1527: nothing follows a turn that was reported complete, so what its report leaves undone is said and not owed.
        let more_run_time =
            !after_the_turn && req.slice.as_ref().is_some_and(|s| s.report_session_ok);
        return hooks
            .report(
                hook_env,
                classified,
                work.head,
                work.bundle,
                work.uri,
                time_left(req, received),
                more_run_time,
            )
            .await;
    }
    hooks::ReportOutcome::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stopped(detail: &str) -> Classified {
        Classified {
            outcome: DirectOutcome::StoppedOther,
            turn_outcome: TurnOutcome::Failed,
            detail: Some(detail.to_string()),
            fault_hint: None,
        }
    }

    // Issue 906: a part that ends a sentence is followed by one space, never by "; ".
    #[test]
    fn compose_error_puts_no_semicolon_after_a_sentence_end() {
        let secrets = SecretSet::default();
        let upload = Some("summary.json was not uploaded: AccessDenied".to_string());
        let errors = vec!["the checkout was not tidied".to_string()];
        assert_eq!(
            compose_error(
                &stopped("The harness ended the run: 5 rounds in a row changed no file."),
                &upload,
                &errors,
                &secrets,
            )
            .as_deref(),
            Some(
                "The harness ended the run: 5 rounds in a row changed no file. summary.json was not uploaded: AccessDenied; the checkout was not tidied"
            )
        );
        assert_eq!(
            compose_error(&stopped("Which database?"), &None, &errors, &secrets).as_deref(),
            Some("Which database? the checkout was not tidied")
        );
        assert_eq!(
            compose_error(&stopped("It gave up!"), &None, &errors, &secrets).as_deref(),
            Some("It gave up! the checkout was not tidied")
        );
        // A part with no sentence end keeps the joiner.
        assert_eq!(
            compose_error(&stopped("exit status 3"), &upload, &[], &secrets).as_deref(),
            Some("exit status 3; summary.json was not uploaded: AccessDenied")
        );
    }
}
