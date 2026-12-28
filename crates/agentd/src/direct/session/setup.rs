//! Steps 1 to 3, 5 and 8 of the start: who the engine runs as, the request, the engine's profile and its folders, and what of the repository
//! is set aside for it.

use crate::direct::*;

/// How the engine is confined and who it runs as.
#[derive(Clone, Copy)]
pub struct EngineUser {
    pub mode: Mode,
    pub identity: Identity,
    /// The engine's user and group, when agentd starts it as another user.
    pub owner: Option<(u32, u32)>,
}

/// Step 1: refuses a deployment that cannot confine its engine before anything is fetched or placed.
pub async fn engine_user(app: &App, deps: &Deps, st: &mut State) -> Result<EngineUser, String> {
    let cfg = &app.cfg;
    // 1. how the engine is kept away from agentd's secrets: the deployment's mode, checked before anything is fetched or placed. A
    // mode that is not one, a conflict with the engine user, or a kernel that cannot give the Landlock domain ends the run here: no engine starts.
    let mode = cfg
        .engine_sandbox
        .resolve(cfg.engine_user.as_deref())
        .map_err(named("engine sandbox"))?;
    // 1b. who the engine runs as: the nobody route by default in the `landlock` mode, agentd's own user when the deployment says so. A word that
    // is not one, a machine that cannot make the namespaces and a helper that does not work end the run here as well.
    let identity = if mode == Mode::Landlock {
        let identity = cfg
            .engine_identity
            .resolve()
            .map_err(named("engine sandbox"))?;
        deps.preflight.check().map_err(named("engine sandbox"))?;
        if identity == Identity::Nobody {
            deps.identity
                .check(&cfg.identity_helper)
                .map_err(named("engine sandbox"))?;
        }
        identity
    } else {
        Identity::Agentd
    };
    st.engine_identity = Some(match mode {
        Mode::Landlock => identity.word().to_string(),
        Mode::Uid => cfg
            .engine_user
            .as_deref()
            .map_or_else(|| Identity::Agentd.word().to_string(), word_of_user),
    });
    // 1c. who the engine runs as under the uid split: resolved once, here, before anything is fetched or placed. A root agentd that cannot
    // resolve the named engine user ends the run, and the engine never starts as root; no user named, or an agentd known not to be root, is a start
    // without the split as before.
    let owner = resolve_engine_identity(deps.engine_users.as_ref(), cfg.engine_user.as_deref())
        .await
        .map_err(|why| {
            app.log
                .line(&format!("direct turn engine user refused: {why}"));
            format!("engine user: {why}")
        })?;
    Ok(EngineUser {
        mode,
        identity,
        owner,
    })
}

/// The run's request with its members checked again and typed.
pub struct Asked {
    pub start: StartDirectRunRequest,
    pub user_settings: UserSettings,
    pub memory_guard: Option<memory_guard::Config>,
    pub idle_retries: u32,
    pub allowed: Vec<String>,
}

/// Step 2: the request, fetched, checked against its hash and parsed; `turn.started` once its rules are known.
pub async fn read_request(reads: &StartReads<'_>, st: &mut State) -> Result<Asked, String> {
    let Session {
        app, req, hook_env, ..
    } = reads.session;
    let request_file = hook_env.agent_data.join("input/request.json");
    // An answer of the storage service that may be another one a moment later is asked for again ([`StartReads::get`]).
    reads
        .get("request.json", &req.request.uri, &request_file)
        .await
        .map_err(named("request.json"))?;
    let owner_only = std::os::unix::fs::PermissionsExt::from_mode(0o600);
    let _ = std::fs::set_permissions(&request_file, owner_only);
    let bytes = std::fs::read(&request_file).map_err(named("request.json"))?;
    let start = request::parse_request(&bytes, &req.request.sha256)?;
    request::check_rules(&start.rules)?;
    request::check_limits_member(start.limits.as_ref())?;
    // The user's engine settings (protocol 1.39.0): checked again here, before anything is placed, and typed; a request with none has none.
    let user_settings = request::engine_settings(&start, &req.engine)?;
    // The user's review member (protocol 1.44.0): checked again with the one check `ham` and control-api call, before anything is placed.
    review::check_member(start.review.as_ref())?;
    // The settings of the memory guard: checked again here, before anything is placed; `None` when the run switched it off.
    let memory_guard = request::memory_guard(&start)?;
    // The resumes on the chosen route after the engine's own idle timeout (issues 1130 and 1138): checked again here, before anything is
    // placed; the failover plan gets them.
    let idle_retries = request::idle_timeout_retries(&start)?;
    // Issue 1281: the run's approved model list, checked again; a run whose own model is not on it ends here, before any model call.
    let allowed = request::allowed_models(&start, &req.model.id)?;
    st.request_sha = req.request.sha256.clone();
    st.prompt_bytes = start.prompt.len() as u64;
    st.nudge_max = start.nudge.as_ref().map(|n| n.max_nudges);
    st.rules = rule_refs(&start.rules);
    if !start.rules.is_empty() {
        let manifest = rules_manifest(&start.rules);
        let digest = rules_digest(&manifest);
        app.log.line(&format!(
            "direct turn rules manifest: {} entries, digest {digest}",
            manifest.entries.len()
        ));
        st.manifest = Some(manifest);
        st.digest = Some(digest);
    }
    record_started(&hook_env.rec, req, st);
    Ok(Asked {
        start,
        user_settings,
        memory_guard,
        idle_retries,
        allowed,
    })
}

/// The profile of the run's engine; its version and the hash of its binary go to the state.
pub async fn engine_profile(
    Session { app, req, .. }: Session<'_>,
    st: &mut State,
) -> Result<EngineProfile, String> {
    let profile = load_profile(&app.cfg.profiles_dir.join(format!("{}.toml", req.engine)))
        .map_err(|e| format!("engine profile {}: {e}", req.engine))?;
    st.engine_version = Some(profile.version.clone());
    // The engine binary is large: it is hashed on a blocking thread, not on an async worker.
    let binary = resolve_program(&profile.binary.path, &app.cfg.engine_path);
    st.engine_binary_sha256 = tokio::task::spawn_blocking(move || sha256_file(&binary))
        .await
        .ok()
        .flatten();
    Ok(profile)
}

/// The folders of the engine under the run's data folder.
pub struct EngineDirs {
    pub data_dir: PathBuf,
    pub config_dir: PathBuf,
    pub home: PathBuf,
    pub tmp: PathBuf,
    /// Where the harness's files for the engine go (`crate::engine::layout`): the config directory itself, or a root-owned directory beside it.
    pub layout: crate::engine::layout::ConfigLayout,
}

/// Step 3: makes the folders of the engine.
pub fn engine_dirs(req: &DirectInvocationRequest, agent_data: &Path) -> Result<EngineDirs, String> {
    let config_dir = agent_data.join("config");
    let dirs = EngineDirs {
        data_dir: agent_data.join("data"),
        home: agent_data.join("home"),
        tmp: agent_data.join("tmp"),
        layout: crate::engine::layout::config_layout(&req.engine, &config_dir),
        config_dir,
    };
    mkdirs(&[&dirs.data_dir, &dirs.config_dir, &dirs.home, &dirs.tmp])?;
    dirs.layout.prepare().map_err(named("engine config root"))?;
    Ok(dirs)
}

/// Step 5: moves the repository's own hooks, plugins and agents out of the engine's sight.
pub fn set_hooks_aside(
    app: &App,
    wt: &Worktree,
    profile: &EngineProfile,
    st: &mut State,
) -> Result<(), String> {
    let every = load_profiles(&app.cfg.profiles_dir).unwrap_or_else(|_| vec![profile.clone()]);
    let hidden =
        workspace::hide_paths(wt, &hidden_paths_union(&every)).map_err(|e| e.to_string())?;
    st.quarantined = hidden.quarantined();
    if !st.quarantined.is_empty() {
        app.log.line(&format!(
            "direct turn quarantined: {}",
            st.quarantined.join(",")
        ));
    }
    *locked(&st.hidden) = Some(hidden);
    Ok(())
}

/// Step 8: gives the engine's user what it writes.
pub async fn give_to_engine(owner: Option<(u32, u32)>, dirs: &EngineDirs, wt: &Worktree) {
    // 8. the engine user owns what it writes
    if let Some(o) = owner {
        chown_tree(
            &[
                &wt.root,
                &dirs.data_dir,
                &dirs.config_dir,
                &dirs.home,
                &dirs.tmp,
            ],
            o,
        )
        .await;
        workspace::set_engine_uid(wt, o.0);
    }
}
