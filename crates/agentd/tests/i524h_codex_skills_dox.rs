//! Issue 579: every engine of the parity table gets the run's placed skills and the DOX starter in the place it reads
//! them, readable by the engine's user. The skills are placed once, read-only, in the root of the harness's files (`engine::layout`); each
//! engine is told where they are in its own way (Cline: its `--config` folder; OpenCode: `skills.paths` of its inline configuration; Codex:
//! the link `$CODEX_HOME/skills`). The DOX starter is the root `AGENTS.md` the harness commits before the first prompt (`direct::dox`):
//! Cline loads the root `AGENTS.md` of its session directory, the git top level (`direct::skills::cwd`); Codex reads it through
//! `$CODEX_HOME/AGENTS.md`, where agentd copies it after the user's rules (`engine::codex::launch`); OpenCode reads it as the second entry of
//! `instructions` in its inline configuration, after the placed rules, by its absolute path (`engine::opencode`): its launch sets
//! `OPENCODE_DISABLE_PROJECT_CONFIG` to keep a repository's own configuration out, so the engine looks for no project `AGENTS.md` by itself.
//!
//! An engine of the table that has no place named here fails, so a new engine's profile needs its entry (and its column of
//! `engine/PARITY.md`) before it ships. The rows `skills reach the engine` and `DOX starter reaches the engine` of `engine_parity.rs` run
//! [`skills_reach`] and [`starter_reaches`].
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use crate::engine_parity::ENGINES;
use agentd::direct::dox;
use agentd::direct::rules_place::place_rules;
use agentd::direct::skills::cwd::top_level;
use agentd::direct::skills::place::place_skills;
use agentd::emit::{EmitContext, emit_engine_for};
use agentd::engine::codex::launch::REPOSITORY_HEADING;
use agentd::engine::direct::user_skills_dir;
use agentd::engine::layout::{
    ConfigLayout, config_layout, config_root_env, lock_settings, protect,
};
use harness_core::engine_profile::{bundled_profile, known_engine};
use harness_protocol::api::v1::RuleFile;
use harness_protocol::direct::{Skill, SkillFile};
use harness_protocol::engine_profile::EngineProfile;
use serde_json::Value;
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const SKILL: &str = "alpha";
const RULE: &str = "Write the test first.\n";
const DELIVERY: &str = "lifecycle-delivery";

fn profile(engine: &str) -> Result<EngineProfile, String> {
    let known = known_engine(engine).map_err(|e| e.to_string())?;
    bundled_profile(known)
        .ok_or_else(|| format!("{engine} has no bundled profile"))?
        .map_err(|e| e.to_string())
}

fn skill_text() -> String {
    format!(
        "---\nname: {SKILL}\ndescription: Use when asked for {SKILL}.\n---\n# Steps\n\n1. Do it.\n"
    )
}

fn pack_file(rel: &str) -> String {
    std::fs::read_to_string(
        common::repo_root()
            .join("lifecycle/pack/.agents/skills")
            .join(DELIVERY)
            .join(rel),
    )
    .unwrap()
}

/// The delivery skill as `ham` sends it from the shipped pack: its starter is the file `references/dox-root.md`.
fn delivery_skill() -> Skill {
    Skill {
        name: DELIVERY.into(),
        files: vec![
            SkillFile::new("SKILL.md", &pack_file("SKILL.md")),
            SkillFile::new(
                "references/dox-notice.md",
                &pack_file("references/dox-notice.md"),
            ),
            SkillFile::new(
                "references/dox-root.md",
                &pack_file("references/dox-root.md"),
            ),
        ],
    }
}

fn emit_ctx(engine: &str, base: &Path, repo: &Path) -> EmitContext {
    EmitContext {
        engine: engine.into(),
        model: match engine {
            // Codex serves the GPT models on Bedrock only, on their Mantle route.
            "codex" => "aws-mantle/openai.gpt-6.2-sol".into(),
            _ => "us.anthropic.claude-opus-5-5".into(),
        },
        region: "us-west-2".into(),
        data_dir: base.join("data"),
        config_dir: base.join("config"),
        agentd_exe: PathBuf::from("/opt/harness/bin/agentd"),
        socket: base.join("creds.sock"),
        max_output_tokens: None,
        context_tokens: None,
        compaction: None,
        command_limit_ms: None,
        workspace: Some(repo.to_path_buf()),
    }
}

/// What a direct run does before the engine starts, in its order (`direct::mod`, steps 9 to 11): the engine's configuration is emitted, the
/// user's rules and the run's skills are placed, the launch settings are locked (for Codex the step that puts the rules and skills in its
/// home), the root variable is set, and the engine's last word on its environment is said. Returns the layout, the launch environment and
/// the context.
fn launched(
    engine: &str,
    base: &Path,
    repo: &Path,
) -> Result<(ConfigLayout, BTreeMap<String, String>, EmitContext), String> {
    let p = profile(engine)?;
    let ctx = emit_ctx(engine, base, repo);
    let out = emit_engine_for(&ctx, &p.version).map_err(|e| format!("emit: {e}"))?;
    let layout = config_layout(engine, &ctx.config_dir);
    std::fs::create_dir_all(&layout.config_dir).map_err(|e| e.to_string())?;
    layout.prepare().map_err(|e| e.to_string())?;
    let rules = [RuleFile {
        path: "00-my-rules.md".into(),
        sha256: SkillFile::new("x", RULE).sha256,
        content: RULE.into(),
    }];
    place_rules(&layout.rules, &rules)?;
    place_skills(
        &layout.skills,
        &[Skill {
            name: SKILL.into(),
            files: vec![SkillFile::new("SKILL.md", &skill_text())],
        }],
    )?;
    let mut env = out.env.clone();
    lock_settings(engine, &layout, &[], &mut env).map_err(|e| format!("lock: {e}"))?;
    let (var, value) = config_root_env(&layout);
    env.insert(var.into(), value);
    agentd::engine::config::finalize_env(
        engine,
        &p.version,
        p.mcp.as_ref(),
        &common::repo_root(),
        &[],
        &mut env,
    )
    .map_err(|e| format!("finalize: {e}"))?;
    // The place of the harness's files goes to root with its mode set outright, as the launch does for an engine user (step 9). Run as
    // another user than root the change of owner fails and only the mode is set.
    let me =
        std::os::unix::fs::MetadataExt::uid(&std::fs::metadata(base).map_err(|e| e.to_string())?);
    block_on(protect(&layout, Some((me, me))));
    Ok((layout, env, ctx))
}

/// The folder the engine of a launch reads its skills from, as the engine is told it (before any link is followed). An engine with no entry
/// here fails: its place has to be named before its profile ships.
fn skills_folder_the_engine_reads(
    engine: &str,
    env: &BTreeMap<String, String>,
    ctx: &EmitContext,
) -> Result<PathBuf, String> {
    match engine {
        // Cline reads `<--config>/skills`; its launch passes the configuration folder as `--config`.
        "cline" => {
            let argv = profile(engine)?.transports.acp.argv;
            let at = argv
                .iter()
                .position(|a| a == "--config")
                .ok_or("the launch of cline passes no --config")?;
            if argv.get(at + 1).map(String::as_str) != Some("{configDir}") {
                return Err(format!(
                    "--config of cline is {:?}, not the configuration folder",
                    argv.get(at + 1)
                ));
            }
            Ok(user_skills_dir(&ctx.config_dir))
        }
        // OpenCode reads `skills.paths` of its inline configuration, the layer no file the engine can write outranks.
        "opencode" => {
            let doc: Value = serde_json::from_str(
                env.get("OPENCODE_CONFIG_CONTENT")
                    .ok_or("the launch of opencode has no inline configuration")?,
            )
            .map_err(|e| e.to_string())?;
            match doc["skills"]["paths"].as_array().map(Vec::as_slice) {
                Some([Value::String(one)]) => Ok(PathBuf::from(one)),
                other => Err(format!(
                    "skills.paths of opencode is {other:?}, not one folder"
                )),
            }
        }
        // Codex reads the skills folder of its home.
        "codex" => Ok(PathBuf::from(
            env.get("CODEX_HOME")
                .ok_or("the launch of codex names no CODEX_HOME")?,
        )
        .join("skills")),
        other => Err(format!(
            "no place where {other} reads its skills is named in i524h_codex_skills_dox.rs"
        )),
    }
}

/// `bits` are all set in the mode of `path` (after its links); the error names `what` the engine's user could not do.
fn has_bits(path: &Path, bits: u32, what: &str) -> Result<(), String> {
    let mode = std::fs::metadata(path)
        .map(|m| m.permissions().mode() & 0o7777)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if mode & bits == bits {
        Ok(())
    } else {
        Err(format!(
            "the engine's user cannot {what} {} ({mode:o})",
            path.display()
        ))
    }
}

/// The umask of this process, from `/proc/self/status`.
fn process_umask() -> Result<u32, String> {
    let status = std::fs::read_to_string("/proc/self/status").map_err(|e| e.to_string())?;
    let line = status
        .lines()
        .find_map(|l| l.strip_prefix("Umask:"))
        .ok_or("/proc/self/status has no Umask line")?;
    u32::from_str_radix(line.trim(), 8).map_err(|e| e.to_string())
}

/// The engine's user can read the placed skill `file` that root owns: the file has the read bit for others, every folder from the root of
/// the harness's files `root` down to it can be entered by others, and the skills folder and the skill's folder can be listed. Each of these
/// modes is one the harness sets outright (the placement and `protect`), so the check holds under any umask; the folders above `root` are
/// the run's own folders of the worker and are not judged here.
fn others_can_read_placed(file: &Path, root: &Path) -> Result<(), String> {
    let file = file.canonicalize().map_err(|e| e.to_string())?;
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    if !file.starts_with(&root) {
        return Err(format!("{} is outside {}", file.display(), root.display()));
    }
    has_bits(&file, 0o004, "read")?;
    let mut dir = file.parent();
    let mut listed = 0;
    while let Some(d) = dir.filter(|d| d.starts_with(&root)) {
        // The skill's folder and the skills folder, the two nearest the file, are listed by the engine.
        if listed < 2 {
            has_bits(d, 0o005, "list")?;
            listed += 1;
        } else {
            has_bits(d, 0o001, "enter")?;
        }
        dir = d.parent();
    }
    Ok(())
}

/// The row `skills reach the engine`: under agentd's launch the engine is told the folder of the placed skills, the folder it reads is the
/// placed one (no copy), the skill reads there byte for byte, and the engine's user can list and read it.
pub(crate) fn skills_reach(engine: &str) -> Result<(), String> {
    let base = common::scratch("i524h-skills");
    let repo = base.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let (layout, env, ctx) = launched(engine, &base, &repo)?;
    let folder = skills_folder_the_engine_reads(engine, &env, &ctx)?;
    let placed = layout.skills.canonicalize().map_err(|e| e.to_string())?;
    let read = folder
        .canonicalize()
        .map_err(|e| format!("{}: {e}", folder.display()))?;
    if read != placed {
        return Err(format!(
            "{engine} reads its skills from {}, not from the placed folder {}",
            folder.display(),
            layout.skills.display()
        ));
    }
    let file = folder.join(SKILL).join("SKILL.md");
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    if text != skill_text() {
        return Err(format!(
            "{} does not read as the skill sent",
            file.display()
        ));
    }
    others_can_read_placed(&file, &layout.root)
}

fn block_on<T>(f: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(f)
}

/// A work tree of a run whose first request carried the shipped delivery skill: the harness's DOX starter commit is its head. Returns the
/// scratch folder, the work tree and the starter's text.
fn seeded(label: &str) -> Result<(PathBuf, PathBuf, String), String> {
    let base = common::scratch(label);
    let src = common::python_calc(&base);
    block_on(async {
        let wt = agentd::workspace::prepare_local(&base.join("ws"), "run579", "direct", &src)
            .await
            .map_err(|e| e.to_string())?;
        let origin = common::git(&wt.repo, &["rev-parse", "HEAD"])
            .trim()
            .to_string();
        let agent_data = base.join("agent-data");
        std::fs::create_dir_all(&agent_data).unwrap();
        let skills = [delivery_skill()];
        let settled = dox::settle(
            &wt,
            &dox::Request {
                skills: &skills,
                prompt: "Add a subtract function.",
                continue_run: false,
                agent_data: &agent_data,
            },
            &origin,
            true,
        )
        .await?;
        if settled.made.is_none() {
            return Err(format!("no starter was committed: {:?}", settled.note));
        }
        // Every engine's session starts in the git top level of the work tree (the skills module sets it for every engine).
        let top = top_level(&wt.repo).await?;
        if Path::new(&top).canonicalize().ok() != wt.repo.canonicalize().ok() {
            return Err(format!("the session directory {top} is not the work tree"));
        }
        Ok((
            base.clone(),
            wt.repo.clone(),
            pack_file("references/dox-root.md"),
        ))
    })
}

/// The row `DOX starter reaches the engine`: the starter the harness committed is in the place the engine reads its instructions from when
/// its session starts, readable by the engine's user.
pub(crate) fn starter_reaches(engine: &str) -> Result<(), String> {
    let (base, repo, starter) = seeded("i524h-starter")?;
    let root = repo.join("AGENTS.md");
    let committed = std::fs::read_to_string(&root).map_err(|e| e.to_string())?;
    if committed.trim() != starter.trim() {
        return Err("the root AGENTS.md is not the user's starter".into());
    }
    match engine {
        // Cline loads the root AGENTS.md of its session directory, the git top level (checked in `seeded`). The worker gives the work tree
        // to the engine's user before the engine starts (`direct::mod`, step 8), so the owner's read bit is the one the engine reads with.
        "cline" => has_bits(&root, 0o400, "read"),
        // Codex keeps the work tree untrusted and reads the starter in `$CODEX_HOME/AGENTS.md`, after the user's rules.
        "codex" => {
            let (_, env, _) = launched(engine, &base, &repo)?;
            let file = PathBuf::from(&env["CODEX_HOME"]).join("AGENTS.md");
            let text =
                std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            let at = text.find(REPOSITORY_HEADING).ok_or_else(|| {
                format!(
                    "{} carries no copy of the repository's AGENTS.md",
                    file.display()
                )
            })?;
            if !text.starts_with(RULE) || !text[at..].contains(starter.trim()) {
                return Err(format!(
                    "{} does not hold the user's rules and then the starter",
                    file.display()
                ));
            }
            // agentd writes this file after it gave the data folder to the engine's user, so root owns it and the engine reads it as
            // another user. The Codex arm sets its mode to 0644 outright, as the placement of the rules and the skills sets theirs, so the
            // read bit for others is there whatever the umask of agentd (`d524hfix_` below runs this row under a umask of 077).
            let mode = std::fs::metadata(&file)
                .map(|m| m.permissions().mode() & 0o7777)
                .map_err(|e| e.to_string())?;
            if mode != 0o644 {
                return Err(format!("{} has mode {mode:o}, not 0644", file.display()));
            }
            has_bits(&file, 0o004, "read")
        }
        // OpenCode reads the instruction files its inline configuration names: the placed rules, then the work tree's root AGENTS.md by its
        // absolute path (the launch keeps the project configuration out, so this entry is the one way the starter reaches it). The engine
        // reads the file in the work tree, which the worker gives to the engine's user, as Cline reads it.
        "opencode" => {
            let (layout, env, _) = launched(engine, &base, &repo)?;
            let want = serde_json::json!([
                format!("{}/*.md", layout.rules.display()),
                root.display().to_string()
            ]);
            let inline: Value = serde_json::from_str(
                env.get("OPENCODE_CONFIG_CONTENT")
                    .ok_or("the launch of opencode has no inline configuration")?,
            )
            .map_err(|e| e.to_string())?;
            let file = layout.root.join("opencode.json");
            let written: Value = serde_json::from_str(
                &std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?,
            )
            .map_err(|e| e.to_string())?;
            for (what, doc) in [
                ("OPENCODE_CONFIG_CONTENT", &inline),
                ("opencode.json", &written),
            ] {
                if doc["instructions"] != want {
                    return Err(format!(
                        "the instructions of {what} are {}, not the rules and then {}",
                        doc["instructions"],
                        root.display()
                    ));
                }
            }
            has_bits(&root, 0o400, "read")
        }
        other => Err(format!(
            "no place where {other} reads the DOX starter is named in i524h_codex_skills_dox.rs"
        )),
    }
}

// ---- the tests ------------------------------------------------------------------------------------------------------------------

#[test]
fn i524h_every_engine_of_the_table_reads_the_placed_skills_where_they_are_placed() {
    for engine in ENGINES {
        skills_reach(engine).unwrap_or_else(|e| panic!("{engine}: {e}"));
    }
    // The check can fail: an engine with no place named is refused by name.
    assert!(skills_reach("pi").unwrap_err().contains("pi"));
}

#[test]
fn i524h_a_codex_session_gets_the_dox_starter_as_cline_does() {
    for engine in ["cline", "codex"] {
        starter_reaches(engine).unwrap_or_else(|e| panic!("{engine}: {e}"));
    }
    // The check can fail: a work tree whose root AGENTS.md is gone gives Codex the user's rules alone.
    let (base, repo, starter) = seeded("i524h-starter-gone").unwrap();
    std::fs::remove_file(repo.join("AGENTS.md")).unwrap();
    let (_, env, _) = launched("codex", &base, &repo).unwrap();
    let text =
        std::fs::read_to_string(PathBuf::from(&env["CODEX_HOME"]).join("AGENTS.md")).unwrap();
    assert!(
        !text.contains(starter.trim()) && !text.contains(REPOSITORY_HEADING),
        "{text}"
    );
    assert!(starter_reaches("pi").unwrap_err().contains("pi"));
}

/// The variable that tells the copy of this test program started by the test below to set its umask to 077 and run the Codex row.
const UMASK_077: &str = "D524HFIX_UMASK_077";

/// The Codex half of the starter row holds under a umask of 077: `$CODEX_HOME/AGENTS.md` and `config.toml`, which agentd writes and the
/// engine reads (`AGENTS.md` as another user, since agentd writes it after the data folder went to the engine's user), keep mode 0644 because
/// the Codex arm sets it outright, not because the umask of agentd leaves it. The umask belongs to the whole process, so the row runs in a
/// copy of this test program that sets it first.
#[test]
fn d524hfix_the_codex_agents_md_keeps_its_read_bit_under_a_umask_of_077() {
    if std::env::var_os(UMASK_077).is_some() {
        rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o077));
        assert_eq!(process_umask().unwrap(), 0o077, "the umask was not set");
        starter_reaches("codex").unwrap_or_else(|e| panic!("codex under the umask 077: {e}"));
        let (base, repo, _) = seeded("d524hfix-umask").unwrap();
        let (_, env, _) = launched("codex", &base, &repo).unwrap();
        let home = PathBuf::from(&env["CODEX_HOME"]);
        for name in ["AGENTS.md", "config.toml"] {
            let mode = std::fs::metadata(home.join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o7777;
            assert_eq!(mode, 0o644, "{name} under the umask 077: {mode:o}");
        }
        return;
    }
    let name = "i524h_codex_skills_dox::d524hfix_the_codex_agents_md_keeps_its_read_bit_under_a_umask_of_077";
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "--nocapture", "--test-threads=1", name])
        .env(UMASK_077, "1")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && text.contains("test result: ok. 1 passed"),
        "the Codex row under the umask 077: {:?}\n{text}",
        out.status
    );
}

/// OpenCode gets the starter from its first request: the switch that keeps a repository's own configuration out stays set, and
/// the instructions name the placed rules and then the work tree's root AGENTS.md, which holds the user's starter.
#[test]
fn i524h_opencode_starts_with_the_starter_and_keeps_the_project_config_out() {
    let (base, repo, starter) = seeded("i524h-starter-oc").unwrap();
    let (layout, env, _) = launched("opencode", &base, &repo).unwrap();
    assert_eq!(
        env.get("OPENCODE_DISABLE_PROJECT_CONFIG")
            .map(String::as_str),
        Some("1")
    );
    let doc: Value = serde_json::from_str(&env["OPENCODE_CONFIG_CONTENT"]).unwrap();
    assert_eq!(
        doc["instructions"],
        serde_json::json!([
            format!("{}/*.md", layout.rules.display()),
            repo.join("AGENTS.md").display().to_string()
        ]),
        "the instructions name the placed rules and then the work tree's root AGENTS.md"
    );
    // The file the engine finds as its configuration says the same as the inline layer.
    let written: Value =
        serde_json::from_str(&std::fs::read_to_string(layout.root.join("opencode.json")).unwrap())
            .unwrap();
    assert_eq!(written["instructions"], doc["instructions"]);
    // The file the second entry names is the user's starter.
    let named = doc["instructions"][1].as_str().unwrap();
    assert_eq!(
        std::fs::read_to_string(named).unwrap().trim(),
        starter.trim()
    );
    starter_reaches("opencode").unwrap_or_else(|e| panic!("opencode: {e}"));
}

/// The two are rows of the parity table, none owed and none an exception: asserted for every engine.
#[test]
fn i524h_the_parity_table_holds_the_skills_and_the_starter_for_every_engine() {
    let table = std::fs::read_to_string(common::repo_root().join("engine/PARITY.md")).unwrap();
    for (row, opencode) in [
        ("skills reach the engine", "asserted"),
        ("DOX starter reaches the engine", "asserted"),
    ] {
        let line = table
            .lines()
            .find(|l| l.starts_with(&format!("| {row} |")))
            .unwrap_or_else(|| panic!("engine/PARITY.md has no row {row:?}"));
        let cells: Vec<&str> = line
            .trim_matches('|')
            .split('|')
            .map(str::trim)
            .skip(2)
            .collect();
        assert_eq!(cells.len(), ENGINES.len(), "{line}");
        for (engine, cell) in ENGINES.iter().zip(&cells) {
            let want = if *engine == "opencode" {
                opencode
            } else {
                "asserted"
            };
            assert_eq!(*cell, want, "{row} ({engine}): {line}");
        }
    }
}
