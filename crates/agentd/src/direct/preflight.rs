//! The rules preflight: before any model call the driver asks the engine which rules it will
//! load for the repository root and compares that list with the files it placed. A user rule that is missing, that reads
//! differently, or that is shadowed by a repository file of the same name ends the run `stopped_setup_failed`: the user's
//! rules are the part of the run the harness promises to deliver.

use crate::direct::request::sha256_hex;
use crate::direct::rules_place::PlacedRule;
use crate::engine::LaunchSpec;
use crate::engine::direct::{ListedRule, parse_rules_listing};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// How long the listing command may take.
pub const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(60);

/// What a listing command left: how it ended, its whole standard output and, when it was asked for, its standard error.
pub(crate) struct ListingOutput {
    pub status: std::process::ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Why a listing command left no output to read.
pub(crate) enum ListingFailure {
    /// It ran past its limit and was stopped.
    TimedOut,
    /// It did not start, or its output could not be kept or read back.
    NotStarted(String),
}

/// Runs a listing command (the rules listing, the skills listing) as launched (`spec`), cut off after `limit`, with its standard output in a
/// new file of the run's temp folder (the launch's `TMPDIR`, else the folder of its stderr log) instead of a pipe (issue 1194). The engine writes its listing in
/// one call and can exit before a pipe has passed it all on: a skills listing of 133,732 bytes arrived as 131,072. A file keeps every byte
/// the command wrote. agentd makes the file itself (`create_new`, mode 0600, so no link or file put in its place is followed), gives the
/// command a second handle on it, reads it back through its own handle from the start and removes it. `keep_stderr` keeps the standard error
/// too; otherwise it goes nowhere.
pub(crate) async fn run_listing_command(
    spec: &LaunchSpec,
    limit: Duration,
    keep_stderr: bool,
) -> Result<ListingOutput, ListingFailure> {
    let not_started = |e: String| ListingFailure::NotStarted(e);
    let argv = crate::engine::command_argv(spec).map_err(|e| not_started(e.to_string()))?;
    let joined = std::env::join_paths(&spec.path).map_err(|e| not_started(e.to_string()))?;
    let (path, file) = output_file(spec).map_err(|e| {
        not_started(format!(
            "its output file in the temp folder could not be made: {e}"
        ))
    })?;
    let out = async {
        let child_out = file.try_clone().map_err(|e| not_started(e.to_string()))?;
        let mut cmd = tokio::process::Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .env_clear()
            .env("PATH", joined)
            .env("LANG", "C.UTF-8")
            .env("TERM", "dumb")
            .envs(&spec.env)
            .current_dir(&spec.cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::from(child_out))
            .stderr(if keep_stderr {
                std::process::Stdio::piped()
            } else {
                std::process::Stdio::null()
            })
            .kill_on_drop(true);
        let child = cmd.spawn().map_err(|e| not_started(e.to_string()))?;
        // The launch's copy of the command's handle is closed here; agentd keeps only its own.
        drop(cmd);
        let done = tokio::time::timeout(limit, child.wait_with_output())
            .await
            .map_err(|_| ListingFailure::TimedOut)?
            .map_err(|e| not_started(e.to_string()))?;
        let stdout = read_from_start(&file)
            .map_err(|e| not_started(format!("its output could not be read back: {e}")))?;
        Ok(ListingOutput {
            status: done.status,
            stdout,
            stderr: done.stderr,
        })
    }
    .await;
    let _ = std::fs::remove_file(&path);
    out
}

/// A new file for a listing's output in the launch's temp folder (its `TMPDIR`; a launch without one uses the folder of its own stderr log,
/// the run's data folder): a name of its own, made with `create_new` and mode 0600.
fn output_file(spec: &LaunchSpec) -> std::io::Result<(PathBuf, std::fs::File)> {
    use std::os::unix::fs::OpenOptionsExt;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = spec
        .env
        .get("TMPDIR")
        .map(PathBuf::from)
        .or_else(|| spec.stderr_log.parent().map(Path::to_path_buf))
        .filter(|d| d.is_absolute())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the launch names no temp folder",
            )
        })?;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let path = dir.join(format!(
        "listing-{}-{nanos}-{}.json",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    Ok((path, file))
}

/// Everything the file holds, read through `file` from its first byte (the command's writes moved the offset both handles share).
fn read_from_start(mut file: &std::fs::File) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    file.seek(SeekFrom::Start(0))?;
    let mut out = Vec::new();
    file.read_to_end(&mut out)?;
    Ok(out)
}

fn same_path(a: &str, b: &Path) -> bool {
    if Path::new(a) == b {
        return true;
    }
    match (Path::new(a).canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// Passes when every placed rule is in the listing at its own path with the same text, and no listed rule of the same name is
/// read from anywhere else. A listing names a rules-directory file by its stem or by its file name.
pub fn check_rules_listing(placed: &[PlacedRule], listing: &[ListedRule]) -> Result<(), String> {
    for p in placed {
        let stem = p.name.strip_suffix(".md").unwrap_or(&p.name);
        let named = |r: &&ListedRule| r.name == p.name || r.name == stem;
        if let Some(other) = listing
            .iter()
            .filter(named)
            .find(|r| !same_path(&r.path, &p.path))
        {
            return Err(format!(
                "rules preflight: {} is shadowed by a rule of the same name loaded from {}",
                p.name,
                crate::direct::classify::scrub_detail(&other.path)
            ));
        }
        match listing.iter().find(|r| same_path(&r.path, &p.path)) {
            None => {
                return Err(format!(
                    "rules preflight: {} is missing from the rules the engine will load",
                    p.name
                ));
            }
            Some(r) if sha256_hex(r.instructions.trim().as_bytes()) != p.text_sha256 => {
                return Err(format!(
                    "rules preflight: {} differs from the file placed",
                    p.name
                ));
            }
            Some(_) => {}
        }
    }
    Ok(())
}

/// Runs the listing command as launched (`spec`), bounded by [`PREFLIGHT_TIMEOUT`], and returns its output, read in full from a file
/// ([`run_listing_command`]).
pub async fn run_listing(spec: &LaunchSpec) -> Result<Vec<ListedRule>, String> {
    let out = run_listing_command(spec, PREFLIGHT_TIMEOUT, true)
        .await
        .map_err(|e| match e {
            ListingFailure::TimedOut => {
                "rules preflight: the listing did not finish in 60 s".to_string()
            }
            ListingFailure::NotStarted(e) => {
                format!("rules preflight: the listing did not start: {e}")
            }
        })?;
    if !out.status.success() {
        let mut why = format!("rules preflight: the listing exited with {}", out.status);
        // The launcher of a Landlock sandbox says why it did not start the program; nothing else of the listing's stderr is kept.
        let stderr = String::from_utf8_lossy(&out.stderr);
        if spec.sandbox.is_some()
            && let Some(line) = launcher_line(out.status.code(), &stderr)
        {
            why.push_str(": ");
            why.push_str(&crate::direct::classify::scrub_detail(line));
        }
        return Err(why);
    }
    parse_rules_listing(&out.stdout).map_err(|e| format!("rules preflight: {e}"))
}

/// The line in which the launcher of a Landlock sandbox said why the listing program did not start, read by the listing's exit `code`:
/// for [`crate::sandbox::REFUSED_EXIT`] the first line that starts with a refusal (of `agentd sandbox-exec` or `ham-nobody-exec`); for
/// [`crate::sandbox::NOT_STARTED_EXIT`] the first line, only when it starts with [`crate::sandbox::NOT_STARTED_PREFIX`] (issue 1491): the
/// launcher prints that one line and nothing else ran, so a line further down, or any other first line, is a program's own exit 122. Any
/// other code has none. The prefix alone is matched, not the program's name: the text is a diagnostic, not a claim that the listing did not start.
fn launcher_line(code: Option<i32>, stderr: &str) -> Option<&str> {
    let code = code?;
    if code == i32::from(crate::sandbox::REFUSED_EXIT) {
        stderr.lines().find(|l| {
            l.starts_with("agentd sandbox-exec: refused")
                || l.starts_with("ham-nobody-exec: refused")
        })
    } else if code == i32::from(crate::sandbox::NOT_STARTED_EXIT) {
        stderr
            .lines()
            .next()
            .filter(|l| l.starts_with(crate::sandbox::NOT_STARTED_PREFIX))
    } else {
        None
    }
}
