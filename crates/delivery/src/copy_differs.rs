//! What a delivered copy of the work tree holds beyond the engine's last commit.
//!
//! A run whose session was lost delivers the last copy the worker saved of the work tree (`PackageRequest.direct.headSource` is
//! `snapshot`). A copy is one commit that the worker made on top of the engine's `HEAD`, with the subject `harness: snapshot <n>`
//! (agentd, `direct/snapshot.rs`): it holds every file as it stood at that moment, also a file in the middle of an edit. The packager
//! has the repository of the delivered head, so it reads which files of the copy differ from the engine's last commit and says so in
//! EVIDENCE.md ([`CopyDiffers::lines`]) and in its answer ([`CopyDiffers::answer`]), from which `run-session` makes one sentence of the
//! run card.
//!
//! The engine's last commit is found from the head down the first parents: the first commit that is no copy of the work tree
//! ([`is_copy`]). A later session restores a copy and works on top of it, so more than one copy can lie between the head and that
//! commit. When the commit is one the run started from (the staged base, or a commit the harness made at the run's start) the engine
//! made no commit, and the text says that. A head that does not stand on the staged base (the engine moved its `HEAD` below it, or
//! rewrote it) has no commit that can be called the engine's or the run's start, and the comparison is not made.
//!
//! This is an aid to the reader and changes no delivery: the copy is packaged as it is, and a comparison that cannot be made
//! ([`CopyDiffers::Unknown`]) is said in one sentence (and the paragraph below) and never fails the package.
//!
//! Issue 1345: the section ends, in every state, with what a copy leaves out under the worker's rules (untracked install and build
//! output in the folders it lists in the checkout's local exclude list), and with how many of the files that differ lie in those folders.

use crate::error::DeliveryError;
use crate::git::{Change, Git};
use harness_protocol::direct::{MAX_DIRECT_DETAIL_CHARS, MAX_RULE_FILES, MAX_SLICES, shown_path};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The member of the packager's answer that holds a [`CopyAnswer`]. It stands beside the members of the `delivery.ready` payload and is
/// no member of that payload: `run-session` reads it from the answer and writes no event with it.
pub const COPY_DIFFERS_MEMBER: &str = "copyDiffers";

/// The heading of the section in EVIDENCE.md.
pub const HEADING: &str = "## The delivered copy";

/// [`CopyAnswer::state`]: the copy was compared with a commit.
pub const STATE_DONE: &str = "done";
/// [`CopyAnswer::state`]: the comparison could not be made.
pub const STATE_UNKNOWN: &str = "unknown";

/// The subjects of the commits the worker makes at the start of a run, whole: the empty commit of a repository without one
/// (`harness: base`, agentd `workspace.rs`), the DOX starter (`direct/dox.rs`) and the removal of an earlier request's records
/// (`direct/earlier_records.rs`). `tests/b1035_copy_subjects.rs` holds these words to those files. Any other subject that is no copy's
/// is the engine's, also one that begins with the word harness.
pub const START_SUBJECTS: [&str; 3] = [
    "harness: base",
    "harness: DOX starter",
    "harness: earlier request's records removed from the work tree",
];

/// Whether `subject`, as `Git::first_parents` reads it (cut to [`SUBJECT_CHARS`] columns, a cut one ending with two dots), is the
/// subject of one of [`START_SUBJECTS`].
pub fn is_start(subject: &str) -> bool {
    START_SUBJECTS.iter().any(|whole| {
        if whole.len() > SUBJECT_CHARS {
            // git keeps the first columns of a longer subject and ends it with two dots; the words here are ASCII.
            subject.strip_suffix("..") == whole.get(..SUBJECT_CHARS - 2)
        } else {
            subject == *whole
        }
    })
}

/// The subjects of the commits that are copies of the work tree, each followed by a number: a copy the worker saved while the engine
/// worked or when it had stopped (`harness: snapshot <n>`), the files the service read back from a stopped session's storage
/// (`harness: read back <session>`), and what the engine left in the tree at the end of a session (`harness: turn <n>`). The worker
/// writes them (agentd `direct/snapshot.rs` and `workspace.rs`; `tests/b1035_copy_differs.rs` holds these words to those files).
pub const COPY_SUBJECTS: [&str; 3] = [
    "harness: snapshot ",
    "harness: read back ",
    "harness: turn ",
];

/// The most characters of a subject that are read: the longest subject a copy can have (its words and the ten digits of the largest
/// number). git cuts a longer subject and marks the cut, so a longer subject never reads as a copy's, and the read stays small whatever
/// an engine wrote into a subject.
pub(crate) const SUBJECT_CHARS: usize = {
    let mut longest = 0;
    let mut i = 0;
    while i < COPY_SUBJECTS.len() {
        if COPY_SUBJECTS[i].len() > longest {
            longest = COPY_SUBJECTS[i].len();
        }
        i += 1;
    }
    // The digits of `u32::MAX`.
    longest + 10
};

/// The most commits read from the head down. A run has at most [`MAX_SLICES`] sessions, and a session leaves at most two copies on the
/// chain (what the engine left at its end, and the copy saved from that); the commit below them is the one that is looked for.
pub(crate) const MOST_COMMITS: usize = 2 * MAX_SLICES as usize + 1;

/// The most files the section of EVIDENCE.md names: the most names the file's own list of files holds, its Rules row
/// (`harness_protocol::direct::MAX_RULE_FILES`). The count is exact whatever this is.
pub const MOST_NAMES_IN_EVIDENCE: usize = MAX_RULE_FILES;

/// Whether `subject` is the subject of a copy of the work tree: one of [`COPY_SUBJECTS`] and a number, and nothing else.
pub fn is_copy(subject: &str) -> bool {
    COPY_SUBJECTS.iter().any(|words| {
        subject.strip_prefix(words).is_some_and(|n| {
            !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && n.parse::<u32>().is_ok()
        })
    })
}

/// What the delivered copy holds beyond the engine's last commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CopyDiffers {
    /// The copy was compared with `commit`.
    Done {
        /// The commit the copy is compared with.
        commit: String,
        /// `true`: `commit` is the engine's last commit. `false`: the engine made no commit, and `commit` is the one the run started from.
        engine_commit: bool,
        /// The files of the copy that differ from `commit`, in the order git names them, which is path order (`git diff-tree
        /// --no-renames`: a rename is one file removed and one added).
        changes: Vec<Change>,
    },
    /// The comparison could not be made: the chain of commits or the changes could not be read, the copy has no commit below it, or
    /// the head does not stand on the staged base.
    Unknown,
}

/// The member [`COPY_DIFFERS_MEMBER`] of the packager's answer. A reader ignores members it does not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyAnswer {
    /// [`STATE_DONE`] or [`STATE_UNKNOWN`].
    pub state: String,
    /// The commit the copy was compared with; absent for `unknown`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// Whether `commit` is the engine's last commit (`false`: the engine made no commit, and it is the commit the run started from).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub engine_commit: Option<bool>,
    /// How many files of the copy differ from `commit`: every one, whatever `names` holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    /// The first of those files in path order, each as it is shown (`harness_protocol::direct::shown_path`), as many as a run card's
    /// detail could hold: their characters, with two for each joiner, stay inside `MAX_DIRECT_DETAIL_CHARS`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
}

/// The word EVIDENCE.md puts behind a name.
fn kind(status: char) -> &'static str {
    match status {
        'A' => "added",
        'D' => "removed",
        _ => "changed",
    }
}

impl CopyDiffers {
    /// The copy at `head` compared with the engine's last commit, or with the commit the run started from (`base` is the staged base)
    /// when the engine made none. A read of git that fails is logged for run `run_id` and gives [`CopyDiffers::Unknown`].
    pub async fn read(
        git: &Git,
        repo: &Path,
        run_id: &str,
        head: &str,
        base: Option<&str>,
    ) -> Self {
        match compare(git, repo, head, base).await {
            Ok(Some(done)) => done,
            Ok(None) => {
                eprintln!(
                    "packager: run {run_id}: the delivered copy has no commit below it that is the engine's last or the run's start, so EVIDENCE.md names no file that differs"
                );
                CopyDiffers::Unknown
            }
            Err(e) => {
                eprintln!(
                    "packager: run {run_id}: the delivered copy was not compared with the engine's last commit, so EVIDENCE.md names no file that differs: {e}"
                );
                CopyDiffers::Unknown
            }
        }
    }

    /// The lines of the section of EVIDENCE.md under [`HEADING`]: one paragraph, then the files one on a line with what became of each,
    /// at most [`MOST_NAMES_IN_EVIDENCE`], and behind them how many more there are. `engine` is the display name of the run's engine.
    /// The section ends with [`left_out`]: what every copy leaves out (issue 1345).
    pub fn lines(&self, engine: &str) -> Vec<String> {
        let mut lines = self.compared(engine);
        lines.push(String::new());
        let in_folders = match self {
            CopyDiffers::Unknown => None,
            CopyDiffers::Done { changes, .. } => Some((
                changes.iter().filter(|c| in_left_out(&c.path)).count(),
                changes.len(),
            )),
        };
        lines.push(left_out(in_folders));
        lines
    }

    /// The lines of [`Self::lines`] that say what the comparison found.
    fn compared(&self, engine: &str) -> Vec<String> {
        const SAVED: &str = "The delivered work is a copy of the work tree that the harness saved.";
        let (commit, engine_commit, changes) = match self {
            CopyDiffers::Unknown => {
                return vec![format!(
                    "{SAVED} Which of its files differ from {engine}'s last commit could not be read."
                )];
            }
            CopyDiffers::Done {
                commit,
                engine_commit,
                changes,
            } => (short(commit), *engine_commit, changes),
        };
        let n = changes.len();
        let (files, differ, them, one) = if n == 1 {
            ("file", "differs", "it", "it")
        } else {
            ("files", "differ", "them", "one of them")
        };
        let intro = match (engine_commit, n) {
            (true, 0) => {
                format!("{SAVED} It equals {engine}'s last commit `{commit}`: no file differs.")
            }
            (false, 0) => format!(
                "{SAVED} {engine} made no commit in this run, and the copy equals the commit the run started from, `{commit}`: no file differs."
            ),
            (true, _) => format!(
                "{SAVED} {n} {files} of it {differ} from {engine}'s last commit `{commit}`. {engine} had not committed {them} when the copy was saved, so {one} may be half done:"
            ),
            (false, _) => format!(
                "{SAVED} {engine} made no commit in this run. {n} {files} of the copy {differ} from the commit the run started from, `{commit}`, so {one} may be half done:"
            ),
        };
        let mut lines = vec![intro];
        if n > 0 {
            lines.push(String::new());
            lines.extend(
                changes
                    .iter()
                    .take(MOST_NAMES_IN_EVIDENCE)
                    .map(|c| format!("- {} ({})", shown_path(&c.path), kind(c.status))),
            );
            if n > MOST_NAMES_IN_EVIDENCE {
                lines.push(format!("- and {} more", n - MOST_NAMES_IN_EVIDENCE));
            }
        }
        lines
    }

    /// The member of the packager's answer.
    pub fn answer(&self) -> CopyAnswer {
        match self {
            CopyDiffers::Unknown => CopyAnswer {
                state: STATE_UNKNOWN.into(),
                commit: None,
                engine_commit: None,
                count: None,
                names: Vec::new(),
            },
            CopyDiffers::Done {
                commit,
                engine_commit,
                changes,
            } => {
                // The names a card could hold at the most: the limit of its whole detail (`MAX_DIRECT_DETAIL_CHARS`), with two
                // characters for the joiner behind each. The answer rides in the state of the run machine, so it stays this small.
                let mut used = 0usize;
                let names = changes
                    .iter()
                    .map(|c| shown_path(&c.path))
                    .take_while(|name| {
                        used += name.chars().count() + 2;
                        used <= MAX_DIRECT_DETAIL_CHARS
                    })
                    .collect();
                CopyAnswer {
                    state: STATE_DONE.into(),
                    commit: Some(commit.clone()),
                    engine_commit: Some(*engine_commit),
                    count: Some(changes.len() as u64),
                    names,
                }
            }
        }
    }
}

/// The first seven characters of a commit id, as the zip's name has them.
fn short(commit: &str) -> &str {
    &commit[..7.min(commit.len())]
}

/// Issue 1345: whether `path` lies in a folder that the worker lists in the checkout's local exclude list (agentd `workspace.rs`:
/// `node_modules/` and `target/` in any folder, `/build/` at the top). Such a file differs only when a commit tracks it or the
/// repository's own `.gitignore` keeps its folder. A file whose own name is one of these words is no folder and is not counted.
fn in_left_out(path: &str) -> bool {
    path.starts_with("build/")
        || path.rsplit_once('/').is_some_and(|(folders, _)| {
            folders
                .split('/')
                .any(|f| f == "node_modules" || f == "target")
        })
}

/// Issue 1345: the last paragraph of the section, in every state: what a copy leaves out under the worker's rules, how a project keeps
/// such a folder, and that a downloaded copy needs its packages again. `in_folders` is `(k, n)`, `k` of the `n` files that differ lying
/// in those folders ([`in_left_out`]); `None` when the comparison could not be made. With `k` at least 1 it says the count.
fn left_out(in_folders: Option<(usize, usize)>) -> String {
    const LEFT_OUT: &str = "Like the end commit, the copy leaves out untracked files that an ignore rule matches: the harness lists `node_modules/` in any folder, `build/` at the top of the repository when the commit the session started on had no file there, and `target/` unless `run.exclude_target_dir` is `false`, in the repository's local exclude list.";
    const PACKAGES: &str = "So a copy, the one that `ham pull <runId> --snapshot` downloads included, lacks the installed packages that these rules leave out: install them again.";
    let kept = match in_folders {
        Some((k, n)) if k > 0 => {
            let count = match (k == n, n) {
                (true, 1) => "The 1 file that differs is".to_string(),
                (true, _) => format!("All {n} files that differ are"),
                (false, _) => {
                    format!("{k} of the {n} files that differ {}", if k == 1 { "is" } else { "are" })
                }
            };
            format!(
                "{count} in those folders: a file a commit tracks there stays in the copy, as does a folder that a `.gitignore` line `!node_modules/` or `!/build/` keeps."
            )
        }
        _ => "A file a commit tracks stays in the copy, and a `.gitignore` line `!node_modules/` or `!/build/` keeps such a folder.".to_string(),
    };
    format!("{LEFT_OUT} {kept} {PACKAGES}")
}

/// The comparison; `None` when no commit below the copies is found within [`MOST_COMMITS`], and when the commit that is found cannot
/// be called the engine's because the head does not stand on the staged base.
async fn compare(
    git: &Git,
    repo: &Path,
    head: &str,
    base: Option<&str>,
) -> Result<Option<CopyDiffers>, DeliveryError> {
    let chain = git
        .first_parents(repo, head, MOST_COMMITS, SUBJECT_CHARS)
        .await?;
    let mut found: Option<(String, bool)> = None;
    for (commit, subject) in chain {
        // The staged base is where the run started, whatever its subject is (a follow-up can start from a copy an earlier run delivered).
        if base == Some(commit.as_str()) {
            found = Some((commit, false));
            break;
        }
        if is_copy(&subject) {
            continue;
        }
        // A commit with one of the worker's start subjects is one it made at the run's start; any other is the engine's.
        let started_from = is_start(&subject);
        // Any other commit is the engine's when the run's history stands on the staged base: the base is then below this commit,
        // because it was not met on the way down. A head that does not hold the base (the engine moved its `HEAD` below the base, or
        // rewrote it) gives no such answer, and nothing is compared.
        if !started_from
            && let Some(b) = base
            && !git.is_ancestor(repo, b, head).await?
        {
            return Ok(None);
        }
        found = Some((commit, !started_from));
        break;
    }
    let Some((commit, engine_commit)) = found else {
        return Ok(None);
    };
    let changes = git.diff_tree(repo, &commit, head).await?;
    Ok(Some(CopyDiffers::Done {
        commit,
        engine_commit,
        changes,
    }))
}
