//! Issue 1400: the scan of a run's attached files before the engine starts.
//!
//! The attachments module calls [`scan_files`] after [`super::place::place_all`] has written the files of `attachments` and `uploads`
//! read-only into the context directory and checked each upload's size and SHA-256, and before the engine starts or reads any of them. The
//! scan runs as the delivery's scan runs: each file becomes a blob of a fresh bare repository of agentd's own under its data directory
//! (`git hash-object -w --no-filters`), under its attachment name, in one candidate commit; the pinned gitleaks scans that commit with the
//! repository's secret-scan rules ([`crate::leave_out::scanner_command`], the command line the end commit's scan uses too). Only the rule
//! id, the file and the line of each finding are read, never the matched text. Every folder it makes is removed before it returns. The
//! engine never sees the scan: nothing reaches its environment or its prompt.

use crate::leave_out::{exit_words, plain_rule, scanner_command};
use crate::workspace::{WsError, git_plumbing, git_plumbing_fed, output_in_own_group};
use harness_protocol::secret_scan::{RULES_FILE_NAME, RULES_TOML};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// How long the scan of a run's attached files may take: 30 minutes. It covers the largest single upload, 5,368,709,120 bytes: the pinned
/// scanner read about 4.7 MB of text a second on one build host, so even 5 GiB of text would take about 19 minutes. A file above
/// [`BIG_FILE_THRESHOLD`] is not handed to the scanner at all ([`not_read`]). A set of many large files can take longer. The limit bounds
/// the scanner process alone, never the run, and it starts after the files are placed: a scan that does not end within it is ended with
/// its process group, and the run goes on with the notice that the scan did not run.
pub const SCAN_LIMIT: Duration = Duration::from_secs(30 * 60);

/// git's big-file threshold for the scanner's git, pinned at git's own default (512 MiB): git takes a blob above it for binary and shows
/// no text of it, so the scanner never reads such a file. The candidate repository's config sets it (`core.bigFileThreshold`), so a
/// change of git's default does not move it; [`not_read`] names each file above it before the scan.
pub const BIG_FILE_THRESHOLD: u64 = 512 * 1024 * 1024;

/// How many bytes git reads from the start of a file to decide that it is binary: a NUL byte among them (git's `buffer_is_binary`).
pub const BINARY_PROBE_BYTES: usize = 8000;

/// The reason a file was not read because git takes it for binary.
pub const WHY_BINARY: &str = "binary";

/// The reason a file was not read because it is larger than `threshold`: in MiB for whole MiB, else in bytes.
pub fn larger_than(threshold: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    if threshold >= MIB && threshold.is_multiple_of(MIB) {
        format!("larger than {} MiB", threshold / MIB)
    } else {
        format!("larger than {threshold} bytes")
    }
}

/// The kind of the `turn.progress` event of the scan: the findings a run went on with, or why the scan did not run.
pub const EVENT_KIND: &str = "attachment-secrets";

/// The most characters of the reason a scan did not run that the event and the log line carry.
pub const MAX_WHY_CHARS: usize = 300;

/// One finding of the scan of the attached files, without the matched text: the attachment's name, the line and the id of the rule.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AttachedFinding {
    pub file: String,
    pub line: u64,
    pub rule: String,
}

/// What the scan of the attached files found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scanned {
    /// The scan ran over this many files and flagged none.
    Clean { files: usize },
    /// The findings, sorted by file, line and rule, each once.
    Found(Vec<AttachedFinding>),
    /// The scan did not run or did not end: why, in words that hold no file's text.
    NotRun(String),
}

/// One attached file the scanner does not read: its name and why ([`WHY_BINARY`], [`larger_than`] or [`WHY_NAME`]).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NotRead {
    pub file: String,
    pub why: String,
}

/// The reason a file was not read because the scanner's rules leave its name unread (the global path allowlist of the default rules that
/// the repository's rules extend: names such as `*.pdf`, `*.png`, `*.bin` or `package-lock.json`), found by the probe commit of [`scan_files_with`].
pub const WHY_NAME: &str = "a name the scanner skips";

/// The id of the probe rule of [`scan_files_with`]: a rule of agentd's own, added to the repository's rules in the probe's own rules file only.
const PROBE_RULE: &str = "agentd-attachment-read-probe";

/// The one line of every file of the probe, which only [`PROBE_RULE`] matches.
const PROBE_LINE: &str = "agentd attachment read probe line\n";

/// Splits the placed files (`(name, path)`) into those the scanner reads and those it does not, before the scan: a file larger than
/// `threshold`, and a file git takes for binary (a NUL byte in its first [`BINARY_PROBE_BYTES`] bytes). The split reads the bytes alone,
/// as git does: a row's own mark (`binary`, a base64 item) is no reason. The files not read keep the order of `files`. A file that cannot
/// be measured or read stays among those read, so the scan says why it did not run.
pub fn not_read(
    files: &[(String, PathBuf)],
    threshold: u64,
) -> (Vec<(String, PathBuf)>, Vec<NotRead>) {
    let mut read = Vec::new();
    let mut skipped = Vec::new();
    for (name, path) in files {
        let len = std::fs::metadata(path).map(|m| m.len());
        let why = match len {
            Ok(len) if len > threshold => Some(larger_than(threshold)),
            Ok(_) if git_takes_for_binary(path).unwrap_or(false) => Some(WHY_BINARY.to_string()),
            _ => None,
        };
        match why {
            Some(why) => skipped.push(NotRead {
                file: name.clone(),
                why,
            }),
            None => read.push((name.clone(), path.clone())),
        }
    }
    (read, skipped)
}

/// Whether git takes the file for binary: a NUL byte in its first [`BINARY_PROBE_BYTES`] bytes.
fn git_takes_for_binary(path: &Path) -> std::io::Result<bool> {
    use std::io::Read as _;
    let mut head = Vec::with_capacity(BINARY_PROBE_BYTES);
    std::fs::File::open(path)?
        .take(BINARY_PROBE_BYTES as u64)
        .read_to_end(&mut head)?;
    Ok(head.contains(&0))
}

/// The files not read as `<file> (<why>)`, joined by commas: at most [`MAX_LISTED`], then the count of the rest.
pub fn listed_not_read(skipped: &[NotRead]) -> String {
    let mut words: Vec<String> = skipped
        .iter()
        .take(MAX_LISTED)
        .map(|n| format!("{} ({})", n.file, n.why))
        .collect();
    if skipped.len() > MAX_LISTED {
        words.push(format!("and {} more", skipped.len() - MAX_LISTED));
    }
    words.join(", ")
}

/// The tail of a log line that names the files not read: `; not read: <file> (<why>), ...`, or nothing.
pub fn not_read_tail(skipped: &[NotRead]) -> String {
    if skipped.is_empty() {
        String::new()
    } else {
        format!("; not read: {}", listed_not_read(skipped))
    }
}

/// The candidate repository and the scanner's folder of one scan, removed when the scan ends ([`ScanFolders::remove`], on the blocking pool,
/// awaited) and when the scan's future is dropped before it ended (the run was ended; [`Drop`]), so no copy of the attached files stays
/// under agentd's data directory. The removal never runs on an async worker of the runtime: the folders can hold copies of several GiB.
/// A git or scanner process that was just ended can still write a file while it dies, so a removal that fails is tried twice more.
struct ScanFolders {
    bare: PathBuf,
    cwd: PathBuf,
    /// The folders were removed already ([`ScanFolders::remove`]): the drop does nothing.
    removed: bool,
}

impl ScanFolders {
    fn new(scratch: &Path) -> Self {
        Self {
            bare: scratch.join(fresh_name("git")),
            cwd: scratch.join(fresh_name("cwd")),
            removed: false,
        }
    }

    /// The folders, for a removal; the drop removes nothing afterwards.
    fn take(&mut self) -> [PathBuf; 2] {
        self.removed = true;
        [self.bare.clone(), self.cwd.clone()]
    }

    /// Removes the folders at the end of a scan on the blocking pool and waits for it, so the async worker goes on with other tasks while
    /// several GiB are removed. A pool that cannot take the removal (the runtime is shutting down) leaves it to this task.
    async fn remove(mut self) {
        let dirs = self.take();
        let again = dirs.clone();
        if tokio::task::spawn_blocking(move || remove_all(&dirs))
            .await
            .is_err()
        {
            remove_all(&again);
        }
    }
}

impl Drop for ScanFolders {
    /// A scan dropped before its end. On a runtime of several workers the removal runs in `block_in_place`: the worker hands its other
    /// tasks to another thread first, and the folders are gone when the drop returns. On a runtime of one thread it goes to the blocking
    /// pool, which removes them soon after. Outside a runtime it runs here.
    fn drop(&mut self) {
        if self.removed {
            return;
        }
        let dirs = self.take();
        match tokio::runtime::Handle::try_current() {
            Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
                tokio::task::block_in_place(|| remove_all(&dirs));
            }
            Ok(h) => {
                h.spawn_blocking(move || remove_all(&dirs));
            }
            Err(_) => remove_all(&dirs),
        }
    }
}

fn remove_all(dirs: &[PathBuf]) {
    for dir in dirs {
        let _ = remove_scan_folder(dir);
    }
}

/// Removes one folder of a scan (the candidate repository or the scanner's folder) with what it holds: a folder that is not there is
/// removed already; a removal that fails otherwise is tried twice more, 20 ms apart (a git or scanner process that was just ended can
/// still write a file while it dies), and the error of the last try comes back. Synchronous: call it off the async workers.
pub fn remove_scan_folder(dir: &Path) -> std::io::Result<()> {
    let mut attempt = 0;
    loop {
        match std::fs::remove_dir_all(dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) if attempt < 2 => {
                attempt += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            other => return other,
        }
    }
}

/// A name of agentd's scratch folders that no other call of this process uses.
fn fresh_name(what: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!(
        "attachment-scan-{}-{}.{what}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// A limit in the words of a log line: whole seconds, or milliseconds for a limit under a second.
pub(crate) fn within(limit: Duration) -> String {
    if limit < Duration::from_secs(1) {
        format!("{} ms", limit.as_millis())
    } else {
        format!("{} s", limit.as_secs())
    }
}

/// Scans `files` (the attachment's name and the placed file) with the scanner `gitleaks` (`None`: no scanner is configured,
/// `AGENTD_GITLEAKS_BIN` empty) within `limit`, with git's big-file threshold at [`BIG_FILE_THRESHOLD`]. `files` are those [`not_read`]
/// left to the scanner. `scratch` is agentd's own data directory, where the candidate repository and the scanner's working directory are
/// made and removed again, also when the scan is dropped before it ended (a guard removes them on drop). The candidate repository holds a copy of every
/// file, so the scan does not run unless the files' bytes fit on the volume of `scratch` with `low_mb` MiB left free (the root volume's
/// low-room mark, `AGENTD_DISK_LOW_MB`). An empty `files` is clean at once: no scanner starts. A file whose name the rules leave unread is
/// not counted ([`scan_files_with`] names it).
pub async fn scan_files(
    files: &[(String, PathBuf)],
    gitleaks: Option<&Path>,
    scratch: &Path,
    limit: Duration,
    low_mb: u64,
) -> Scanned {
    scan_files_with(files, gitleaks, scratch, limit, low_mb, BIG_FILE_THRESHOLD)
        .await
        .0
}

/// [`scan_files`] with git's big-file threshold at `threshold` (a test lowers it), and the files the scanner's rules leave unread by their
/// names ([`WHY_NAME`]), which are not counted: before the scan, one commit of a probe line under every name is judged by the rules plus a
/// probe rule of agentd's own (in a rules file of its own), and a name the probe rule does not flag is left out of the scan. The names are found
/// only when the scan runs; a scan that does not run names none.
pub async fn scan_files_with(
    files: &[(String, PathBuf)],
    gitleaks: Option<&Path>,
    scratch: &Path,
    limit: Duration,
    low_mb: u64,
    threshold: u64,
) -> (Scanned, Vec<NotRead>) {
    let Some(gitleaks) = gitleaks else {
        return (
            Scanned::NotRun("no scanner is configured on this host".to_string()),
            Vec::new(),
        );
    };
    if files.is_empty() {
        return (Scanned::Clean { files: 0 }, Vec::new());
    }
    if let Err(e) = std::fs::create_dir_all(scratch) {
        return (
            Scanned::NotRun(format!("agentd's data directory: {}", e.kind())),
            Vec::new(),
        );
    }
    if let Err(why) = room_for_copy(files, scratch, low_mb) {
        return (Scanned::NotRun(why), Vec::new());
    }
    let folders = ScanFolders::new(scratch);
    let found = match tokio::time::timeout(
        limit,
        scan_in(files, gitleaks, &folders.bare, &folders.cwd, threshold),
    )
    .await
    {
        Ok(found) => found,
        Err(_) => Err(format!("the scanner did not end within {}", within(limit))),
    };
    folders.remove().await;
    match found {
        Ok(scan) if scan.found.is_empty() => (Scanned::Clean { files: scan.read }, scan.by_name),
        Ok(scan) => (Scanned::Found(scan.found), scan.by_name),
        Err(why) => (Scanned::NotRun(why), Vec::new()),
    }
}

/// Whether the copy the scan makes of `files` fits on the volume of `scratch` with `low_mb` MiB left free.
fn room_for_copy(files: &[(String, PathBuf)], scratch: &Path, low_mb: u64) -> Result<(), String> {
    let mut total = 0u64;
    for (_, path) in files {
        let len = std::fs::metadata(path)
            .map_err(|e| format!("an attached file cannot be measured: {}", e.kind()))?
            .len();
        total = total.saturating_add(len);
    }
    let s = rustix::fs::statvfs(scratch)
        .map_err(|e| format!("the free space of the session's disk cannot be read: {e}"))?;
    super::uploads::room_for(total, s.f_bavail.saturating_mul(s.f_frsize), low_mb).map_err(|_| {
        format!("the scan's copy of the attached files ({total} bytes) does not fit on the session's disk beside its low-room mark")
    })
}

async fn scan_in(
    files: &[(String, PathBuf)],
    gitleaks: &Path,
    bare: &Path,
    cwd: &Path,
    threshold: u64,
) -> Result<Scan, String> {
    let ws = |e: WsError| e.to_string();
    let parent = bare.parent().unwrap_or(bare);
    let bare_text = bare
        .to_str()
        .ok_or("agentd's data directory has a name that is not UTF-8")?;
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
    step(
        git_plumbing(parent, &["init", "-q", "--bare", bare_text], &[], None)
            .await
            .map_err(ws)?,
        "init",
    )?;
    let vars = [("GIT_DIR", bare_text)];
    // The pinned big-file threshold, in the candidate repository's own config: the git that the scanner starts reads it there (the
    // scanner's environment switches off only the system and global configuration), whatever git's own default is.
    let threshold_text = threshold.to_string();
    step(
        git_plumbing(
            bare,
            &["config", "core.bigFileThreshold", &threshold_text],
            &vars,
            None,
        )
        .await
        .map_err(ws)?,
        "config",
    )?;
    std::fs::create_dir_all(cwd).map_err(|e| format!("the scanner's directory: {}", e.kind()))?;
    // The probe of the names: one commit of the probe line under every attachment name, judged by the repository's rules plus the probe
    // rule. A name the probe rule does not flag is a name the rules leave unread (their path allowlist), so the file is not read either.
    let probe_file = cwd.join("probe-line");
    std::fs::write(&probe_file, PROBE_LINE)
        .map_err(|e| format!("the scanner's directory: {}", e.kind()))?;
    let probe_blob = step(
        crate::workspace::git_plumbing_os(
            bare,
            &[
                std::ffi::OsString::from("hash-object"),
                "-w".into(),
                "--no-filters".into(),
                "--".into(),
                probe_file.into_os_string(),
            ],
            &vars,
            None,
        )
        .await
        .map_err(ws)?,
        "hash-object",
    )?;
    let names: Vec<&str> = files.iter().map(|(n, _)| n.as_str()).collect();
    let entries: Vec<(&str, &str)> = names.iter().map(|n| (*n, probe_blob.as_str())).collect();
    let probe = commit_of(bare, &vars, &entries, "attachment names").await?;
    let probe_rules = cwd.join(PROBE_RULES_FILE);
    std::fs::write(&probe_rules, probe_rules_toml())
        .map_err(|e| format!("the scanner's rules file: {}", e.kind()))?;
    let seen = run_scanner(gitleaks, cwd, &probe_rules, &probe, bare, &names).await?;
    let (read, by_name): (Vec<_>, Vec<_>) = files
        .iter()
        .partition(|(n, _)| seen.iter().any(|f| f.rule == PROBE_RULE && &f.file == n));
    let by_name: Vec<NotRead> = by_name
        .into_iter()
        .map(|(n, _)| NotRead {
            file: n.clone(),
            why: WHY_NAME.to_string(),
        })
        .collect();
    if read.is_empty() {
        return Ok(Scan {
            read: 0,
            found: Vec::new(),
            by_name,
        });
    }
    let mut args: Vec<std::ffi::OsString> = vec![
        "hash-object".into(),
        "-w".into(),
        "--no-filters".into(),
        "--".into(),
    ];
    args.extend(read.iter().map(|(_, p)| p.as_os_str().to_os_string()));
    let objects = step(
        crate::workspace::git_plumbing_os(bare, &args, &vars, None)
            .await
            .map_err(ws)?,
        "hash-object",
    )?;
    let objects: Vec<&str> = objects.lines().collect();
    if objects.len() != read.len() {
        return Err(format!(
            "git hash-object wrote {} objects for {} files",
            objects.len(),
            read.len()
        ));
    }
    let read_names: Vec<&str> = read.iter().map(|(n, _)| n.as_str()).collect();
    let entries: Vec<(&str, &str)> = read_names.iter().copied().zip(objects).collect();
    let candidate = commit_of(bare, &vars, &entries, "attached files").await?;
    let rules = cwd.join(RULES_FILE_NAME);
    std::fs::write(&rules, RULES_TOML)
        .map_err(|e| format!("the scanner's rules file: {}", e.kind()))?;
    let found = run_scanner(gitleaks, cwd, &rules, &candidate, bare, &read_names).await?;
    Ok(Scan {
        read: read.len(),
        found,
        by_name,
    })
}

/// What one scan read: how many files the scanner read, its findings, and the files its rules leave unread by their names.
struct Scan {
    read: usize,
    found: Vec<AttachedFinding>,
    by_name: Vec<NotRead>,
}

/// The name of the probe's rules file in the scanner's folder, beside the repository's rules file.
const PROBE_RULES_FILE: &str = "attachment-names.toml";

/// The repository's rules with the probe rule added: the same allowlists judge the names, and only the probe rule matches the probe line.
fn probe_rules_toml() -> String {
    format!(
        "{RULES_TOML}\n\n# agentd's probe of the names the rules above leave unread (issue 1400); it never judges a file's text.\n[[rules]]\nid = \"{PROBE_RULE}\"\ndescription = \"the probe line of agentd's scan of attached files\"\nregex = '''{}'''\n",
        PROBE_LINE.trim_end()
    )
}

/// A commit of a tree with one file entry per `(name, blob)`, made with `git mktree -z` (no index), in the bare repository of `vars`.
async fn commit_of(
    bare: &Path,
    vars: &[(&str, &str)],
    entries: &[(&str, &str)],
    message: &str,
) -> Result<String, String> {
    let ws = |e: WsError| e.to_string();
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
    let mut info = Vec::new();
    for (name, object) in entries {
        info.extend_from_slice(format!("100644 blob {object}\t{name}").as_bytes());
        info.push(0);
    }
    let list = bare.join("entries");
    std::fs::write(&list, &info).map_err(|e| format!("the candidate repository: {}", e.kind()))?;
    let tree = step(
        git_plumbing_fed(bare, &["mktree", "-z"], vars, &list)
            .await
            .map_err(ws)?,
        "mktree",
    )?;
    step(
        git_plumbing(bare, &["commit-tree", &tree, "-m", message], vars, None)
            .await
            .map_err(ws)?,
        "commit-tree",
    )
}

/// The scanner over the commit `commit` of `bare` with the rules file `rules` ([`scanner_command`], the command line of both scans of
/// agentd), and the findings of its report, each of which must name one of `names`.
async fn run_scanner(
    gitleaks: &Path,
    cwd: &Path,
    rules: &Path,
    commit: &str,
    bare: &Path,
    names: &[&str],
) -> Result<Vec<AttachedFinding>, String> {
    let config = format!("--config={}", rules.display());
    let log_opts = format!("--log-opts={commit}");
    let cmd = scanner_command(gitleaks, cwd, &config, &log_opts, bare);
    let out = output_in_own_group(cmd, &["gitleaks"])
        .await
        .map_err(|e| match e {
            WsError::Git(text) => text.replacen("git gitleaks", "the scanner", 1),
            other => other.to_string(),
        })?;
    if !out.status.success() {
        return Err(format!(
            "the scanner {}: {}",
            exit_words(&out.status),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    report_findings(&String::from_utf8_lossy(&out.stdout), names)
}

/// The findings of the scanner's JSON report: `RuleID`, `File` and `StartLine` of each; nothing else in it is read (never `Secret` or
/// `Match`). A finding must name one of `names`, and its rule id must be plain ([`plain_rule`]); the findings come back sorted, each once.
pub fn report_findings(json: &str, names: &[&str]) -> Result<Vec<AttachedFinding>, String> {
    let json = json.trim();
    if json.is_empty() {
        return Ok(Vec::new());
    }
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("the scanner's report: {e}"))?;
    let list = v
        .as_array()
        .ok_or_else(|| "the scanner's report is not a list".to_string())?;
    let mut out = Vec::new();
    for f in list {
        let rule = f.get("RuleID").and_then(serde_json::Value::as_str);
        let file = f.get("File").and_then(serde_json::Value::as_str);
        let line = f.get("StartLine").and_then(serde_json::Value::as_u64);
        let (Some(rule), Some(file), Some(line)) = (rule, file, line) else {
            return Err(
                "a finding of the scanner's report has no rule, no file or no line".to_string(),
            );
        };
        if !plain_rule(rule) {
            return Err(
                "a finding of the scanner's report has a rule id that is not plain".to_string(),
            );
        }
        if !names.contains(&file) {
            return Err("a finding of the scanner's report names no attached file".to_string());
        }
        out.push(AttachedFinding {
            file: file.to_string(),
            line,
            rule: rule.to_string(),
        });
    }
    out.sort();
    out.dedup();
    Ok(out)
}

/// The most findings the sentence and the notice name; the rest are counted.
pub const MAX_LISTED: usize = 20;

/// The sentence that ends a run whose attached files hold findings: how many, how to start again with the override (the sentence reaches an
/// older client too, so it names `ham update`, which brings the option), then each file, line and rule, never the matched text. The list
/// comes last, so a summary that cuts a long sentence keeps the way out.
pub fn refusal(found: &[AttachedFinding]) -> String {
    format!(
        "the scan of the attached files found {} line(s) the delivery's secret scan would flag, so the run stopped before the coding agent \
         started; remove them, or start the run again the same way with --allow-attached-secrets (ham update brings the option) to go on \
         with them recorded: {}",
        found.len(),
        listed(found)
    )
}

/// The findings as `<file> line <n> (<rule>)`, joined by commas: at most [`MAX_LISTED`], then the count of the rest.
pub fn listed(found: &[AttachedFinding]) -> String {
    let mut words: Vec<String> = found
        .iter()
        .take(MAX_LISTED)
        .map(|f| format!("{} line {} ({})", f.file, f.line, f.rule))
        .collect();
    if found.len() > MAX_LISTED {
        words.push(format!("and {} more", found.len() - MAX_LISTED));
    }
    words.join(", ")
}
