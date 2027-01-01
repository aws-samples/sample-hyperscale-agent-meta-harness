//! Built-in configuration of the engines agentd knows by name (M2F and M2 working setups), written
//! before launch by `crate::emit::emit_engine`, and the value each engine's ACP `model` option
//! takes (`crate::emit::acp_model_value`). A profile's own `configEmitters` are rendered by
//! `crate::emit::emit_profile`; an engine with no built-in config gets none from here.

use crate::emit::{EmitContext, Emitted, pretty, write};
use serde_json::json;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long agentd looks for the engine's sign that the launch's command time limit is in force, after `session/new` answered. In every measured
/// start the line was there when `session/new` returned, so the wait is normally none.
pub const CONFIRM_WAIT: Duration = Duration::from_secs(5);
/// How much of the engine's error log is read for the sign, from its start.
pub const CONFIRM_SCAN_BYTES: usize = 256 * 1024;
/// How often the log is read while the sign is not there.
const CONFIRM_POLL: Duration = Duration::from_millis(250);

/// How a line of the engine's error log starts that the harness's own plugin wrote: it is dropped before the log is read as the engine's last
/// words (the detail of a dead engine, the stop digest).
pub const HARNESS_LINE_PREFIX: &str = super::opencode::READY_PREFIX;

/// What the look for the engine's sign found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Confirm {
    /// The launch has no such sign (an engine that needs none, a launch without the plugin).
    NotAsked,
    /// The line is in the engine's error log.
    Confirmed,
    /// The line did not come in time. `headline` is the headline of the engine's scrubbed log at that moment (for a plugin that did not load,
    /// the engine's own warning); `None` for a log that holds no line or cannot be read.
    Missing { headline: Option<String> },
}

/// What a run on `engine` is told when the engine has no place for a command time limit at all, so no limit cuts its commands, the user's
/// included (X12: Codex 0.172.0, whose shell tool takes no timeout and whose configuration has no key for one, `super::direct::run_limit`);
/// `None` for an engine whose limit is placed or that has its own.
pub fn limit_not_supported(
    engine: &str,
    settings: &super::user_settings::UserSettings,
) -> Option<String> {
    match engine {
        super::codex::ENGINE => Some(super::direct_words::limit_not_supported(
            engine,
            settings.command_timeout.map(|l| u64::from(l.get())),
        )),
        _ => None,
    }
}

/// What a run is told when the harness's own default command time limit could not be placed, and the wait bound that fits the limit the engine
/// then applies itself (seconds).
pub fn limit_not_placed(
    engine: &str,
    settings: &super::user_settings::UserSettings,
) -> (String, u32) {
    let own_ms = super::opencode::ENGINE_DEFAULT_LIMIT_MS;
    let limit_s = super::direct::run_limit(engine, settings).map_or(
        u64::from(super::user_settings::CommandSeconds::DEFAULT),
        |l| u64::from(l.get()),
    );
    (
        super::direct_words::limit_not_placed(engine, limit_s, own_ms / 1000),
        super::direct::wait_seconds_of_ms(own_ms),
    )
}

/// What a run is told when the engine did not confirm the command time limit of the launch `env` in time; `None` for a launch with no sign.
pub fn limit_not_confirmed(engine: &str, env: &BTreeMap<String, String>) -> Option<String> {
    match engine {
        super::opencode::ENGINE => super::opencode::ready_ms(env).map(|ms| {
            super::direct_words::limit_not_confirmed(
                engine,
                ms / 1000,
                super::opencode::ENGINE_DEFAULT_LIMIT_MS / 1000,
            )
        }),
        _ => None,
    }
}

/// The line the engine's error log holds when the launch's command time limit is in force; `None` for an engine or a launch with no such sign.
pub fn ready_line(engine: &str, env: &BTreeMap<String, String>) -> Option<String> {
    match engine {
        super::opencode::ENGINE => super::opencode::ready_line(env),
        _ => None,
    }
}

/// Looks for the engine's own sign that this launch's command time limit is in force: the plugin's ready line in the engine's error
/// log, read through agentd's own handle from the start of the log, every 250 ms for at most `wait`. A report only: nothing ends on it.
pub async fn confirm_launch(
    engine: &str,
    env: &BTreeMap<String, String>,
    capture: &super::StderrCapture,
    wait: Duration,
) -> Confirm {
    let Some(line) = ready_line(engine, env) else {
        return Confirm::NotAsked;
    };
    let end = tokio::time::Instant::now() + wait;
    loop {
        if capture
            .holds_line(&line, CONFIRM_SCAN_BYTES)
            .unwrap_or(false)
        {
            return Confirm::Confirmed;
        }
        if tokio::time::Instant::now() >= end {
            break;
        }
        tokio::time::sleep(CONFIRM_POLL).await;
    }
    let headline = capture.tail().ok().and_then(|raw| {
        let rest = super::without_lines_starting(&raw.bytes, HARNESS_LINE_PREFIX);
        let tail = harness_core::engine_diagnostic::scrub(&rest, raw.cut);
        tail.headline().map(str::to_string)
    });
    Confirm::Missing { headline }
}

/// The provider file the engine reads: `<data dir>/settings/providers.json`. Only this location is read.
pub fn providers_path(data_dir: &Path) -> PathBuf {
    data_dir.join("settings/providers.json")
}

/// The provider prefix of the values OpenCode's ACP `model` option takes: `<provider>/<model id>`, the provider being Amazon Bedrock.
const OPENCODE_MODEL_PREFIX: &str = "amazon-bedrock/";

/// The value an engine's ACP `model` option takes for a catalog model id.
///
/// The qualified engine takes the catalog id as it is; an engine that does not gets its arm here, keyed by name. The pin check at `session/new`,
/// the switch to another route (`session/set_config_option`) and the launch variable all ask here, so the catalog id is mapped at the ACP
/// boundary only and everything the run records (the summary, the events) keeps the catalog id ([`catalog_model_id`] reads it back).
pub fn acp_model_value(engine: &str, model: &str) -> String {
    match engine {
        "opencode" => format!("{OPENCODE_MODEL_PREFIX}{model}"),
        super::codex::ENGINE => super::codex::launch::model_value(model),
        _ => model.to_string(),
    }
}

/// The catalog id behind a value the engine reported (the inverse of [`acp_model_value`]). A value that is not in the engine's form is returned as
/// it came, so a mismatch still shows what the engine said.
pub fn catalog_model_id(engine: &str, value: &str) -> String {
    match engine {
        "opencode" => value
            .strip_prefix(OPENCODE_MODEL_PREFIX)
            .unwrap_or(value)
            .to_string(),
        super::codex::ENGINE => super::codex::launch::catalog_id(value),
        _ => value.to_string(),
    }
}

/// Built-in config for an engine agentd knows by name; other engines get none. The release line of an engine that has two is not known
/// here; [`emit_for`] takes it from the profile.
pub fn emit(ctx: &EmitContext) -> io::Result<Emitted> {
    emit_for(ctx, "")
}

/// [`emit`] for the engine release `version` of the profile (an engine whose lines read different keys follows it).
pub fn emit_for(ctx: &EmitContext, version: &str) -> io::Result<Emitted> {
    match ctx.engine.as_str() {
        "cline" => emit_cline(ctx),
        super::opencode::ENGINE => {
            super::opencode::emit(ctx, super::opencode::Line::of_version(version))
        }
        super::codex::ENGINE => super::codex::config::emit(ctx),
        _ => Ok(Emitted::default()),
    }
}

/// The title a session of `engine` is given with `session/set_title` before its first prompt, for an engine whose adapter otherwise calls a
/// model of its own to name the session (X9); `None` for every other engine. Codex: codex-acp 2.13.0 asks a fixed model (`gpt-5.6-luna`, no
/// catalog row of the run) for a title on the first prompt with text unless the session's title source is `explicit`, and
/// `session/set_title` makes it so before it writes the name (read in the pinned bundle). The title is fixed, so it carries no prompt text.
pub fn session_title(engine: &str) -> Option<&'static str> {
    match engine {
        super::codex::ENGINE => Some(CODEX_SESSION_TITLE),
        _ => None,
    }
}

/// The fixed title of a Codex session ([`session_title`]).
pub const CODEX_SESSION_TITLE: &str = "ham run";

/// The guard the prompts of `engine` pass before they are written; none for an engine that reads no prompt as a command.
/// Codex gets the second engine's guard: codex-acp 2.13.0 trims the first text block of a prompt and reads one that starts with
/// `/` as its command (`/goal` starts Codex's own goal, `/review` and `/compact` a turn of their own; read in its source), the same rule.
pub fn prompt_guard(engine: &str) -> Option<crate::acp::PromptGuard> {
    match engine {
        super::opencode::ENGINE | super::codex::ENGINE => Some(super::opencode::guard_prompt),
        _ => None,
    }
}

/// Whether `engine` is told at `initialize` that agentd takes notices (`session.notices`). Codex warns once in each process that it has no log
/// database (issue 1531), and codex-acp 2.13.0 writes a warning as a message of the model to a client that takes none (`createWarningEvent`).
pub fn takes_notices(engine: &str) -> bool {
    engine == super::codex::ENGINE
}

/// Issue 1151: the release of the second engine on which [`content_filter_stop`] was read (the pin in `engine/sources/opencode.toml`). A
/// test fails when the pin moves, so the stop is read again in the new release before the pin goes on.
pub const CONTENT_FILTER_STOP_READ_ON: &str = "2.2.6";

/// Issue 1151: the stop reason with which `engine` ends a prompt whose response the provider's content filter blocked, for an engine that
/// says so with a stop reason and not with an error. The second engine, read on [`CONTENT_FILTER_STOP_READ_ON`], ends such a prompt
/// `refusal` and sends no error and none of the provider's text: its ACP layer gives `refusal` exactly for the finish `content-filter`
/// (Bedrock's `content_filtered` and `guardrail_intervened`, Anthropic's own `refusal`) and for its error `provider.content-filter`. The
/// first engine answers such a prompt with error -32603 and its own sentence, so its `refusal` stays the model's own stop: `None`. Codex is
/// `None` too, read in codex-acp's source on [`CODEX_STOP_READ_ON`]: a prompt ends `end_turn` or `cancelled`, a failed turn is an
/// error or an `end_turn` that [`super::faults::turn_failed`] reads as one, and no path turns a provider's block into `refusal`. How a real
/// Codex prompt that the filter blocked ends is not run yet.
pub fn content_filter_stop(engine: &str) -> Option<&'static str> {
    match engine {
        super::opencode::ENGINE => Some("refusal"),
        _ => None,
    }
}

/// Issue 524: the release of codex-acp, the adapter Codex is driven through, on which [`content_filter_stop`] was read for Codex.
/// A later release is read again before its pin moves.
pub const CODEX_STOP_READ_ON: &str = "2.13.0";

/// The engine's last word on its launch environment, after the modules added theirs (the tool server's address) and the stage's kill
/// switches are known. `template` is the profile's `[mcp]` template. An engine with nothing to add leaves the environment alone.
pub fn finalize_env(
    engine: &str,
    version: &str,
    mcp: Option<&harness_protocol::engine_profile::EngineMcp>,
    templates_root: &Path,
    disabled: &[String],
    env: &mut std::collections::BTreeMap<String, String>,
) -> io::Result<()> {
    match engine {
        super::opencode::ENGINE => {
            let template = mcp
                .and_then(|m| m.registration())
                .and_then(|r| std::fs::read_to_string(templates_root.join(r.template)).ok());
            super::opencode::finalize_env(
                super::opencode::Line::of_version(version),
                template.as_deref(),
                disabled,
                env,
            )
        }
        super::codex::ENGINE => super::codex::launch::finalize_env(env),
        _ => Ok(()),
    }
}

/// What the engine needs before the same launch is started again in a session (`direct::EngineHost::respawn`): the files of the launch that
/// the engine's own user can change between two starts are put back, and the launch is refused when they cannot be. An engine with nothing
/// of that kind is left alone.
pub fn before_restart(engine: &str, env: &BTreeMap<String, String>) -> io::Result<()> {
    match engine {
        super::codex::ENGINE => super::codex::launch::before_restart(env),
        _ => Ok(()),
    }
}

/// The two knobs of a local stand-in run (`engine::launch::standalone`), which the product never sets: the model endpoint, and how long the
/// engine keeps a folder's services without session activity. Only an engine with an arm takes them; for another engine they are an error.
pub fn stand_in(
    engine: &str,
    env: &mut BTreeMap<String, String>,
    endpoint: Option<&str>,
    idle_timeout: Option<&str>,
) -> io::Result<()> {
    match engine {
        super::opencode::ENGINE => super::opencode::stand_in(env, endpoint, idle_timeout),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "this engine has no stand-in knobs",
        )),
    }
}

fn emit_cline(ctx: &EmitContext) -> io::Result<Emitted> {
    let providers = providers_path(&ctx.data_dir);
    let mut settings = json!({ "provider": "bedrock", "model": ctx.model, "aws": { "authentication": "iam", "region": ctx.region } });
    let requested_window = ctx.compaction.as_ref().and_then(|options| options.window);
    let window = ctx
        .window()
        .map(|ceiling| requested_window.map_or(ceiling, |asked| asked.capped_at(ceiling)));
    if let Some(n) = window {
        // The fork's `ProviderSettings.contextWindow` (maps to maxInputTokens): the harness names
        // the window, so a model the fork's catalog lacks (Sonnet 5.5, GPT-6.1 Sol) is not read as
        // 128K and a fork upgrade cannot change it.
        settings["contextWindow"] = json!(n);
    }
    if let Some(n) = ctx.max_output_tokens {
        // The role's output cap: without it the fork
        // sends no max-token field to Mantle, which then reserves the model maximum.
        settings["maxTokens"] = json!(n);
    }
    if let Some(block) = ctx
        .compaction
        .as_ref()
        .and_then(|options| options.compaction_json())
    {
        // The user's compaction settings (protocol 1.39.0): a typed block of a bool, one of two fixed words and a number, never a user string
        // (fork patch 0012 reads `settings.compaction`). Without them the file carries no compaction key.
        settings["compaction"] = block;
    }
    write(
        &providers,
        &pretty(&json!({
            "version": 1,
            "lastUsedProvider": "bedrock",
            "modes": {},
            "providers": { "bedrock": {
                "settings": settings,
                // Cline's StoredProviderSettingsEntrySchema requires a zod datetime here; without
                // it Cline ignores the whole file with no error, maxTokens included.
                "updatedAt": crate::time::format_rfc3339(crate::time::now_unix()),
                "tokenSource": "manual",
            }},
        })),
    )?;
    let global = ctx.config_dir.join("global-settings.json");
    write(
        &global,
        &pretty(&json!({ "telemetryOptOut": true, "autoUpdateEnabled": false })),
    )?;
    let env = [
        ("CLINE_GLOBAL_SETTINGS_PATH", global.display().to_string()),
        ("CLINE_NO_AUTO_UPDATE", "1".to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    Ok(Emitted {
        files: vec![providers, global],
        env,
    })
}
