//! Steps 10 to 13 of the start: the modules, the checks before the engine starts, what stands beside the engine while it works, and what its
//! end says.

use crate::direct::*;

/// Starts the modules: the folder of the session when one names it, and whether one sends the follow-up prompts itself.
#[allow(clippy::too_many_arguments)]
pub async fn start_modules(
    Session {
        app,
        hooks,
        hook_env,
        ..
    }: Session<'_>,
    start: &StartDirectRunRequest,
    checkout: &Checkout,
    dirs: &EngineDirs,
    configured: &launch::Configured,
    profile: &EngineProfile,
    cargo_config: Option<&str>,
    runtime_pids: &[u32],
    spec: &mut LaunchSpec,
) -> Result<(Option<String>, bool), String> {
    // The modules of the seam, after the credential socket is up and before anything is asked of the engine: they may add to its
    // environment, name the session directory, write under its configuration directory and refuse the run.
    let mut session_cwd: Option<String> = None;
    let mut loop_runs = false;
    if !hooks.is_empty() {
        let mut ctx = StartupCtx::new(
            hook_env,
            start,
            &checkout.wt.repo,
            &dirs.config_dir,
            &dirs.data_dir,
            &dirs.home,
            &dirs.tmp,
            spec.run_as,
            spec.sandbox.clone(),
            &mut spec.env,
            &mut session_cwd,
            &spec.argv,
            &app.cfg.engine_path,
            profile.mcp.as_ref(),
            cargo_config,
        );
        ctx.route_context_tokens = configured.ectx.window();
        // The runtime's processes were named when it started, before the engine existed: the engine cannot have chosen them.
        ctx.runtime_pids = runtime_pids.to_vec();
        // What the repository step found and what it computes for the seed of a follow-up, for the `continue_from` tripwire.
        ctx.found_head = Some(checkout.found_head.clone());
        ctx.run_base = Some(checkout.origin.clone());
        ctx.earlier_records_commit
            .clone_from(&checkout.earlier_records_commit);
        hooks.startup(&mut ctx).await?;
        loop_runs = ctx.nudge_off;
    }
    Ok((session_cwd, loop_runs))
}

/// Step 12: the rules preflight, before any model call: the engine's own listing, or the files on the disk.
async fn check_rules(
    Session { app, req, .. }: Session<'_>,
    dirs: &EngineDirs,
    wt: &Worktree,
    placed: &[rules_place::PlacedRule],
    spec: &LaunchSpec,
    st: &mut State,
) -> Result<(), String> {
    let mut preflight = DirectRulesPreflight {
        ran: false,
        ms: None,
    };
    if !placed.is_empty()
        && crate::engine::layout::placement_check(&req.engine)
            == crate::engine::layout::PlacementCheck::Files
    {
        // The engine cannot list its rules: the files on the disk are the check.
        placement::verify_rules_placed(&req.engine, &dirs.layout, placed, &wt.repo)?;
        app.log.line(&format!(
            "direct turn rules placement verified on the disk: {} file(s)",
            placed.len()
        ));
    } else if !placed.is_empty()
        && let Some(argv) = crate::engine::direct::rules_listing_argv(
            &req.engine,
            spec.argv.first().map_or("", String::as_str),
            &dirs.config_dir,
        )
    {
        let t = std::time::Instant::now();
        let mut listing = spec.clone();
        listing.argv = argv;
        listing.stderr_log = dirs.data_dir.join("rules-listing-stderr.log");
        let listing = preflight::run_listing(&listing).await;
        preflight.ran = true;
        preflight.ms = Some(u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX));
        st.rules_preflight = Some(preflight);
        preflight::check_rules_listing(placed, &listing?)?;
    }
    st.rules_preflight = Some(preflight);
    Ok(())
}

/// The line of the first prompt about a declared Python test extra the session lacks.
async fn missing_test_extra(app: &App, wt: &Worktree, spec: &LaunchSpec) -> Option<String> {
    // Issue 1275: a declared Python test extra that the session's python3 lacks, asked of that Python as the engine will run it, for one
    // line of the first prompt (`test_extra::first_prompt_line`), unless the stage switched the line off. A tree without such an extra
    // starts no process.
    if !app.cfg.direct.test_extra_line {
        return None;
    }
    let mut check = spec.clone();
    check.argv = Vec::new();
    check.stderr_log = spec.stderr_log.with_file_name("test-extra-stderr.log");
    let line = test_extra::first_prompt_line(&wt.repo, &check).await;
    if line.is_some() {
        app.log.line(
            "direct turn first prompt: the session's python3 lacks packages of the declared test extra; the prompt names the install",
        );
    }
    line
}

/// Opens the copies of the work, or tells the run that it saves none.
pub async fn open_copies(
    session @ Session { app, hook_env, .. }: Session<'_>,
    checkout: &mut Checkout,
    st: &mut State,
) {
    // The private repository of the copies is made for every session, before the engine starts: it is seeded from the base,
    // which agentd can read only while `.git` is the checkout's own, and an engine may move or remove `.git` at once.
    match Copies::open(
        session,
        &checkout.wt,
        &checkout.base,
        checkout.base_header.take(),
        st.snapshots.clone(),
        st.storage.clone(),
        !checkout.fresh,
    )
    .await
    {
        Ok(copies) => st.copies = Some(copies),
        Err(e) => {
            copies_off(app, &st.snapshots, &hook_env.rec, &e);
            st.copies_error = Some(e);
        }
    }
}

/// Starts the memory guard beside the engine; `None` when the run switched it off.
pub fn start_memory_guard(
    Session {
        app, req, hook_env, ..
    }: Session<'_>,
    settings: Option<memory_guard::Config>,
    spec: &LaunchSpec,
    runtime_pids: &[u32],
    activity: &Arc<Activity>,
) -> Option<memory_guard::Running> {
    // The memory guard, a thread of its own beside the engine. It ends the command of the engine that uses up the
    // machine's memory and stops with the stage loop. On the nobody route the process that was started is the identity
    // helper, which stays as the engine's parent: the guard is told so and takes the helper's one child as the engine. An engine
    // that runs its session in a server it starts as its one child is told to the guard too, which never ends that server.
    memory_words::start_outside(
        settings,
        app.memory_parts.get(),
        hook_env.ctl.engine_pid_cell(),
        memory_words::launch_of(spec, &req.engine),
        // Issue 1356: the reap's marks with the runtime protected, and the folders it names when shared memory holds the most.
        memory_words::outside_of(spec, &req.engine, runtime_pids),
        memory_words::RunSay {
            rec: hook_env.rec.clone(),
            log: app.log.clone(),
            secrets: hook_env.secrets.clone(),
            activity: activity.clone(),
            run_id: req.run_id.clone(),
            engine: Engine::new(&req.engine)
                .unwrap_or(Engine::DEFAULT)
                .display_name()
                .to_string(),
        },
    )
}

/// What the prompt does when it ends in a provider failure. `spent` is what an earlier session used of the resumes.
pub fn retry_policy(
    Session { app, req, .. }: Session<'_>,
    start: &StartDirectRunRequest,
    silence: Duration,
    spent: slice::Spent,
    audit: &Arc<dyn AuditSink>,
    disk_check: Option<&disk::DiskCheck>,
    storage: Option<&storage_watch::StorageWatch>,
) -> RetryPolicy {
    let mut retry = RetryPolicy::standard(
        app.cfg.direct.provider_retries,
        app.cfg.direct.provider_retry_pause,
    )
    .with_log(app.log.clone())
    .with_lower_effort(request::content_filter_lower_effort(start))
    .with_model_idle_limit(crate::engine::direct::model_idle_limit(
        &req.engine,
        silence,
    ))
    .with_spent(spent)
    // Issue 1428: each disk stop stores its machine report through the run's audit sink (`disk-stop-<n>.txt`).
    .with_audit(audit.clone());
    if let Some(check) = disk_check {
        retry = retry.with_disk(check.clone());
    }
    if let Some(watch) = storage {
        retry = retry.with_storage(watch.clone());
    }
    retry
}

/// The end of a report session, which starts no engine.
pub fn report_session_end(app: &App) -> DriverEnd {
    // Issue 1339: the report session. The head is restored and checked, the package proxy, the container runtime and the modules'
    // startup are up (the report keeps what its steps need there); no engine starts and no review round runs. The session ends as the
    // harness's own stop, and the end sequence commits nothing new, bundles the head and runs the report step on it with the session's
    // own time.
    app.log.line(
        "direct report session: no engine starts; the report step makes the clean-checkout test report of the restored head",
    );
    let mut end = end_without_engine("the report session starts no engine");
    end.raw.setup_error = None;
    end.hook_stop = Some(slice::REPORT_SESSION_DETAIL.to_string());
    end
}

/// The last word on the launch and step 12, the checks before any model call.
#[allow(clippy::too_many_arguments)]
pub async fn check_launch(
    session @ Session { app, req, .. }: Session<'_>,
    asked: &Asked,
    dirs: &EngineDirs,
    checkout: &Checkout,
    profile: &EngineProfile,
    placed: &[rules_place::PlacedRule],
    spec: &mut LaunchSpec,
    st: &mut State,
) -> Result<(), String> {
    // Issue 619: the exact path of the self-check script the skills module placed, for the first prompt. Issue 1518: a session that
    // restored earlier work names the base the run's work is measured from, which its reflog cannot show.
    let checker_base = checkout.restored.as_ref().map(|_| checkout.base.as_str());
    st.checker_line =
        skills::placed_checker(&dirs.layout.skills).map(|p| skills::checker_line(&p, checker_base));
    // The engine's last word on its environment, now that the modules added theirs and the stage's kill switches are known. A refusal is a
    // line and the run goes on without what it would have added (as a tools module that cannot register goes on without tools).
    if let Err(e) = crate::engine::config::finalize_env(
        &req.engine,
        &profile.version,
        profile.mcp.as_ref(),
        &app.cfg.templates_root,
        &asked
            .user_settings
            .disabled_tools(&app.cfg.direct.disabled_tools),
        &mut spec.env,
    ) {
        app.log
            .line(&format!("direct turn engine environment not finished: {e}"));
    }
    check_rules(session, dirs, &checkout.wt, placed, spec, st).await?;
    st.test_extra_line = missing_test_extra(app, &checkout.wt, spec).await;
    Ok(())
}

/// What may follow the first prompt: the nudge, the review round, and the probe of the tree that both need.
pub async fn follow_ups(
    Session { app, hook_env, .. }: Session<'_>,
    start: &StartDirectRunRequest,
    checkout: &Checkout,
    loop_runs: bool,
    st: &mut State,
) -> (Option<Nudge>, ReviewPlan, Box<dyn TreeProbe>) {
    // The goal loop sends the follow-up prompts itself, so while it runs the request's nudge is off; with the loop off, or with no
    // loop module, the nudge is what it always was.
    st.nudge_off_by_loop = loop_runs && start.nudge.as_ref().is_some_and(|n| n.max_nudges > 0);
    if st.nudge_off_by_loop {
        app.log
            .line("direct turn nudge off: the goal loop sends the follow-up prompts");
    }
    let nudge = start
        .nudge
        .as_ref()
        .filter(|n| n.max_nudges > 0 && !loop_runs)
        .map(|n| Nudge {
            text: n.text.clone(),
            max: n.max_nudges,
        });
    // The review round: the request's member laid over the stage's settings. A round that can run needs the probe too: it
    // reads the work tree before and after the round to say whether the round changed a file.
    let review_plan = ReviewPlan::new(
        start.review.as_ref(),
        app.cfg.direct.review_round,
        app.cfg.direct.review_guard,
        &checkout.base,
        Arc::new(GitRepo::new(&checkout.wt.repo, &checkout.base)),
    );
    let probe: Box<dyn TreeProbe> = if nudge.is_some() || review_plan.is_on() {
        Box::new(GitProbe::open(&hook_env.agent_data, &checkout.wt.repo).await)
    } else {
        Box::new(NoProbe)
    };
    (nudge, review_plan, probe)
}

/// The connection to the engine, with the user's cancel, the silence of a tool call and the tap of the modules.
pub fn connect(
    Session {
        app,
        req,
        hooks,
        hook_env,
    }: Session<'_>,
    (stdin, stdout): (tokio::process::ChildStdin, tokio::process::ChildStdout),
    activity: &Arc<Activity>,
) -> AcpClient<tokio::process::ChildStdout, tokio::process::ChildStdin> {
    // A tool call that goes silent is bounded for the engines that ask for it (the default is none for the first engine).
    let tool_idle = crate::engine::watchdog::tool_idle(&req.engine, app.cfg.direct.tool_idle_s);
    activity.set_tool_idle(tool_idle);
    if let Some(limit) = tool_idle {
        app.log.line(&format!(
            "direct turn tool-idle limit: {} s",
            limit.as_secs()
        ));
    }
    let mut client = AcpClient::new(stdout, stdin)
        .with_prompt_guard(crate::engine::config::prompt_guard(&req.engine))
        .with_cancel(hook_env.controls.subscribe(), CANCEL_GRACE)
        .with_activity(activity.clone());
    if let Some(tap) = hooks.tap() {
        client = client
            .with_tap(tap)
            .with_interrupt(hook_env.ctl.client_side(), CANCEL_GRACE);
    }
    client
}

/// The collector of what the engine says.
pub fn collector(
    Session {
        app,
        req,
        hooks,
        hook_env,
    }: Session<'_>,
    user_settings: &UserSettings,
    guard_wait: Option<u32>,
    tree_wake: &Arc<tokio::sync::Notify>,
    st: &State,
) -> DirectCollector {
    let mut collector = DirectCollector::new(hook_env.rec.clone())
        .with_engine(&req.engine)
        .with_command_limit(
            crate::engine::direct::run_limit(&req.engine, user_settings)
                .map(crate::engine::user_settings::CommandSeconds::millis),
        )
        .with_wait_bound(guard_wait)
        .with_secret_set(hook_env.secrets.clone())
        .with_hooks(hooks.clone())
        .with_tree_wake(tree_wake.clone())
        .with_log(app.log.clone())
        .with_kept_task(st.task_file.clone())
        .with_kept_test_command(
            st.test_command_file
                .clone()
                .filter(|_| app.cfg.direct.test_command_line),
        );
    if let Some(watch) = &st.storage {
        collector = collector.with_storage_watch(watch.clone());
    }
    if let Some(e) =
        crate::engine::goal::goal_engine(&req.engine).filter(|e| !e.rounds_file.is_empty())
    {
        let data = hook_env.agent_data.join("data");
        hook_env.rec.note_rounds(data.join(e.rounds_file));
    }
    collector.note_model(&req.model.id);
    collector
}

/// What the reaped engine leaves in the state: its last words, its usage and its counts.
pub fn note_engine_end(
    Session { app, hooks, .. }: Session<'_>,
    collector: &DirectCollector,
    exit: &crate::engine::Exit,
    capture: &crate::engine::StderrCapture,
    end: &mut DriverEnd,
    st: &mut State,
) {
    if matches!(
        end.raw.watched,
        Watched::Done(Err(AcpError::Closed | AcpError::Io(_)))
    ) {
        st.exit_note = crate::turn::closed_note(exit, capture);
    }
    // The engine's runs that no answered prompt reported (a prompt that ended in an error, the goal plugin's own rounds).
    let outside = hooks.usage_outside_prompts();
    if let Some(u) = outside {
        app.log.line(&format!(
            "direct usage outside the answered prompts: input {} output {} cache read {} cache write {}",
            u.input_tokens, u.output_tokens, u.cache_read_input_tokens, u.cache_write_input_tokens
        ));
    }
    end.usage = match (end.usage, outside) {
        (Some(a), Some(b)) => Some(a.plus(b)),
        (a, b) => a.or(b),
    };
    st.tool_calls = collector.tool_calls();
    st.prompt_s = end.prompt_started.map(|t| t.elapsed().as_secs());
}
