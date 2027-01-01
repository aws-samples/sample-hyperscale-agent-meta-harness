//! The session `config.toml` of Codex, written into `CODEX_HOME` before every launch of a session ([`emit`]), and the read-back of
//! its switches that a launch must pass ([`check`]). Key by key, read on Codex 0.172.0:
//!
//! - `model`: the run's model in the form Codex names it, the bare Mantle id ([`super::launch::model_value`]: `openai.gpt-6.2-sol` for the
//!   catalog's `aws-mantle/openai.gpt-6.2-sol`).
//! - `model_provider = "amazon-bedrock"` with `[model_providers.amazon-bedrock.aws]` `profile = "agent"` and `region`: Codex's Mantle provider
//!   (the Responses API on `bedrock-mantle.<region>.api.aws`), signed with SigV4 by the AWS SDK for the profile of `crate::emit`, whose
//!   `credential_process` is `agentd creds`. No key, token or bearer value is written (root invariant 2); with this provider the adapter asks
//!   for no OpenAI login.
//! - `approval_policy = "never"`, `sandbox_mode = "danger-full-access"`: no tool call waits for a person, and Codex's own sandbox stays off,
//!   because the session's machine and agentd's sandbox are the boundary (the vendor's advice for a container that is the boundary).
//! - `web_search = "disabled"`: the session has no general web egress; research goes through `ham-research`, as for every engine.
//! - `check_for_update_on_startup = false`, `analytics.enabled` and `feedback.enabled` false, the three `otel` exporters `"none"`,
//!   `otel.log_user_prompt = false`, the features `remote_plugin`, `apps`, `skill_mcp_dependency_install` and `plugins` false: no update check,
//!   no usage reporting, no feedback upload, no telemetry export (the default metrics endpoint is a host of OpenAI), no remote plugin or app,
//!   no dependency installs for a skill, and no curated plugin sync (issue 1337: without `plugins = false` every app-server fetches the
//!   vendor's plugin repository with git, then over GitHub's HTTP API, then as an archive of the vendor's backend; no launch flag or variable
//!   stops it) (root invariant 3). `features.statsig_gates` is no key of 0.172.0 and is not written.
//! - The variable [`REMOTE_CONTROL_OFF`], `CODEX_INTERNAL_APP_SERVER_REMOTE_CONTROL_DISABLED=1`, in the launch environment [`emit`] returns
//!   (issue 1337): every app-server of 0.172.0 otherwise starts a remote-control loop that checks a login with the vendor's backend every
//!   second; only the value `1` turns it off, and `features.remote_control` is a removed key that does nothing. The adapter starts its
//!   app-server with its own environment, so the variable reaches every app-server, restarts included.
//! - `log_dir` = [`NO_LOG_DIR`] (issue 1531): Codex's log database `logs_2.sqlite` holds every trace line of the AWS libraries, the session
//!   token among them. Its filter is fixed (`codex-rs/state/src/log_db.rs`, `default_filter`), and `RUST_LOG` reaches the error stream only. A
//!   configured `log_dir` moves that database alone, and Codex runs without one when it cannot make the folder (`codex-rs/state/src/runtime.rs`,
//!   `init_inner`; its test in `sqlite_tests.rs` puts a file at the path). It then warns once in each process
//!   (`super::super::config::takes_notices`). Read in the source of the tag `rust-v0.172.0`; read it again before the pin moves.
//! - `[skills.bundled] enabled = false`: Codex otherwise writes its bundled skills into `$CODEX_HOME/skills/.system`, which is the run's
//!   placed skills folder (`super::launch`), and offers them beside the run's.
//! - `[projects."<work tree>"] trust_level = "untrusted"`: an untrusted project skips the repository's `.codex/config.toml` and its `AGENTS.md`
//!   (`codex debug prompt-input` read both for a trusted project and neither for an untrusted one), so no file of the repository can turn
//!   approvals, telemetry or the provider back on. The repository's `.codex/skills` and `.agents/skills` are read whatever the trust, so the
//!   placement check refuses a skill of the same name there (`super::super::layout::repo_skill_dirs`).
//! - `model_context_window`, only when the turn sets a window: Codex's own catalog then cannot decide the window. 0.172.0 has no key for an
//!   output cap (no `model_max_output_tokens` in the binary, and a key it does not know is ignored without a word), so none is written.
//! - `[mcp_servers.ham]` with `url` and `tool_timeout_sec` ([`TOOL_TIMEOUT_S`]), only once the tools module started the harness's tool server
//!   and named its address: added by the engine's last word on its launch (`super::launch::finalize_env`, [`with_tool_server`]) to the file
//!   and to its kept copy. No key for a command time limit is written: 0.172.0 has none (`super::super::direct::run_limit`).
//!
//! The rules and the skills are not keys: `super::launch` writes the placed rules into `$CODEX_HOME/AGENTS.md` and links
//! `$CODEX_HOME/skills` to the placed skills (a `[[skills.config]]` entry only switches a skill Codex found on or off; it adds none).
//!
//! The file is written anew at every launch agentd prepares, through a new file renamed over the name (a link at the name is replaced, never
//! written through), and a copy of the text goes to `codex-config.toml` in the root of the harness's files, which the engine's user cannot
//! write. Before the same launch starts the engine again in a session, `super::launch::before_restart` writes that copy back and checks the
//! switches, so an edit of the engine, a model or an earlier session does not survive into the next start. The writer and the reader
//! here know one small part of TOML, the part the writer uses: tables of plain or quoted names, and keys whose values are basic strings,
//! booleans and whole numbers. The reader refuses anything else, so a file rewritten in another form fails the check.

use crate::emit::{EmitContext, Emitted};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

/// The provider of the Responses API on Bedrock Mantle.
pub const PROVIDER: &str = "amazon-bedrock";
/// The AWS profile the provider signs with (`crate::emit::emit_aws_config`).
pub const PROFILE: &str = "agent";

/// The kill switches of Codex: keys of the written file with the TOML value each must have. A launch whose file lacks one, or holds another
/// value, is refused with the key's name ([`check`], through `super::super::layout::check_kill_switches`). The work tree's project entry is
/// checked beside them.
pub const SWITCHES: [(&str, &str); 17] = [
    ("model_provider", "\"amazon-bedrock\""),
    ("model_providers.amazon-bedrock.aws.profile", "\"agent\""),
    ("approval_policy", "\"never\""),
    ("sandbox_mode", "\"danger-full-access\""),
    ("web_search", "\"disabled\""),
    ("check_for_update_on_startup", "false"),
    ("analytics.enabled", "false"),
    ("feedback.enabled", "false"),
    ("otel.exporter", "\"none\""),
    ("otel.metrics_exporter", "\"none\""),
    ("otel.trace_exporter", "\"none\""),
    ("otel.log_user_prompt", "false"),
    ("features.remote_plugin", "false"),
    ("features.apps", "false"),
    ("features.skill_mcp_dependency_install", "false"),
    ("features.plugins", "false"),
    ("skills.bundled.enabled", "false"),
];

/// The `log_dir` of a session: a path that no user can make a folder of, so Codex writes no log database. [`check`] requires it. It is no row of
/// [`SWITCHES`]: the isolation probe reports each of those from inside a session, and this key it does not report.
const NO_LOG_DIR: &str = "\"/dev/null\"";

/// The variable of codex-acp 2.13.0 that turns off its suggestions of a next prompt, a model call of the adapter's own, with its value (read in
/// the pinned bundle: only `false` turns them off). The kill-switch table requires it in the launch.
pub const PROMPT_SUGGESTIONS: (&str, &str) = ("CODEX_ACP_PROMPT_SUGGESTIONS", "false");

/// The variable of Codex 0.172.0 that turns off the app-server's remote-control loop (a login check with the vendor's backend every second),
/// with the one value that does (issue 1337; upstream calls it an internal marker). The kill-switch table requires it in the launch; the
/// image's requirements file adds the lock `allow_remote_control = false` beside it.
pub const REMOTE_CONTROL_OFF: (&str, &str) =
    ("CODEX_INTERNAL_APP_SERVER_REMOTE_CONTROL_DISABLED", "1");

/// The trust of the work tree's project entry, as the file holds it.
const UNTRUSTED: &str = "\"untrusted\"";

/// The tool timeout of the harness's tool server, in seconds: `[mcp_servers.<name>] tool_timeout_sec`, which Codex 0.172.0 reads as
/// written (`codex mcp get <name> --json` shows it; without the key it is null and Codex keeps its own default, 60 s by its documentation). It is
/// Cline's call timeout (`engine/profiles/templates/mcp-cline.json`), never shorter: Codex ends a tool server call that has not answered at
/// these 120 s, and the tool server's own backstop of 130 s (`crate::direct::tools::server`, `call_backstop`) sits above it, for a call whose
/// engine stopped waiting without ending it.
pub const TOOL_TIMEOUT_S: u32 = 120;

/// The text of the file `text` (as [`document`] wrote it) with the harness's tool server at `url`: a table `[mcp_servers.<name>]` with `url`
/// (Codex reads a table with a `url` as a streamable HTTP server) and [`TOOL_TIMEOUT_S`], after the other tables. A text that already names the
/// server at `url` is returned as it is, so a second call adds nothing; a text that names any other tool server, or that is not in the form of
/// [`document`], is an error.
pub fn with_tool_server(text: &str, url: &str) -> io::Result<String> {
    let keys = read(text).ok_or_else(|| invalid("the config.toml of codex cannot be read"))?;
    let server = harness_protocol::tools::SERVER_NAME;
    let url_key = vec![
        "mcp_servers".to_string(),
        server.to_string(),
        "url".to_string(),
    ];
    let servers = keys
        .keys()
        .filter(|k| k.first().is_some_and(|f| f == "mcp_servers"))
        .count();
    if servers > 0 {
        return if keys.get(&url_key) == Some(&quoted(url)) {
            Ok(text.to_string())
        } else {
            Err(invalid(
                "the config.toml of codex names another tool server",
            ))
        };
    }
    let mut out = text.to_string();
    out.push_str(&format!(
        "\n[mcp_servers.{}]\nurl = {}\ntool_timeout_sec = {TOOL_TIMEOUT_S}\n",
        name(server),
        quoted(url)
    ));
    Ok(out)
}

/// The copy of the written file in the root of the harness's files `root`, which a restart of the engine writes back.
pub fn kept_path(root: &Path) -> PathBuf {
    root.join("codex-config.toml")
}

/// The file of `CODEX_HOME` `home`.
pub fn config_path(home: &Path) -> PathBuf {
    home.join("config.toml")
}

/// A TOML basic string of `s` (JSON's escapes are TOML's for a basic string).
fn quoted(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

/// A table name: as it is when TOML takes it bare, else quoted.
fn name(s: &str) -> String {
    if !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        s.to_string()
    } else {
        quoted(s)
    }
}

/// One table of the file: its path of names and its keys with their values.
type Table<'a> = (Vec<&'a str>, Vec<(&'a str, String)>);

fn invalid(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, what.into())
}

/// The text of the file for `ctx` and the run's work tree `worktree`. Pure.
pub fn document(ctx: &EmitContext, worktree: &Path) -> io::Result<String> {
    let tree = worktree
        .to_str()
        .filter(|_| worktree.is_absolute())
        .ok_or_else(|| invalid("the work tree is no absolute UTF-8 path"))?;
    let model = super::launch::model_value(&ctx.model);
    let mut top = vec![
        ("model", quoted(&model)),
        ("model_provider", quoted(PROVIDER)),
        ("approval_policy", quoted("never")),
        ("sandbox_mode", quoted("danger-full-access")),
        ("web_search", quoted("disabled")),
        ("check_for_update_on_startup", "false".to_string()),
        ("log_dir", NO_LOG_DIR.to_string()),
    ];
    if let Some(window) = ctx.window() {
        top.push(("model_context_window", window.to_string()));
    }
    let no = || "false".to_string();
    // No `request_max_retries` or `stream_max_retries` for the provider: 0.172.0 refuses a config.toml that names them for `amazon-bedrock`
    // (`validate_bedrock_override`), and no key makes it repeat an HTTP 429 (issue 1531: agentd retries the turn).
    let tables: Vec<Table<'_>> = vec![
        (
            vec!["model_providers", PROVIDER, "aws"],
            vec![
                ("profile", quoted(PROFILE)),
                ("region", quoted(&ctx.region)),
            ],
        ),
        (vec!["analytics"], vec![("enabled", no())]),
        (vec!["feedback"], vec![("enabled", no())]),
        (
            vec!["otel"],
            vec![
                ("exporter", quoted("none")),
                ("metrics_exporter", quoted("none")),
                ("trace_exporter", quoted("none")),
                ("log_user_prompt", no()),
            ],
        ),
        (
            vec!["features"],
            vec![
                ("remote_plugin", no()),
                ("apps", no()),
                ("skill_mcp_dependency_install", no()),
                ("plugins", no()),
            ],
        ),
        (vec!["skills", "bundled"], vec![("enabled", no())]),
        (
            vec!["projects", tree],
            vec![("trust_level", UNTRUSTED.to_string())],
        ),
    ];
    let mut text = String::new();
    for (k, v) in top {
        text.push_str(&format!("{k} = {v}\n"));
    }
    for (path, keys) in tables {
        let header: Vec<String> = path.iter().map(|s| name(s)).collect();
        text.push_str(&format!("\n[{}]\n", header.join(".")));
        for (k, v) in keys {
            text.push_str(&format!("{k} = {v}\n"));
        }
    }
    Ok(text)
}

/// Writes `text` at `path` through a new file beside it that is renamed over the name: a link at the name is replaced, never followed. The
/// file gets mode 0644 outright: the creation mode is cut by the umask, and the engine's user reads these root-owned files as another user.
pub(crate) fn replace_file(path: &Path, text: &str) -> io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let dir = path
        .parent()
        .ok_or_else(|| invalid("a file with no folder"))?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| invalid("a file with no name"))?;
    let tmp = dir.join(format!(".{file_name}.agentd-{}", std::process::id()));
    match std::fs::remove_file(&tmp) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(&tmp)?;
    f.write_all(text.as_bytes())?;
    // The creation mode is cut by the umask; the final mode is set outright, on the open file.
    f.set_permissions(std::fs::Permissions::from_mode(0o644))?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

/// Makes `CODEX_HOME` of `ctx` (never through a link) and writes the session's `config.toml` into it. A context without the run's work tree
/// gets no file: the project entry that keeps the repository's own configuration out cannot be written without it.
pub fn emit(ctx: &EmitContext) -> io::Result<Emitted> {
    let worktree = ctx.workspace.as_deref().ok_or_else(|| {
        invalid("the run's work tree is not known, so its project entry cannot be written")
    })?;
    let text = document(ctx, worktree)?;
    let home = super::home(&ctx.data_dir);
    super::super::direct::refuse_symlink(&ctx.data_dir)?;
    super::super::direct::refuse_symlink(&home)?;
    std::fs::create_dir_all(&home)?;
    let path = config_path(&home);
    replace_file(&path, &text)?;
    // The text agentd wrote, kept where the engine's user cannot write (the root of the harness's files), so a restart of the engine in the
    // same session puts it back (`super::launch::before_restart`).
    let root = super::super::layout::config_layout(super::ENGINE, &ctx.config_dir).root;
    super::super::direct::refuse_symlink(&root)?;
    std::fs::create_dir_all(&root)?;
    let kept = kept_path(&root);
    replace_file(&kept, &text)?;
    // The adapter's switch of its prompt suggestions (a model call of its own) and Codex's switch of the app-server's remote-control loop, as
    // Cline's emitter names `CLINE_NO_AUTO_UPDATE`: every launch carries them before the kill switches are checked (`super::super::layout`).
    let env = BTreeMap::from([
        ("CODEX_HOME".to_string(), home.display().to_string()),
        (
            PROMPT_SUGGESTIONS.0.to_string(),
            PROMPT_SUGGESTIONS.1.to_string(),
        ),
        (
            REMOTE_CONTROL_OFF.0.to_string(),
            REMOTE_CONTROL_OFF.1.to_string(),
        ),
    ]);
    Ok(Emitted {
        files: vec![path, kept],
        env,
    })
}

// ---- the reader of the switches ----------------------------------------------------------------------------------------------

/// A name at `s[*at..]`: bare, or a basic string; `*at` moves past it.
fn read_name(s: &str, at: &mut usize) -> Option<String> {
    let rest = &s[*at..];
    if rest.starts_with('"') {
        let mut escaped = false;
        for (i, c) in rest.char_indices().skip(1) {
            match c {
                '\\' if !escaped => escaped = true,
                '"' if !escaped => {
                    *at += i + 1;
                    return serde_json::from_str(&rest[..=i]).ok();
                }
                _ => escaped = false,
            }
        }
        return None;
    }
    let n = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
        .count();
    (n > 0).then(|| {
        *at += n;
        rest[..n].to_string()
    })
}

/// The names of a table header's inside (`a.b."c d"`).
fn read_path(s: &str) -> Option<Vec<String>> {
    let s = s.trim();
    let mut at = 0;
    let mut out = Vec::new();
    loop {
        out.push(read_name(s, &mut at)?);
        if at == s.len() {
            return Some(out);
        }
        if s.as_bytes()[at] != b'.' {
            return None;
        }
        at += 1;
    }
}

/// One value as the reader keeps it: a basic string in the form [`quoted`] writes, `true`, `false` or a whole number.
fn read_value(v: &str) -> Option<String> {
    let v = v.trim();
    if v.starts_with('"') {
        let s: String = serde_json::from_str(v).ok()?;
        return Some(quoted(&s));
    }
    let number = !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit());
    (v == "true" || v == "false" || number).then(|| v.to_string())
}

/// The keys of `text` by their whole path, each with its value, for the part of TOML [`document`] writes; `None` for anything else (another
/// form of TOML, a dotted key, a key or a table named twice).
pub fn read(text: &str) -> Option<BTreeMap<Vec<String>, String>> {
    let mut out = BTreeMap::new();
    let mut table: Vec<String> = Vec::new();
    let mut tables = BTreeSet::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(inner) = line.strip_prefix('[') {
            let inner = inner.strip_suffix(']')?;
            if inner.starts_with('[') {
                return None;
            }
            table = read_path(inner)?;
            if !tables.insert(table.clone()) {
                return None;
            }
            continue;
        }
        let mut at = 0;
        let key = read_name(line, &mut at)?;
        let value = line[at..].trim_start().strip_prefix('=')?;
        let mut path = table.clone();
        path.push(key);
        if out.insert(path, read_value(value)?).is_some() {
            return None;
        }
    }
    Some(out)
}

/// The read-back of the switches before the engine starts: the file in the launch's `CODEX_HOME` must be a plain file, must read as the part
/// of TOML [`document`] writes, must hold every key of `switches` and `log_dir` with its value, and must hold a project entry, every one of them
/// untrusted. A failure names the key and never the file's text.
pub fn check(switches: &[(&str, &str)], env: &BTreeMap<String, String>) -> Result<(), String> {
    let home = env
        .get("CODEX_HOME")
        .ok_or("kill switches: the launch of codex names no CODEX_HOME")?;
    let path = config_path(Path::new(home));
    let plain = std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file());
    let keys = plain
        .then(|| std::fs::read_to_string(&path).ok())
        .flatten()
        .and_then(|t| read(&t))
        .ok_or("kill switches: the config.toml of codex is missing or cannot be read")?;
    for (key, want) in switches.iter().chain(&[("log_dir", NO_LOG_DIR)]) {
        let path: Vec<String> = key.split('.').map(str::to_string).collect();
        match keys.get(&path) {
            Some(got) if got == want => {}
            got => {
                return Err(format!(
                    "kill switches: {key} must be {want} in the config.toml of codex, it is {}",
                    got.map_or("missing", String::as_str)
                ));
            }
        }
    }
    let projects: Vec<(&Vec<String>, &String)> = keys
        .iter()
        .filter(|(k, _)| k.first().is_some_and(|f| f == "projects"))
        .collect();
    let all_untrusted = projects
        .iter()
        .all(|(k, v)| k.len() == 3 && k[2] == "trust_level" && v.as_str() == UNTRUSTED);
    if projects.is_empty() || !all_untrusted {
        return Err(format!(
            "kill switches: projects.<work tree>.trust_level must be {UNTRUSTED} in the config.toml of codex, and no project may be another"
        ));
    }
    Ok(())
}
