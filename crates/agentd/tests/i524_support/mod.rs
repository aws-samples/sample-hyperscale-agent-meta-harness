//! Shared helpers of the Codex arm tests: an emit context of a Codex turn, the run's work tree beside it, and a TOML reader that is
//! not agentd's own (Python's `tomllib`, in an interpreter of 3.11 or later that [`python311`] picks), so the written file is judged by a real
//! TOML parser.
#![allow(dead_code, clippy::unwrap_used)]

use agentd::emit::EmitContext;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

/// GPT-6.2 Sol as a Codex run names it: the Mantle route of the model (`aws-mantle/` and its Mantle id).
pub const MODEL: &str = "aws-mantle/openai.gpt-6.2-sol";
/// The value Codex takes and reports for [`MODEL`]: the bare Mantle id.
pub const MODEL_VALUE: &str = "openai.gpt-6.2-sol";

/// The one place these tests build an `EmitContext` for Codex: a turn on GPT-6.2 Sol in us-west-2 with an output cap and a window.
pub fn ctx() -> EmitContext {
    let d = crate::common::scratch("i524");
    std::fs::create_dir_all(d.join("repo")).unwrap();
    EmitContext {
        engine: "codex".into(),
        model: MODEL.into(),
        region: "us-west-2".into(),
        data_dir: d.join("data"),
        config_dir: d.join("config"),
        agentd_exe: PathBuf::from("/opt/harness/bin/agentd"),
        socket: d.join("creds.sock"),
        max_output_tokens: Some(64_000),
        context_tokens: Some(1_000_000),
        compaction: None,
        command_limit_ms: None,
        workspace: None,
    }
}

/// The run's work tree of a context of [`ctx`]: `repo` beside the data and config folders.
pub fn worktree(c: &EmitContext) -> PathBuf {
    c.data_dir.parent().unwrap().join("repo")
}

/// Where the session's `config.toml` must be: in `CODEX_HOME`, the folder `codex` of the session's data folder.
pub fn config_file(c: &EmitContext) -> PathBuf {
    c.data_dir.join("codex/config.toml")
}

/// The Python interpreter of 3.11 or later (`tomllib` came with 3.11) that [`read_toml`] runs, picked in the order of
/// `scripts/lib/python.sh`: `HAMH_PYTHON`, the managed CPython 3.12 under `UV_PYTHON_INSTALL_DIR`, `python3.12`, `python3.11`,
/// `~/.local/bin/python3.11`, then `python3`. A Linux build host of Amazon Linux 2023 has `python3` 3.9 with `python3.12` beside it, and an older host's is
/// 3.7. With none of them at 3.11 or later the test fails with one sentence that names what `python3` is.
pub fn python311() -> PathBuf {
    let version = |p: &Path| -> Option<(u32, u32, u32)> {
        let out = Command::new(p)
            .args(["-c", "import sys; print('%d %d %d' % sys.version_info[:3])"])
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let mut n = text.split_whitespace().map(|p| p.parse::<u32>().ok());
        Some((n.next()??, n.next()??, n.next()??))
    };
    // A bare name is looked up on PATH, as the shell does; a path is taken as it is.
    let resolve = |c: &str| -> Option<PathBuf> {
        if c.contains('/') {
            return Some(PathBuf::from(c));
        }
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .map(|d| d.join(c))
            .find(|p| p.is_file())
    };
    let mut candidates: Vec<String> = Vec::new();
    if let Some(p) = std::env::var_os("HAMH_PYTHON").filter(|p| !p.is_empty()) {
        candidates.push(p.to_string_lossy().into_owned());
    }
    if let Some(dir) = std::env::var_os("UV_PYTHON_INSTALL_DIR").filter(|p| !p.is_empty()) {
        let mut managed: Vec<String> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with("cpython-3.12"))
            .map(|e| e.path().join("bin/python3.12").display().to_string())
            .collect();
        managed.sort();
        candidates.extend(managed);
    }
    candidates.extend(["python3.12".to_string(), "python3.11".to_string()]);
    if let Some(home) = std::env::var_os("HOME").filter(|p| !p.is_empty()) {
        candidates.push(
            Path::new(&home)
                .join(".local/bin/python3.11")
                .display()
                .to_string(),
        );
    }
    candidates.push("python3".to_string());
    for c in &candidates {
        if let Some(p) = resolve(c)
            && version(&p).is_some_and(|v| v >= (3, 11, 0))
        {
            return p;
        }
    }
    let found = resolve("python3").map_or_else(
        || "python3 is not on PATH".to_string(),
        |p| match version(&p) {
            Some((a, b, c)) => format!("python3 is Python {a}.{b}.{c} ({})", p.display()),
            None => format!("python3 ({}) does not run", p.display()),
        },
    );
    panic!(
        "Reading the written TOML needs Python 3.11 or later (tomllib), and none was found: {found}, and neither HAMH_PYTHON, python3.12 nor python3.11 names one; set HAMH_PYTHON to a Python 3.11 or later."
    );
}

/// The TOML file at `path` as JSON, read by Python's `tomllib` (in the interpreter of [`python311`]); `None` when the file is not there. A
/// file that is not TOML fails the test.
pub fn read_toml(path: &Path) -> Option<Value> {
    if !path.is_file() {
        return None;
    }
    let python = python311();
    let out = Command::new(&python)
        .args([
            "-c",
            "import json, sys, tomllib; print(json.dumps(tomllib.load(open(sys.argv[1], 'rb'))))",
        ])
        .arg(path)
        .output()
        .unwrap_or_else(|e| panic!("{} does not run: {e}", python.display()));
    assert!(
        out.status.success(),
        "not TOML: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(serde_json::from_slice(&out.stdout).unwrap())
}
