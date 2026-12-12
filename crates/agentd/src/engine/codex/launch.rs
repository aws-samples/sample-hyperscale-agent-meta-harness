//! The launch of a Codex session: the value of its ACP `model` option, and the engine's last word on its environment
//! ([`finalize_env`], after the modules added theirs), which also puts the placed rules and skills where Codex reads them. Read on the pinned
//! pair (Codex 0.172.0 through `codex-acp` 2.13.0):
//!
//! - `CODEX_HOME` (set by `super::config::emit`): Codex's home, `<data dir>/codex` (see `super`). Codex reads `config.toml`, `AGENTS.md` and
//!   the skills folder there and keeps its threads there.
//! - `CODEX_PATH`: the Codex binary the adapter starts (`codex app-server`); a value the profile set is kept, else [`super::DEFAULT_CODEX_PATH`].
//! - `NO_BROWSER=1`: the adapter opens no browser for a login.
//! - `INITIAL_AGENT_MODE=agent-full-access`: the adapter's agent mode of a new session (one of its modes in 2.13.0), so the adapter's own
//!   default mode does not decide what a session may do.
//! - `AWS_CONFIG_FILE` stays the file of `crate::emit` that holds `[profile agent]` (its `credential_process` is `agentd creds`), and
//!   `AWS_PROFILE` is `agent`, as for every engine, so the commands the model runs get the run's per-session credentials.
//! - [`super::REMOVED_ENV`] are taken out last, whoever set them.
//!
//! The placed rules (one file each in the root-owned rules folder of `super::super::layout`) are joined in name order, with an empty line
//! between two, into `$CODEX_HOME/AGENTS.md`, which Codex reads as the user's own instructions (a file of 54 KB was read whole). The
//! repository's root `AGENTS.md` follows them under [`REPOSITORY_HEADING`] (X8): the work tree stays untrusted, so Codex reads no file of the
//! repository itself, and the DOX tree seeded at the start of a run reaches it this way.
//! `AGENTS.override.md` in `CODEX_HOME` is read in its place, so a file of that name is removed. `$CODEX_HOME/skills` is a link to the placed
//! skills folder: Codex reads the skills of its home's `skills` folder, also through a link and also from a folder it cannot write. What else
//! stood at that name is moved aside to `skills.engine`. [`place`] does it first, in the launch step that refuses a run (`lock_settings`,
//! after the rules are placed): a rules file or a skills link it cannot make ends the run before the engine starts. All of it is done again
//! as the engine's last word and before every restart of the engine in a session ([`before_restart`]), so nothing an earlier start left in
//! `CODEX_HOME` decides what the next one reads; a restart takes the repository's `AGENTS.md` from the copy the session's start kept
//! ([`kept_repository_agents_path`]), not from the work tree the session has been writing.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

/// The prefix of the catalog's Mantle route of a model (`aws-mantle/<Mantle id>`), the form for which the session policy grants Mantle.
pub const MANTLE_PREFIX: &str = "aws-mantle/";

/// The Region prefixes of an inference profile id (`us.`, `global.`, ...): such an id is no bare Mantle id.
const GEO_PREFIXES: [&str; 8] = ["us", "us-gov", "eu", "apac", "jp", "au", "ca", "global"];

/// The value Codex's ACP `model` option takes for a catalog id: the bare Mantle id. An id that is not of the Mantle route passes as it is.
pub fn model_value(model: &str) -> String {
    model
        .strip_prefix(MANTLE_PREFIX)
        .unwrap_or(model)
        .to_string()
}

/// The catalog id behind a value Codex reported, the inverse of [`model_value`] for every catalog id: the Mantle route for a bare Mantle id
/// (`<vendor>.<model>`, no Region prefix, no `/`), the value as it came for every other.
pub fn catalog_id(value: &str) -> String {
    let geo = value
        .split_once('.')
        .is_some_and(|(p, _)| GEO_PREFIXES.contains(&p));
    if value.contains('.') && !geo && !value.contains('/') && !value.contains(':') {
        format!("{MANTLE_PREFIX}{value}")
    } else {
        value.to_string()
    }
}

/// The engine's last word on its launch environment: `CODEX_PATH`, `NO_BROWSER`, `INITIAL_AGENT_MODE`, `AWS_PROFILE=agent`, the rules and
/// skills in `CODEX_HOME` once more (after the modules ran), the harness's tool server in `config.toml` once the tools module named its address
/// (`HAMH_TOOLS_URL`), and the three removed variables out. A launch without `CODEX_HOME` or the root of the harness's files gets the variables
/// and no files.
pub fn finalize_env(env: &mut BTreeMap<String, String>) -> io::Result<()> {
    env.entry("CODEX_PATH".into())
        .or_insert_with(|| super::DEFAULT_CODEX_PATH.to_string());
    env.insert("NO_BROWSER".into(), "1".into());
    env.insert("INITIAL_AGENT_MODE".into(), "agent-full-access".into());
    for k in super::REMOVED_ENV {
        env.remove(k);
    }
    // The profile the commands of the session use, whoever set another (`crate::emit::aws_env` names it for every engine).
    env.insert("AWS_PROFILE".into(), super::config::PROFILE.into());
    let (Some(home), Some(root)) = (
        env.get("CODEX_HOME"),
        env.get(super::super::layout::CONFIG_ROOT_ENV),
    ) else {
        return Ok(());
    };
    let (home, root) = (Path::new(home), Path::new(root));
    super::super::direct::refuse_symlink(home)?;
    std::fs::create_dir_all(home)?;
    let repo = keep_repository_agents_md(home, root)?;
    place_rules(home, &root.join("rules"), repo.as_deref())?;
    link_skills(home, &root.join("skills"))?;
    match env.get(TOOLS_URL).filter(|u| !u.is_empty()) {
        Some(url) => add_tool_server(home, root, url),
        None => Ok(()),
    }
}

/// The variable in which the tools module names the address of the harness's tool server, once the server answers.
const TOOLS_URL: &str = "HAMH_TOOLS_URL";

/// The harness's tool server at `url`, with its tool timeout, in the `config.toml` agentd wrote and in its kept copy, which a restart of the
/// engine writes back. The kept copy is the text read, since the engine's user cannot write it.
fn add_tool_server(home: &Path, root: &Path, url: &str) -> io::Result<()> {
    let kept = super::config::kept_path(root);
    let text = std::fs::read_to_string(&kept)?;
    let with = super::config::with_tool_server(&text, url)?;
    super::config::replace_file(&super::config::config_path(home), &with)?;
    super::config::replace_file(&kept, &with)
}

/// The step of a launch that refuses it when the user's rules or skills cannot reach Codex (`super::super::layout::lock_settings`, after the
/// rules are placed and before the engine starts): the placed rules of `layout` into `$CODEX_HOME/AGENTS.md` and `$CODEX_HOME/skills` as a link
/// to the placed skills. The error names the file. A launch that names no `CODEX_HOME` is refused too.
pub fn place(
    layout: &super::super::layout::ConfigLayout,
    env: &BTreeMap<String, String>,
) -> io::Result<()> {
    let home = env
        .get("CODEX_HOME")
        .ok_or_else(|| io::Error::other("the launch of codex names no CODEX_HOME"))?;
    let home = Path::new(home);
    super::super::direct::refuse_symlink(home)?;
    std::fs::create_dir_all(home)?;
    let repo = keep_repository_agents_md(home, &layout.root)?;
    place_rules(home, &layout.rules, repo.as_deref()).map_err(|e| {
        io::Error::other(format!(
            "the user's rules cannot be written to {}: {e}",
            home.join("AGENTS.md").display()
        ))
    })?;
    link_skills(home, &layout.skills).map_err(|e| {
        io::Error::other(format!(
            "the skills cannot be linked at {}: {e}",
            home.join("skills").display()
        ))
    })
}

/// Before the same launch starts the engine again in a session: the `config.toml` agentd wrote is put back from its copy in the root of the
/// harness's files, the rules and the skills are placed again (with the copy of the repository's root `AGENTS.md` kept at the session's
/// start, [`kept_repository_agents_path`], never the work tree's file of now), and the switches are checked. A failure refuses the start.
pub fn before_restart(env: &BTreeMap<String, String>) -> io::Result<()> {
    let (Some(home), Some(root)) = (
        env.get("CODEX_HOME"),
        env.get(super::super::layout::CONFIG_ROOT_ENV),
    ) else {
        return Err(io::Error::other("the launch of codex names no CODEX_HOME"));
    };
    let (home, root) = (Path::new(home), Path::new(root));
    let text = std::fs::read_to_string(super::config::kept_path(root))?;
    super::super::direct::refuse_symlink(home)?;
    std::fs::create_dir_all(home)?;
    super::config::replace_file(&super::config::config_path(home), &text)?;
    let repo = match std::fs::read_to_string(kept_repository_agents_path(root)) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    place_rules(home, &root.join("rules"), repo.as_deref())?;
    link_skills(home, &root.join("skills"))?;
    super::config::check(&super::config::SWITCHES, env).map_err(io::Error::other)
}

/// The heading under which `$CODEX_HOME/AGENTS.md` carries the repository's root `AGENTS.md` after the user's rules (X8).
pub const REPOSITORY_HEADING: &str = "# The repository's own AGENTS.md\n\nCodex does not load the work tree's own instructions while the harness keeps the project untrusted, so the harness copies the repository's root AGENTS.md here, as it stood when this session started.\n";

/// The repository's root `AGENTS.md` of the work tree that the `config.toml` in `home` names in its untrusted project entry, when it is a
/// plain file (a link is not followed, [`read_plain_file_at_most`]) of at most [`MAX_REPOSITORY_AGENTS_BYTES`] bytes of UTF-8; `None` otherwise (X8). With the work tree
/// untrusted, Codex 0.172.0 does not read that file (`codex debug prompt-input`), so the DOX tree seeded at the start of a run would not
/// reach it; trusting the project would also load the repository's `.codex/config.toml`, so the file is handed over as session instructions.
fn repository_agents_md(home: &Path) -> Option<String> {
    let text = std::fs::read_to_string(super::config::config_path(home)).ok()?;
    let keys = super::config::read(&text)?;
    let tree = keys
        .keys()
        .find(|k| k.len() == 3 && k[0] == "projects" && k[2] == "trust_level")
        .map(|k| PathBuf::from(&k[1]))?;
    let file = tree.join("AGENTS.md");
    read_plain_file_at_most(&file, MAX_REPOSITORY_AGENTS_BYTES)
}

/// The text of `file` when it is a plain file of at most `limit` bytes of UTF-8, read from one handle: the open follows no link at the last
/// part (`O_NOFOLLOW`) and does not wait on a FIFO (`O_NONBLOCK`), the type comes from `fstat` of that handle, and at most `limit` + 1 bytes are
/// read, so a name swapped for a link or a larger file between a look and the read is never read.
fn read_plain_file_at_most(file: &Path, limit: u64) -> Option<String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(file)
        .ok()?;
    if !f.metadata().ok()?.file_type().is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    f.take(limit + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// The largest root `AGENTS.md` of a repository that the session instructions take whole (Codex read a 54 KB file of instructions whole).
pub const MAX_REPOSITORY_AGENTS_BYTES: u64 = 64 * 1024;

/// The copy of the repository's root `AGENTS.md` as the session's start read it, in the root of the harness's files beside the kept
/// `config.toml` (which the engine's user cannot write); no file when the start read none. A restart of the engine reads this copy.
pub fn kept_repository_agents_path(root: &Path) -> PathBuf {
    root.join("codex-repository-agents.md")
}

/// At the session's start: reads the repository's root `AGENTS.md` ([`repository_agents_md`]) and keeps it at
/// [`kept_repository_agents_path`] (or removes the kept copy when there is none), so every later start of the engine in this session hands
/// Codex the same text.
fn keep_repository_agents_md(home: &Path, root: &Path) -> io::Result<Option<String>> {
    let repo = repository_agents_md(home);
    let kept = kept_repository_agents_path(root);
    match &repo {
        Some(t) => super::config::replace_file(&kept, t)?,
        None => remove_entry(&kept)?,
    }
    Ok(repo)
}

/// `$CODEX_HOME/AGENTS.md` from the placed rules and, after them, `repo`, the repository's root `AGENTS.md` of the session's start, and
/// `AGENTS.override.md` removed.
fn place_rules(home: &Path, rules: &Path, repo: Option<&str>) -> io::Result<()> {
    let mut files: Vec<PathBuf> = match std::fs::read_dir(rules) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "md"))
            .filter(|p| std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_file()))
            .collect(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(e),
    };
    files.sort();
    let mut text = String::new();
    for p in &files {
        let body = std::fs::read_to_string(p)?;
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(body.trim_end_matches('\n'));
        text.push('\n');
    }
    if let Some(repo) = repo {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(REPOSITORY_HEADING);
        text.push('\n');
        text.push_str(repo);
        if !text.ends_with('\n') {
            text.push('\n');
        }
    }
    remove_entry(&home.join("AGENTS.override.md"))?;
    super::config::replace_file(&home.join("AGENTS.md"), &text)
}

/// Removes a file, a link or a folder at `path`; nothing there is no error.
fn remove_entry(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// `$CODEX_HOME/skills` as a link to the placed skills; a folder or file of the engine at the name goes to `skills.engine`.
fn link_skills(home: &Path, skills: &Path) -> io::Result<()> {
    let link = home.join("skills");
    match std::fs::symlink_metadata(&link) {
        Ok(m) if m.file_type().is_symlink() => std::fs::remove_file(&link)?,
        Ok(_) => {
            let aside = home.join("skills.engine");
            remove_entry(&aside)?;
            std::fs::rename(&link, &aside)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    std::os::unix::fs::symlink(skills, &link)
}
