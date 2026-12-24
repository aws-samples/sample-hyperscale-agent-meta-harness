//! The progress fingerprint of the goal loop: a hash of the work tree that ignores what is not the work. The supervisor
//! compares it between rounds: a round that changed no file is a round that made no progress. The goal card, the run log and the other
//! records of the lifecycle pack live in `.ham/lifecycle/` and change every round, so they are left out;
//! so are the paths agentd moved aside at launch (the end sequence drops what the engine writes there).
//!
//! It is made in a private repository of agentd's (`<agent data>/goal.git`, the engine's objects as an alternate, its own index), never in
//! the engine's repository, as the nudge's change test and the snapshot do.

use crate::direct::records::{EARLIER_BASE, Records};
use crate::direct::snapshot::{ScratchRepo, TidyMarks, read_regular_nofollow};
use crate::workspace::git_with_env;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// The folder of the lifecycle pack's records when no `.ham/records` names another.
pub const LIFECYCLE_DIR: &str = ".ham/lifecycle";
/// The folder the records had. A rules file the user edited keeps the old paths, and the log it writes there changes every round.
pub const LEGACY_LIFECYCLE_DIR: &str = "docs/lifecycle";
/// The most entries [`TreeFp::records_changed_since`] reads; past them it answers no.
pub const RECORD_ENTRIES_MAX: usize = 10_000;

/// A fingerprint that takes longer than this is no fingerprint.
pub const FINGERPRINT_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub struct TreeFp {
    git_dir: PathBuf,
    repo: PathBuf,
    excludes: Vec<String>,
    /// The folders of the lifecycle records this fingerprint leaves out, as paths in the repository (issue 1139); not the paths agentd moved aside.
    records: Vec<String>,
    lock: tokio::sync::Mutex<()>,
    /// The private repository itself, for its clean-up ([`ScratchRepo::tidy_logged`]).
    scratch: ScratchRepo,
}

/// A folder left out as a plain path in the repository (`dir/**` is the directory), or `None` for one with pattern characters.
fn plain_dir(path: &str) -> Option<String> {
    let p = path.strip_suffix("/**").unwrap_or(path).trim_matches('/');
    let plain = !p.is_empty()
        && !p.split('/').any(|c| c == ".." || c == ".")
        && !p.contains(['*', '?', '[', ']', '\\', ':']);
    plain.then(|| p.to_string())
}

/// The pathspecs that leave out the path `path` and what is under it; none for a path with pattern characters. Issue 1439: they are written as
/// patterns (one character in brackets). `git add` asks the ignore rules about every pathspec without a pattern, an excluded one too, and fails
/// when a rule matches it, so a repository that ignores `.ham/` had no fingerprint and each of its rounds counted as a change. A path with no
/// ASCII letter, digit, `.`, `_` or `-` stays plain.
fn exclude_specs(path: &str) -> Vec<String> {
    let Some(p) = plain_dir(path) else {
        return Vec::new();
    };
    let one = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    match p.find(one) {
        Some(i) => {
            let pattern = format!("{}[{}]{}", &p[..i], &p[i..=i], &p[i + 1..]);
            vec![
                format!(":(exclude){pattern}"),
                format!(":(exclude){pattern}/*"),
            ]
        }
        None => vec![format!(":(exclude){p}")],
    }
}

impl TreeFp {
    /// Makes the private repository for the work tree at `repo`; `hidden` are the paths agentd moves aside.
    pub async fn open(agent_data: &Path, repo: &Path, hidden: &[String]) -> Result<Self, String> {
        let git_dir = agent_data.join("goal.git");
        // The settings of a private repository of a working session (`ScratchRepo::tune`).
        let scratch = ScratchRepo::open(git_dir.clone(), repo)
            .await?
            .tuned()
            .await;
        // The records of the earlier folder do not count either (COMPAT-CAH-DATA): a repository that keeps them there is worked in that folder.
        let earlier = format!("{EARLIER_BASE}/lifecycle");
        let records = [LIFECYCLE_DIR, earlier.as_str(), LEGACY_LIFECYCLE_DIR]
            .into_iter()
            .filter_map(plain_dir)
            .collect();
        let excludes = [LIFECYCLE_DIR, earlier.as_str(), LEGACY_LIFECYCLE_DIR]
            .into_iter()
            .chain(hidden.iter().map(String::as_str))
            .flat_map(exclude_specs)
            .collect();
        Ok(Self {
            git_dir,
            repo: repo.to_path_buf(),
            excludes,
            records,
            lock: tokio::sync::Mutex::new(()),
            scratch,
        })
    }

    /// Other marks for the clean-up of the private repository than those of a run (`snapshot::TidyMarks::RUN`); tests.
    #[must_use]
    pub fn with_tidy_marks(mut self, marks: TidyMarks) -> Self {
        self.scratch.set_tidy_marks(marks);
        self
    }

    /// Another limit for the clean-up of the private repository than `snapshot::TIDY_LIMIT`; tests.
    #[must_use]
    pub fn with_tidy_limit(mut self, limit: Duration) -> Self {
        self.scratch.set_tidy_limit(limit);
        self
    }

    /// The folders of the lifecycle records: those of this fingerprint and the one `.ham/records` names now.
    fn record_dirs(&self) -> Vec<PathBuf> {
        let named = Records::read(&self.repo).progress_excludes();
        self.records
            .iter()
            .cloned()
            .chain(named.iter().filter_map(|p| plain_dir(p)))
            .map(|p| self.repo.join(p))
            .collect()
    }

    /// Issue 1439: the lines of the lifecycle records as they are now ([`super::news::record_lines`]): the fingerprint leaves these folders
    /// out, so a round that only wrote there is told by them.
    pub fn record_lines(&self) -> Vec<u64> {
        super::news::record_lines(&self.repo, self.record_dirs())
    }

    /// Issue 1139: whether a regular file in the folders of the lifecycle records (those of this fingerprint and the one `.ham/records`
    /// names now) was written at `since` or later, by its modification time. A link is never followed, and past [`RECORD_ENTRIES_MAX`]
    /// entries the answer is no. A removed file leaves no time, so a removal alone is not seen.
    pub fn records_changed_since(&self, since: SystemTime) -> bool {
        let mut stack = self.record_dirs();
        let mut read = 0usize;
        while let Some(path) = stack.pop() {
            read += 1;
            if read > RECORD_ENTRIES_MAX {
                return false;
            }
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                if let Ok(entries) = std::fs::read_dir(&path) {
                    stack.extend(entries.flatten().map(|e| e.path()));
                }
            } else if meta.is_file() && meta.modified().is_ok_and(|t| t >= since) {
                return true;
            }
        }
        false
    }

    /// The tree id of the work tree as it is now, less the excluded paths; `None` when it could not be made.
    pub async fn fingerprint(&self) -> Option<String> {
        self.fingerprint_since(None).await.map(|(made, _)| made)
    }

    /// Issue 1110 (protocol 1.75.0): [`Self::fingerprint`], and how many paths of the work differ between `earlier` (a fingerprint made
    /// before) and this one: the files added, changed and removed, the same paths left out. The count is made under the lock and before the
    /// clean-up, which can remove an earlier tree; it is `None` without an earlier fingerprint, for one the private repository no longer
    /// holds, and when the count takes longer than [`FINGERPRINT_TIMEOUT`].
    pub async fn fingerprint_since(&self, earlier: Option<&str>) -> Option<(String, Option<u32>)> {
        let _one_at_a_time = self.lock.lock().await;
        let made = tokio::time::timeout(FINGERPRINT_TIMEOUT, self.make())
            .await
            .ok()?
            .ok()?;
        let count = match earlier {
            Some(e) => tokio::time::timeout(FINGERPRINT_TIMEOUT, self.count_between(e, &made))
                .await
                .ok()
                .flatten(),
            None => None,
        };
        // Each fingerprint of a changed tree leaves the new versions of the changed files in this repository, and nothing removed
        // them: a run that rewrites a large file between its rounds filled the worker's disk that way. The clean-up runs when the
        // repository has grown by a mark, under the lock that serializes the fingerprints, so no prune runs beside a `git add`. It
        // runs here, once the fingerprint is made and outside the time a fingerprint has: inside it, a clean-up that ran long turned
        // a fingerprint that was made into none and was ended in the middle. It has a limit of its own (`snapshot::TIDY_LIMIT`),
        // changes no fingerprint, and one that fails or is given up is logged once and fails nothing.
        self.scratch.tidy_logged().await;
        Some((made, count))
    }

    /// The paths that differ between two trees of the private repository; `None` when either is not there.
    async fn count_between(&self, earlier: &str, now: &str) -> Option<u32> {
        if earlier == now {
            return Some(0);
        }
        let envs: [(&str, &Path); 1] = [("GIT_DIR", &self.git_dir)];
        let names = git_with_env(
            &self.repo,
            &[
                "diff-tree",
                "-r",
                "--no-renames",
                "--name-only",
                "-z",
                earlier,
                now,
            ],
            &envs,
        )
        .await
        .ok()?;
        let n = names.split('\0').filter(|p| !p.is_empty()).count();
        Some(u32::try_from(n).unwrap_or(u32::MAX))
    }

    async fn make(&self) -> Result<String, String> {
        let index = self.git_dir.join("index");
        std::fs::create_dir_all(self.git_dir.join("info"))
            .map_err(|e| format!("goal tree: {e}"))?;
        // The repository's ignore rules as they are now, read as a regular file or not at all.
        let exclude =
            read_regular_nofollow(&self.repo.join(".git/info/exclude")).unwrap_or_default();
        std::fs::write(self.git_dir.join("info/exclude"), exclude)
            .map_err(|e| format!("goal tree: {e}"))?;
        let envs: [(&str, &Path); 3] = [
            ("GIT_DIR", &self.git_dir),
            ("GIT_WORK_TREE", &self.repo),
            ("GIT_INDEX_FILE", &index),
        ];
        // The folder the repository names for the records is read each time: the file may be written during the run.
        let moved: Vec<String> = Records::read(&self.repo)
            .progress_excludes()
            .iter()
            .flat_map(|p| exclude_specs(p))
            .collect();
        let mut add = vec!["add", "-A", "--", "."];
        add.extend(self.excludes.iter().map(String::as_str));
        add.extend(moved.iter().map(String::as_str));
        git_with_env(&self.repo, &add, &envs)
            .await
            .map_err(|e| format!("goal tree: {e}"))?;
        git_with_env(&self.repo, &["write-tree"], &envs)
            .await
            .map_err(|e| format!("goal tree: {e}"))
    }
}
