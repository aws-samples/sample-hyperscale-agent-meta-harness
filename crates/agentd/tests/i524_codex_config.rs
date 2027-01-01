//! Issue 524, the Codex arm part 1: the session `config.toml` agentd writes into `CODEX_HOME` before every launch of a Codex session. The file
//! is read back with Python's `tomllib` (in a Python of 3.11 or later, `i524_support::python311`), a TOML reader that is not agentd's, and
//! must hold exactly the pinned keys with their values.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::i524_support;

use agentd::emit::{EmitContext, emit_engine};
use i524_support::{MODEL_VALUE, config_file, ctx, read_toml, worktree};
use serde_json::{Value, json};

/// Writes the configuration of `c` with its work tree, as a direct run does.
fn written(c: &EmitContext) -> Value {
    let c = EmitContext {
        workspace: Some(worktree(c)),
        ..c.clone()
    };
    emit_engine(&c).unwrap();
    read_toml(&config_file(&c)).expect("the session config.toml is written into CODEX_HOME")
}

/// Every key the file may hold, with its value, for a context with an output cap and a window: nothing more, nothing less.
fn expected(c: &EmitContext) -> Value {
    let wt = worktree(c).display().to_string();
    let mut projects = serde_json::Map::new();
    projects.insert(wt, json!({ "trust_level": "untrusted" }));
    json!({
        "model": MODEL_VALUE,
        "model_provider": "amazon-bedrock",
        "model_providers": { "amazon-bedrock": { "aws": { "profile": "agent", "region": "us-west-2" } } },
        "approval_policy": "never",
        "sandbox_mode": "danger-full-access",
        "web_search": "disabled",
        "check_for_update_on_startup": false,
        "log_dir": "/dev/null",
        "model_context_window": 1_000_000,
        "analytics": { "enabled": false },
        "feedback": { "enabled": false },
        "otel": { "exporter": "none", "metrics_exporter": "none", "trace_exporter": "none", "log_user_prompt": false },
        "features": { "remote_plugin": false, "apps": false, "skill_mcp_dependency_install": false, "plugins": false },
        "skills": { "bundled": { "enabled": false } },
        "projects": projects,
    })
}

#[test]
fn i524_the_config_of_a_gpt_6_2_turn_holds_exactly_the_pinned_keys_and_values() {
    let c = ctx();
    let doc = written(&c);
    // One equality: a key outside the list, a key missing or another value is a failure.
    assert_eq!(doc, expected(&c));
}

#[test]
fn i524_bedrock_is_reached_through_the_agent_profile_in_the_runs_region() {
    let mut c = ctx();
    c.region = "us-east-1".into();
    let doc = written(&c);
    assert_eq!(doc["model_provider"], "amazon-bedrock");
    assert_eq!(
        doc["model_providers"]["amazon-bedrock"]["aws"],
        json!({ "profile": "agent", "region": "us-east-1" })
    );
    // No key or token sits in the file: the profile's credential_process (`agentd creds`) is the only source.
    let text = std::fs::read_to_string(config_file(&c)).unwrap();
    for needle in [
        "api_key",
        "bearer",
        "AWS_BEARER_TOKEN_BEDROCK",
        "OPENAI_API_KEY",
        "CODEX_API_KEY",
        "secret",
    ] {
        assert!(!text.contains(needle), "{needle} must not be written");
    }
}

#[test]
fn i524_the_worktree_is_the_one_project_and_it_is_untrusted() {
    let c = ctx();
    let doc = written(&c);
    let projects = doc["projects"].as_object().unwrap();
    assert_eq!(projects.len(), 1, "{projects:?}");
    assert_eq!(
        projects[&worktree(&c).display().to_string()],
        json!({ "trust_level": "untrusted" })
    );
}

#[test]
fn i524_a_window_appears_only_when_the_turn_sets_one_and_no_output_cap_key_is_written() {
    let mut c = ctx();
    c.context_tokens = None;
    c.max_output_tokens = None;
    let doc = written(&c);
    let mut want = expected(&c);
    want.as_object_mut().unwrap().remove("model_context_window");
    assert_eq!(doc, want, "a turn with no window and no cap");
    // A window of 0 is no window.
    c.context_tokens = Some(0);
    assert_eq!(written(&c), want);
    // A cap alone adds nothing: the pinned Codex has no key for it, and a key it does not know is ignored without a word.
    c.max_output_tokens = Some(64_000);
    assert_eq!(written(&c), want);
    c.context_tokens = Some(400_000);
    assert_eq!(written(&c)["model_context_window"], 400_000);
}

#[test]
fn i524_a_config_changed_between_two_launches_is_written_anew() {
    let c = ctx();
    let first = written(&c);
    let path = config_file(&c);
    std::fs::write(
        &path,
        "approval_policy = \"on-request\"\n[analytics]\nenabled = true\n[otel]\nexporter = \"otlp-http\"\n",
    )
    .unwrap();
    assert_eq!(written(&c), first);
    // A link planted at the name is replaced by the file, and the file it pointed at is left alone.
    let elsewhere = c.data_dir.join("elsewhere.toml");
    std::fs::write(&elsewhere, "kept = true\n").unwrap();
    std::fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
    assert_eq!(written(&c), first);
    assert!(
        !std::fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        std::fs::read_to_string(&elsewhere).unwrap(),
        "kept = true\n"
    );
}

// ---- the reader on a host whose python3 is older than 3.11 --------------------------------------------

/// The tests that read a written file with [`read_toml`]: the five of this file that call [`written`], the one without a work tree, and the
/// whole launch of a Codex profile.
const TOML_TESTS: [&str; 7] = [
    "i524_codex_config::i524_the_config_of_a_gpt_6_2_turn_holds_exactly_the_pinned_keys_and_values",
    "i524_codex_config::i524_bedrock_is_reached_through_the_agent_profile_in_the_runs_region",
    "i524_codex_config::i524_the_worktree_is_the_one_project_and_it_is_untrusted",
    "i524_codex_config::i524_a_window_appears_only_when_the_turn_sets_one_and_no_output_cap_key_is_written",
    "i524_codex_config::i524_a_config_changed_between_two_launches_is_written_anew",
    "i524_codex_config::i524_without_the_runs_worktree_no_config_is_written",
    "i524_codex_launch::i524_a_whole_launch_of_a_codex_profile_carries_the_adapters_variables_and_none_of_the_removed_ones",
];

/// `(major, minor, patch)` of the Python `program`, or `None` when it does not run.
fn version_of(program: &std::path::Path) -> Option<(u32, u32, u32)> {
    let out = std::process::Command::new(program)
        .args(["-c", "import sys; print('%d %d %d' % sys.version_info[:3])"])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut n = text.split_whitespace().map(|p| p.parse::<u32>().ok());
    Some((n.next()??, n.next()??, n.next()??))
}

/// The first of `names` on this process's PATH whose version passes `fits`.
fn on_path(names: &[&str], fits: impl Fn((u32, u32, u32)) -> bool) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    for name in names {
        for dir in std::env::split_paths(&path) {
            let p = dir.join(name);
            if p.is_file() && version_of(&p).is_some_and(&fits) {
                return Some(p);
            }
        }
    }
    None
}

/// A folder `bin` whose `python3` is older than 3.11, as on a Linux build host of Amazon Linux 2023 (3.9) and on older hosts (3.7): a real
/// one of this host when it has one, else a stand-in that answers as Python 3.9 does (its version, and no module `tomllib`).
fn bin_with_an_old_python3(label: &str) -> std::path::PathBuf {
    let bin = common::scratch(label).join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let old = |v: (u32, u32, u32)| v < (3, 11, 0);
    match on_path(
        &[
            "python3.10",
            "python3.9",
            "python3.8",
            "python3.7",
            "python3",
        ],
        old,
    ) {
        Some(p) => std::os::unix::fs::symlink(p, bin.join("python3")).unwrap(),
        None => {
            use std::os::unix::fs::PermissionsExt;
            let stand_in = bin.join("python3");
            std::fs::write(
                &stand_in,
                "#!/bin/sh\necho 3 9 25\necho \"ModuleNotFoundError: No module named 'tomllib'\" >&2\nexit 1\n",
            )
            .unwrap();
            std::fs::set_permissions(&stand_in, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    bin
}

/// Runs `tests` in a copy of this test program with `bin` as its whole PATH, no `HAMH_PYTHON`, no managed Python folder and a home of its
/// own; returns whether it passed and its output.
fn run_with_path(bin: &std::path::Path, tests: &[&str]) -> (bool, String) {
    let mut args = vec!["--exact", "--nocapture", "--test-threads=1"];
    args.extend(tests);
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(&args)
        .env("PATH", bin)
        .env("HOME", bin.parent().unwrap())
        .env_remove("HAMH_PYTHON")
        .env_remove("UV_PYTHON_INSTALL_DIR")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

#[test]
fn d524efix_the_tests_that_read_the_written_toml_pass_where_python3_is_older_than_3_11() {
    // Such a build host's PATH: `python3` is 3.9 and `python3.12` sits beside it. The newer one is the 3.11 or later the TOML reader picks
    // on this host (`i524_support::python311`: `HAMH_PYTHON`, the managed CPython, then PATH), so a host whose PATH holds only an older
    // python3 still runs the guard (X15).
    let bin = bin_with_an_old_python3("d524efix-py39");
    let new = i524_support::python311();
    std::os::unix::fs::symlink(new, bin.join("python3.12")).unwrap();
    let (ok, text) = run_with_path(&bin, &TOML_TESTS);
    assert!(ok, "{text}");
    for t in TOML_TESTS {
        assert!(text.contains(&format!("test {t} ... ok")), "{t}:\n{text}");
    }
}

/// X15: the guard above takes its Python 3.11 or later from the reader's own pick, not from PATH alone: with a PATH whose only `python3` is
/// older and the newer one named by `HAMH_PYTHON`, the guard runs and passes. It is run in a copy of this test program with that PATH.
#[test]
fn x15_the_guard_finds_its_python_where_only_hamh_python_names_it() {
    if std::env::var_os("X15_INNER").is_some() {
        return;
    }
    let new = i524_support::python311();
    let bin = bin_with_an_old_python3("x15-path-old-only");
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "--nocapture",
            "--test-threads=1",
            "i524_codex_config::d524efix_the_tests_that_read_the_written_toml_pass_where_python3_is_older_than_3_11",
        ])
        .env("PATH", &bin)
        .env("HAMH_PYTHON", &new)
        .env("X15_INNER", "1")
        .env("HOME", bin.parent().unwrap())
        .env_remove("UV_PYTHON_INSTALL_DIR")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{text}");
    assert!(text.contains("... ok"), "{text}");
}

#[test]
fn d524efix_with_no_python_3_11_the_reader_says_so_in_one_sentence_naming_the_interpreter_it_found()
{
    let bin = bin_with_an_old_python3("d524efix-py39-only");
    let found = version_of(&bin.join("python3")).unwrap();
    let (ok, text) = run_with_path(&bin, &TOML_TESTS[..1]);
    assert!(!ok, "{text}");
    let version = format!("Python {}.{}.{}", found.0, found.1, found.2);
    let line = text
        .lines()
        .find(|l| l.contains("needs Python 3.11 or later"))
        .unwrap_or_else(|| panic!("no sentence about the interpreter:\n{text}"));
    assert!(
        line.contains(&format!("python3 is {version}")) && line.contains("HAMH_PYTHON"),
        "{line}"
    );
}

#[test]
fn i524_without_the_runs_worktree_no_config_is_written() {
    let c = ctx();
    assert!(c.workspace.is_none());
    assert!(emit_engine(&c).is_err());
    assert!(read_toml(&config_file(&c)).is_none());
}
