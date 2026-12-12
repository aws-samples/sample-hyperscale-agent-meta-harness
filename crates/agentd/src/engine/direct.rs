//! The engine-specific parts of a direct run: what an engine says about the rules it
//! will load, and the launch setting that switches a tool off. The generic driver (`crate::direct`) asks by engine name and
//! treats `None` as "this engine has no such thing".

use super::layout::{
    ConfigLayout, Protection, config_layout, lock_settings, protect, protection_of,
};
use super::user_settings::{CommandSeconds, Effort, UserSettings};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How the words a person reads in a run's events name the engine (`Cline`). `agentd` outside `src/engine/` names no engine,
/// so every event text that names the engine takes the name from here; an engine this build has no name for is "the engine".
pub fn engine_label(engine: &str) -> &'static str {
    match engine {
        "cline" => "Cline",
        super::codex::ENGINE => "Codex",
        _ => "the engine",
    }
}

/// Where the user's rules go: the engine's global rules directory, inside its configuration directory.
pub fn user_rules_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("rules")
}

/// Where the run's skills go: the engine's skills directory, inside its configuration directory.
pub fn user_skills_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("skills")
}

/// The command that lists the rules the engine will load for its current directory, as JSON. It takes `--config` and
/// refuses `--data-dir`. `None` for an engine that has no such listing (the run then has no rules preflight).
pub fn rules_listing_argv(engine: &str, program: &str, config_dir: &Path) -> Option<Vec<String>> {
    match engine {
        "cline" => Some(vec![
            program.to_string(),
            "config".to_string(),
            "rules".to_string(),
            "--json".to_string(),
            "--config".to_string(),
            config_dir.display().to_string(),
        ]),
        _ => None,
    }
}

/// The arguments a direct run adds to the engine's launch from its profile. The profile is shared with the old line, which
/// answers the engine's permission requests itself, so a flag that stops those requests belongs to the direct launch only.
/// Cline gets `--auto-approve true` (the microVM is the boundary; no permission request reaches the client), placed after
/// `--acp` (else right after the program); a profile that already names the flag is left as it is. The reasoning level of the launch
/// (protocol 1.39.0, `reasoning.effort`; since 1.47.0 the user's own level, else the level of the model spec, see
/// `UserSettings::reasoning_launch`) is `--thinking <level>` at the end, as the probe records of package launched it. It is added only
/// when `effort` is a level; a level the profile already names is replaced, so the flag is named once and a second pass adds nothing. `off`
/// adds none and also takes out one the profile names; `default` leaves the profile as it is.
pub fn direct_launch_argv(engine: &str, mut argv: Vec<String>, effort: Effort) -> Vec<String> {
    if engine == "cline" && !argv.is_empty() {
        if !argv.iter().any(|a| a == "--auto-approve") {
            let at = argv
                .iter()
                .position(|a| a == "--acp")
                .map_or(1, |i| i + 1)
                .min(argv.len());
            argv.splice(at..at, ["--auto-approve".to_string(), "true".to_string()]);
        }
        if effort.flag().is_some() || effort == Effort::Off {
            while let Some(at) = argv.iter().position(|a| a == "--thinking") {
                argv.remove(at);
                if at < argv.len() {
                    argv.remove(at);
                }
            }
        }
        if let Some(level) = effort.flag() {
            argv.extend(["--thinking".to_string(), level.to_string()]);
        }
    }
    argv
}

/// Whether the engine has the reasoning flag the launch places (`--thinking`): Cline only. For another engine nothing is placed and nothing recorded.
pub fn has_reasoning_flag(engine: &str) -> bool {
    engine == "cline"
}

/// The engine's command time limit variable (milliseconds; fork patch 0015: 1,000 to 1,800,000, default 600,000).
pub const TIMEOUT_ENV: &str = "CLINE_RUN_COMMANDS_TIMEOUT_MS";

/// The command time limit a launch of `engine` carries in a variable, and the variable. Cline's fork has ten minutes as its own default, so its
/// variable is there only for a limit the user set, and a run with none has the environment it had. `None` for every other engine: the second
/// engine reads no variable for the limit (the pinned release holds no such name), its limit is placed in its configuration ([`run_limit`]).
pub fn command_limit(
    engine: &str,
    settings: &UserSettings,
) -> Option<(&'static str, CommandSeconds)> {
    match engine {
        "cline" => settings.command_timeout.map(|limit| (TIMEOUT_ENV, limit)),
        _ => None,
    }
}

/// The environment variables the engine's launch gets from the user's engine settings: the command time limit, in milliseconds, in the variable
/// [`command_limit`] names. Nothing is added for a setting the user did not make, and nothing for an engine that reads no variable for it.
pub fn launch_env(engine: &str, settings: &UserSettings) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    if let Some((var, limit)) = command_limit(engine, settings) {
        env.insert(var.to_string(), limit.millis().to_string());
    }
    env
}

/// Issue 1195: the engine's variable for the idle limit of one Bedrock model request (fork patch 0017: whole milliseconds from 60,000 to
/// 3,600,000; unset, the runtime's own timer ends a silent request after about 360 s).
pub const MODEL_IDLE_ENV: &str = "CLINE_MODEL_IDLE_TIMEOUT_MS";
/// The bounds patch 0017 accepts for [`MODEL_IDLE_ENV`], in milliseconds.
pub const MODEL_IDLE_MIN_MS: u64 = 60_000;
pub const MODEL_IDLE_MAX_MS: u64 = 3_600_000;
/// How far under the run's silence limit the engine's idle limit sits. The first minute covers the engine's overshoot: Bun lets a silent
/// request run up to about a minute past its value (patch 0017, measured on the compiled binary: 64 s for 60,000, 480 s for 420,000, 360 s
/// for its 300 s default). The second minute is a margin, not a measurement: the watchdog's clock starts at the engine's last line, which
/// can come before the connection's last byte. With one minute the two limits would race. Issue 546's live silence measurement can move it.
pub const MODEL_IDLE_MARGIN_S: u64 = 120;

/// The idle limit a Cline launch carries in [`MODEL_IDLE_ENV`], and the run's silence limit it was made from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelIdleLimit {
    ms: u64,
    silence_s: u64,
}

impl ModelIdleLimit {
    /// The value of the variable, in milliseconds.
    pub fn ms(self) -> u64 {
        self.ms
    }

    /// The run's silence limit, in seconds, that the value was made from.
    pub fn silence_s(self) -> u64 {
        self.silence_s
    }
}

/// Issue 1195: the idle limit of one model request that a launch of `engine` carries for a run whose silence limit is `silence`: the
/// silence less [`MODEL_IDLE_MARGIN_S`], in milliseconds, held to [`MODEL_IDLE_MIN_MS`]..[`MODEL_IDLE_MAX_MS`] (780,000 for the default
/// 900 s). The engine then ends a silent request before the harness's silence watchdog does, so the idle-timeout ladder (issues 1130 and
/// 1138) handles it and not the silence path that asks a person. `None` for every engine but Cline: the second engine reads no such
/// variable, and the fake engine needs none.
pub fn model_idle_limit(engine: &str, silence: Duration) -> Option<ModelIdleLimit> {
    (engine == "cline").then(|| {
        let silence_s = silence.as_secs();
        let ms = silence_s
            .saturating_sub(MODEL_IDLE_MARGIN_S)
            .saturating_mul(1_000)
            .clamp(MODEL_IDLE_MIN_MS, MODEL_IDLE_MAX_MS);
        ModelIdleLimit { ms, silence_s }
    })
}

/// [`model_idle_limit`] as the variable of the launch.
pub fn model_idle_env(engine: &str, silence: Duration) -> Option<(&'static str, String)> {
    model_idle_limit(engine, silence).map(|l| (MODEL_IDLE_ENV, l.ms.to_string()))
}

/// The command time limit the configuration of `engine` must carry: for the second engine the user's limit, else
/// [`CommandSeconds::DEFAULT`], the ten minutes Cline's runs end up with, in every launch, because that engine's own limit for a shell command
/// that names none is two minutes. `None` for an engine whose configuration holds no such limit. Codex 0.172.0 is one: its shell
/// tool `exec_command` takes no timeout and no key of its configuration holds one (`codex debug prompt-input` and the binary's keys, read
/// on [`CODEX_COMMAND_LIMIT_READ_ON`]), and a key it does not know is ignored without a word, so nothing is written that would look like a limit.
pub fn run_limit(engine: &str, settings: &UserSettings) -> Option<CommandSeconds> {
    match engine {
        "opencode" => Some(
            settings
                .command_timeout
                .unwrap_or_else(CommandSeconds::default_limit),
        ),
        _ => None,
    }
}

/// Issue 524: the Codex release on which [`run_limit`] found no place for a command time limit.
/// A later release is read again before its pin moves.
pub const CODEX_COMMAND_LIMIT_READ_ON: &str = "0.172.0";

/// The reason word of the notices about the command time limit (`turn.progress`, kind `notify`).
pub const LIMIT_REASON: &str = "command_limit";

/// The variable that bounds one wait on a background job, in seconds. The lifecycle pack's wait reads it and waits 100 seconds without it.
pub const WAIT_ENV: &str = "HAMH_WAIT_S";

/// The longest wait: a prompt cache entry lives five minutes from its last use, and a wait of four leaves a minute for the model's own answer.
pub const WAIT_MAX_S: u32 = 240;

/// The bound of one wait for a command time limit: nine tenths of the limit, at least 1 and at most [`WAIT_MAX_S`] seconds, so a wait is not
/// cut by the limit and does not outlive the prompt cache.
pub fn wait_seconds(limit: CommandSeconds) -> u32 {
    (limit.get() * 9 / 10).clamp(1, WAIT_MAX_S)
}

/// [`wait_seconds`] of a limit given in milliseconds (the engine's own limit, which is no user setting).
pub fn wait_seconds_of_ms(limit_ms: u64) -> u32 {
    u32::try_from(limit_ms / 1000 * 9 / 10)
        .unwrap_or(WAIT_MAX_S)
        .clamp(1, WAIT_MAX_S)
}

/// The bound of one wait a launch of `engine` carries, in seconds: for every engine with an arm the limit is the user's setting, else
/// [`CommandSeconds::DEFAULT`]. For Codex, whose commands no limit cuts ([`run_limit`]), the bound keeps a wait under the prompt cache all
/// the same. `None` for an engine with no arm (the pack's wait is then 100 seconds).
pub fn wait_bound(engine: &str, settings: &UserSettings) -> Option<u32> {
    match engine {
        "cline" | "opencode" | super::codex::ENGINE => Some(wait_seconds(
            settings
                .command_timeout
                .unwrap_or_else(CommandSeconds::default_limit),
        )),
        _ => None,
    }
}

/// The bound of one wait that the engine's launch really carries, in seconds, for the count of the guard stops on a wait that was sent
/// again: the value of [`WAIT_ENV`] in the launch's environment after the modules had their say, so the stops are judged by the
/// bound the session has. `None` for a launch without the variable, and for an engine whose tool call frame does not carry the call's
/// input (`TitleStyle::input_is_late`): its shell calls all look alike in the count of identical calls, so nothing there tells a wait that
/// was sent again from five different commands that each ran long.
pub fn guard_wait_bound(engine: &str, env: &BTreeMap<String, String>) -> Option<u32> {
    if crate::engine::tools::engine_tools(engine)
        .title
        .input_is_late()
    {
        return None;
    }
    env.get(WAIT_ENV)?.parse().ok().filter(|s| *s > 0)
}

/// [`wait_bound`] as the variable of the launch.
pub fn wait_env(engine: &str, settings: &UserSettings) -> Option<(&'static str, String)> {
    wait_bound(engine, settings).map(|s| (WAIT_ENV, s.to_string()))
}

/// One row of the engine's rules listing.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ListedRule {
    /// The rule's name: the file stem for a rules-directory file.
    pub name: String,
    /// The text, trimmed by the listing.
    pub instructions: String,
    /// The file the engine read it from.
    pub path: String,
}

/// Reads the rules listing: a JSON array of `{name, instructions, path}`. A line of text before the array (a notice the CLI printed)
/// is skipped. The error names the shape that was expected, the bytes read and whether the output ends partway through the list, and quotes
/// none of the output.
pub fn parse_rules_listing(stdout: impl AsRef<[u8]>) -> Result<Vec<ListedRule>, String> {
    parse_listing(stdout.as_ref(), "rules")
}

/// The command that lists the skills the engine will load for its current directory and its HOME, as JSON. Like the rules listing it takes
/// `--config` and refuses `--data-dir`. `None` for an engine with no such listing (the run then has no skills preflight).
pub fn skills_listing_argv(engine: &str, program: &str, config_dir: &Path) -> Option<Vec<String>> {
    match engine {
        "cline" => Some(vec![
            program.to_string(),
            "config".to_string(),
            "skills".to_string(),
            "--json".to_string(),
            "--config".to_string(),
            config_dir.display().to_string(),
        ]),
        _ => None,
    }
}

/// One row of the engine's skills listing (read from the pinned engine, 2026-10-16): the name comes from the frontmatter, `instructions` is
/// the text after the frontmatter trimmed at both ends and otherwise as the file has it (line endings included), `path` is the absolute path
/// of the SKILL.md. A skill with no description has none.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ListedSkill {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub instructions: String,
    #[serde(default)]
    pub frontmatter: Value,
    pub path: String,
}

/// Reads the skills listing: a JSON array of [`ListedSkill`], with an optional line of text before it. The error names the shape that was
/// expected, the bytes read and whether the output ends partway through the list, and quotes none of the output.
pub fn parse_skills_listing(stdout: impl AsRef<[u8]>) -> Result<Vec<ListedSkill>, String> {
    parse_listing(stdout.as_ref(), "skills")
}

/// A listing is a JSON array; `what` names it in the error ("rules", "skills"). The output is read as text with each byte that is not UTF-8
/// replaced, as it always was. The error says how many bytes of output were read and whether the output ends partway through the list
/// (issue 1194: a listing cut off at 131,072 bytes stopped a run with no word of the cut). It quotes none of the output.
fn parse_listing<T: serde::de::DeserializeOwned>(
    stdout: &[u8],
    what: &str,
) -> Result<Vec<T>, String> {
    let text = String::from_utf8_lossy(stdout);
    let trimmed = text.trim().as_bytes();
    if let Ok(rows) = serde_json::from_slice::<Vec<T>>(trimmed) {
        return Ok(rows);
    }
    let start =
        (0..trimmed.len()).find(|&i| trimmed[i] == b'[' && (i == 0 || trimmed[i - 1] == b'\n'));
    if let Some(rows) = start.and_then(|i| serde_json::from_slice::<Vec<T>>(&trimmed[i..]).ok()) {
        return Ok(rows);
    }
    let how = if trimmed.is_empty() {
        "the output is empty"
    } else if serde_json::from_slice::<Value>(&trimmed[start.unwrap_or(0)..])
        .is_err_and(|e| e.is_eof())
    {
        "the output ends partway through the list"
    } else {
        "the output is not cut off"
    };
    Err(format!(
        "the {what} listing is not a JSON array of {{name, instructions, path}} ({} bytes read; {how})",
        stdout.len()
    ))
}

/// The directory (inside the config directory) that holds the launch settings the engine user cannot rewrite.
const LOCKED_DIR: &str = "locked";

/// The locked global settings file ([`lock_global_settings`] writes it; `CLINE_GLOBAL_SETTINGS_PATH` names it).
pub fn locked_settings_path(config_dir: &Path) -> PathBuf {
    config_dir.join(LOCKED_DIR).join("global-settings.json")
}

/// True while agentd runs as root (the microVM); tests and the Mac run as a user and skip the ownership changes.
pub(crate) fn running_as_root() -> bool {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("Uid:"))
                .and_then(|l| l.split_whitespace().nth(2).map(|u| u == "0"))
        })
        .unwrap_or(false)
}

/// Whether a file is given to root: agentd runs as root and does not run in the `landlock` mode. There the engine shares agentd's user and the
/// container allows no change of owner, so the protection of these files is the Landlock domain's, and the change is skipped on purpose
/// and not left to fail.
fn ownership_wanted(root: bool) -> bool {
    root && crate::sandbox::ownership_changes_allowed()
}

/// Gives `path` to root (a link itself, never what it points at) when agentd runs as root.
pub(crate) fn own_by_root(path: &Path) -> io::Result<()> {
    if ownership_wanted(running_as_root()) {
        std::os::unix::fs::lchown(path, Some(0), Some(0))?;
    }
    Ok(())
}

/// An error for a symbolic link where a protected directory belongs: root would otherwise change modes or write behind it.
pub(crate) fn refuse_symlink(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Err(io::Error::other(format!(
            "{} is a symbolic link",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Whether the engine's configuration directory can belong to root for the whole run. The engine writes nothing under its
/// `--config` directory, so root can own it: the
/// engine user then cannot rename, replace or remove `rules/` and `locked/` (a root-owned child does not stop the owner of
/// its parent from renaming it away). An engine that keeps state in its config directory stays writable; its protection is another
/// strategy (`super::layout::Protection`).
pub fn config_is_read_only(engine: &str) -> bool {
    protection_of(engine) == Protection::RootOwnsConfigDir
}

/// The Landlock grant of the engine's own configuration directory: read only for an engine that writes nothing there (Cline: root owns the directory) and
/// for an engine with no arm (as it always was), read and write for an engine that keeps state in it and finds the harness's files in a root-owned
/// directory beside it ([`Protection::SeparateRoot`]) (OpenCode makes `opencode`
/// under its configuration directory at start; first live Instances run, 2026-11-08: "EACCES ... mkdir '.../direct/config/opencode'").
pub fn grant_config_dir(
    policy: crate::sandbox::policy::Policy,
    engine: &str,
    config_dir: &Path,
) -> crate::sandbox::policy::Policy {
    if protection_of(engine) == Protection::SeparateRoot {
        policy.with_read_write(config_dir)
    } else {
        policy.with_read_only(config_dir)
    }
}

/// Takes the place of the harness's files from the engine user when agentd drops privileges (`owner` is the engine user): by the strategy
/// of the engine ([`protect`]). Returns whether it did.
pub async fn protect_config(engine: &str, config_dir: &Path, owner: Option<(u32, u32)>) -> bool {
    protect(&config_layout(engine, config_dir), owner).await
}

/// Locks the engine's global settings (the per-engine hook is [`lock_settings`]; this is the entry point for a caller that holds the engine
/// name and its config directory). Returns the locked file, or `None` for an engine with no such settings file.
pub fn lock_global_settings(
    engine: &str,
    config_dir: &Path,
    disabled_tools: &[String],
    env: &mut BTreeMap<String, String>,
) -> io::Result<Option<PathBuf>> {
    lock_settings(
        engine,
        &config_layout(engine, config_dir),
        disabled_tools,
        env,
    )
}

/// Cline's locked settings: moves the engine's global settings into a read-only directory and names it in `env`, with `disabledTools` set to
/// `disabled_tools` (an empty list leaves every tool on: sub-agents stay on as in the core engine, and the list is the kill
/// switch). A file in a directory the engine owns could be replaced by the engine, and a new session reads it again
/// (reviewer probe 2026-10-13); the directory is the part that protects it.
pub(crate) fn lock_cline_settings(
    layout: &ConfigLayout,
    disabled_tools: &[String],
    env: &mut BTreeMap<String, String>,
) -> io::Result<Option<PathBuf>> {
    let original = layout.config_dir.join("global-settings.json");
    let dir = layout.locked.clone();
    let target = layout.locked_settings();
    refuse_symlink(&dir)?;
    // The settings the writer emitted (or an earlier lock left), as the base.
    let mut doc: Value = [&original, &target]
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str(&t).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({ "telemetryOptOut": true, "autoUpdateEnabled": false }));
    doc["telemetryOptOut"] = json!(true);
    doc["autoUpdateEnabled"] = json!(false);
    doc["disabledTools"] = json!(disabled_tools);
    make_writable(&dir)?;
    let _ = std::fs::remove_file(&target);
    std::fs::create_dir_all(&dir)?;
    let mut text = serde_json::to_string_pretty(&doc).map_err(io::Error::other)?;
    text.push('\n');
    std::fs::write(&target, text)?;
    set_mode(&target, 0o444)?;
    set_mode(&dir, 0o555)?;
    own_by_root(&target)?;
    own_by_root(&dir)?;
    let _ = std::fs::remove_file(&original);
    env.insert(
        "CLINE_GLOBAL_SETTINGS_PATH".to_string(),
        target.display().to_string(),
    );
    Ok(Some(target))
}

pub(crate) fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

/// Lets agentd replace what a read-only directory holds (an earlier attempt's lock); a directory that is not there is fine.
fn make_writable(dir: &Path) -> io::Result<()> {
    match set_mode(dir, 0o755) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::ownership_wanted;
    use crate::sandbox::{Mode, note_process_mode};

    /// The change of owner is skipped on purpose in the `landlock` mode, not left to fail where the container allows no change. This
    /// is the only test of the library that sets the process mode.
    #[test]
    fn a_landlock_process_never_gives_a_file_to_root_and_a_uid_process_does_when_it_is_root() {
        note_process_mode(Mode::Landlock);
        assert!(!ownership_wanted(true));
        assert!(!ownership_wanted(false));
        note_process_mode(Mode::Uid);
        assert!(ownership_wanted(true));
        assert!(!ownership_wanted(false));
    }
}
