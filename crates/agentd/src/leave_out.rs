//! Issue 1148: the files the end of a session leaves out of the harness's own commit (`harness: turn N`).
//!
//! The end commit stages what the tree holds with `git add -A`, also files the engine never added to git. When the delivery's secret scan
//! flags such a file, the whole delivery is refused, although the engine never chose to commit it (a test that writes session records with
//! digests under a key-like name). Before that commit, agentd scans the untracked files it is about to add with the scanner and the rules of
//! the delivery, and leaves out each file the scan flags. Nothing else changes: the delivery's own scan runs over every commit it delivers,
//! a file the engine staged or committed is judged as before, and the file stays in the work tree, so the copy of the session's end holds it
//! (root invariant 9).
//!
//! Issue 1456: the end commit also leaves out each such untracked file that matches `.hamignore` at the repository's root as the run's base
//! commit holds it (gitignore syntax, matched by git itself; [`CommitIgnore`], [`Ignored`]). Those files take the same path: they stay in the
//! tree and in the copy of the end, and the summary records them with the rule id [`COMMIT_IGNORE`]. The scanner never reads them.
//!
//! The scan reads what `add -A` staged, never the tree a second time: the staged entries of those paths go into a candidate commit on top of
//! HEAD in a bare repository of agentd's own under its data directory, with the engine's objects as an alternate. That repository has no work
//! tree, so no attribute, filter, hook or setting of the engine's repository reaches the git that the scanner starts. The scanner runs as the
//! delivery runs it: `gitleaks git` over `HEAD..candidate`, the harness's rules file (`harness_protocol::secret_scan`, written into the
//! scanner's working directory and passed with `--config`; issue 1342), `--ignore-gitleaks-allow`, `--redact`, an empty working
//! directory and an environment of `PATH`, `HOME` and the settings that switch off the system and global git configuration.

use crate::direct::records::Records;
use crate::workspace::{WsError, git_plumbing, git_plumbing_fed, output_in_own_group};
use harness_protocol::secret_scan::{RULES_FILE_NAME, RULES_TOML};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Issue 1456: the file at the repository's root whose patterns (gitignore syntax) name the untracked files the end commit leaves out. It is
/// read from the run's base commit, never from the work tree.
pub const HAMIGNORE: &str = ".hamignore";

/// Issue 1456: the rule id the summary's `leftOut` carries for files that matched [`HAMIGNORE`].
pub const COMMIT_IGNORE: &str = "commit-ignore";

/// Issue 1456: what the end commit leaves out by [`HAMIGNORE`].
#[derive(Clone, Copy, Debug)]
pub struct CommitIgnore<'a> {
    /// The bytes of `.hamignore` as the run's base commit holds it.
    pub patterns: &'a [u8],
    /// agentd's own data directory: the pattern file and the list of names are written there and removed afterwards.
    pub scratch: &'a Path,
    /// The run's records ([`crate::direct::records::is_record`]): a record is never left out.
    pub records: &'a Records,
}

/// Issue 1456: what [`HAMIGNORE`] did in the end commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ignored {
    /// No `.hamignore` was given, or it matched no untracked file.
    Nothing,
    /// These untracked files matched it and were left out of the commit (their names as git gives them, in git's order). `entries` names
    /// them for the log: a folder `name/` when every untracked file under it was left out, else each file.
    LeftOut {
        files: Vec<String>,
        entries: Vec<String>,
    },
    /// The patterns could not be applied: the commit holds every file, and the text says why.
    NotApplied(String),
}

/// Issue 1456: the one value of the end sequence for everything after the commit: the files `.hamignore` matched and the files the scan
/// flagged, together, in git's order, with the scanner's rules and [`COMMIT_IGNORE`] (sorted) when the patterns left a file out. Without a
/// file left out by the patterns it is the scan's own result.
pub fn left_out_of(scanned: &Scanned, ignored: &Ignored) -> Scanned {
    let Ignored::LeftOut { files: matched, .. } = ignored else {
        return scanned.clone();
    };
    let (flagged, mut rules) = match scanned {
        Scanned::LeftOut { files, rules } => (files.clone(), rules.clone()),
        _ => (Vec::new(), Vec::new()),
    };
    let mut files: Vec<String> = matched.iter().chain(flagged.iter()).cloned().collect();
    files.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    files.dedup();
    if !rules.iter().any(|r| r == COMMIT_IGNORE) {
        rules.push(COMMIT_IGNORE.to_string());
    }
    rules.sort();
    Scanned::LeftOut { files, rules }
}

/// Where the worker image installs the pinned gitleaks (`images/worker-python`, `/opt/harness/gate-tools`): the delivery's scanner and
/// version. `AGENTD_GITLEAKS_BIN` names another; an empty value switches the scan off.
pub const DEFAULT_GITLEAKS_BIN: &str = "/opt/harness/gate-tools/bin/gitleaks";

/// How the end commit scans the untracked files it is about to add.
#[derive(Clone, Debug)]
pub struct Scan {
    /// The scanner.
    pub gitleaks: PathBuf,
    /// agentd's own data directory: the candidate repository and the scanner's working directory are made in it and removed afterwards.
    pub scratch: PathBuf,
    /// How long the scan may take: the driver gives it the budget of the copy of the end, a time of its own in the reserve a session keeps
    /// after its prompt deadline. Zero: the scan does not run.
    pub limit: Duration,
}

/// What the scan of the end commit found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scanned {
    /// The commit staged no untracked file, or no scan was asked for.
    Nothing,
    /// The scan ran over this many untracked files and flagged none.
    Clean { files: usize },
    /// These untracked files were left out of the commit (their names as git gives them, in git's order), with the ids of the rules that
    /// flagged them, sorted and each once.
    LeftOut {
        files: Vec<String>,
        rules: Vec<String>,
    },
    /// The scan did not run or did not end, or its result could not be applied: the commit holds every file, as before this scan existed.
    NotRun(String),
}

/// One finding of the scanner, without the secret: the id of its rule and the file it names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub rule: String,
    pub file: String,
}

/// One stage-0 entry of `git ls-files -s -z`: `<mode> <object> <stage>\t<path>`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct IndexEntry {
    pub mode: String,
    pub object: String,
    pub stage: String,
    pub path: Vec<u8>,
}

impl IndexEntry {
    /// A file or a link: the entries a candidate commit takes. A gitlink (an embedded repository) is left as `add -A` staged it.
    pub fn is_blob(&self) -> bool {
        self.stage == "0" && matches!(self.mode.as_str(), "100644" | "100755" | "120000")
    }
}

/// The entries of `git ls-files -s -z`; an entry that is not of that form is skipped.
pub fn index_entries(raw: &[u8]) -> Vec<IndexEntry> {
    raw.split(|b| *b == 0)
        .filter(|e| !e.is_empty())
        .filter_map(|e| {
            let tab = e.iter().position(|b| *b == b'\t')?;
            let head = std::str::from_utf8(&e[..tab]).ok()?;
            let mut f = head.split(' ');
            let (mode, object, stage) = (f.next()?, f.next()?, f.next()?);
            if f.next().is_some() || e.len() == tab + 1 {
                return None;
            }
            Some(IndexEntry {
                mode: mode.to_string(),
                object: object.to_string(),
                stage: stage.to_string(),
                path: e[tab + 1..].to_vec(),
            })
        })
        .collect()
}

/// A rule id the summary can carry: letters, digits and hyphens.
pub fn plain_rule(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The findings of the scanner's JSON report (`RuleID`, `File`); anything else in it is not read.
pub fn report_findings(json: &str) -> Result<Vec<Finding>, String> {
    let json = json.trim();
    if json.is_empty() {
        return Ok(Vec::new());
    }
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("the scanner's report: {e}"))?;
    let list = v
        .as_array()
        .ok_or_else(|| "the scanner's report is not a list".to_string())?;
    list.iter()
        .map(|f| {
            let get = |k: &str| f.get(k).and_then(serde_json::Value::as_str);
            match (get("RuleID"), get("File")) {
                (Some(rule), Some(file)) => Ok(Finding {
                    rule: rule.to_string(),
                    file: file.to_string(),
                }),
                _ => Err("a finding of the scanner's report has no rule or no file".to_string()),
            }
        })
        .collect()
}

/// The entries the scan flags: an entry whose name is UTF-8 and equals the file of a finding. A finding that names no such entry leaves
/// nothing out (its file stays in the commit, and the delivery's own scan judges it as before). Returns the names in the order of
/// `entries` and the plain ids of the rules of those findings, sorted and each once.
pub fn flagged(entries: &[IndexEntry], findings: &[Finding]) -> (Vec<Vec<u8>>, Vec<String>) {
    let mut names = Vec::new();
    let mut rules: Vec<String> = Vec::new();
    for e in entries {
        let Ok(name) = std::str::from_utf8(&e.path) else {
            continue;
        };
        let hits: Vec<&Finding> = findings.iter().filter(|f| f.file == name).collect();
        if hits.is_empty() {
            continue;
        }
        names.push(e.path.clone());
        for f in hits {
            if plain_rule(&f.rule) && !rules.contains(&f.rule) {
                rules.push(f.rule.clone());
            }
        }
    }
    rules.sort();
    (names, rules)
}

/// A limit in the words of a log line: whole seconds, or milliseconds for a limit under a second, which would read `0 s`.
fn within(limit: std::time::Duration) -> String {
    if limit < std::time::Duration::from_secs(1) {
        format!("{} ms", limit.as_millis())
    } else {
        format!("{} s", limit.as_secs())
    }
}

/// A name of agentd's scratch folders that no other call of this process uses.
pub(crate) fn fresh_name(what: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!(
        "left-out-{}-{}.{what}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// Runs the scanner over the entries `entries` (index-info lines: `<mode> <object>\t<path>` NUL) as a commit on top of `head` (`None`: a
/// repository with no commit) of the engine's repository `repo`, and returns its findings. Every folder it makes is removed before it
/// returns.
pub async fn scan_entries(
    repo: &Path,
    head: Option<&str>,
    entries: &[IndexEntry],
    scan: &Scan,
) -> Result<Vec<Finding>, String> {
    std::fs::create_dir_all(&scan.scratch).map_err(|e| format!("agentd's data directory: {e}"))?;
    let bare = scan.scratch.join(fresh_name("git"));
    let cwd = scan.scratch.join(fresh_name("cwd"));
    let found = scan_in(repo, head, entries, scan, &bare, &cwd).await;
    let _ = std::fs::remove_dir_all(&bare);
    let _ = std::fs::remove_dir_all(&cwd);
    found
}

/// The scanner's command as the delivery runs it, the one invocation of agentd's two scans (the end commit's, issue 1148, and the attached
/// files', issue 1400): `gitleaks git` in the scanner's own empty directory `cwd` with the rules file `config` (`--config=<path>`), over the
/// commits `log_opts` (`--log-opts=<range>`) of the bare repository `bare`, with `--redact`, `--ignore-gitleaks-allow`, exit code 0 and the
/// JSON report on standard output, and an environment of `PATH`, `HOME` and the settings that switch off the system and global git
/// configuration.
pub(crate) fn scanner_command(
    gitleaks: &Path,
    cwd: &Path,
    config: &str,
    log_opts: &str,
    bare: &Path,
) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(gitleaks);
    cmd.current_dir(cwd)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "git",
            "--no-banner",
            "--no-color",
            "--log-level=error",
            "--redact",
            "--ignore-gitleaks-allow",
            "--exit-code=0",
            "--report-format=json",
            "--report-path=-",
            config,
            log_opts,
        ])
        .arg(bare);
    cmd
}

async fn scan_in(
    repo: &Path,
    head: Option<&str>,
    entries: &[IndexEntry],
    scan: &Scan,
    bare: &Path,
    cwd: &Path,
) -> Result<Vec<Finding>, String> {
    let ws = |e: WsError| e.to_string();
    let bare_text = bare
        .to_str()
        .ok_or("agentd's data directory has a name that is not UTF-8")?;
    let made = git_plumbing(
        &scan.scratch,
        &["init", "-q", "--bare", bare_text],
        &[],
        None,
    )
    .await
    .map_err(ws)?;
    if !made.status.success() {
        return Err(format!(
            "git init: {}",
            String::from_utf8_lossy(&made.stderr).trim()
        ));
    }
    let objects = repo.join(".git/objects");
    std::fs::write(
        bare.join("objects/info/alternates"),
        format!("{}\n", objects.display()),
    )
    .map_err(|e| format!("the candidate repository: {e}"))?;
    let vars = [("GIT_DIR", bare_text)];
    let step = |out: std::process::Output, what: &str| -> Result<String, String> {
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
        } else {
            Err(format!(
                "git {what}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ))
        }
    };
    let seed: Vec<&str> = match head {
        Some(h) => vec!["read-tree", h],
        None => vec!["read-tree", "--empty"],
    };
    step(
        git_plumbing(bare, &seed, &vars, None).await.map_err(ws)?,
        "read-tree",
    )?;
    let mut info = Vec::new();
    for e in entries {
        info.extend_from_slice(format!("{} {}\t", e.mode, e.object).as_bytes());
        info.extend_from_slice(&e.path);
        info.push(0);
    }
    let list = bare.join("entries");
    std::fs::write(&list, &info).map_err(|e| format!("the candidate repository: {e}"))?;
    step(
        git_plumbing_fed(bare, &["update-index", "-z", "--index-info"], &vars, &list)
            .await
            .map_err(ws)?,
        "update-index",
    )?;
    let tree = step(
        git_plumbing(bare, &["write-tree"], &vars, None)
            .await
            .map_err(ws)?,
        "write-tree",
    )?;
    let mut commit = vec!["commit-tree", tree.as_str(), "-m", "left out scan"];
    if let Some(h) = head {
        commit.extend(["-p", h]);
    }
    let candidate = step(
        git_plumbing(bare, &commit, &vars, None).await.map_err(ws)?,
        "commit-tree",
    )?;
    std::fs::create_dir_all(cwd).map_err(|e| format!("the scanner's directory: {e}"))?;
    // Issue 1342: the delivery's rules file, written into the scanner's own empty directory.
    let rules = cwd.join(RULES_FILE_NAME);
    std::fs::write(&rules, RULES_TOML).map_err(|e| format!("the scanner's rules file: {e}"))?;
    let config = format!("--config={}", rules.display());
    let log_opts = match head {
        Some(h) => format!("--log-opts={h}..{candidate}"),
        None => format!("--log-opts={candidate}"),
    };
    let cmd = scanner_command(&scan.gitleaks, cwd, &config, &log_opts, bare);
    let args = ["gitleaks"];
    let out = match tokio::time::timeout(scan.limit, output_in_own_group(cmd, &args)).await {
        Ok(out) => out.map_err(|e| match e {
            WsError::Git(text) => text.replacen("git gitleaks", "the scanner", 1),
            other => other.to_string(),
        })?,
        Err(_) => {
            return Err(format!(
                "the scanner did not end within {}, the time the copy of the end may take",
                within(scan.limit)
            ));
        }
    };
    if !out.status.success() {
        return Err(format!(
            "the scanner {}: {}",
            exit_words(&out.status),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    report_findings(&String::from_utf8_lossy(&out.stdout))
}

/// A scanner's exit in words, for both scans of agentd (the end commit's, issue 1148, and the attached files', issue 1400): `exited with
/// code <n>`, or `was ended by a signal` when it has no code.
pub fn exit_words(status: &std::process::ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("exited with code {code}"),
        None => "was ended by a signal".to_string(),
    }
}
