//! The module seam of the direct driver. A module is a piece of the run that watches the engine or steers it and lives
//! in its own directory of `crate::direct` (`transcript`, `messages`, `goal`, `research`, `skills`, `continue_from`). It implements
//! [`DirectHook`], returns itself from its `hook()` constructor, and is registered by [`Hooks::standard`], which no module branch edits.
//! The driver calls the hooks at the points below and does nothing else for a module. With no module registered ([`Hooks::none`]) every
//! call is a no-op that awaits nothing and installs nothing, and the driver behaves as it did before the seam (the golden streams of
//! `tests/direct_golden.rs` pin that).
//!
//! Where the driver calls a hook, in the order of a run:
//!
//! | hook | call site | may change |
//! |---|---|---|
//! | [`DirectHook::on_restore`] | before the repository is restored from its bundle | the bundle URI |
//! | [`DirectHook::harness_rules`] | step 9, before the rules are placed | the modules' own rule files beside the user's (issue 1234) |
//! | [`DirectHook::on_startup`] | rules placed, configuration directory protected, credential socket up, before the rules preflight | engine environment, session directory; may refuse the run |
//! | [`DirectHook::on_wire`] | every JSON-RPC message of the engine connection, both directions | nothing |
//! | [`DirectHook::on_event`] | session start and end, prompt sent and answered, the retry ladder, a cancel written, the engine stopped, the run ended | nothing |
//! | [`DirectHook::on_controls`] | a batch of controls from the internal API | nothing |
//! | [`DirectHook::carried_message`] | before each prompt the driver sends (issue 1281) | nothing; names the message the prompt carries, the only one whose requested model the driver applies |
//! | [`DirectHook::prompt_mark`] | as each prompt goes out, after [`Event::PromptSent`] (issue 1410) | a text block after the prompt's text, on the wire only: the mark that names the user's message the run's input carries |
//! | [`DirectHook::on_turn_end`] | a prompt (with its retries) ended: is the run done? (also after a module's [`DriverCtl::interrupt`]) | the next prompt, the end of the run, or a hold ([`TurnVote::Wait`], [`TurnVote::WaitIdle`]) |
//! | [`DirectHook::on_seal`] | everything else says the run is over: the one atomic last question | the next prompt |
//! | [`DirectHook::on_seal_before_round`] | the same question when the review round follows it unless a module ends the run there (issue 1360); the default is `on_seal` | the next prompt |
//! | [`DirectHook::on_resume`] | the retry ladder is about to send its resume sentence, the next prompt of a retry chain (issue 1233) | words sent after the sentence in the same prompt |
//! | [`DirectHook::on_first_prompt`] | the first prompt of a session of the run is about to go out (issues 1257 and 1507) | words sent after the prompt in the same prompt |
//! | [`DirectHook::first_prompt_note`] | the first prompt of a machine is about to go out, after [`DirectHook::on_first_prompt`] | nothing; a harness note every live module adds after the prompt on the wire |
//! | [`DirectHook::round_open`] | the user's cancel is up and no vote came back (no module was asked for one, or the cancel came up while the modules were asked and no work wait was heard), at the first stop of a run or of a fresh session or, at a later stop, beside a hold that was not the engine at work, about a prompt that the engine answered by itself and that no cancel was written to; the question carries the count of prompts the driver has begun in the engine process that runs now, started from the highest run of [`DirectHook::highest_run`] when a fresh session kept the process (issue 1035) | nothing; a `true` makes the stop the user's |
//! | [`DirectHook::before_decision_question`] | the driver is about to record a question with the reason word `decision` (issue 1338) | nothing; a module posts its events now |
//! | [`DirectHook::highest_run`] | a fresh session keeps the engine process (issue 1035): the highest run number of the engine's runs the module sees, which starts the count the question about an open round is put with | nothing |
//! | [`DirectHook::usage_outside_prompts`] | the engine is reaped, before the run's usage is set | adds to the run's usage |
//! | [`DirectHook::usage_outside_prompts_so_far`] | a plain heartbeat is built while the engine works (issue 1335) | adds to the heartbeat's figure of the open turn |
//! | [`DirectHook::on_shutdown`] | the engine is gone, before the tree is committed and uploaded | nothing |
//! | [`DirectHook::on_summary`] | `summary.json` is built, before it is checked and uploaded | the summary |
//! | [`DirectHook::on_report`] | the delivered head is committed, bundled and uploaded and `summary.json` is in the bucket; the package proxy, the container runtime and the flusher (the heartbeat) still run | one refused create-only report write may signal an upload conflict; otherwise nothing |
//! | [`DirectHook::on_finalize`] | just before `turn-complete` is posted | the `turn-complete` request |
//!
//! Rules every module follows (the driver enforces what it can):
//!
//! - A module never fails or hangs the run by accident. A panic is caught and the module is switched off for the rest of the run (one log
//!   line); an asynchronous hook that does not answer within its limit ([`Limits`]) is cut off and switched off. The only call that may
//!   stop a run is `on_startup` (an `Err`, a panic or a timeout end the run as "did not start" before any model call) and a
//!   [`TurnVote::Stop`] the module chose. The report module has one narrower hard result: when its signed create-only write finds
//!   `test-report.json` already present, it records one upload-conflict event and signals that object to the driver.
//! - [`DirectHook::on_wire`] and [`DirectHook::on_event`] are called on the read path of the engine connection. They copy and queue and
//!   never wait, compress, upload or take a lock another task holds for long.
//! - `on_shutdown` and `on_finalize` run for EVERY ending, including a failed startup, a cancel and a deadline: that is where a module
//!   flushes what it holds and closes what it opened (an admission window, a server). `on_turn_end` and `on_seal` run only while the
//!   run can still continue: the prompt was answered (or an interrupt was acknowledged), nothing failed before it, the user's cancel is
//!   not up and time is left.
//! - Votes: modules are asked in registration order. [`TurnVote::Stop`] ends the poll at once (modules after it are not asked, so a module
//!   that claims something when it votes claims nothing), and so does [`TurnVote::StopUnlessAsked`].
//!   A [`TurnVote::Prompt`] is kept, a later one replaces it, so the last module has
//!   priority among prompts; [`TurnVote::Done`] changes nothing. The order is in [`Hooks::standard`] and in `AGENTS.md`.
//! - A module that votes [`TurnVote::Wait`] says the engine is still working by itself. The modules asked after it at that turn end read
//!   `TurnEnd.engine_working`: a prompt one of them votes replaces the wait and goes to a busy engine, which takes it behind the
//!   round it is working on and answers the request at once. The driver hears of that wait beside the prompt:
//!   when the user's cancel comes up while the modules are asked, the prompt is dropped and the
//!   run is still held as for the wait, so the engine is told to cancel and the stop is the user's. The run's deadline that comes
//!   up in such a poll is treated the same way: the prompt is dropped, the engine is told, and the stop is the time limit's.
//! - A module that votes [`TurnVote::WaitIdle`] asks for the run to be kept open too, and does not say that the engine works:
//!   it waits for something of its own (the goal module's wait for a sign that the engine claimed the goal). The modules asked after
//!   it read `TurnEnd.engine_working` as it was, and the driver hears no work. With a [`TurnVote::Wait`] in the same poll the work
//!   wait wins.
//! - A user's cancel that is up before the modules are asked is no question for `on_turn_end`: no vote is cast once the cancel is up.
//!   A cancel that comes up while the modules are asked drops their votes, except a wait the poll heard (above). Without such
//!   a wait no vote comes back. At the first stop of a run the driver has held the run at no stop yet, so it has heard nothing
//!   of the engine's own work; the same holds at the first stop of a fresh session. It then asks
//!   [`DirectHook::round_open`], which changes nothing: a module that watches the engine's own rounds says whether
//!   one is open now. The driver hands it the count of prompts it has begun in the engine process that runs now: a prompt
//!   that the retry ladder resumed, or that a nudge followed, is answered by a later run of the engine, and the count lets
//!   the module tell such a run from a round the engine started by itself. It asks only about a prompt that the engine
//!   answered by itself and that no cancel was written to. If a round is open, the engine is told to cancel and the stop is
//!   the user's; if none is, the run keeps the outcome of the answered prompt. A module that would only keep the run open
//!   (it waits to learn something) says `false`.
//! - Event ordering is by call: a module sees the events of a run in the order the driver raised them.

use crate::BoxFuture;
use crate::acp::{AcpError, Dir, Interrupt, WireTap};
use crate::config::Config;
use crate::creds::CredStore;
use crate::direct::classify::{Classified, RawEnd};
use crate::direct::loopback::ClosedPorts;
use crate::engine::LaunchSpec;
use crate::events::{EventRecorder, TurnControls};
use crate::logging::LogSink;
use crate::sandbox::Sandbox;
use crate::secrets::SecretSet;
use crate::server::App;
use harness_protocol::api::internal::{PendingControl, TurnCompleteRequest};
use harness_protocol::api::v1::{RuleFile, StartDirectRunRequest};
use harness_protocol::common::Usage;
use harness_protocol::direct::{DirectInvocationRequest, DirectSummary, DirectSwitch, s3};
use harness_protocol::engine_profile::EngineMcp;
use serde_json::Value;
use std::collections::BTreeMap;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

// ---- what a module is given ---------------------------------------------------------------------------------------------------

/// Everything a module may keep from the start of a run: who the run is, where its files and its bucket are, the session credentials
/// store (modules call S3 and the internal API with the run's own credentials), the event recorder and the log. Made once, at the top of
/// the invocation, and handed to every module constructor ([`Hooks::standard`]).
#[derive(Clone)]
pub struct HookEnv {
    pub run_id: String,
    pub agent_id: String,
    /// The turn of the invocation, which is the slice of the run (1 for a run of one session). From 2 on the work tree was restored from
    /// an earlier slice, not seeded from the run's base.
    pub turn: u32,
    /// Issue 1339: the invocation is a report session of the run (`slice.reportOnly`), with the session whose report it goes on with.
    pub report_session: Option<crate::direct::report::part::ReportSession>,
    /// The engine profile named in the request. It is data: no module branches on a product name.
    pub engine: String,
    pub region: String,
    pub bucket: String,
    /// The internal API of the run (`AGENTD_INTERNAL_API_ENDPOINT` replaces the invocation's URL in tests).
    pub internal_api_url: String,
    pub s3_endpoint: Option<String>,
    /// `<AGENTD_DATA_ROOT>/<run>/direct`: root-owned, outside the work tree.
    pub agent_data: PathBuf,
    /// agentd's settings. A module reads its own settings from `AGENTD_<MODULE>_*` environment variables, not from here.
    pub cfg: Arc<Config>,
    pub creds: Arc<CredStore>,
    pub rec: Arc<EventRecorder>,
    pub log: Arc<dyn LogSink>,
    /// The run's secret values: a module that writes engine
    /// text into an event or a stored object passes it through this set first.
    pub secrets: SecretSet,
    /// The controls of the run: `subscribe()` is the user's cancel.
    pub controls: Arc<TurnControls>,
    /// What a module may ask of the driver while a prompt is open.
    pub ctl: DriverCtl,
    /// Issue 1354: the check state of the run, shared by the driver, which holds the last seal when the request carries `checkWaitS`
    /// (above 0, [`crate::direct::check_hold::CheckHold::asked`]), and the message module, which takes the results on every run of this
    /// build (issue 1354). `None` only where a test builds the environment by hand without one.
    pub checks: Option<Arc<crate::direct::check_hold::CheckHold>>,
    /// Issue 1507: another session of the run can follow this one (`slice.last` false in the invocation), so the end of this session on its
    /// time limit is not the end of the run ([`HookEnv::hands_over`]).
    pub session_can_follow: bool,
}

/// The user's messages as the message module delivers them, for the modules that act on what the user said (issue 1155: the goal loop).
/// One call of [`UserMessages::delivered`] per delivery, in order, at the moment the prompt that carries the message went out; a message
/// sent once more to an idle engine is the same delivery and no second call. A listener runs on the caller's thread and must not block.
#[derive(Default)]
pub struct UserMessages {
    listeners: std::sync::Mutex<Vec<MessageListener>>,
    /// Issue 1163: the modules told of the messages delivered in the machines of the run before this one ([`UserMessages::delivered_before`]).
    before: std::sync::Mutex<Vec<EarlierListener>>,
    /// The modules that call [`UserMessages::delivered`] ([`UserMessages::add_teller`]).
    tellers: std::sync::atomic::AtomicU32,
}

/// A listener of [`UserMessages`]: called with the text of each delivered message.
pub type MessageListener = Arc<dyn Fn(&str) + Send + Sync>;

/// A listener of the messages delivered in the machines of the run before this one (issue 1163): called once, at the start of a later
/// machine, with the messages in the server's order, oldest first.
pub type EarlierListener = Arc<dyn Fn(&[EarlierMessage]) + Send + Sync>;

/// One message of the user from the machines of the run before this one, as the control plane answered it (issue 1163).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EarlierMessage {
    pub text: String,
    /// The control plane holds it as handed to an earlier session with no report of its delivery: that session's engine may or may not
    /// have read it.
    pub unconfirmed: bool,
}

impl std::fmt::Debug for UserMessages {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserMessages").finish_non_exhaustive()
    }
}

impl UserMessages {
    /// Adds a listener: it is called with the text of every message delivered after this call.
    pub fn listen(&self, f: MessageListener) {
        self.listeners
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(f);
    }

    /// A module that will call [`UserMessages::delivered`] is wired to the feed.
    pub fn add_teller(&self) {
        self.tellers
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// How the feed is wired: the number of listeners and of tellers (the standard set has one of each).
    pub fn wiring(&self) -> (usize, u32) {
        (
            self.listeners
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .len(),
            self.tellers.load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    /// A message of the user went out to the engine with this text.
    pub fn delivered(&self, text: &str) {
        let listeners = self
            .listeners
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        for f in listeners {
            f(text);
        }
    }

    /// Adds a listener of the messages delivered in the machines of the run before this one (issue 1163).
    pub fn listen_before(&self, f: EarlierListener) {
        self.before
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(f);
    }

    /// The messages of the user that the control plane holds as delivered, or as handed with no report of their delivery, in the machines
    /// of the run before this one, in the server's order, oldest first: told once, at the start of a later machine, before its first prompt
    /// goes out (issue 1163). Nothing is told when there are none.
    pub fn delivered_before(&self, messages: &[EarlierMessage]) {
        if messages.is_empty() {
            return;
        }
        let listeners = self
            .before
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        for f in listeners {
            f(messages);
        }
    }
}

/// What a module may ask of the driver: cancel the prompt that is open ([`DriverCtl::interrupt`]), and read the process id of the
/// engine.
#[derive(Clone, Debug, Default)]
pub struct DriverCtl(Interrupt, Arc<std::sync::atomic::AtomicU32>);

impl DriverCtl {
    pub fn new() -> Self {
        Self::default()
    }

    /// Cancels the `session/prompt` that is open now: the client writes `session/cancel` once, waits for the prompt's own answer (the
    /// engine gets agentd's 10 s grace), and the stage ends. The module is then asked at its `on_turn_end` with `TurnEnd.interrupted`
    /// set, whether the engine answered or ran out of grace (`raw.watched` says which), and answers with the prompt that follows (or a
    /// `Stop`). It is not the run's cancel: the user's `ham stop` stays final, wins when both are up, and one `session/cancel` is
    /// written for a prompt however many are asked. `false` when no prompt is open (between prompts, during a retry wait, a fresh
    /// session's setup): nothing was asked and nothing is queued, so a message goes another way: by an interrupt of the next prompt that
    /// opens (issue 1493, the message module's job of that prompt), or at the next turn end.
    ///
    /// The module owns the rest of the policy: claiming its message before it asks, reaping the tool processes the engine left (the
    /// `EngineStopped` event does not cover a cancel, which leaves the engine running), and what to do when the grace runs out.
    pub fn interrupt(&self) -> bool {
        self.0.interrupt()
    }

    /// Issue 1493: how often the prompt that is open, or the last one, was asked to be cancelled, by whichever module.
    pub fn interrupts_asked(&self) -> u32 {
        self.0.asked()
    }

    /// Whether a `session/prompt` is open now.
    pub fn prompt_open(&self) -> bool {
        self.0.prompt_open()
    }

    /// Records the process id of the engine.
    pub fn set_engine_pid(&self, pid: u32) {
        self.1.store(pid, std::sync::atomic::Ordering::SeqCst);
    }

    /// The process id of the engine, `None` before it started.
    pub fn engine_pid(&self) -> Option<u32> {
        Some(self.1.load(std::sync::atomic::Ordering::SeqCst)).filter(|pid| *pid != 0)
    }

    /// The cell the process id is kept in (0: none), shared by every copy of the control.
    pub fn engine_pid_cell(&self) -> Arc<std::sync::atomic::AtomicU32> {
        self.1.clone()
    }

    pub(crate) fn client_side(&self) -> Interrupt {
        self.0.clone()
    }
}

impl std::fmt::Debug for HookEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HookEnv")
            .field("run_id", &self.run_id)
            .field("agent_id", &self.agent_id)
            .field("engine", &self.engine)
            .field("agent_data", &self.agent_data)
            .finish_non_exhaustive()
    }
}

impl HookEnv {
    /// The environment of one invocation.
    pub fn new(
        app: &App,
        req: &DirectInvocationRequest,
        rec: &Arc<EventRecorder>,
        controls: &Arc<TurnControls>,
    ) -> Self {
        Self {
            run_id: req.run_id.clone(),
            agent_id: harness_protocol::direct::DIRECT_AGENT_ID.to_string(),
            turn: req.turn,
            report_session: crate::direct::report::part::ReportSession::of(req),
            engine: req.engine.clone(),
            region: req.region.clone(),
            bucket: s3::split_uri(&req.request.uri)
                .map(|(b, _)| b.to_string())
                .unwrap_or_default(),
            internal_api_url: app
                .cfg
                .internal_api_endpoint
                .clone()
                .unwrap_or_else(|| req.internal_api_url.clone()),
            s3_endpoint: app.cfg.s3_endpoint.clone(),
            agent_data: app
                .cfg
                .data_root
                .join(&req.run_id)
                .join(harness_protocol::direct::DIRECT_AGENT_ID),
            cfg: Arc::new(app.cfg.clone()),
            creds: app.creds.clone(),
            rec: rec.clone(),
            log: app.log.clone(),
            secrets: SecretSet::default(),
            controls: controls.clone(),
            ctl: DriverCtl::new(),
            checks: Some(Arc::new(crate::direct::check_hold::CheckHold::new(
                Duration::from_secs(u64::from(req.check_wait_s.unwrap_or(0))),
            ))),
            session_can_follow: crate::direct::slice::session_can_follow(req),
        }
    }

    /// Issue 1507: whether a session that ended as `classified` hands the run over to the next one: the rule of `handoff` in turn-complete.
    pub fn hands_over(&self, classified: &Classified) -> bool {
        crate::direct::slice::hands_over(self.session_can_follow, classified.outcome)
    }

    /// The environment with the run's secret set (`run_with` gives it the set the credential store keeps current).
    #[must_use]
    pub fn with_secrets(mut self, secrets: SecretSet) -> Self {
        self.secrets = secrets;
        self
    }
}

/// `on_restore`: the repository the run is about to restore. A module that seeds a run from an earlier run's delivered head names that
/// bundle here; the run restores `repo_uri` as it stands when every module has been asked.
#[derive(Debug)]
pub struct RestoreCtx<'a> {
    pub env: &'a HookEnv,
    /// The request the run fetched (`runs/<run>/input/request.json`), checked and parsed.
    pub request: &'a StartDirectRunRequest,
    pub repo_uri: &'a mut String,
}

/// `on_startup`: the run is about to start its engine. The engine's configuration directory is already root-owned and holds the rules; a
/// module that writes there writes as root, files read-only (0444) and directories 0555, so the engine can read and change nothing.
/// Nothing the module puts in `engine_env` or `session_cwd` is visible to the engine before it starts.
#[derive(Debug)]
pub struct StartupCtx<'a> {
    pub env: &'a HookEnv,
    pub request: &'a StartDirectRunRequest,
    /// The repository of the run (the work tree's root).
    pub repo: &'a Path,
    pub config_dir: &'a Path,
    pub data_dir: &'a Path,
    /// The smallest route window passed to the provider emitter.
    pub(crate) route_context_tokens: Option<u32>,
    pub home: &'a Path,
    pub tmp: &'a Path,
    /// `(uid, gid)` the engine runs as, when agentd drops privileges; `None` when it runs as agentd's own user.
    pub engine_uid: Option<(u32, u32)>,
    /// The Landlock sandbox every process of the engine's family starts in; `None` in the `uid` mode.
    pub sandbox: Option<Sandbox>,
    /// The environment the engine will get. A change reaches the engine and every command listed through [`Self::launch_spec`] after it.
    pub engine_env: &'a mut BTreeMap<String, String>,
    /// The cargo `config.toml` the package proxy gave this run (crates.io replaced by the proxy's registry; no secret), as agentd wrote it for the
    /// engine; `None` when the run has no proxy. A module that runs cargo for the run (the report steps) uses this text and never the file the
    /// engine can change.
    pub cargo_config: Option<&'a str>,
    /// The pids of the container runtime's long-lived processes, read when the runtime was started and before the engine existed;
    /// empty when the run has no runtime or the launcher cannot name them. A module that stops processes of the engine's user leaves these,
    /// and everything below them, alone.
    pub runtime_pids: Vec<u32>,
    /// The commit the checkout was at when the repository step of the session found it, before the harness made a commit of its own on
    /// it. `None` when the caller did not say.
    pub found_head: Option<String>,
    /// The commit the harness computes for the seed of a follow-up (the earlier request's lifecycle records taken out of the work tree),
    /// whether or not this invocation made it. `None` when it computes none.
    pub earlier_records_commit: Option<String>,
    /// Issue 1188: the run's original base commit: the restored head in the first slice, the invocation's `baseSha` in a later one
    /// (`slice::Restored::base_sha`), so every slice of one run reads the same committed files. `None` when the caller did not say.
    pub run_base: Option<String>,
    /// The directory of `session/new`: the repository's git top level unless a module names another.
    pub session_cwd: &'a mut Option<String>,
    /// Set by a module that sends follow-up prompts of its own (the goal loop): the harness's bounded nudge is off for the run, so two
    /// loops do not take turns. A module that leaves it alone changes nothing; a run whose module never set it (the module went off at startup,
    /// or is not registered) sends the nudge exactly as before.
    pub nudge_off: bool,
    argv: &'a [String],
    engine_path: &'a [PathBuf],
    mcp: Option<&'a EngineMcp>,
}

impl<'a> StartupCtx<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        env: &'a HookEnv,
        request: &'a StartDirectRunRequest,
        repo: &'a Path,
        config_dir: &'a Path,
        data_dir: &'a Path,
        home: &'a Path,
        tmp: &'a Path,
        engine_uid: Option<(u32, u32)>,
        sandbox: Option<Sandbox>,
        engine_env: &'a mut BTreeMap<String, String>,
        session_cwd: &'a mut Option<String>,
        argv: &'a [String],
        engine_path: &'a [PathBuf],
        mcp: Option<&'a EngineMcp>,
        cargo_config: Option<&'a str>,
    ) -> Self {
        Self {
            env,
            request,
            repo,
            config_dir,
            data_dir,
            route_context_tokens: None,
            home,
            tmp,
            engine_uid,
            sandbox,
            engine_env,
            cargo_config,
            runtime_pids: Vec::new(),
            found_head: None,
            earlier_records_commit: None,
            run_base: None,
            session_cwd,
            nudge_off: false,
            argv,
            engine_path,
            mcp,
        }
    }

    /// The engine's search path, the list the launch uses for `PATH`. A module that sets `PATH` in [`Self::engine_env`] starts from it.
    pub fn engine_path(&self) -> &'a [PathBuf] {
        self.engine_path
    }

    /// The `[mcp]` table of the engine's profile: how the engine learns of the harness's tool server (protocol 1.40.0). `None` for a profile that
    /// has no table, an engine the tool layer has not been wired to.
    pub fn mcp(&self) -> Option<&'a EngineMcp> {
        self.mcp
    }

    /// The ports the engine's sandbox closes to connect (`Policy::deny_connect` of [`Self::sandbox`]; none in the `uid` mode). A module that binds a
    /// loopback server for the engine binds none of them (issue 1323, [`crate::direct::loopback::bind`]).
    pub fn closed_ports(&self) -> ClosedPorts {
        self.sandbox
            .as_ref()
            .map_or_else(ClosedPorts::none, |s| ClosedPorts::of_policy(&s.policy))
    }

    /// An owned copy of what a command run as the engine's user needs, with the environment scrubbed (see [`CleanLaunch`]). The tool server keeps
    /// it for the whole run: a tool starts its commands from it long after this call has returned.
    pub fn clean_launch(&self) -> CleanLaunch {
        CleanLaunch::new(
            self.engine_env,
            self.repo.to_path_buf(),
            self.engine_path.to_vec(),
            self.data_dir.to_path_buf(),
            self.engine_uid,
        )
        .with_sandbox(self.sandbox.clone())
    }

    /// A one-off command as the engine's user with a scrubbed environment ([`CleanLaunch`]): no `AWS_*` and nothing else the engine's own variables
    /// carry, the engine's search path, the work tree as the working directory. `stderr_name` is a file name in the data directory.
    pub fn clean_spec(&self, argv: Vec<String>, stderr_name: &str) -> LaunchSpec {
        self.clean_launch().spec(argv, stderr_name)
    }

    /// The engine's own launch command and arguments, as the run will start it.
    pub fn engine_argv(&self) -> &[String] {
        self.argv
    }

    /// A one-off command of the engine's binary (a listing, a check) as the engine would run it: the run's environment, working directory
    /// and user. `stderr_name` is a file name in the data directory. Run it with a bound (a module's call is cut off at
    /// [`Limits::startup`] whatever it does).
    pub fn launch_spec(&self, argv: Vec<String>, stderr_name: &str) -> LaunchSpec {
        LaunchSpec {
            argv,
            env: self.engine_env.clone(),
            cwd: self.repo.to_path_buf(),
            path: self.engine_path.to_vec(),
            stderr_log: self.data_dir.join(stderr_name),
            run_as: self.engine_uid,
            sandbox: self.sandbox.clone(),
        }
    }
}

/// What a command started on behalf of the engine (a tool of the harness's tool server) is given: the engine's user, the work tree as the working
/// directory, the engine's search path, and an environment that holds only the variables of the allow-list below. The engine's own environment
/// carries the AWS configuration of the run, the model pin and the research URL; a tool's child gets none of them. Owned and cheap to clone, so
/// that a tool can keep it for the run.
#[derive(Clone, Debug)]
pub struct CleanLaunch {
    env: BTreeMap<String, String>,
    cwd: PathBuf,
    path: Vec<PathBuf>,
    data_dir: PathBuf,
    run_as: Option<(u32, u32)>,
    sandbox: Option<Sandbox>,
}

/// The variables of the engine's environment that a tool's child keeps: where it may write and the user's locale. Nothing else is copied, so no
/// `AWS_*` variable, no credential-shaped variable and no variable of the harness can reach a child of a tool.
pub const CLEAN_ENV_KEEP: [&str; 8] = [
    "HOME", "TMPDIR", "USER", "LANG", "LC_ALL", "LC_CTYPE", "TERM", "TZ",
];

impl CleanLaunch {
    pub fn new(
        engine_env: &BTreeMap<String, String>,
        cwd: PathBuf,
        path: Vec<PathBuf>,
        data_dir: PathBuf,
        run_as: Option<(u32, u32)>,
    ) -> Self {
        Self {
            env: engine_env
                .iter()
                .filter(|(k, _)| CLEAN_ENV_KEEP.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            cwd,
            path,
            data_dir,
            run_as,
            sandbox: None,
        }
    }

    /// The same launch in a Landlock sandbox: a child of a tool is confined as the engine is.
    pub fn with_sandbox(mut self, sandbox: Option<Sandbox>) -> Self {
        self.sandbox = sandbox;
        self
    }

    /// The environment a child gets.
    pub fn env(&self) -> &BTreeMap<String, String> {
        &self.env
    }

    /// The launch of `argv`; `stderr_name` is a file name in the data directory.
    pub fn spec(&self, argv: Vec<String>, stderr_name: &str) -> LaunchSpec {
        LaunchSpec {
            argv,
            env: self.env.clone(),
            cwd: self.cwd.clone(),
            path: self.path.clone(),
            stderr_log: self.data_dir.join(stderr_name),
            run_as: self.run_as,
            sandbox: self.sandbox.clone(),
        }
    }
}

/// One JSON-RPC message of the connection to the engine.
#[derive(Debug)]
pub struct Wire<'a> {
    /// 1 for the first message of the run, then one more for each, in both directions: no gap, no repeat.
    pub seq: u64,
    pub dir: Dir,
    pub msg: &'a Value,
    /// The message is from a session the run abandoned (a fresh session replaced it).
    pub stale: bool,
}

/// Why a session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionEnd {
    /// A fresh session replaced it.
    Replaced,
    /// The run ended in it.
    RunEnded,
}

/// A session exists and the engine took the model the run pinned.
#[derive(Debug)]
pub struct SessionStarted<'a> {
    pub session_id: &'a str,
    /// 1 for the first session of the run, 2 after a fresh session, and so on.
    pub number: u32,
    /// The `session/new` result as the engine sent it.
    pub response: &'a Value,
    pub cwd: &'a str,
    /// Why a fresh session was started (`harness`, `user`, `analyzer`); `None` for the first.
    pub trigger: Option<&'a str>,
}

#[derive(Debug)]
pub struct SessionEnded<'a> {
    pub session_id: &'a str,
    pub number: u32,
    pub why: SessionEnd,
}

/// A `session/prompt` is about to be written.
#[derive(Debug)]
pub struct PromptSent<'a> {
    /// 1 for the first prompt of the run, counted across sessions.
    pub no: u32,
    pub session_id: &'a str,
    /// The text, byte for byte.
    pub text: &'a str,
    /// Issue 1163: the module whose `Prompt` vote this prompt is ([`DirectHook::name`]): the first `session/prompt` of the stage that vote
    /// started. `None` for every other prompt (the user's first prompt, an answer, a fresh session's, the review round's, a resume of the
    /// retry ladder, a nudge). A module tells its own prompts by this, never by their text alone.
    pub origin: Option<&'a str>,
}

/// A `session/prompt` was answered or failed.
#[derive(Debug)]
pub struct PromptReplied<'a> {
    pub no: u32,
    pub session_id: &'a str,
    pub stop_reason: Option<&'a str>,
    pub usage: Option<Usage>,
    pub error: Option<&'a AcpError>,
}

/// The entry points of the retry and failover ladder, raised from the places that already record them as events.
#[derive(Debug)]
pub enum LadderEvent<'a> {
    /// A provider failure ended a try and another follows after `backoff_s` seconds.
    ProviderRetry {
        attempt: u32,
        of: u32,
        class: &'a str,
        backoff_s: u64,
        detail: &'a str,
    },
    /// The engine was switched to another route or model.
    Switch(&'a DirectSwitch),
    /// The engine stopped the run itself and one more try follows.
    EngineStop {
        hint: &'a str,
        attempt: u32,
        of: u32,
        backoff_s: u64,
        detail: &'a str,
    },
    /// Every route failed: a pass of waiting before the next.
    Wait {
        pass: u32,
        wait_s: u64,
        detail: &'a str,
    },
    /// Every route has been down for 15 minutes.
    Outage { waited_s: u64 },
    /// Every route has been down for the notice period; the run goes on waiting.
    OutageNotice { waited_s: u64 },
    /// A prompt succeeded after an outage notice.
    OutageRecovered { waited_s: u64 },
    /// The answer of the try just made was dropped: the loop sends another try instead of returning it (an engine stop the harness resumes,
    /// a stop the probe found to be a provider failure, or the user's cancel while it waits). The usage that answer reported is not the
    /// run's, so a module that matches engine runs to answered prompts takes that prompt's window back. It is raised once for each
    /// dropped answer, never for an answer the loop returns and never for a try that ended in an error.
    AnswerDropped,
    /// A fact the recovery ladder tells its readers (`history_unusable`, ...).
    Notify { reason: &'a str, detail: &'a str },
    /// A silence ended a stage and the run resumes the session once.
    SilenceResume { detail: &'a str },
}

/// Why an engine process was stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineStop {
    /// The run is over: the process was waited for and, if it was still there, its group was killed.
    Reaped,
    /// A fresh session needs a new process: the old group was killed and the same launch starts again.
    Restarted,
}

/// What the driver tells a module besides the wire.
#[derive(Debug)]
pub enum Event<'a> {
    SessionStarted(SessionStarted<'a>),
    SessionEnded(SessionEnded<'a>),
    PromptSent(PromptSent<'a>),
    /// Issue 1163: the `session/prompt` of [`PromptSent`] number `no` was written to the engine and flushed (raised from the wire tap,
    /// after the write succeeded). A prompt whose write failed (the engine was gone) has a `PromptSent` and no `PromptWritten`.
    PromptWritten {
        no: u32,
    },
    PromptReplied(PromptReplied<'a>),
    Ladder(LadderEvent<'a>),
    /// agentd wrote `session/cancel` (the user's, a deadline's, a stall's): raised after the message was seen on the wire.
    Cancel {
        session_id: &'a str,
    },
    /// An engine process was stopped. Tool processes it started in their own session survive a group kill: this is the moment to reap them.
    EngineStopped(EngineStop),
    /// The invocation is over: `turn-complete` was posted and `result.json` written.
    RunEnded,
}

impl Event<'_> {
    /// A short word for the event, for logs and tests.
    pub fn name(&self) -> &'static str {
        match self {
            Self::SessionStarted(_) => "session-started",
            Self::SessionEnded(_) => "session-ended",
            Self::PromptSent(_) => "prompt-sent",
            Self::PromptWritten { .. } => "prompt-written",
            Self::PromptReplied(_) => "prompt-replied",
            Self::Ladder(_) => "ladder",
            Self::Cancel { .. } => "cancel",
            Self::EngineStopped(_) => "engine-stopped",
            Self::RunEnded => "run-ended",
        }
    }
}

/// A stage ended: one prompt with its retries, answered or not.
#[derive(Debug)]
pub struct TurnEnd<'a> {
    /// 1 for the first stop of the run, counting every stage.
    pub n: u32,
    pub session_id: Option<&'a str>,
    pub session: u32,
    /// How the stage ended, as the stop table reads it; `raw.message` is the engine's last message (known secrets removed).
    pub raw: &'a RawEnd,
    pub classified: &'a Classified,
    /// Files that differ from the base, when the tree could be measured.
    pub files_changed: Option<u32>,
    /// A module interrupted the prompt ([`DriverCtl::interrupt`]): the engine answered `cancelled` (issue 1493: or with a provider failure,
    /// when the interrupt is for a user's message and the retry ladder would try again), or did not answer within the grace
    /// (`raw.watched` says which). The stage ended because of the module, not the user.
    pub interrupted: bool,
    /// A module asked before this one at this turn end voted [`TurnVote::Wait`]: the engine is still working by itself (a loop it runs, such as
    /// the goal plugin's follow-up rounds) and no prompt of the harness is open. A prompt voted now goes to an engine that is busy: it takes
    /// the prompt behind the round it is working on and answers the request at once. [`Hooks`] sets it while it asks the modules
    /// in order; the driver gives `false`, the first module asked reads `false`, and at the seal, where a `Wait` is no opinion, every
    /// module reads `false`.
    pub engine_working: bool,
    /// What is left of the run's deadline.
    pub time_left: Duration,
    pub tool_calls: u64,
}

/// What a module says at a turn end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnVote {
    /// No opinion: the run goes on as the driver decides (today's behaviour).
    Done,
    /// Send this text as the next prompt, in the same session (an attempt of kind `instruction`), then ask again.
    Prompt(String),
    /// End the run now. It reads "stopped" with this detail (`stopped_other`, [`crate::direct::classify::stopped_by_module`]).
    Stop { detail: String },
    /// Issue 461: a [`TurnVote::Stop`] that the driver's own question rule goes before. At a turn end the driver honours it as a `Stop`
    /// when the run has no answer window (the request's or the stage's wait is 0), so such a run ends as it did, and when the stage does
    /// not classify as `stopped_no_changes` (a changed file, or a last answered prompt that ended `max_tokens`, `refusal`,
    /// `max_turn_requests` or another stop, asks nothing), unless the stage classifies as `reported_done` and a module answers
    /// [`DirectHook::asks_to_choose`] (issue 1338); otherwise the driver judges the stop as it judges any (`input::assess`): it asks
    /// the person when questions and time are left, and otherwise the run is about to end. At the seal it is a `Stop` with these words, and the
    /// lead sentence of the question's end (the person's finish, a window nobody answered) is left out, so the detail is the module's alone.
    /// A poll ends at it as at a `Stop`.
    StopUnlessAsked { detail: String },
    /// The engine is still working on its own (a loop it started: the goal loop) and the run must not end yet. The driver keeps the run open:
    /// it reads the engine's pipe for `until` (what it reads reaches the collector and the wire tap), applies the deadline, the silence limit
    /// and the user's cancel as it does for a prompt, and then asks the modules again (the last message of the run is the one the engine said
    /// last). A [`TurnVote::Prompt`] of any module replaces a `Wait` whichever module votes first, a [`TurnVote::Stop`] beats it, of two
    /// `Wait`s the shorter is kept, and at least [`MIN_WAIT`]. Only [`DirectHook::on_turn_end`] may wait: at the seal a `Wait` is read as
    /// [`TurnVote::Done`].
    Wait { until: Duration },
    /// The run must not end yet, and the engine is not seen at work: the module waits for something of its own, such as the goal
    /// module's wait for a sign that the engine claimed the goal. The driver keeps the run open for `until`, reads the engine's pipe and
    /// asks the modules again, as for a [`TurnVote::Wait`]. It is not the engine working by itself: the modules asked after it are
    /// not told that the engine works (`TurnEnd.engine_working`), and the driver does not read the hold as work. A `Prompt` replaces it and
    /// a `Stop` beats it as they do a `Wait`; with a `Wait` in the same poll the vote is the `Wait` with the shorter time, of two
    /// `WaitIdle`s the shorter is kept, and at least [`MIN_WAIT`]. At the seal it is read as [`TurnVote::Done`].
    WaitIdle { until: Duration },
}

/// The shortest time a [`TurnVote::Wait`] holds the run for.
pub const MIN_WAIT: Duration = Duration::from_millis(10);

/// Issue 1233: the retry ladder is about to send its resume sentence (after a provider failure, or after the engine stopped its own
/// prompt) on the same session: the next prompt of the run. A module may hand the ladder words to send after the sentence in the same
/// prompt ([`DirectHook::on_resume`]).
#[derive(Debug)]
pub struct ResumeAsk<'a> {
    /// The sentence the ladder sends (`crate::direct::retry::RESUME_PROMPT` or `RESUME_PROMPT_INTERRUPTED`).
    pub resume: &'a str,
    /// What is left of the run's deadline.
    pub time_left: Duration,
}

/// The prompt of a resume that carries `words` ([`DirectHook::on_resume`]): the ladder's sentence, a blank line, then the words.
pub fn resume_with(resume: &str, words: &str) -> String {
    format!("{resume}\n\n{words}")
}

/// Issue 1257: the first prompt of a session of the run is about to go out: in turn 1 the user's task, byte for byte. A module
/// may hand the driver words to send after it in the same prompt ([`DirectHook::on_first_prompt`]).
#[derive(Debug)]
pub struct FirstPromptAsk<'a> {
    /// The prompt the driver sends.
    pub prompt: &'a str,
    /// What is left of the run's deadline.
    pub time_left: Duration,
}

/// The first prompt that carries `words` ([`DirectHook::on_first_prompt`]): the prompt, a blank line, then the words.
pub fn first_prompt_with(prompt: &str, words: &str) -> String {
    format!("{prompt}\n\n{words}")
}

/// `on_shutdown`: the engine is gone and nothing else writes the work tree.
#[derive(Debug)]
pub struct Shutdown<'a> {
    pub env: &'a HookEnv,
    /// How the run ended, before the tree was measured.
    pub classified: &'a Classified,
}

/// `on_summary`: `summary.json` is built and not yet checked or uploaded. A module adds its own members to it (the skills a session was
/// given, `DirectSummary.skills`); it changes nothing the driver wrote.
#[derive(Debug)]
pub struct SummaryCtx<'a> {
    pub env: &'a HookEnv,
    pub classified: &'a Classified,
    pub summary: &'a mut DirectSummary,
    /// Issue 1174: how many files of the delivered work tree (committed or not) differ from the run's base outside the harness's own
    /// records (`records::work_files`); `None` when the end sequence could not count them.
    pub work_files: Option<u32>,
}

/// `on_report`: the work is delivered. The tree is committed, its bundle is in the bucket and `summary.json` is written, so the label and the head
/// already stored there are durable if the session is lost during this step. The package proxy and the container runtime still run and the
/// flusher still posts the run's heartbeat, so a module can work on the head for a while. `turn.ended` and `turn-complete` come after. A module
/// that makes a report about the delivered head writes it to the run's bucket here. A refused create-only report write signals one conflict to
/// the driver; that replaces the final classification without rewriting the summary already stored. Called only when a head was delivered.
#[derive(Debug)]
pub struct Report<'a> {
    pub env: &'a HookEnv,
    /// How the run ended before the report step. Only a refused create-only report write can replace it afterwards.
    pub classified: &'a Classified,
    /// The commit `turn-complete` will report as `lastCommitSha`.
    pub head_sha: &'a str,
    /// The bundle of `refs/heads/harness/<run>/direct` as agentd wrote it: in agentd's own (root-owned) data directory, or, when the root
    /// volume refused it there (issue 1406), in the run's own folder on the checkout's mount (`crate::direct::end_files::checkout_bundle`).
    pub bundle: &'a Path,
    /// Where the same bundle is in the run's bucket.
    pub bundle_uri: &'a str,
    /// What is left of the session's prompt deadline (`timeoutS` of the invocation, counted from the moment agentd accepted it; zero when it
    /// is past). Issue 1339: this is the session's own time, not the run's: a session whose invocation says the run has time for a report
    /// session after it ([`Report::more_run_time`]) and that has too little of its own time left owes the report to that session.
    pub time_left: Duration,
    /// Issue 1339: the invocation said the run has time for one more session after this one (`slice.reportSessionOk`; review finding 2:
    /// not `slice.last`, since the repair session after a secret-scan refusal is the run's last and may have that time). A module that
    /// cannot make its report in `time_left` then says the report is owed ([`Report::owe`]) instead of storing one that says it was skipped.
    pub more_run_time: bool,
    conflict: &'a std::sync::OnceLock<&'static str>,
    pin: &'a std::sync::OnceLock<harness_protocol::output_pins::OutputPin>,
    owed: &'a std::sync::OnceLock<()>,
}

/// What the modules' report step left for the driver: the first create-only conflict a module signalled, and the record of the report object
/// agentd stored.
#[derive(Debug, Default)]
pub struct ReportOutcome {
    pub conflict: Option<&'static str>,
    pub pin: Option<harness_protocol::output_pins::OutputPin>,
    /// Issue 1339: a module left its report, or the rest of it, because the session's own time ended first and a report session fits after it; the
    /// driver says so in turn-complete (`reportOwed`).
    pub owed: bool,
}

impl Report<'_> {
    /// Records what S3 answered to this module's own write of its report object: the SHA-256 of the bytes it sent and the version id.
    /// The driver sends it in `turn-complete`, so delivery reads that version of the report and no later one.
    pub(crate) fn stored(&self, pin: harness_protocol::output_pins::OutputPin) {
        let _ = self.pin.set(pin);
    }

    /// Issue 1339: the module left its report, or the rest of it, because `time_left` ended first and a report session fits after it
    /// ([`Report::more_run_time`]); the service makes the report in one more session of the run.
    pub(crate) fn owe(&self) {
        let _ = self.owed.set(());
    }

    /// Signals that this module's create-only end-object write found the key already taken. The first such object is the hard conflict;
    /// the module records the one `upload-conflict` event itself.
    pub(crate) fn upload_conflict(&self, object: &'static str) {
        let _ = self.conflict.set(object);
    }
}

/// `on_finalize`: `turn-complete` is built and not yet posted.
#[derive(Debug)]
pub struct Finalize<'a> {
    pub env: &'a HookEnv,
    pub classified: &'a Classified,
    pub complete: &'a mut TurnCompleteRequest,
}

// ---- the trait ---------------------------------------------------------------------------------------------------------------

fn ready<T: Send + 'static>(v: T) -> BoxFuture<'static, T> {
    Box::pin(async move { v })
}

/// A module of the direct driver. Every method has a default that does nothing, so a module implements only what it needs.
pub trait DirectHook: Send + Sync {
    /// A short name for logs and error details (`transcript`).
    fn name(&self) -> &'static str;

    /// Before the repository is restored. An `Err` ends the run as "did not start".
    fn on_restore<'a, 'b: 'a>(
        &'a self,
        _ctx: &'a mut RestoreCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        ready(Ok(()))
    }

    /// The limit of this module's [`Self::on_startup`]: `shared` ([`Limits::startup`]) unless the module bounds itself in another way
    /// (issue 1188: the toolchains module ends itself when a transfer or an unpack moves no byte for its no-progress limit).
    fn startup_limit(&self, shared: Duration) -> Duration {
        shared
    }

    /// Rule files of the harness's own for this run (issue 1234: the goal module's limits), placed beside the user's rules in step 9, before the
    /// engine starts, so the engine reads them before its first tool call; the rules preflight and the placement check cover them as they cover
    /// the user's. The user's rules and their digest are not changed, and a name the user's rules hold already is left out.
    fn harness_rules(&self, _request: &StartDirectRunRequest) -> Vec<RuleFile> {
        Vec::new()
    }

    /// Before the engine starts. An `Err`, a panic or a timeout ends the run as "did not start", before any model call.
    fn on_startup<'a, 'b: 'a>(
        &'a self,
        _ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        ready(Ok(()))
    }

    /// Every JSON-RPC message of the engine connection. Synchronous and hot: copy, queue, return.
    fn on_wire(&self, _wire: &Wire<'_>) {}

    /// The driver's own events. Synchronous: queue and return.
    fn on_event(&self, _event: &Event<'_>) {}

    /// Controls the internal API delivered with an events response, all kinds (the driver acts on `Cancel` and `Instruct` itself).
    fn on_controls(&self, _controls: &[PendingControl]) {}

    /// Issue 1281: `None` when this module sends no user message as a prompt (the default); otherwise
    /// `Some` with the id of the message the next prompt the driver sends carries (`Some(None)`: none). The driver applies a model a message
    /// asked for ([`Hooks::take_requested_model`]) only before the prompt that carries that message. Read-only and synchronous; a panic
    /// switches the module off and counts as `None`.
    fn carried_message(&self) -> Option<Option<String>> {
        None
    }

    /// Issue 1410, the identity read: the text of a second block of the prompt `text` that goes out now, sent after the prompt's own text
    /// and on the wire only (the modules, [`Event::PromptSent`] and the record keep the text as asked); `None` (the default) sends the
    /// prompt as it is. The message module names the user's message a prompt to a busy engine carries, so the observer's line of the run
    /// that ran it names it. Read-only and synchronous, asked after [`Event::PromptSent`]; a panic switches the module off and counts as
    /// `None`.
    fn prompt_mark(&self, _text: &str) -> Option<String> {
        None
    }

    /// A prompt ended. Is the run done? See the voting rules in the module documentation.
    fn on_turn_end<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        ready(TurnVote::Done)
    }

    /// Every other part of the driver says the run is over (the modules voted `Done`, the answer window and the automatic remedies
    /// have nothing more to do). The one atomic last question: "is anything pending? if not, the run is sealed". A `Prompt` continues the run.
    fn on_seal<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        ready(TurnVote::Done)
    }

    /// Issue 1360: [`Self::on_seal`] when the driver's review round follows it if no module ends the run there: the round's prompt goes out
    /// next and the seal is asked again after it. The default is `on_seal`. A module that keeps something open for the user (the messages
    /// module's admission) may leave it open here and close it at the seal after the round.
    fn on_seal_before_round<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        self.on_seal(end)
    }

    /// Issue 1354: [`Self::on_seal`] while the driver holds the run's last seal for one check result (`checkWaitS`): the run holds unless a
    /// module sends a prompt or ends it, and the seal is asked again when the hold ends. The default is [`Self::on_seal_before_round`]: a
    /// module that keeps something open for the user (the messages module's admission) leaves it open here, as before the review round.
    fn on_seal_before_hold<'a>(&'a self, end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        self.on_seal_before_round(end)
    }

    /// Issue 1493: whether this module, and no other, interrupted the prompt, to send a user's message. The retry ladder asks when the
    /// engine answered such a prompt with a provider failure in place of `cancelled`: with `true` it takes its ordinary step and leaves
    /// its next try to that message; with `false` the failure ends the stage, as for an interrupt that sends nothing (a brake of the goal loop). Read-only and
    /// synchronous; a panic switches the module off and counts as `false`.
    fn interrupted_to_send(&self) -> bool {
        false
    }

    /// Protocol 1.90.0 (issue 1393): asked when the seal has voted `Done`: `Some(pause)` says this module holds something it will send once
    /// it can (a message whose branch the repo-gateway is still staging), so the run is not over. The driver keeps the run open for `pause`
    /// (as for a [`TurnVote::WaitIdle`]) and asks the seal again, until the module answers `None`, the user cancels or the run's deadline
    /// passes. A seal that asked no module (an unanswered prompt, a setup error, the user's cancel, no time left) opens no hold. The default is
    /// `None`. Read-only and synchronous; a panic switches the module off and counts as `None`.
    fn seal_hold(&self) -> Option<Duration> {
        None
    }

    /// Issue 1233: the retry ladder is about to send its resume sentence: words to send after it in the same prompt ([`resume_with`]), or
    /// `None`. Only the first module that answers is heard; past [`Limits::decision`] the module is switched off and counts as `None`.
    fn on_resume<'a>(&'a self, _ask: &'a ResumeAsk<'a>) -> BoxFuture<'a, Option<String>> {
        ready(None)
    }

    /// Issue 1257: the first prompt of this session is about to go out: words to send after it in the same prompt ([`first_prompt_with`]), or
    /// `None`. Asked once in each session of the run (issue 1507), before its first prompt. Only the first module that answers is
    /// heard; past [`Limits::decision`] the module is switched off and counts as `None`.
    fn on_first_prompt<'a>(
        &'a self,
        _ask: &'a FirstPromptAsk<'a>,
    ) -> BoxFuture<'a, Option<String>> {
        ready(None)
    }

    /// Issue 590: a harness note for the first prompt of this machine (the report module's paragraph about the base leg), or `None`.
    /// Unlike [`Self::on_first_prompt`] nothing is claimed and every live module is heard: [`Hooks::first_prompt`] keeps the notes, in
    /// module order, and the prompt goes out on the wire with each after a blank line, behind the prompt and any claimed words, until a
    /// prompt that carried them is answered. The modules see the prompt as asked ([`Event::PromptSent`]), so a module that claimed words
    /// still knows its prompt by its text. Synchronous and read-only; a panic switches the module off and counts as `None`.
    fn first_prompt_note(&self) -> Option<String> {
        None
    }

    /// Whether a round of the engine's own loop is open right now, as far as this module can see: the engine started a round by itself, with no prompt open, and that round has not ended. The driver asks at the first stop of a run, and of a fresh session, when the user's cancel is up and no
    /// vote came back: no module was asked for one, or the cancel came up while the modules were asked and no work wait was heard. It asks at a later stop too where it held the run, at that stop or the one before, for nothing but waits that were not the engine at work
    /// ([`TurnVote::WaitIdle`]), or where such a wait was voted at that stop and came back after the cancel, and nowhere else at a later stop. It asks only about a prompt that the engine answered by itself and that no cancel was written to. `_prompts_begun` is the count of `session/prompt`s
    /// the driver has begun in the engine process that runs now, started from the highest run number a module read ([`Self::highest_run`]) when a fresh session kept the process (issue 1035): each of them may have started one run of the engine, so a module that numbers the engine's runs
    /// takes only a run numbered above that count for a round of the engine's own. Read-only and synchronous: no vote is cast, nothing is claimed and nothing of the module changes. A module that cannot tell says `false`, also one that would keep the run open for another reason. A panic
    /// switches the module off and counts as `false`.
    fn round_open(&self, _prompts_begun: u32) -> bool {
        false
    }

    /// Issue 1163: whether the last prompt the engine answered was a message of the user that ended the goal loop (a message that orders
    /// a stop), so no prompt may follow that answer, the review round's included. The driver asks once nothing else is pending, before the
    /// review round. Read-only and synchronous: no vote is cast and nothing changes. A module that cannot tell says `false`; a panic
    /// switches the module off and counts as `false`.
    fn answered_stop(&self) -> bool {
        false
    }

    /// Issue 1338: whether the stop this module handed to the question rule ([`TurnVote::StopUnlessAsked`]) asks the person to choose:
    /// the engine's line names options. The driver then asks also after a stage that changed files, with the reason word `decision`. Read
    /// at a turn end and when the stage is judged. Read-only and synchronous: no vote is cast and nothing changes. A module that cannot
    /// tell says `false`; a panic switches the module off and counts as `false`.
    fn asks_to_choose(&self) -> bool {
        false
    }

    /// Issue 1338: the driver is about to open a question that asks the person to choose ([`Self::asks_to_choose`], the reason word
    /// `decision`), right before its event is recorded. A module that posts what the person needs to choose (the `decisions` module and
    /// its `decision.records` event) posts it now, so its event comes before the question whatever turn ends the modules were asked at.
    /// Synchronous; no vote is cast. A panic switches the module off.
    fn before_decision_question(&self) {}

    /// Issue 1035: the highest run number this module sees in the log of the engine process that runs now, read when a fresh
    /// session keeps that process. Read-only and synchronous, like [`Self::round_open`]: nothing is claimed and nothing of
    /// the module changes. `None` when the module numbers no runs or cannot tell. A panic switches the module off and counts
    /// as `None`.
    fn highest_run(&self) -> Option<u64> {
        None
    }

    /// The engine is reaped and the driver sets the usage of the run: the tokens this module saw the engine spend that no answered
    /// prompt reported (a prompt that ended in an error, a round the engine started itself). The driver adds them to what the prompts
    /// reported. Synchronous; a panic switches the module off and adds nothing.
    fn usage_outside_prompts(&self) -> Option<Usage> {
        None
    }

    /// Issue 1335: what this module has seen the engine spend outside the answered prompts so far, for the figure of the open turn on a
    /// plain heartbeat. It reads what the module already holds: no file, no request, no wait; a prompt still open counts as unanswered,
    /// so this sum can fall when its answer comes. Synchronous; a panic switches the module off and adds nothing.
    fn usage_outside_prompts_so_far(&self) -> Option<Usage> {
        None
    }

    /// The engine is gone, before the tree is committed and uploaded. Stop what runs for the engine (a server), flush what depends on the
    /// wire being complete.
    fn on_shutdown<'a>(&'a self, _end: &'a Shutdown<'a>) -> BoxFuture<'a, ()> {
        ready(())
    }

    /// `summary.json` is built and not yet checked or uploaded: add the module's own members to it. Runs for EVERY ending, after
    /// [`Self::on_shutdown`] and before [`Self::on_finalize`]; bounded by [`Limits::finalize`] like finalize.
    fn on_summary<'a>(&'a self, _ctx: SummaryCtx<'a>) -> BoxFuture<'a, ()> {
        ready(())
    }

    /// The delivered head is committed, bundled and uploaded and `summary.json` is written, before `turn.ended` and `turn-complete`: a
    /// module makes a report about the head here (the clean-checkout test report). The package proxy, the container runtime and the
    /// flusher (the run's heartbeat) still run. The call
    /// is bounded by [`Limits::report`], a ceiling the driver enforces; a module keeps its own, shorter budget and, when it runs out,
    /// records that it did not finish. Ordinary report success or failure changes nothing about how the run ended. A module whose
    /// create-only report-object write is refused records its one event and signals the object through [`Report::upload_conflict`].
    fn on_report<'a>(&'a self, _report: &'a Report<'a>) -> BoxFuture<'a, ()> {
        ready(())
    }

    /// Just before `turn-complete` is posted: the last chance to flush and to add to the request. Delivery never waits longer than
    /// [`Limits::finalize`] for it.
    fn on_finalize<'a>(&'a self, _fin: Finalize<'a>) -> BoxFuture<'a, ()> {
        ready(())
    }

    /// The time this module needs in [`Self::on_report`] when it needs more than [`Limits::report`].
    /// `None`, the default, keeps the driver's own ceiling. The driver grants it only up to what is left of the session's deadline
    /// ([`report_ceiling`], [`Report::time_left`]); asking changes nothing else about the call.
    fn report_time(&self) -> Option<Duration> {
        None
    }
}

/// The ceiling the driver enforces on one module's `on_report`: its own [`Limits::report`], or what the module asks for ([`DirectHook::report_time`])
/// when that is more, and never more than `time_left`, what is left of the session's deadline. The driver's own ceiling is the floor, as it always was.
pub fn report_ceiling(limits: &Limits, asked: Option<Duration>, time_left: Duration) -> Duration {
    asked.map_or(limits.report, |a| limits.report.max(a.min(time_left)))
}

// ---- running the modules --------------------------------------------------------------------------------------------------------

/// How long the driver waits for an asynchronous hook.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// `on_startup`: past it the run does not start.
    pub startup: Duration,
    /// `on_restore`.
    pub restore: Duration,
    /// `on_turn_end` and `on_seal`: past it the module is switched off and counts as `Done`.
    pub decision: Duration,
    /// `on_shutdown`.
    pub shutdown: Duration,
    /// `on_finalize`: delivery is never delayed beyond it.
    pub finalize: Duration,
    /// `on_report`: the ceiling for a module that works on the delivered head while the heartbeat runs (480 s, the protocol's
    /// `DEFAULT_REPORT_BUDGET_S`). A module that needs more asks for it ([`DirectHook::report_time`]) and gets it up to the session's deadline; the
    /// clean-checkout report, which has no overall time of its own (issue 1296), asks for all the session has left.
    pub report: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            startup: Duration::from_secs(60),
            restore: Duration::from_secs(60),
            decision: Duration::from_secs(120),
            shutdown: Duration::from_secs(15),
            finalize: Duration::from_secs(15),
            report: Duration::from_secs(u64::from(
                harness_protocol::direct::DEFAULT_REPORT_BUDGET_S,
            )),
        }
    }
}

/// A future that turns a panic in a poll into an error. The report module polls its own report step under it too (issue 1488).
pub(crate) struct CatchUnwind<F>(pub(crate) F);

impl<F: Future + Unpin> Future for CatchUnwind<F> {
    type Output = Result<F::Output, ()>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match catch_unwind(AssertUnwindSafe(|| Pin::new(&mut self.0).poll(cx))) {
            Ok(Poll::Ready(v)) => Poll::Ready(Ok(v)),
            Ok(Poll::Pending) => Poll::Pending,
            Err(_) => Poll::Ready(Err(())),
        }
    }
}

struct Slot {
    hook: Arc<dyn DirectHook>,
    disabled: AtomicBool,
}

struct Inner {
    slots: Vec<Slot>,
    /// Where the "module disabled" lines go; set once (by the first caller that has a log).
    log: std::sync::OnceLock<Arc<dyn LogSink>>,
    limits: Limits,
    wire_seq: AtomicU64,
    /// The feed of the user's messages the standard set wires between the message module and the goal module (issue 1155).
    feed: std::sync::OnceLock<Arc<UserMessages>>,
    /// Issue 1163: the module whose `Prompt` won the last vote ([`Hooks::prompt_origin`]).
    prompt_by: std::sync::Mutex<Option<&'static str>>,
    /// Issue 1163: the number of the last [`Event::PromptSent`], for the [`Event::PromptWritten`] the wire tap raises after its write.
    sent_no: std::sync::atomic::AtomicU32,
    /// Issue 1281: the models the user asked for with messages (`PendingControl::SwitchModel`: the message id and the model), oldest first,
    /// one per message (a later request for the same message replaces it), at most [`MAX_REQUESTED`]. The driver takes the one of the
    /// message its next prompt carries ([`Hooks::take_requested_model`]).
    requested: std::sync::Mutex<std::collections::VecDeque<(String, String)>>,
    /// Issue 590: the harness notes of the first prompt ([`Hooks::first_prompt_notes`]) until a prompt that carried them is answered.
    first_notes: std::sync::Mutex<Option<String>>,
}

/// Issue 1281: the most switch requests the hook set keeps for messages that have not gone out (a run admits at most 100 messages); the
/// oldest is dropped first.
pub const MAX_REQUESTED: usize = 128;

impl Inner {
    fn disable(&self, slot: &Slot, why: &str) {
        if !slot.disabled.swap(true, Ordering::SeqCst)
            && let Some(l) = self.log.get()
        {
            l.line(&format!(
                "direct module {} disabled: {why}",
                slot.hook.name()
            ));
        }
    }

    fn live(&self) -> impl Iterator<Item = &Slot> {
        self.slots
            .iter()
            .filter(|s| !s.disabled.load(Ordering::SeqCst))
    }

    /// Calls a synchronous hook of every module that is still on; a panic switches that module off.
    fn each(&self, what: &'static str, f: impl Fn(&dyn DirectHook)) {
        for slot in self.live() {
            if catch_unwind(AssertUnwindSafe(|| f(slot.hook.as_ref()))).is_err() {
                self.disable(slot, &format!("panicked in {what}"));
            }
        }
    }

    /// Calls an asynchronous hook of one module with a time limit; the error says why it gave no answer (a panic while the future was
    /// made or polled, or no answer in time).
    async fn call<'a, T>(
        &self,
        what: &'static str,
        limit: Duration,
        make: impl FnOnce() -> BoxFuture<'a, T>,
    ) -> Result<T, String> {
        let fut =
            catch_unwind(AssertUnwindSafe(make)).map_err(|_| format!("panicked in {what}"))?;
        match tokio::time::timeout(limit, CatchUnwind(fut)).await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(())) => Err(format!("panicked in {what}")),
            Err(_) => Err(format!("no answer within {} s in {what}", limit.as_secs())),
        }
    }
}

/// The modules of a run. Cheap to clone; every call on an empty set does nothing, awaits nothing and installs nothing.
#[derive(Clone)]
pub struct Hooks {
    inner: Arc<Inner>,
}

/// Issue 1335: a handle on a hook set that does not keep it alive ([`Hooks::downgrade`]). The live usage source of the recorder holds
/// this, so the recorder, which the modules hold, never keeps the modules of a finished turn.
#[derive(Clone)]
pub struct WeakHooks {
    inner: std::sync::Weak<Inner>,
}

impl WeakHooks {
    /// The hook set, while anything else still holds it; `None` once the turn has let it go.
    pub fn upgrade(&self) -> Option<Hooks> {
        self.inner.upgrade().map(|inner| Hooks { inner })
    }
}

impl std::fmt::Debug for WeakHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WeakHooks")
            .field("alive", &(self.inner.strong_count() > 0))
            .finish()
    }
}

impl Default for Hooks {
    fn default() -> Self {
        Self::none()
    }
}

impl std::fmt::Debug for Hooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hooks")
            .field("modules", &self.names())
            .finish()
    }
}

impl Hooks {
    /// No module: the driver as it was before the seam.
    pub fn none() -> Self {
        Self::new(Vec::new())
    }

    /// These modules, asked in this order.
    pub fn new(hooks: Vec<Arc<dyn DirectHook>>) -> Self {
        Self {
            inner: Arc::new(Inner {
                slots: hooks
                    .into_iter()
                    .map(|hook| Slot {
                        hook,
                        disabled: AtomicBool::new(false),
                    })
                    .collect(),
                log: std::sync::OnceLock::new(),
                feed: std::sync::OnceLock::new(),
                limits: Limits::default(),
                wire_seq: AtomicU64::new(0),
                prompt_by: std::sync::Mutex::new(None),
                sent_no: std::sync::atomic::AtomicU32::new(0),
                requested: std::sync::Mutex::new(std::collections::VecDeque::new()),
                first_notes: std::sync::Mutex::new(None),
            }),
        }
    }

    /// The modules of the product, in the order they are asked: transcript, goal, research, tools, attachments, toolchains, engine_config, skills,
    /// continue_from, report, messages (`tests/direct_hooks_standard.rs` pins it). Each module directory offers `hook()`, which returns `None` when the module is
    /// off for the run (its setting says off, or the host lacks what it needs, such as the goal plugin folder). The order matters for
    /// votes: `messages` is last so that a user's pending message has priority over a prompt another module proposes, while a `Stop` of
    /// any earlier module is final and `messages` is not asked (it claims nothing).
    pub fn standard(env: &HookEnv) -> Self {
        Self::standard_with(env, crate::direct::goal::settings::GoalSettings::from_env())
    }

    /// As [`standard`](Self::standard) with these goal settings: the goal module is the one that depends on a folder of the host (the
    /// plugin directory), so a test that pins the whole order names a folder that has one. The order is the one of `standard`; there is
    /// only this list.
    pub fn standard_with(env: &HookEnv, goal: crate::direct::goal::settings::GoalSettings) -> Self {
        Self::standard_with_tools(
            env,
            goal,
            crate::direct::tools::settings::Settings::from_env(),
        )
    }

    /// As [`standard_with`](Self::standard_with) with these tool settings too: the kill switch of the tool server (`AGENTD_TOOLS_MODE`) is read from
    /// the environment, which a test cannot change, so the list takes it as a value. There is only this list.
    pub fn standard_with_tools(
        env: &HookEnv,
        goal: crate::direct::goal::settings::GoalSettings,
        tools: crate::direct::tools::settings::Settings,
    ) -> Self {
        // Issue 1155: the message module tells the goal module of each message it delivers.
        let feed = Arc::new(UserMessages::default());
        let modules = [
            crate::direct::transcript::hook(env),
            crate::direct::goal::hook_hearing(env, goal, &feed),
            crate::direct::research::hook(env),
            crate::direct::tools::hook_for(env, tools),
            crate::direct::attachments::hook(env),
            crate::toolchains::hook(env),
            crate::direct::engine_config::hook(env),
            crate::direct::skills::hook(env),
            crate::direct::continue_from::hook(env),
            crate::direct::decisions::hook(env),
            crate::direct::report::hook(env),
            crate::direct::messages::hook_telling(env, feed.clone()),
        ];
        let hooks = Self::new(modules.into_iter().flatten().collect()).with_log(env.log.clone());
        let _ = hooks.inner.feed.set(feed);
        hooks
    }

    /// Where the "module disabled" lines go. The first log given is kept; a set that already has one ignores a later call.
    pub fn with_log(self, log: Arc<dyn LogSink>) -> Self {
        let _ = self.inner.log.set(log);
        self
    }

    /// The limits of the asynchronous hooks. Builder methods apply before the set is shared; a shared set keeps its settings.
    pub fn with_limits(mut self, limits: Limits) -> Self {
        if let Some(i) = Arc::get_mut(&mut self.inner) {
            i.limits = limits;
        }
        self
    }

    pub fn is_empty(&self) -> bool {
        self.inner.slots.is_empty()
    }

    /// Issue 1335: a handle that reaches this set while something else holds it, and keeps nothing alive ([`WeakHooks`]).
    pub fn downgrade(&self) -> WeakHooks {
        WeakHooks {
            inner: Arc::downgrade(&self.inner),
        }
    }

    /// Issue 1335: the source of the modules' part of the live usage figure for the recorder ([`EventRecorder::send_live_usage`]). It holds
    /// the set weakly, because the modules hold the recorder: once the turn has let the set go the source adds nothing and keeps nothing.
    pub fn live_outside(&self) -> crate::events::LiveOutside {
        let weak = self.downgrade();
        Arc::new(move || {
            weak.upgrade()
                .and_then(|h| h.usage_outside_prompts_so_far())
        })
    }

    /// The feed of the user's messages of the standard set; `None` for a set built from a list of modules.
    pub fn user_messages(&self) -> Option<&Arc<UserMessages>> {
        self.inner.feed.get()
    }

    /// The names of the registered modules, in order.
    pub fn names(&self) -> Vec<&'static str> {
        self.inner.slots.iter().map(|s| s.hook.name()).collect()
    }

    /// Whether module `name` is in the set and still on.
    pub fn is_live(&self, name: &str) -> bool {
        self.inner.live().any(|s| s.hook.name() == name)
    }

    /// The tap to hand to the ACP client; `None` for an empty set, so a run with no module installs nothing.
    pub fn tap(&self) -> Option<Arc<dyn WireTap>> {
        (!self.is_empty()).then(|| Arc::new(self.clone()) as Arc<dyn WireTap>)
    }

    /// Raises an event. A module that panics is switched off.
    pub fn event(&self, event: &Event<'_>) {
        if let Event::PromptSent(p) = event {
            self.inner.sent_no.store(p.no, Ordering::SeqCst);
        }
        self.inner.each("on_event", |h| h.on_event(event));
    }

    /// Issue 1163: the module whose `Prompt` won the last vote ([`Hooks::turn_end`], [`Hooks::seal`]); `None` when that vote was no
    /// prompt. The driver reads it when it starts the stage of that prompt ([`PromptSent::origin`]).
    pub fn prompt_origin(&self) -> Option<&'static str> {
        *self
            .inner
            .prompt_by
            .lock()
            .unwrap_or_else(|p| p.into_inner())
    }

    /// What the modules saw the engine spend outside the prompts that reported usage, added up; `None` when no module saw any.
    pub fn usage_outside_prompts(&self) -> Option<Usage> {
        let sum = std::cell::Cell::new(None::<Usage>);
        self.inner.each("usage_outside_prompts", |h| {
            if let Some(u) = h.usage_outside_prompts() {
                sum.set(Some(
                    sum.get()
                        .map_or(u, |s| crate::direct::summary::add_usage(s, u)),
                ));
            }
        });
        sum.get()
    }

    /// Issue 1335: what the modules have seen outside the answered prompts so far ([`DirectHook::usage_outside_prompts_so_far`]), added up;
    /// `None` when no module saw any.
    pub fn usage_outside_prompts_so_far(&self) -> Option<Usage> {
        let sum = std::cell::Cell::new(None::<Usage>);
        self.inner.each("usage_outside_prompts_so_far", |h| {
            if let Some(u) = h.usage_outside_prompts_so_far() {
                sum.set(Some(
                    sum.get()
                        .map_or(u, |s| crate::direct::summary::add_usage(s, u)),
                ));
            }
        });
        sum.get()
    }

    /// The rule files of the modules for this run ([`DirectHook::harness_rules`]), in registration order. A module that panics adds none.
    pub fn harness_rules(&self, request: &StartDirectRunRequest) -> Vec<RuleFile> {
        let out = std::sync::Mutex::new(Vec::new());
        self.inner.each("harness_rules", |h| {
            let files = h.harness_rules(request);
            out.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .extend(files);
        });
        out.into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether a module sees a round of the engine's own loop open right now, with the
    /// count of `session/prompt`s the driver has begun in the engine process that runs now.
    pub fn round_open(&self, prompts_begun: u32) -> bool {
        let open = std::cell::Cell::new(false);
        self.inner.each("round_open", |h| {
            if h.round_open(prompts_begun) {
                open.set(true);
            }
        });
        open.get()
    }

    /// Whether a module interrupted the prompt to send a user's message ([`DirectHook::interrupted_to_send`], issue 1493).
    pub fn interrupted_to_send(&self) -> bool {
        let sends = std::cell::Cell::new(false);
        self.inner.each("interrupted_to_send", |h| {
            if h.interrupted_to_send() {
                sends.set(true);
            }
        });
        sends.get()
    }

    /// The shortest pause any module asks the run to be kept open for after a seal that voted `Done` ([`DirectHook::seal_hold`], protocol
    /// 1.90.0), or `None`.
    pub fn seal_hold(&self) -> Option<Duration> {
        let hold = std::cell::Cell::new(None::<Duration>);
        self.inner.each("seal_hold", |h| {
            if let Some(d) = h.seal_hold() {
                hold.set(Some(hold.get().map_or(d, |c| c.min(d))));
            }
        });
        hold.get()
    }

    /// Whether a module says the last prompt the engine answered was a message that ended the goal loop ([`DirectHook::answered_stop`],
    /// issue 1163).
    pub fn answered_stop(&self) -> bool {
        let stop = std::cell::Cell::new(false);
        self.inner.each("answered_stop", |h| {
            if h.answered_stop() {
                stop.set(true);
            }
        });
        stop.get()
    }

    /// Whether a module says the stop it handed to the question rule asks the person to choose ([`DirectHook::asks_to_choose`], issue 1338).
    pub fn asks_to_choose(&self) -> bool {
        let choose = std::cell::Cell::new(false);
        self.inner.each("asks_to_choose", |h| {
            if h.asks_to_choose() {
                choose.set(true);
            }
        });
        choose.get()
    }

    /// Every module's [`DirectHook::before_decision_question`] (issue 1338), in the order of the set.
    pub fn before_decision_question(&self) {
        self.inner
            .each("before_decision_question", |h| h.before_decision_question());
    }

    /// The highest run number a module sees in the log of the engine process that runs now ([`DirectHook::highest_run`],
    /// issue 1035): the largest of the modules' answers, `None` when no module has one.
    pub fn highest_run(&self) -> Option<u64> {
        let highest = std::cell::Cell::new(None::<u64>);
        self.inner.each("highest_run", |h| {
            if let Some(n) = h.highest_run() {
                highest.set(Some(highest.get().map_or(n, |m| m.max(n))));
            }
        });
        highest.get()
    }

    /// Shows a batch of controls to the modules.
    pub fn controls(&self, controls: &[PendingControl]) {
        // Issue 1281: a model the user asked for is kept with its message for the driver, which switches before the prompt that carries
        // that message. A later request for the same message replaces the earlier one.
        for c in controls {
            if let PendingControl::SwitchModel { message_id, model } = c {
                let mut kept = self
                    .inner
                    .requested
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                kept.retain(|(id, _)| id != message_id);
                if kept.len() >= MAX_REQUESTED {
                    kept.pop_front();
                }
                kept.push_back((message_id.clone(), model.clone()));
            }
        }
        self.inner.each("on_controls", |h| h.on_controls(controls));
    }

    /// Issue 1281: the id of the user's message the next prompt the driver sends carries, from the modules
    /// that send messages ([`DirectHook::carried_message`]); `Some(None)` when such a module carries none, `None` when no module sends
    /// messages. The first module that names a message is heard.
    pub fn carried_message(&self) -> Option<Option<String>> {
        let out = std::sync::Mutex::new(None::<Option<String>>);
        self.inner.each("carried_message", |h| {
            if let Some(c) = h.carried_message() {
                let mut o = out
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !matches!(*o, Some(Some(_))) {
                    *o = Some(c);
                }
            }
        });
        out.into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Issue 1410: the marks the modules give the prompt `text` that goes out now ([`DirectHook::prompt_mark`]), in the order of the
    /// modules; empty when none gives one.
    pub fn prompt_marks(&self, text: &str) -> Vec<String> {
        let out = std::sync::Mutex::new(Vec::new());
        self.inner.each("prompt_mark", |h| {
            if let Some(m) = h.prompt_mark(text) {
                out.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(m);
            }
        });
        out.into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Issue 1281: the model the user asked for with the message the next prompt carries, with that message's id, once: the driver takes it
    /// before that prompt ([`Self::carried_message`]). A request whose message never goes out (one the service refused, one the user
    /// withdrew) is never taken, so it never switches the run. A set in which no module sends messages ([`Self::carried_message`] `None`:
    /// a test's own set; a run whose message module is off takes no message at all) takes the newest request at the next prompt.
    pub fn take_requested_model(&self) -> Option<(String, String)> {
        let carried = self.carried_message();
        let mut kept = self
            .inner
            .requested
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        match carried {
            None => {
                let newest = kept.pop_back();
                kept.clear();
                newest
            }
            Some(None) => None,
            Some(Some(id)) => {
                let at = kept.iter().position(|(m, _)| *m == id)?;
                kept.remove(at)
            }
        }
    }

    /// Asks every module before the repository is restored. The first `Err` (a module's own words, or a panic or a timeout named with
    /// the module) ends the run as "did not start".
    pub async fn restore(&self, ctx: &mut RestoreCtx<'_>) -> Result<(), String> {
        let i = &self.inner;
        for slot in i.live() {
            let name = slot.hook.name();
            match i
                .call("on_restore", i.limits.restore, || {
                    slot.hook.on_restore(&mut *ctx)
                })
                .await
            {
                Ok(Ok(())) => {}
                Ok(Err(why)) => return Err(why),
                Err(why) => {
                    i.disable(slot, &why);
                    return Err(format!("module {name} {why}"));
                }
            }
        }
        Ok(())
    }

    /// Asks every module before the engine starts; see [`Self::restore`] for how a failure ends the run.
    pub async fn startup(&self, ctx: &mut StartupCtx<'_>) -> Result<(), String> {
        let i = &self.inner;
        for slot in i.live() {
            let name = slot.hook.name();
            match i
                .call(
                    "on_startup",
                    slot.hook.startup_limit(i.limits.startup),
                    || slot.hook.on_startup(&mut *ctx),
                )
                .await
            {
                Ok(Ok(())) => {}
                Ok(Err(why)) => return Err(why),
                Err(why) => {
                    i.disable(slot, &why);
                    return Err(format!("module {name} {why}"));
                }
            }
        }
        Ok(())
    }

    /// The vote of a turn end ([`DirectHook::on_turn_end`]).
    /// Issue 1233: the prompt of the resume the ladder is about to send: `resume` itself, or [`resume_with`] the words of the first module
    /// that answers [`DirectHook::on_resume`]. With no module it awaits nothing.
    pub async fn resume(&self, resume: &str, time_left: Duration) -> String {
        let i = &self.inner;
        let ask = ResumeAsk { resume, time_left };
        for slot in i.live() {
            match i
                .call("on_resume", i.limits.decision, || slot.hook.on_resume(&ask))
                .await
            {
                Ok(Some(words)) => return resume_with(resume, &words),
                Ok(None) => {}
                Err(why) => i.disable(slot, &why),
            }
        }
        resume.to_string()
    }

    /// Issue 1257: the session's first prompt: `prompt` itself, or [`first_prompt_with`] the words of the first module that answers
    /// [`DirectHook::on_first_prompt`]. With no module it awaits nothing. Issue 590: then every live module's
    /// [`DirectHook::first_prompt_note`] is asked, in module order, and the notes are kept for the wire ([`Hooks::first_prompt_notes`]).
    pub async fn first_prompt(&self, prompt: &str, time_left: Duration) -> String {
        let i = &self.inner;
        let ask = FirstPromptAsk { prompt, time_left };
        let mut asked = prompt.to_string();
        for slot in i.live() {
            match i
                .call("on_first_prompt", i.limits.decision, || {
                    slot.hook.on_first_prompt(&ask)
                })
                .await
            {
                Ok(Some(words)) => {
                    asked = first_prompt_with(prompt, &words);
                    break;
                }
                Ok(None) => {}
                Err(why) => i.disable(slot, &why),
            }
        }
        let mut notes: Vec<String> = Vec::new();
        for slot in i.live() {
            match catch_unwind(AssertUnwindSafe(|| slot.hook.first_prompt_note())) {
                Ok(Some(note)) if !note.trim().is_empty() => notes.push(note),
                Ok(_) => {}
                Err(_) => i.disable(slot, "panicked in first_prompt_note"),
            }
        }
        if let Ok(mut kept) = i.first_notes.lock() {
            *kept = (!notes.is_empty()).then(|| notes.join("\n\n"));
        }
        asked
    }

    /// Issue 590: the harness notes of the first prompt ([`DirectHook::first_prompt_note`], joined by blank lines) while no prompt that
    /// carried them was answered; `None` when there are none.
    pub fn first_prompt_notes(&self) -> Option<String> {
        self.inner.first_notes.lock().ok().and_then(|n| n.clone())
    }

    /// Issue 590: a prompt that carried the notes was answered: they are not sent again.
    pub fn first_prompt_notes_sent(&self) {
        if let Ok(mut n) = self.inner.first_notes.lock() {
            *n = None;
        }
    }

    pub async fn turn_end(&self, end: &TurnEnd<'_>) -> TurnVote {
        self.vote(false, false, end).await.0
    }

    /// [`Hooks::turn_end`] with what the poll heard about the engine: true when a module voted in this poll that the engine
    /// still works by itself (a [`TurnVote::Wait`]), also when the prompt of another module replaced that wait in the vote. A
    /// [`TurnVote::WaitIdle`] is not such a vote.
    pub async fn turn_end_heard(&self, end: &TurnEnd<'_>) -> (TurnVote, bool) {
        self.vote(false, false, end).await
    }

    /// The vote of the seal ([`DirectHook::on_seal`]).
    pub async fn seal(&self, end: &TurnEnd<'_>) -> TurnVote {
        self.vote(true, false, end).await.0
    }

    /// Issue 1360: the vote of the seal that the review round follows ([`DirectHook::on_seal_before_round`]); the same rules as [`Hooks::seal`].
    pub async fn seal_before_round(&self, end: &TurnEnd<'_>) -> TurnVote {
        self.vote(true, true, end).await.0
    }

    /// Issue 1354: the vote of the seal while the driver holds for a check result ([`DirectHook::on_seal_before_hold`]); the same rules as
    /// [`Hooks::seal`].
    pub async fn seal_before_hold(&self, end: &TurnEnd<'_>) -> TurnVote {
        let i = &self.inner;
        let mut best = TurnVote::Done;
        let mut by: Option<&'static str> = None;
        for slot in i.live() {
            let told = TurnEnd {
                engine_working: false,
                ..*end
            };
            match i
                .call("on_seal", i.limits.decision, || {
                    slot.hook.on_seal_before_hold(&told)
                })
                .await
            {
                Ok(stop @ (TurnVote::Stop { .. } | TurnVote::StopUnlessAsked { .. })) => {
                    *i.prompt_by.lock().unwrap_or_else(|p| p.into_inner()) = None;
                    return stop;
                }
                Ok(prompt @ TurnVote::Prompt(_)) => {
                    best = prompt;
                    by = Some(slot.hook.name());
                }
                // At the seal a wait is no opinion.
                Ok(_) => {}
                Err(why) => i.disable(slot, &why),
            }
        }
        *i.prompt_by.lock().unwrap_or_else(|p| p.into_inner()) =
            by.filter(|_| matches!(best, TurnVote::Prompt(_)));
        best
    }

    /// The vote of a poll, and whether a module voted in it that the engine still works by itself.
    async fn vote(&self, seal: bool, before_round: bool, end: &TurnEnd<'_>) -> (TurnVote, bool) {
        let i = &self.inner;
        let what = if seal { "on_seal" } else { "on_turn_end" };
        let mut best = TurnVote::Done;
        // Issue 1163: the module whose prompt is `best`.
        let mut by: Option<&'static str> = None;
        // A module that votes `Wait` says the engine is still working by itself. Every module asked after it in this poll is told
        // (`TurnEnd.engine_working`), so a prompt it votes is known to go to a busy engine. At the seal a `Wait` is no opinion.
        let mut working = !seal && end.engine_working;
        for slot in i.live() {
            let told = TurnEnd {
                engine_working: working,
                ..*end
            };
            let asked = i
                .call(what, i.limits.decision, || {
                    if before_round {
                        slot.hook.on_seal_before_round(&told)
                    } else if seal {
                        slot.hook.on_seal(&told)
                    } else {
                        slot.hook.on_turn_end(&told)
                    }
                })
                .await;
            match asked {
                Ok(TurnVote::Done) => {}
                Ok(stop @ (TurnVote::Stop { .. } | TurnVote::StopUnlessAsked { .. })) => {
                    *i.prompt_by.lock().unwrap_or_else(|p| p.into_inner()) = None;
                    return (stop, working);
                }
                Ok(prompt @ TurnVote::Prompt(_)) => {
                    best = prompt;
                    by = Some(slot.hook.name());
                }
                // A wait gives way to a prompt, whichever module voted first; of two waits the shorter holds. At the seal it is no opinion.
                Ok(TurnVote::Wait { until }) if !seal => {
                    working = true;
                    best = match best {
                        // Beside a wait that is not work, the work wait wins.
                        TurnVote::Wait { until: other } | TurnVote::WaitIdle { until: other } => {
                            TurnVote::Wait {
                                until: other.min(until),
                            }
                        }
                        prompt @ TurnVote::Prompt(_) => prompt,
                        _ => TurnVote::Wait { until },
                    };
                }
                // A wait that is not the engine at work. It keeps the run open as a `Wait` does and says nothing about the engine:
                // `working` stays as it is, for the modules asked after it and for the driver.
                Ok(TurnVote::WaitIdle { until }) if !seal => {
                    best = match best {
                        TurnVote::Wait { until: other } => TurnVote::Wait {
                            until: other.min(until),
                        },
                        TurnVote::WaitIdle { until: other } => TurnVote::WaitIdle {
                            until: other.min(until),
                        },
                        prompt @ TurnVote::Prompt(_) => prompt,
                        _ => TurnVote::WaitIdle { until },
                    };
                }
                Ok(TurnVote::Wait { .. } | TurnVote::WaitIdle { .. }) => {}
                // A module that gives no answer counts as having no opinion.
                Err(why) => i.disable(slot, &why),
            }
        }
        *i.prompt_by.lock().unwrap_or_else(|p| p.into_inner()) =
            by.filter(|_| matches!(best, TurnVote::Prompt(_)));
        let best = match best {
            TurnVote::Wait { until } => TurnVote::Wait {
                until: until.max(MIN_WAIT),
            },
            TurnVote::WaitIdle { until } => TurnVote::WaitIdle {
                until: until.max(MIN_WAIT),
            },
            other => other,
        };
        (best, working)
    }

    /// Tells every module the engine is gone.
    pub async fn shutdown(&self, env: &HookEnv, classified: &Classified) {
        let i = &self.inner;
        let end = Shutdown { env, classified };
        for slot in i.live() {
            if let Err(why) = i
                .call("on_shutdown", i.limits.shutdown, || {
                    slot.hook.on_shutdown(&end)
                })
                .await
            {
                i.disable(slot, &why);
            }
        }
    }

    /// Lets every module add its members to the built `summary.json` before it is checked and uploaded; a module that panics or does not
    /// answer within [`Limits::finalize`] is switched off, as at finalize.
    pub async fn summary(
        &self,
        env: &HookEnv,
        classified: &Classified,
        summary: &mut DirectSummary,
        work_files: Option<u32>,
    ) {
        let i = &self.inner;
        for slot in i.live() {
            if let Err(why) = i
                .call("on_summary", i.limits.finalize, || {
                    slot.hook.on_summary(SummaryCtx {
                        env,
                        classified,
                        summary: &mut *summary,
                        work_files,
                    })
                })
                .await
            {
                i.disable(slot, &why);
            }
        }
    }

    /// Tells every module the head is delivered and lets it work on it, each within [`Limits::report`]. Returns the first create-only
    /// report-object conflict a module signals; the module already recorded its one event. `more_run_time` (issue 1339): the invocation
    /// said the run has time for a report session after this one (`slice.reportSessionOk`).
    #[allow(clippy::too_many_arguments)]
    pub async fn report(
        &self,
        env: &HookEnv,
        classified: &Classified,
        head_sha: &str,
        bundle: &Path,
        bundle_uri: &str,
        time_left: Duration,
        more_run_time: bool,
    ) -> ReportOutcome {
        let i = &self.inner;
        let conflict = std::sync::OnceLock::new();
        let pin = std::sync::OnceLock::new();
        let owed = std::sync::OnceLock::new();
        let report = Report {
            env,
            classified,
            head_sha,
            bundle,
            bundle_uri,
            time_left,
            more_run_time,
            conflict: &conflict,
            pin: &pin,
            owed: &owed,
        };
        for slot in i.live() {
            if let Err(why) = i
                .call(
                    "on_report",
                    report_ceiling(&i.limits, slot.hook.report_time(), time_left),
                    || slot.hook.on_report(&report),
                )
                .await
            {
                i.disable(slot, &why);
            }
        }
        ReportOutcome {
            conflict: conflict.get().copied(),
            pin: pin.get().cloned(),
            owed: owed.get().is_some(),
        }
    }

    /// Lets every module flush and change the `turn-complete` request before it is posted.
    pub async fn finalize(
        &self,
        env: &HookEnv,
        classified: &Classified,
        complete: &mut TurnCompleteRequest,
    ) {
        let i = &self.inner;
        for slot in i.live() {
            if let Err(why) = i
                .call("on_finalize", i.limits.finalize, || {
                    slot.hook.on_finalize(Finalize {
                        env,
                        classified,
                        complete: &mut *complete,
                    })
                })
                .await
            {
                i.disable(slot, &why);
            }
        }
    }
}

impl WireTap for Hooks {
    fn wire(&self, dir: Dir, msg: &Value, stale: bool) {
        let i = &self.inner;
        let seq = i.wire_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let wire = Wire {
            seq,
            dir,
            msg,
            stale,
        };
        i.each("on_wire", |h| h.on_wire(&wire));
        // Issue 1163: the prompt of the last `PromptSent` was written and flushed.
        if dir == Dir::ToEngine
            && msg.get("method").and_then(Value::as_str) == Some("session/prompt")
        {
            let no = i.sent_no.load(Ordering::SeqCst);
            self.event(&Event::PromptWritten { no });
        }
        // agentd's own `session/cancel` is also an event, raised after the message was seen.
        if dir == Dir::ToEngine
            && msg.get("method").and_then(Value::as_str) == Some("session/cancel")
        {
            let session_id = msg
                .pointer("/params/sessionId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            self.event(&Event::Cancel { session_id });
        }
    }
}
