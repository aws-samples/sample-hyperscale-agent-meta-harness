//! Issue 524, the Codex arm part 2: the rows of the engine tables that judge a Codex run while it works and when it stops. Each table of
//! `src/engine/` keeps its per-engine facts by the engine's name, so Codex gets a row in each: the tool titles and the helper-agent tool, the
//! goal loop, the tool-idle default, the content-filter stop, the command time limit and the wait bound, the tool timeout of the harness's
//! tool server, and the name the words of a run use. The last case is the guard that the rows of Cline, the fake engine and OpenCode give
//! what they gave before the Codex rows.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::i524_support;

use agentd::acp::Watched;
use agentd::direct::classify::{PromptDone, RawEnd, classify};
use agentd::direct::summary::{SummaryInputs, build_summary};
use agentd::emit::{EmitContext, aws_env, emit_aws_config, emit_engine};
use agentd::engine::codex::ENGINE;
use agentd::engine::config::{before_restart, content_filter_stop, finalize_env};
use agentd::engine::direct::{
    WAIT_ENV, command_limit, engine_label, guard_wait_bound, launch_env, run_limit, wait_bound,
    wait_env,
};
use agentd::engine::goal::{LoopKind, goal_engine};
use agentd::engine::layout::{CONFIG_ROOT_ENV, check_kill_switches, config_layout};
use agentd::engine::tools::{TitleStyle, calls_tool, engine_tools, known_tool, tool_of};
use agentd::engine::user_settings::{CommandSeconds, UserSettings};
use agentd::engine::watchdog::tool_idle;
use harness_protocol::common::{Engine, Protocol};
use harness_protocol::direct::{
    DirectGit, DirectModelSpec, DirectNudge, DirectOutcome, DirectPackages, DirectRulesPreflight,
    DirectSnapshots, DirectTiming,
};
use i524_support::{MODEL, config_file, ctx, read_toml, worktree};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

/// The title of a helper-agent call: codex-acp 2.13.0 titles a collaboration call by Codex's own name of its tool, `spawnAgent` for a new
/// helper (read in the adapter's source; no recorded session holds one yet).
const HELPER: &str = "spawnAgent";
/// The address of the harness's tool server as the tools module hands it to the engine.
const TOOLS_URL: &str = "http://127.0.0.1:3130/mcp";

fn settings(limit_s: Option<u32>) -> UserSettings {
    UserSettings {
        command_timeout: limit_s.map(|s| CommandSeconds::new(s).unwrap()),
        ..UserSettings::default()
    }
}

/// A Codex context with the run's work tree, as a direct run builds it.
fn with_tree() -> EmitContext {
    let c = ctx();
    EmitContext {
        workspace: Some(worktree(&c)),
        ..c
    }
}

/// The environment of a Codex launch before the engine's last word, as a direct run builds it: the AWS profile's variables, what the
/// emitter added, the root of the harness's files and, when `tools_url` is given, the address the tools module set.
fn launch_of(c: &EmitContext, tools_url: Option<&str>) -> BTreeMap<String, String> {
    let aws = emit_aws_config(c).unwrap();
    let mut env = aws_env(c, &aws);
    env.extend(emit_engine(c).unwrap().env);
    env.insert(
        CONFIG_ROOT_ENV.into(),
        config_layout(ENGINE, &c.config_dir)
            .root
            .display()
            .to_string(),
    );
    if let Some(url) = tools_url {
        env.insert("HAMH_TOOLS_URL".into(), url.into());
    }
    env
}

/// The engine's last word on its launch, as the direct run gives it once the modules ran.
fn finish(env: &mut BTreeMap<String, String>) {
    finalize_env(ENGINE, "", None, Path::new("/nonexistent-i524"), &[], env).unwrap();
}

/// The call timeout of Cline's tool server registration (`engine/profiles/templates/mcp-cline.json`), in seconds.
fn clines_call_timeout_s() -> f64 {
    let text = std::fs::read_to_string(
        common::repo_root().join("engine/profiles/templates/mcp-cline.json"),
    )
    .unwrap();
    let v: Value = serde_json::from_str(&text).unwrap();
    v["mcpServers"]["{toolsName}"]["timeout"].as_f64().unwrap()
}

#[test]
fn i524_codex_tools_table_reads_the_adapters_titles_and_names_its_helper_tool() {
    let t = engine_tools(ENGINE);
    // The adapter titles a call by its tool (`spawnAgent`, `server: tool` for a tool server) or by what it does (the command itself,
    // `Editing files`, `Read file '...'`): the `name` or `name: args` form, in which a command is never taken for a tool name.
    assert_eq!(t.title, TitleStyle::ServerOrNameColonArgs);
    assert_eq!(t.delegate, Some(HELPER));
    assert!(calls_tool(ENGINE, HELPER, HELPER));
    assert!(!calls_tool(ENGINE, "spawnAgentX", HELPER));
    assert_eq!(tool_of(ENGINE, "cargo test --workspace"), "");
    assert_eq!(tool_of(ENGINE, "Editing files"), "");
    // No tool's input keys are checked: the adapter's `rawInput` is its own shape, not the model's parameters, and none is recorded yet.
    assert!(t.known.is_empty());
    // Codex is not judged by the names of another engine.
    for name in ["spawn_agent", "run_commands", "apply_patch", "subagent"] {
        assert!(known_tool(ENGINE, name).is_none(), "{name}");
        assert!(!calls_tool(ENGINE, name, HELPER), "{name}");
    }
    assert_ne!(engine_tools(ENGINE), engine_tools("cline"));
}

/// X13: the adapter titles a tool server's call `<server>: <tool>` (codex-acp 2.13.0, `McpToolCallReporter`), so the call of the harness's
/// `code_search` reads `ham: code_search` and is recorded as the tool `code_search`, never as the server `ham`; any other title keeps the
/// `name: args` rule. The adapter titles a helper call by the app server's camel-case name (`spawnAgent`) while the model's tool is
/// `spawn_agent` (the binary's tool text), so the notice of a cancelled helper names the model's name: the tool the model can avoid.
/// Read in the pinned bundle and binary; no recorded Codex session holds either title yet.
#[test]
fn i524_codex_tool_server_titles_record_the_tool_and_the_helper_notice_names_the_models_tool() {
    let server = harness_protocol::tools::SERVER_NAME;
    assert_eq!(
        tool_of(ENGINE, &format!("{server}: code_search")),
        "code_search"
    );
    assert!(calls_tool(
        ENGINE,
        &format!("{server}: code_search"),
        "code_search"
    ));
    // Another title in the `name: args` form keeps its name; a server the harness does not run is not taken apart.
    assert_eq!(tool_of(ENGINE, "read_files: a.txt"), "read_files");
    assert_eq!(tool_of(ENGINE, "other: code_search"), "other");
    // Cline titles the same server's call `ham__code_search: ...`; its rule is what it was.
    assert_eq!(tool_of("cline", &format!("{server}: code_search")), server);
    // The helper tool: the adapter's title on the wire, the model's name in the words the model reads.
    let g = goal_engine(ENGINE).unwrap();
    assert_eq!(g.delegate_tool, Some(HELPER));
    assert_eq!(
        agentd::engine::tools::model_tool_name(ENGINE, HELPER),
        "spawn_agent"
    );
    assert_eq!(
        agentd::engine::tools::model_tool_name("cline", "spawn_agent"),
        "spawn_agent"
    );
    assert_eq!(
        agentd::engine::tools::model_tool_name("opencode", "subagent"),
        "subagent"
    );
}

#[test]
fn i524_codex_goal_loop_is_driven_by_the_harness_and_named_codex() {
    let g = goal_engine(ENGINE).expect("Codex has a goal loop");
    assert_eq!(g.label, "Codex");
    // The adapter's `/goal` keeps the goal in Codex's own thread store and was never recorded on the wire: the harness drives the loop.
    assert_eq!(g.kind, LoopKind::Harness);
    assert!(g.plugins.is_empty() && g.env.is_empty());
    assert_eq!(
        (g.state_file, g.rounds_file, g.completion_tool),
        ("", "", "")
    );
    assert_eq!(g.delegate_tool, Some(HELPER));
    // The goal watch reads the titles as the recorder does.
    assert_eq!(g.title, engine_tools(ENGINE).title);
    assert_eq!(g.delegate_tool, engine_tools(ENGINE).delegate);
}

/// X10: one Codex call may be quiet for a whole hour on its own (a background terminal of the bundled `awaiter` role is allowed 3,600,000
/// ms in 0.172.0, and `wait_agent` waits up to the multi-agent tool's own maximum), so the default ends a quiet call only well after that
/// hour: 5,400 s, and never at or below 3,600 s.
#[test]
fn i524_codex_tool_idle_default_is_above_an_hour_and_the_setting_replaces_it() {
    assert_eq!(tool_idle(ENGINE, None), Some(Duration::from_secs(5_400)));
    assert!(tool_idle(ENGINE, None).unwrap() > Duration::from_secs(3_600));
    assert_eq!(tool_idle(ENGINE, Some(900)), Some(Duration::from_secs(900)));
    assert_eq!(tool_idle(ENGINE, Some(0)), None);
    assert_eq!(
        tool_idle(ENGINE, Some(10_000_000)),
        Some(Duration::from_secs(86_400))
    );
}

#[test]
fn i524_codex_has_no_content_filter_stop() {
    // The adapter ends a prompt `end_turn` or `cancelled`, or answers it with an error; it never turns a provider's block into `refusal`.
    // A `refusal` from Codex is the model's own stop.
    assert_eq!(content_filter_stop(ENGINE), None);
}

#[test]
fn i524_codex_has_no_command_time_limit_to_place_and_its_config_claims_none() {
    // Codex 0.172.0 has no place for a command time limit: its shell tool takes no timeout and no configuration key holds one.
    for s in [settings(None), settings(Some(300))] {
        assert_eq!(run_limit(ENGINE, &s), None);
        assert_eq!(command_limit(ENGINE, &s), None);
        assert!(launch_env(ENGINE, &s).is_empty());
    }
    // A run with a limit writes the same file as a run without: no key that Codex would ignore is written to look like a limit.
    let c = with_tree();
    emit_engine(&c).unwrap();
    let without = read_toml(&config_file(&c)).unwrap();
    let limited = EmitContext {
        command_limit_ms: Some(300_000),
        ..c.clone()
    };
    emit_engine(&limited).unwrap();
    assert_eq!(read_toml(&config_file(&c)).unwrap(), without);
}

/// X12: Codex 0.172.0 has no key for a command time limit (measured on the real binary), so neither the harness's default of ten minutes
/// nor a limit the user set cuts a command of a Codex run. Step 0 of the engine-config module tells the run so once, with a notice of the
/// command-limit kind; a run of an engine whose limit is placed is told nothing.
#[test]
fn i524_a_codex_run_is_told_that_no_command_time_limit_applies() {
    use agentd::direct::engine_config::{LimitStep, limit_notice, limit_step};
    use serde_json::json;
    for s in [settings(None), settings(Some(300))] {
        let step = limit_step(ENGINE, Path::new("/nonexistent-x12"), &BTreeMap::new(), &s);
        let LimitStep::Told { notice, wait_s } = step else {
            panic!("a Codex run is not told: {step:?}");
        };
        assert!(
            notice.starts_with("Codex has no command time limit")
                && notice.contains("no limit stops a command that hangs")
                && notice.chars().count() <= 160,
            "{notice}"
        );
        if let Some(limit) = s.command_timeout {
            assert!(
                notice.contains(&format!("{} seconds", limit.get())),
                "{notice}"
            );
        }
        assert_eq!(wait_s, wait_bound(ENGINE, &s).unwrap());
        assert_eq!(limit_notice(&notice)["reason"], json!("command_limit"));
    }
    // Cline and the test engine are told nothing.
    for engine in ["cline", "fake-acp"] {
        assert_eq!(
            limit_step(
                engine,
                Path::new("/nonexistent-x12"),
                &BTreeMap::new(),
                &settings(None)
            ),
            LimitStep::Held,
            "{engine}"
        );
    }
}

#[test]
fn i524_codex_wait_bound_follows_the_command_limit_and_the_prompt_cache() {
    assert_eq!(wait_bound(ENGINE, &settings(None)), Some(240));
    assert_eq!(wait_bound(ENGINE, &settings(Some(100))), Some(90));
    assert_eq!(wait_bound(ENGINE, &settings(Some(1_800))), Some(240));
    assert_eq!(
        wait_env(ENGINE, &settings(None)),
        Some((WAIT_ENV, "240".to_string()))
    );
    // The count of guard stops on a wait sent again reads the bound the launch carries: Codex's calls carry their input at once.
    let env = BTreeMap::from([(WAIT_ENV.to_string(), "240".to_string())]);
    assert_eq!(guard_wait_bound(ENGINE, &env), Some(240));
}

#[test]
fn i524_codex_tool_server_gets_a_tool_timeout_of_at_least_clines_call_timeout() {
    let c = with_tree();
    let mut env = launch_of(&c, Some(TOOLS_URL));
    finish(&mut env);
    let doc = read_toml(&config_file(&c)).unwrap();
    let server = &doc["mcp_servers"][harness_protocol::tools::SERVER_NAME];
    assert_eq!(server["url"], TOOLS_URL, "{doc}");
    let timeout = server["tool_timeout_sec"].as_f64().expect("a tool timeout");
    // Never Codex's own 60 s: a tool call may wait as long as the harness lets it, as long as Cline's call does at least.
    assert!(timeout >= 120.0, "{timeout}");
    assert!(timeout >= clines_call_timeout_s(), "{timeout}");
    // The harness's tool server is the only one.
    assert_eq!(doc["mcp_servers"].as_object().unwrap().len(), 1);
    // The kill switches still hold, and the copy a restart writes back carries the same entry.
    check_kill_switches(ENGINE, &env, None).unwrap();
    let root = Path::new(&env[CONFIG_ROOT_ENV]).to_path_buf();
    let kept = std::fs::read_to_string(root.join("codex-config.toml")).unwrap();
    assert_eq!(kept, std::fs::read_to_string(config_file(&c)).unwrap());
    // The engine's last word a second time leaves one entry, and a restart puts it back after the file was changed.
    finish(&mut env);
    assert_eq!(read_toml(&config_file(&c)).unwrap(), doc);
    std::fs::write(
        config_file(&c),
        kept.replace("tool_timeout_sec = ", "tool_timeout_sec = 1"),
    )
    .unwrap();
    before_restart(ENGINE, &env).unwrap();
    assert_eq!(read_toml(&config_file(&c)).unwrap(), doc);
}

#[test]
fn i524_codex_without_the_tool_server_gets_no_server_entry() {
    let c = with_tree();
    let mut env = launch_of(&c, None);
    finish(&mut env);
    let doc = read_toml(&config_file(&c)).unwrap();
    assert!(doc.get("mcp_servers").is_none(), "{doc}");
    // An empty address is no server either.
    let mut env = launch_of(&c, Some(""));
    finish(&mut env);
    let doc = read_toml(&config_file(&c)).unwrap();
    assert!(doc.get("mcp_servers").is_none(), "{doc}");
}

fn codex_end() -> RawEnd {
    RawEnd {
        watched: Watched::Done(Ok(PromptDone {
            stop_reason: "end_turn".into(),
            usage: None,
        })),
        cancel_sent: false,
        message: "Counted to ten.".into(),
        setup_error: None,
    }
}

fn codex_inputs() -> SummaryInputs {
    let r = codex_end();
    SummaryInputs {
        run_id: "01M4XABCDEFGHJKMNPQRSTVWXY".into(),
        classified: classify(&r),
        stop_reason: agentd::direct::classify::stop_reason(&r),
        message: Some(r.message.clone()),
        model: DirectModelSpec {
            id: MODEL.into(),
            region: "us-west-2".into(),
            protocol: Protocol::Converse,
            context_tokens: 1_000_000,
            max_output_tokens: 128_000,
            default_reasoning_effort: None,
        },
        pinned: Some(MODEL.into()),
        engine_name: ENGINE.into(),
        engine_version: Some("2.13.0".into()),
        engine_binary_sha256: Some("ab".repeat(32)),
        engine_identity: None,
        rules: vec![],
        rules_preflight: DirectRulesPreflight {
            ran: false,
            ms: None,
        },
        request_sha256: "cd".repeat(32),
        prompt_bytes: 13,
        nudge: DirectNudge {
            requested: false,
            honored: false,
        },
        usage: None,
        tool_calls: 0,
        timing: DirectTiming {
            started_at: "2026-12-10T12:39:00Z".into(),
            ended_at: "2026-12-10T12:41:00Z".into(),
            wall_s: 120,
            prompt_s: Some(110),
            max_silent_gap_s: None,
            timed_out_s: None,
        },
        git: DirectGit {
            base_sha: Some("1".repeat(40)),
            run_base_sha: None,
            head_sha: Some("2".repeat(40)),
            committed_by_harness: true,
            files_changed: 1,
            bundle_uri: None,
            bundle_bytes: None,
        },
        snapshots: DirectSnapshots::default(),
        packages: DirectPackages::default(),
        error: None,
        attempts: vec![],
        switches: vec![],
        final_model: None,
        failover: None,
        outage_s: None,
        reasoning_effort: None,
        reasoning_source: None,
    }
}

#[test]
fn i524_a_codex_stop_and_its_words_name_codex_never_cline() {
    // The words of the events take the engine's name from its row: Codex.
    assert_eq!(engine_label(ENGINE), "Codex");
    assert_eq!(
        DirectOutcome::ReportedDone.label_text_named(engine_label(ENGINE)),
        "Codex reported done"
    );
    for outcome in DirectOutcome::ALL {
        let sentence = outcome.label_text_named(engine_label(ENGINE));
        assert!(sentence.contains("Codex"), "{outcome:?}: {sentence}");
        assert!(!sentence.contains("Cline"), "{outcome:?}: {sentence}");
    }
    // The summary's label is the sentence of `Engine::display_name` for the engine of the run, and its validator accepts it.
    let s = build_summary(codex_inputs());
    s.validate().unwrap();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone);
    let shown = Engine::new(ENGINE).unwrap();
    assert_eq!(s.label, format!("{} reported done", shown.display_name()));
    assert!(!s.label.contains("Cline"), "{}", s.label);
    assert!(s.label.to_lowercase().starts_with("codex "), "{}", s.label);
    // The words of the correction path name Codex too.
    use agentd::engine::direct_words as words;
    for text in [
        words::new_session_opening(ENGINE),
        words::last_message_title(ENGINE),
        words::disk_full_question(ENGINE),
        words::disk_full_no_room(ENGINE),
        words::engine_fault_question(ENGINE),
    ] {
        assert!(!text.contains("Cline"), "{text}");
        assert!(text.to_lowercase().contains("codex"), "{text}");
    }
}

#[test]
fn i524_the_rows_of_cline_the_fake_engine_and_opencode_are_what_they_were() {
    // Tools: the qualified table for Cline, the fake engine and no name; OpenCode's own; the generic one for a name with no row.
    for e in ["cline", "fake-acp", ""] {
        let t = engine_tools(e);
        assert_eq!(t.title, TitleStyle::NameColonArgs, "{e}");
        assert_eq!(t.delegate, Some("spawn_agent"), "{e}");
        assert_eq!(t.known.len(), 7, "{e}");
    }
    let o = engine_tools("opencode");
    assert_eq!(
        (o.title, o.delegate, o.known.len()),
        (TitleStyle::NameThenCommand, Some("subagent"), 0)
    );
    let g = engine_tools("no-such-engine");
    assert_eq!(
        (g.title, g.delegate, g.known.len()),
        (TitleStyle::NameColonArgs, None, 0)
    );
    // Goal loops.
    let c = goal_engine("cline").unwrap();
    assert_eq!(
        (
            c.label,
            c.kind,
            c.plugins,
            c.completion_tool,
            c.delegate_tool
        ),
        (
            "Cline",
            LoopKind::Plugin,
            &["goal", "harness-rounds"][..],
            "mark_goal_complete",
            Some("spawn_agent")
        )
    );
    let oc = goal_engine("opencode").unwrap();
    assert_eq!(
        (oc.label, oc.kind, oc.delegate_tool, oc.title),
        (
            "OpenCode",
            LoopKind::Harness,
            Some("subagent"),
            TitleStyle::NameThenCommand
        )
    );
    assert!(goal_engine("fake-acp").is_none() && goal_engine("no-such-engine").is_none());
    // Tool-idle defaults.
    assert_eq!(tool_idle("cline", None), None);
    assert_eq!(
        tool_idle("opencode", None),
        Some(Duration::from_secs(3_600))
    );
    assert_eq!(tool_idle("no-such-engine", None), None);
    // Content-filter stops.
    assert_eq!(content_filter_stop("cline"), None);
    assert_eq!(content_filter_stop("opencode"), Some("refusal"));
    // Command time limits and wait bounds.
    assert_eq!(run_limit("cline", &settings(Some(300))), None);
    assert_eq!(
        run_limit("opencode", &settings(None)).map(CommandSeconds::get),
        Some(600)
    );
    assert_eq!(
        run_limit("opencode", &settings(Some(300))).map(CommandSeconds::get),
        Some(300)
    );
    for e in ["cline", "opencode"] {
        assert_eq!(wait_bound(e, &settings(None)), Some(240), "{e}");
        assert_eq!(wait_bound(e, &settings(Some(100))), Some(90), "{e}");
    }
    assert_eq!(wait_bound("fake-acp", &settings(None)), None);
    assert_eq!(wait_bound("no-such-engine", &settings(None)), None);
    // Names in the words of the events.
    assert_eq!(engine_label("cline"), "Cline");
    assert_eq!(engine_label("opencode"), "the engine");
    assert_eq!(engine_label("no-such-engine"), "the engine");
}

#[test]
fn i524_a_codex_task_that_starts_with_a_slash_reaches_the_model_as_a_task() {
    // codex-acp 2.13.0 reads a prompt whose first text, trimmed, starts with `/` as one of its commands (`/goal` starts Codex's own goal,
    // `/review` and `/compact` a turn of their own): the guard of Codex's prompts gives such a task a plain line before it.
    let guard = agentd::engine::config::prompt_guard(ENGINE).expect("Codex's prompts pass a guard");
    for task in [
        "/goal do it",
        "  /review the diff",
        "\u{feff}/compact",
        "\n/plan x",
    ] {
        let wire = guard(task);
        assert!(
            !wire.trim_start().starts_with('/'),
            "{task:?} still starts the prompt: {wire:?}"
        );
        assert!(wire.ends_with(task), "{task:?} lost its text: {wire:?}");
    }
    assert_eq!(
        guard("plain task / with a slash"),
        "plain task / with a slash"
    );
    assert_eq!(guard(""), "");
}

#[test]
fn i524_the_tool_server_entry_is_added_once_and_another_server_is_refused() {
    use agentd::engine::codex::config::with_tool_server;
    let c = with_tree();
    emit_engine(&c).unwrap();
    let text = std::fs::read_to_string(config_file(&c)).unwrap();
    let once = with_tool_server(&text, TOOLS_URL).unwrap();
    // The same server again adds nothing.
    assert_eq!(with_tool_server(&once, TOOLS_URL).unwrap(), once);
    // A file that names a server at another address is refused, never given a second entry.
    assert!(with_tool_server(&once, "http://127.0.0.1:9/mcp").is_err());
    // An address is written as a TOML string: a quote or a backslash in it reads back as it was.
    let odd = "http://127.0.0.1:3130/m\"c\\p";
    std::fs::write(config_file(&c), with_tool_server(&text, odd).unwrap()).unwrap();
    let doc = read_toml(&config_file(&c)).unwrap();
    assert_eq!(
        doc["mcp_servers"][harness_protocol::tools::SERVER_NAME]["url"],
        odd
    );
}
