//!
//! The command time limit of the second engine never reached the pinned engine because every check looked at what agentd wrote and none
//! started the engine with it.
//!
//! What [`standalone`] is not: the whole startup of a direct run. What `direct/mod.rs` adds after [`base_env`] (the mypy cache folder, the package
//! proxy, cargo, containers, the sandbox's tool names, what the modules add at startup) is not in it.
//!
//! git's safe folders of a run ([`git_safe_directories`], issue 1214) are no part of the block: no `GIT_` variable is added to it, because
//! simple-git 4.1 and newer refuse a task whose `.env()` carries one. A direct run writes them into the engine's `<home>/.gitconfig`
//! (`workspace::write_engine_gitconfig`) and [`standalone`] does the same in its own home, so git reads them in every command that keeps
//! the engine's `HOME`, also a command that sets `GIT_CONFIG_COUNT` itself and the process git starts to serve a local clone or fetch.
//! A command that names its own `HOME` or `GIT_CONFIG_GLOBAL` reads none of them.

use super::direct::{direct_launch_argv, launch_env, model_idle_env, run_limit, wait_env};
use super::layout::{check_kill_switches, config_layout, config_root_env, lock_settings};
use super::user_settings::{CommandSeconds, Effort, UserSettings, check_command_limit};
use crate::emit::{EmitContext, acp_model_value, aws_env, emit_engine_for, emit_profile};
use harness_core::engine_profile::{fixtures_dir, load_profile, resolve_launch};
use harness_protocol::common::Transport;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The AWS key names no engine launch carries: the engine reaches AWS through the `agent` profile only (root invariant 2).
const AWS_KEY_NAMES: [&str; 4] = [
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AWS_BEARER_TOKEN_BEDROCK",
];

/// What [`base_env`] is made of.
#[derive(Clone, Debug)]
pub struct BaseEnv<'a> {
    pub home: &'a Path,
    pub tmp: &'a Path,
    pub engine: &'a str,
    /// The profile's launch environment, rendered (`ResolvedLaunch.env`).
    pub profile_env: &'a BTreeMap<String, String>,
    /// What the engine's emitter added (`Emitted.env`).
    pub built_in: BTreeMap<String, String>,
    pub settings: &'a UserSettings,
    /// The AWS environment of the `agent` profile (`emit::aws_env`).
    pub aws: BTreeMap<String, String>,
    /// The profile's `envRemove`.
    pub env_remove: &'a [String],
    /// Issue 1195: the run's silence limit (`providerSilenceS`, or the default), from which a Cline launch gets its idle limit of one model
    /// request ([`model_idle_env`]). `None` sets no such limit.
    pub silence: Option<Duration>,
}

/// The engine's environment as a direct run starts it, before the package proxy, cargo, containers and the modules add theirs: `HOME`, `TMPDIR`
/// and `USER`; the profile's launch environment; the emitter's; the user's engine settings ([`launch_env`]); the bound of a wait on a background
/// job ([`wait_env`]); the idle limit of one model request ([`model_idle_env`], issue 1195); the AWS profile; then the removals (the profile's
/// and the four AWS key names); and `PYTHONDONTWRITEBYTECODE`. A later source wins over an earlier one. agentd adds no `GIT_` variable
/// (issue 1214): git's safe folders of the run ([`git_safe_directories`]) go into the engine's `<home>/.gitconfig`
/// (`workspace::write_engine_gitconfig`), and a `GIT_CONFIG_COUNT` sequence that the profile or the emitter set passes through as it is.
pub fn base_env(b: BaseEnv<'_>) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = [
        ("HOME", b.home.display().to_string()),
        ("TMPDIR", b.tmp.display().to_string()),
        ("USER", "agent".to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    env.extend(b.profile_env.clone());
    env.extend(b.built_in);
    env.extend(launch_env(b.engine, b.settings));
    if let Some((var, seconds)) = wait_env(b.engine, b.settings) {
        env.insert(var.to_string(), seconds);
    }
    if let Some((var, ms)) = b.silence.and_then(|s| model_idle_env(b.engine, s)) {
        env.insert(var.to_string(), ms);
    }
    env.extend(b.aws);
    for k in b.env_remove.iter().map(String::as_str).chain(AWS_KEY_NAMES) {
        env.remove(k);
    }
    env.insert("PYTHONDONTWRITEBYTECODE".into(), "1".into());
    env
}

/// git's setting for a folder it works in whoever the folder belongs to.
pub const SAFE_DIRECTORY: &str = "safe.directory";
/// The folders of a run that git is told are safe to work in, as values of `safe.directory`: the run's repository, what is inside
/// it, and what is inside the run's temp folder. A folder that is no absolute path gives no value (git warns about one).
///
/// Why they are needed. git works in a repository only when its folders belong to the user it runs as. The checkout is on the session
/// storage, and agentd gives the checkout and its `.git` to the engine's user by name, so the repository itself passes. What the engine's
/// user makes on that storage later can be reported as root's (measured for a file the engine's own test run wrote there). The review
/// round asks for a scratch worktree under the temp folder (`git worktree add --detach "$(mktemp -d)/base" BASE`), and git refused every
/// command in the scratch copy (`detected dubious ownership`): the worktree's folder inside the repository's `.git`
/// (`.git/worktrees/<name>`) is made on that storage by the engine's user, and with that one folder root's git refuses in the same
/// words. A submodule and a repository the project's tests make inside the checkout can meet the same mismatch.
///
/// Why these forms. git compares the setting with the work tree of the repository it is about to use. A scratch worktree has a name of
/// its own, so the temp folder needs git's leading-path form (`<folder>/*`, git 2.46 and newer; the worker image has a newer one). The
/// repository is named itself and with the same form for what is inside it. Nothing else is named and the wildcard `*` is never used: a
/// repository anywhere else on the machine is checked as before. Every folder named here is the run's own: only the engine's user, and
/// agentd for it, write there. For a repository at one of these paths git's owner check no longer decides; nothing else about a
/// repository is checked or changed. They are written into the engine's `<home>/.gitconfig` (`workspace::write_engine_gitconfig`, issue
/// 1214), so git reads them in every command that keeps the engine's `HOME`: a command that sets `GIT_CONFIG_COUNT` itself keeps them, the
/// process git starts to serve a local clone, fetch or `ls-remote` keeps `HOME` and reads them, and so do the children of tool-server
/// tools, which keep `HOME`. A command that names its own `HOME` or `GIT_CONFIG_GLOBAL` reads none of them, and `git -c safe.directory=
/// <command>` empties the list for one command, so git's owner check decides. agentd's own git calls do not read them (they point
/// git's global configuration at nothing and carry their own guards), and no ownership or mode is changed.
pub fn git_safe_directories(repo: &Path, tmp: &Path) -> Vec<String> {
    let mut values = Vec::new();
    if repo.is_absolute() {
        values.push(repo.display().to_string());
        values.push(format!("{}/*", repo.display()));
    }
    if tmp.is_absolute() {
        values.push(format!("{}/*", tmp.display()));
    }
    values
}

/// What [`standalone`] builds a launch from.
#[derive(Clone, Copy, Debug)]
pub struct Standalone<'a> {
    pub engine: &'a str,
    /// The folder of the engine profiles (`engine/profiles`). Templates and fixtures are read from the folder two levels above it, the root the
    /// profile's own paths start from.
    pub profiles_dir: &'a Path,
    /// A folder of the caller's own; `data`, `config`, `home`, `tmp` and `repo` are made in it.
    pub root: &'a Path,
    pub model: &'a str,
    pub region: &'a str,
    /// `commands.timeout_seconds` as a user would set it; `None` is a run with no engine settings.
    pub command_timeout_s: Option<u32>,
    /// A stand-in knob the product never sets: the model endpoint of a local stand-in.
    pub endpoint: Option<&'a str>,
    /// A stand-in knob the product never sets: how long the engine keeps a folder's services without session activity.
    pub idle_timeout: Option<&'a str>,
}

/// A whole engine launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub argv: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
    /// The files the emitter wrote.
    pub files: Vec<PathBuf>,
    /// The line the engine writes to its error log when the launch's command time limit is in force; `None` for a launch that has no such sign.
    pub ready_line: Option<String>,
}

/// The output-token cap and the context window of the stand-in model: a direct run takes both from the request's model.
const STAND_IN_LIMITS: (u32, u32) = (64_000, 1_000_000);

/// A whole engine launch in `root`, built from the calls a direct run makes, in its order, without the run's modules, proxy, cargo and sandbox:
/// the layout, the emitter, the profile's launch, the direct run's arguments, [`base_env`], the locked settings, the root variable, the kill
/// switch check, the command time limit read-back and the engine's last word on its environment (no tool server). Its home gets the engine's
/// git configuration as a direct run's does (`workspace::write_engine_gitconfig`: the agent identity and the safe folders of `repo` and
/// `tmp`; a file already there is kept). It names the `agent` profile
/// in the environment and writes no AWS profile: the caller puts its own stand-in credentials file at the path `AWS_CONFIG_FILE` names. No network,
/// no AWS call.
pub fn standalone(s: &Standalone<'_>) -> Result<Launch, String> {
    let (data_dir, config_dir, home, tmp, repo) = (
        s.root.join("data"),
        s.root.join("config"),
        s.root.join("home"),
        s.root.join("tmp"),
        s.root.join("repo"),
    );
    for dir in [&data_dir, &config_dir, &home, &tmp, &repo] {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    crate::workspace::write_engine_gitconfig(
        &crate::checked_write::Host,
        &home,
        &git_safe_directories(&repo, &tmp),
    )
    .map_err(|e| format!("engine home: {e}"))?;
    let profile = load_profile(&s.profiles_dir.join(format!("{}.toml", s.engine)))
        .map_err(|e| format!("engine profile: {e}"))?;
    let templates_root = s
        .profiles_dir
        .parent()
        .and_then(Path::parent)
        .unwrap_or(s.profiles_dir);
    let layout = config_layout(s.engine, &config_dir);
    layout
        .prepare()
        .map_err(|e| format!("engine config root: {e}"))?;
    let command_timeout = match s.command_timeout_s {
        Some(n) => Some(CommandSeconds::new(n).ok_or_else(|| {
            format!(
                "the command time limit must be {} to {} seconds",
                CommandSeconds::MIN,
                CommandSeconds::MAX
            )
        })?),
        None => None,
    };
    let settings = UserSettings {
        command_timeout,
        ..UserSettings::default()
    };
    let ectx = EmitContext {
        engine: s.engine.to_string(),
        model: s.model.to_string(),
        region: s.region.to_string(),
        data_dir: data_dir.clone(),
        config_dir: config_dir.clone(),
        agentd_exe: PathBuf::from("/opt/harness/bin/agentd"),
        socket: s.root.join("creds.sock"),
        max_output_tokens: Some(STAND_IN_LIMITS.0),
        context_tokens: Some(STAND_IN_LIMITS.1),
        compaction: None,
        command_limit_ms: run_limit(s.engine, &settings).map(CommandSeconds::millis),
        workspace: Some(repo.clone()),
    };
    let built_in =
        emit_engine_for(&ectx, &profile.version).map_err(|e| format!("engine config: {e}"))?;
    let vars: BTreeMap<&str, String> = [
        ("workspace", repo.display().to_string()),
        ("dataDir", data_dir.display().to_string()),
        ("configDir", config_dir.display().to_string()),
        ("model", s.model.to_string()),
        ("region", s.region.to_string()),
        (
            "fixtures",
            fixtures_dir(templates_root, &profile.name)
                .display()
                .to_string(),
        ),
    ]
    .into();
    emit_profile(&profile, templates_root, &vars)
        .map_err(|e| format!("profile config emitters: {e}"))?;
    let launch = resolve_launch(&profile, Transport::Acp, &vars)
        .map_err(|e| format!("engine launch: {e}"))?;
    let argv = direct_launch_argv(s.engine, launch.argv.clone(), Effort::Default);
    let files = built_in.files.clone();
    let mut env = base_env(BaseEnv {
        home: &home,
        tmp: &tmp,
        engine: s.engine,
        profile_env: &launch.env,
        built_in: built_in.env,
        settings: &settings,
        aws: aws_env(&ectx, &config_dir.join("aws/config")),
        env_remove: &launch.env_remove,
        silence: None,
    });
    if let Some(k) = &launch.model_env {
        env.insert(k.clone(), acp_model_value(s.engine, s.model));
    }
    if s.endpoint.is_some() || s.idle_timeout.is_some() {
        super::config::stand_in(s.engine, &mut env, s.endpoint, s.idle_timeout)
            .map_err(|e| format!("stand-in knobs: {e}"))?;
    }
    let locked = lock_settings(s.engine, &layout, &[], &mut env)
        .map_err(|e| format!("engine settings: {e}"))?;
    let (root_var, root_value) = config_root_env(&layout);
    env.insert(root_var.to_string(), root_value);
    check_kill_switches(s.engine, &env, locked.as_deref())?;
    check_command_limit(s.engine, &config_dir, &env, &settings)?;
    super::config::finalize_env(
        s.engine,
        &profile.version,
        profile.mcp.as_ref(),
        templates_root,
        &[],
        &mut env,
    )
    .map_err(|e| format!("engine environment: {e}"))?;
    let ready_line = super::config::ready_line(s.engine, &env);
    Ok(Launch {
        argv,
        env,
        cwd: repo,
        files,
        ready_line,
    })
}
