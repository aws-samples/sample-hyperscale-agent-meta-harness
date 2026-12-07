//! `ham emptied <older copy> <newer copy> [--base <file>]`: two copies of a run's work that `ham pull` downloaded, compared on this
//! machine. It lists the files that are empty in the newer copy and were not empty in the older one, or were not in it at all: while a session's
//! storage refused writes, a command could create a file and not write its content, so such a file can be what the refusal left behind.
//!
//! A copy is a git bundle with one `refs/heads/snapshot`. A copy that holds only what the run changed names the commits it needs in its header
//! (`harness_protocol::bundle_header::needs`); those are in the repository the run started from, which `ham pull` writes beside the copy as
//! `<runId>-base.bundle`. `--base <file>` names that file when it is elsewhere. The flow:
//!
//! 1. Each header is read from the file's first bytes: the commit of the copy, and whether it needs the base.
//! 2. A private directory (mode 700) under the temp directory holds a bare repository. The base (once) and both copies are unbundled into it
//!    with git, run with the machine's git configuration shut out as `ham clone` does (`crate::clone::clear_git_env`).
//! 3. `git ls-tree -r -l` of each commit gives every path with its mode and size. A regular file of size 0 in the newer tree is listed
//!    when the older tree has no regular file there or one that is not empty.
//! 4. The directory is removed. The given files are only read; nothing is sent and no stage is asked.
//!
//! Paths in a tree are the worker's bytes: the text prints them through [`sanitize_line`].

use crate::output::Output;
use ham_core::sanitize::sanitize_line;
use harness_protocol::bundle_header::{HEADER_BYTES_MAX, bundle_head, needs};
use serde_json::json;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The exit code of a command that failed.
const ERROR: i32 = 1;

/// The note printed under a list: what a listed file can be, and where its earlier content is.
pub const EMPTIED_NOTE: &str = "A command may have left these files empty while the session's storage refused writes, or the run emptied them on purpose. The older copy holds what they held before.";
/// The first line when nothing is listed.
pub const NONE_EMPTIED: &str =
    "No file is empty in the newer copy that was not empty in the older one.";

/// One file that is empty in the newer copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmptiedFile {
    /// The path in the tree, as git gives it (lossy for a name that is not UTF-8).
    pub path: String,
    /// Its size in the older copy; `None` when the older copy has no regular file at that path.
    pub older_bytes: Option<u64>,
}

/// What a comparison found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    pub older_commit: String,
    pub newer_commit: String,
    /// In the order of git's tree listing.
    pub emptied: Vec<EmptiedFile>,
}

/// One copy as the user named it, with what its header says.
struct Copy {
    path: PathBuf,
    commit: String,
    needs_base: bool,
}

/// A file the user named must be a regular file.
fn check_file(path: &Path) -> Result<(), String> {
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() => Ok(()),
        Ok(_) => Err(format!("{} is not a file", path.display())),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn read_copy(path: &Path) -> Result<Copy, String> {
    check_file(path)?;
    let shown = path.display();
    let mut head = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(HEADER_BYTES_MAX).read_to_end(&mut head))
        .map_err(|e| format!("{shown}: {e}"))?;
    let not_a_copy = |e: harness_protocol::bundle_header::BundleError| {
        format!("{shown} is not a copy that ham pull downloaded ({e})")
    };
    let commit = bundle_head(&head).map_err(not_a_copy)?;
    let needs_base = !needs(&head).map_err(not_a_copy)?.is_empty();
    Ok(Copy {
        path: path.to_path_buf(),
        commit,
        needs_base,
    })
}

/// `<runId>-base.bundle` beside `copy`: the run id is the part of the copy's file name before its first `-`, as `ham pull` names its files.
pub fn base_beside(copy: &Path) -> Option<PathBuf> {
    let name = copy.file_name()?.to_str()?;
    let (run, _) = name.split_once('-')?;
    if run.is_empty() {
        return None;
    }
    Some(copy.with_file_name(format!("{run}-base.bundle")))
}

/// The base a copy needs: the file `--base` names, else the one beside it.
fn base_for(copy: &Copy, given: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(b) = given {
        check_file(b)?;
        return Ok(b.to_path_buf());
    }
    match base_beside(&copy.path) {
        Some(b) if b.is_file() => Ok(b),
        found => Err(format!(
            "{} holds what the run changed and needs the repository the run started from, which ham pull keeps beside it as {}; that file is not there. Pull the copy again, or name the file with --base <file>",
            copy.path.display(),
            found.map_or_else(
                || "<runId>-base.bundle".to_string(),
                |b| b.display().to_string()
            )
        )),
    }
}

/// The private directory of one comparison; removed when dropped.
struct Work {
    root: PathBuf,
    home: PathBuf,
    repo: PathBuf,
}

impl Work {
    fn create() -> Result<Self, String> {
        // nosemgrep: temp-dir -- the comparison never writes in the shared directory itself: it makes a private 0700 directory with a random name under it
        let root = std::env::temp_dir().join(format!("ham-emptied-{}", crate::start::new_nonce()));
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&root)
                .map_err(|e| format!("cannot create a directory in the temp directory: {e}"))?;
        }
        let w = Self {
            home: root.join("home"),
            repo: root.join("repo.git"),
            root,
        };
        std::fs::create_dir(&w.home).map_err(|e| format!("{}: {e}", w.home.display()))?;
        Ok(w)
    }

    /// One git command in the repository (in the root before it exists), with the machine's configuration shut out.
    fn git(&self, args: &[OsString], what: &str) -> Result<Vec<u8>, String> {
        let mut c = Command::new("git");
        crate::clone::clear_git_env(&mut c);
        let cwd = if self.repo.is_dir() {
            &self.repo
        } else {
            &self.root
        };
        c.args(["-c", "core.fsmonitor=false", "-c", "gc.auto=0"])
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C");
        let o = c.output().map_err(|e| {
            format!("git is not available ({e}), and ham emptied needs it to read the copies")
        })?;
        if o.status.success() {
            return Ok(o.stdout);
        }
        let err = String::from_utf8_lossy(&o.stderr);
        let first = err
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("no message");
        Err(format!("{what}: {}", sanitize_line(first)))
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// One entry of `git ls-tree -r -l -z`: whether it is a regular file, and its size (`None` for an entry with no size, a submodule).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    regular: bool,
    size: Option<u64>,
}

/// Reads `<mode> <type> <id> <size>\t<path>\0` records.
fn parse_tree(out: &[u8]) -> Result<BTreeMap<Vec<u8>, Entry>, String> {
    let mut m = BTreeMap::new();
    for rec in out.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let tab = rec
            .iter()
            .position(|b| *b == b'\t')
            .ok_or("git ls-tree printed a line without a path")?;
        let meta = String::from_utf8_lossy(&rec[..tab]);
        let mut f = meta.split_whitespace();
        let mode = f.next().unwrap_or_default();
        let size = f.nth(2).and_then(|s| s.parse::<u64>().ok());
        m.insert(
            rec[tab + 1..].to_vec(),
            Entry {
                regular: matches!(mode, "100644" | "100755"),
                size,
            },
        );
    }
    Ok(m)
}

/// The paths that are empty regular files in `newer` and are no empty regular file in `older`, with their size in `older`.
fn emptied_between(
    older: &BTreeMap<Vec<u8>, Entry>,
    newer: &BTreeMap<Vec<u8>, Entry>,
) -> Vec<EmptiedFile> {
    newer
        .iter()
        .filter(|(_, e)| e.regular && e.size == Some(0))
        .filter_map(|(path, _)| {
            let older_bytes = older.get(path).filter(|e| e.regular).and_then(|e| e.size);
            (older_bytes != Some(0)).then(|| EmptiedFile {
                path: String::from_utf8_lossy(path).into_owned(),
                older_bytes,
            })
        })
        .collect()
}

/// `path` made absolute against the working directory: git reads the files from inside the temporary repository, where a relative path
/// names nothing.
fn absolute(path: &Path) -> Result<PathBuf, String> {
    std::path::absolute(path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Compares the two copies: see the module text.
pub fn compare(older: &Path, newer: &Path, base: Option<&Path>) -> Result<Comparison, String> {
    let base = base.map(absolute).transpose()?;
    let base = base.as_deref();
    let copies = [read_copy(&absolute(older)?)?, read_copy(&absolute(newer)?)?];
    let mut bases: Vec<PathBuf> = Vec::new();
    for c in copies.iter().filter(|c| c.needs_base) {
        let b = base_for(c, base)?;
        if !bases.contains(&b) {
            bases.push(b);
        }
    }
    let work = Work::create()?;
    let os = |v: &[&str]| v.iter().map(OsString::from).collect::<Vec<_>>();
    work.git(&os(&["init", "-q", "--bare", "repo.git"]), "git init")?;
    for b in &bases {
        let mut args = os(&["bundle", "unbundle"]);
        args.push(b.into());
        work.git(
            &args,
            &format!("{} cannot be read as a repository", b.display()),
        )?;
    }
    for c in &copies {
        let mut args = os(&["bundle", "unbundle"]);
        args.push(c.path.clone().into());
        work.git(&args, &format!("{} cannot be read", c.path.display()))?;
    }
    let tree = |commit: &str| -> Result<BTreeMap<Vec<u8>, Entry>, String> {
        let mut args = os(&["ls-tree", "-r", "-l", "-z", "--full-tree"]);
        args.push(commit.into());
        parse_tree(&work.git(&args, "git ls-tree")?)
    };
    let (old_tree, new_tree) = (tree(&copies[0].commit)?, tree(&copies[1].commit)?);
    let emptied = emptied_between(&old_tree, &new_tree);
    let [o, n] = copies;
    Ok(Comparison {
        older_commit: o.commit,
        newer_commit: n.commit,
        emptied,
    })
}

/// The text of a comparison.
pub fn text(older: &str, newer: &str, c: &Comparison) -> String {
    let mut s = match c.emptied.len() {
        0 => NONE_EMPTIED.to_string(),
        1 => "1 file is empty in the newer copy and was not in the older one:".to_string(),
        n => format!("{n} files are empty in the newer copy and were not in the older one:"),
    };
    s.push('\n');
    for f in &c.emptied {
        let was = match f.older_bytes {
            Some(1) => "1 byte in the older copy".to_string(),
            Some(b) => format!("{b} bytes in the older copy"),
            None => "not in the older copy".to_string(),
        };
        s.push_str(&format!("  {} ({was})\n", sanitize_line(&f.path)));
    }
    let short = |c: &str| c.chars().take(12).collect::<String>();
    s.push_str(&format!(
        "Older     {} (commit {})\nNewer     {} (commit {})",
        sanitize_line(older),
        short(&c.older_commit),
        sanitize_line(newer),
        short(&c.newer_commit)
    ));
    if !c.emptied.is_empty() {
        s.push_str(&format!("\nNote      {EMPTIED_NOTE}"));
    }
    s
}

/// `ham emptied`: 0 with the list (empty or not), 1 when a copy cannot be read.
pub fn run(older: &str, newer: &str, base: Option<&str>, json: bool, out: &Output) -> i32 {
    let c = match compare(Path::new(older), Path::new(newer), base.map(Path::new)) {
        Ok(c) => c,
        Err(e) => {
            out.err_line(format!("ham: {}", sanitize_line(&e)));
            return ERROR;
        }
    };
    if json {
        let files: Vec<_> = c
            .emptied
            .iter()
            .map(|f| json!({"path": f.path, "olderBytes": f.older_bytes}))
            .collect();
        out.out_line(
            json!({"older": older, "newer": newer, "olderCommit": c.older_commit,
            "newerCommit": c.newer_commit, "emptied": files}),
        );
    } else {
        out.out_line(text(older, newer, &c));
    }
    0
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::Work;

    /// The private directory is named with random bytes (no process id, no clock), has mode 700 and is gone when the comparison ends.
    #[test]
    fn the_private_directory_has_a_random_name_mode_700_and_is_removed() {
        use std::os::unix::fs::PermissionsExt;
        let (a, b) = (Work::create().unwrap(), Work::create().unwrap());
        let name = |w: &Work| w.root.file_name().unwrap().to_string_lossy().into_owned();
        for w in [&a, &b] {
            let n = name(w);
            let tail = n
                .strip_prefix("ham-emptied-")
                .unwrap_or_else(|| panic!("{n}"));
            assert!(
                tail.len() == 32 && tail.bytes().all(|c| c.is_ascii_hexdigit()),
                "the name is not 16 random bytes in hex: {n}"
            );
            let mode = std::fs::metadata(&w.root).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{n}");
        }
        assert_ne!(name(&a), name(&b));
        let root = a.root.clone();
        drop(a);
        assert!(!root.exists(), "{}", root.display());
    }
}
