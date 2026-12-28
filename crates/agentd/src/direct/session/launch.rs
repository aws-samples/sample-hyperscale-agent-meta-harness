//! Steps 7 to 9 of the start: the engine's configuration, what its environment names, its sandbox and the user's rules.

use crate::direct::*;
use harness_core::engine_profile::ResolvedLaunch;

/// The engine's configuration as written, and its launch.
pub struct Configured {
    pub ectx: EmitContext,
    pub aws_config: PathBuf,
    /// What the engine's own configuration adds to its environment.
    pub built_in: BTreeMap<String, String>,
    pub launch: ResolvedLaunch,
    pub failover: Option<FailoverPlan>,
    pub silence: Duration,
}

/// Step 7: writes the engine's configuration. The state gets the reasoning level the launch carries.
pub fn configure_engine(
    session @ Session { app, req, .. }: Session<'_>,
    asked: &Asked,
    dirs: &EngineDirs,
    profile: &EngineProfile,
    wt: &Worktree,
    st: &mut State,
) -> Result<Configured, String> {
    let cfg = &app.cfg;
    let user_settings = &asked.user_settings;
    let socket = cfg.runtime_dir.join("creds.sock");
    // Failover: the routes after the user's model. The engine's provider settings carry one output limit and one
    // window for the whole run and do not change them on a switch (measured 2026-10-15), so with routes both are the smallest of the
    // routes: no switch can send a limit a route does not allow.
    let failover = failover_plan(session, asked);
    let (max_output_tokens, context_tokens) = failover.as_ref().map_or(
        (req.model.max_output_tokens, req.model.context_tokens),
        FailoverPlan::effective_limits,
    );
    let ectx = EmitContext {
        engine: req.engine.clone(),
        model: req.model.id.clone(),
        region: req.model.region.clone(),
        data_dir: dirs.data_dir.clone(),
        config_dir: dirs.config_dir.clone(),
        agentd_exe: cfg.agentd_exe.clone(),
        socket,
        max_output_tokens: Some(max_output_tokens),
        context_tokens: Some(context_tokens),
        compaction: user_settings.compaction_block(),
        command_limit_ms: crate::engine::direct::run_limit(&req.engine, user_settings)
            .map(crate::engine::user_settings::CommandSeconds::millis),
        workspace: Some(wt.repo.clone()),
    };
    let aws_config = emit_aws_config(&ectx).map_err(named("aws config"))?;
    let built_in = emit_engine_for(&ectx, &profile.version).map_err(named("engine config"))?;
    let vars: BTreeMap<&str, String> = [
        ("workspace", wt.repo.display().to_string()),
        ("dataDir", dirs.data_dir.display().to_string()),
        ("configDir", dirs.config_dir.display().to_string()),
        ("model", req.model.id.clone()),
        ("region", req.model.region.clone()),
        (
            "fixtures",
            fixtures_dir(&cfg.fixtures_root, &profile.name)
                .display()
                .to_string(),
        ),
    ]
    .into();
    emit_profile(profile, &cfg.templates_root, &vars).map_err(named("profile config emitters"))?;
    let mut launch =
        resolve_launch(profile, Transport::Acp, &vars).map_err(named("engine launch"))?;
    // The arguments only a direct run adds (the profile is shared with the old line, which keeps its own argv). The reasoning level
    // is the user's own, else the level of the model spec; `off` and a spec with no level add none.
    let reasoning = if crate::engine::direct::has_reasoning_flag(&req.engine) {
        user_settings.reasoning_launch(req.model.default_reasoning_effort.as_deref())
    } else {
        ReasoningLaunch::NONE
    };
    launch.argv = crate::engine::direct::direct_launch_argv(
        &req.engine,
        std::mem::take(&mut launch.argv),
        reasoning.effort,
    );
    check_reasoning_launch(&launch.argv, &reasoning)?;
    if let Some(source) = reasoning.source {
        app.log.line(&format!(
            "direct reasoning: {} ({})",
            reasoning.effort.flag().unwrap_or("off"),
            match source {
                ReasoningSource::Default => "the model's default",
                ReasoningSource::Explicit => "set in your engine settings",
                ReasoningSource::Off => "switched off in your engine settings",
            }
        ));
    }
    st.reasoning_effort = reasoning.effort.flag().map(str::to_string);
    st.reasoning_source = reasoning.source.map(|s| s.word().to_string());
    // The run's silence limit, computed once: the watchdog of the prompt uses it, and the first engine's launch gets its idle limit of one model
    // request from it (issue 1195, `engine::direct::model_idle_limit`), which the detail of a try that limit ended names.
    let silence = Duration::from_secs(u64::from(
        req.provider_silence_s
            .filter(|s| *s > 0)
            .unwrap_or(crate::acp::DEFAULT_PROVIDER_SILENCE_S),
    ));
    Ok(Configured {
        silence,
        ectx,
        aws_config,
        built_in: built_in.env,
        launch,
        failover,
    })
}

/// Keeps the run's request and its test command file where the engine can read them again, and names both in its environment.
pub fn keep_request_files(
    app: &App,
    start: &StartDirectRunRequest,
    agent_data: &Path,
    env: &mut BTreeMap<String, String>,
    st: &mut State,
) {
    // Issue 1301: the prompt the run started with, byte for byte, in the context directory from the first session on, written before the
    // engine starts (the sandbox grants the folder only when it exists), and named in the engine's environment. The file is a convenience:
    // a folder that cannot be written is a log line and the run goes on without the variable.
    match ContextDir::create(agent_data).and_then(|c| c.write_task(&start.prompt)) {
        Ok(task) => {
            env.insert(
                kept_request::TASK_FILE_ENV.to_string(),
                task.display().to_string(),
            );
            st.task_file = Some(task);
        }
        Err(e) => app.log.line(&format!(
            "direct turn request not kept: {}",
            scrub_detail(&e)
        )),
    }
    // Issue 1441: the test command file the run's request sent, byte for byte, beside it, in a step of its own (a failure of one write
    // keeps the other), only when the text passes the one check again; named in the engine's environment. A run without the file writes
    // nothing and sets nothing; a text that breaks the check or a write that fails is a log line, and the run goes on without the variable.
    let kept = report::sent_test_command(start).and_then(|sent| {
        sent.map(|text| ContextDir::create(agent_data)?.write_test_command(text))
            .transpose()
    });
    match kept {
        Ok(None) => {}
        Ok(Some(path)) => {
            env.insert(
                kept_test_command::TEST_COMMAND_FILE_ENV.to_string(),
                path.display().to_string(),
            );
            st.test_command_file = Some(path);
        }
        Err(e) => app.log.line(&format!(
            "direct turn test command not kept: {}",
            scrub_detail(&e)
        )),
    }
}

/// Step 8b: the sandbox the engine and every program in its place start in; `None` in the `uid` mode.
pub fn confine_engine(
    Session {
        app, req, hook_env, ..
    }: Session<'_>,
    user: EngineUser,
    dirs: &EngineDirs,
    wt: &Worktree,
) -> Result<Option<Sandbox>, String> {
    let cfg = &app.cfg;
    let agent_data = &hook_env.agent_data;
    let run = req.run_id.as_str();
    // 8b. the Landlock sandbox of the engine's family: the folders the engine writes, the configuration it reads, and agentd's own
    // state declared private, so a layout that would put one inside the other is refused here and not discovered by the engine.
    if user.mode != Mode::Landlock {
        return Ok(None);
    }
    let endpoint = std::env::var("AWS_EC2_METADATA_SERVICE_ENDPOINT").ok();
    // The engine's own configuration directory: read only for an engine that writes nothing there, read and write for one that keeps state in it.
    let mut policy = crate::engine::direct::grant_config_dir(
        Policy::for_config(cfg, endpoint.as_deref())
            .with_read_write(&wt.repo)
            .with_read_write(&dirs.data_dir)
            .with_read_write(&dirs.home)
            .with_read_write(&dirs.tmp),
        &req.engine,
        &dirs.config_dir,
    )
    // The root of the harness's files when it is not the config directory (an engine that keeps state there): read only, like the rest.
    .with_read_only(&dirs.layout.root)
    // What the modules place for the engine to read (the attachments and the research repositories) is below this folder; it
    // exists only when a module made it.
    .with_optional_read_only(&agent_data.join(context::CONTEXT_DIR))
    .with_private(&agent_data.join("input"))
    .with_private(&agent_data.join("input.bundle"))
    // Issue 1193: the branch bundles wait there for their fetch (`fetch_branches::DIR`).
    .with_private(&agent_data.join(fetch_branches::DIR))
    // Issue 1188: the toolchains module's download folder, its staging folder and its record of what it published.
    .with_private(&agent_data.join(crate::toolchains::FILES_DIR))
    .with_private(&agent_data.join(crate::toolchains::STAGE_DIR))
    .with_private(&agent_data.join(crate::toolchains::PUBLISHED))
    // The rest of agentd's own state: the end sequence's files, its private repositories, and the credential socket's folder. None may
    // sit under a folder the engine is granted, the shared scratch directories included.
    .with_private(&agent_data.join("turns"))
    .with_private(&agent_data.join("snapshot.git"))
    // Issue 1428: the private repository the copies move to on the checkout's mount when the root volume refuses them.
    .with_private(&moved_copies_dir(&cfg.workspace_root, run))
    .with_private(&agent_data.join("facts.git"))
    .with_private(&agent_data.join("probe.git"))
    .with_private(&cfg.runtime_dir);
    if let Some(dir) =
        cargo::target_dir(&cfg.direct.cargo_target, agent_data).filter(|d| d.is_dir())
    {
        policy = policy.with_read_write(&dir);
    }
    // The shared scratch directories come last: one that holds a path of agentd's or of the run is left out and logged.
    let (policy, left_out) = policy.with_shared_tmp();
    // The nobody route: agentd's own namespaces go into the policy, so the launcher can check that it was started in other ones.
    let policy = if user.identity == Identity::Nobody {
        policy.with_nobody(route_of_this_process().map_err(named("engine sandbox"))?)
    } else {
        policy
    };
    policy.validate().map_err(named("engine sandbox"))?;
    app.log.line(&format!(
        "direct turn engine sandbox: landlock, identity {}, {} writable folder(s), {} denied port(s)",
        user.identity.word(),
        policy.read_write.len(),
        policy.deny_connect.len()
    ));
    if !left_out.is_empty() {
        app.log.line(&format!(
            "direct turn engine sandbox: not granted because a folder of agentd or of the run is inside: {}",
            left_out
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    Ok(Some(Sandbox {
        launcher: cfg.agentd_exe.clone(),
        policy: Arc::new(policy),
        identity_helper: (user.identity == Identity::Nobody).then(|| cfg.identity_helper.clone()),
    }))
}

/// Step 9: places the rules and locks the settings of the launch; the rules as placed.
pub async fn place_rules(
    Session {
        app, req, hooks, ..
    }: Session<'_>,
    asked: &Asked,
    dirs: &EngineDirs,
    owner: Option<(u32, u32)>,
    env: &mut BTreeMap<String, String>,
) -> Result<Vec<rules_place::PlacedRule>, String> {
    let start = &asked.start;
    // 9. the user's rules and the launch settings, after the chown so that root owns them. Where they go, who may write there and which
    // switches the launch must carry are the engine's strategy (`crate::engine::layout`); the same call serves every engine.
    // Issue 1234: the modules' own rule files (the goal module's limits of this run) go beside the user's; a name the user's rules hold is
    // the user's.
    let rule_files: Vec<harness_protocol::api::v1::RuleFile> = start
        .rules
        .iter()
        .cloned()
        .chain(hooks.harness_rules(start).into_iter().filter(|own| {
            !start
                .rules
                .iter()
                .any(|r| r.path.eq_ignore_ascii_case(&own.path))
        }))
        .collect();
    let placed = rules_place::place_rules(&dirs.layout.rules, &rule_files)?;
    app.log.line(&format!(
        "direct turn rules placed: {} file(s)",
        placed.len()
    ));
    let locked = crate::engine::layout::lock_settings(
        &req.engine,
        &dirs.layout,
        &asked
            .user_settings
            .disabled_tools(&app.cfg.direct.disabled_tools),
        env,
    )
    .map_err(named("engine settings"))?;
    let (root_var, root_value) = crate::engine::layout::config_root_env(&dirs.layout);
    env.insert(root_var.to_string(), root_value);
    // Telemetry and self-update are off for every engine, and a launch that lacks a switch of its engine does not start.
    crate::engine::layout::check_kill_switches(&req.engine, env, locked.as_deref())?;
    // The place of the harness's files belongs to root from here: a root-owned rules/ or locked/ inside a directory the engine owns could be
    // renamed away and replaced (review of 2026-10-13).
    let given = crate::engine::layout::protect(&dirs.layout, owner).await;
    // The owner is read back from the directory itself, so the line says what the engine will find, not what was meant.
    let owner_uid = std::fs::metadata(&dirs.config_dir).map_or_else(
        |_| "unknown".to_string(),
        |m| std::os::unix::fs::MetadataExt::uid(&m).to_string(),
    );
    app.log.line(&format!(
        "direct turn config directory protected: given_to_root={given} owner_uid={owner_uid}"
    ));
    Ok(placed)
}
