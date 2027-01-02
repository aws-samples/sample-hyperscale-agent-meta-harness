//! The copies of the work. While the prompt runs agentd saves the tree when it changed: every
//! `snapshot_every_s` seconds and after a tool call ([`Cadence`]), so that a microVM that dies still delivers the work so far. When the
//! engine has stopped it saves the end state once more ([`Snapshotter::final_copy`]), before anything can refuse a delivery.
//!
//! No look of the copy task is waited for without a limit. A session that was stopped from outside lived on for a minute and stored
//! no copy, because one look never returned and the task waited for it. Every git call of a look and every file call it makes on the work
//! tree ends when the look is given up ([`GiveUp`], [`ScratchRepo::on_tree`]); the copy task asks whether the file system of the work
//! tree answers before a look and while its git works ([`TreeAlive`]), and gives the look up when it does not; the git work of a look has a
//! limit that follows the last stored copy ([`git_limit`]); storing a copy has its own limit ([`store_limit`]); and the time a copy names
//! is from before its tree was read ([`cut_unix`]).
//!
//! The snapshot never touches the engine's repository: no index, no HEAD, no ref and no object file is written there (a
//! root-owned object directory would stop the engine's own `git commit`). It lives in a bare repository of its own,
//! `<agent_data>/snapshot.git` (root, mode 0700), whose `objects/info/alternates` names the repository's object store
//! ([`ScratchRepo`]). Each snapshot is `git add -A` into that repository's own index (seeded with the base tree, so a file
//! tracked at the base that an ignore rule now matches is not read as a deletion), `write-tree`, `commit-tree` on top of the
//! repository's HEAD, `update-ref refs/heads/snapshot` and a bundle of that ref. The tree is compared with the last
//! snapshot's,
//! so an idle session makes none. The copies are numbered within the run: a later session goes on counting ([`Snapshotter::count_from`]).
//! When the engine removed or replaced `.git`, its HEAD is not read and
//! neither its commits nor the base can be read through the alternate: the copy is then a commit with no parent of the tree hashed into a
//! new index ([`ScratchRepo::whole_tree`]), which holds the whole tree itself.
//!
//! The repository keeps what its last copy needs and a bounded rest ([`ScratchRepo::tidy`]): before the look that follows one that
//! hashed a changed tree, and before the copy of the end, `git prune` removes the commits of earlier copies and the versions of files that
//! changed again, once they amount to a mark,
//! and no reflog keeps them. Without it a file rewritten before
//! every copy left one version per copy on the worker's disk.
//!
//! agentd reads engine-controlled files here as root: the repository's `info/exclude` is opened without following a link and
//! without blocking, and only when it is a regular file of at most 1 MiB.

use crate::BoxFuture;
use crate::direct::classify::scrub_detail;
use crate::direct::input::{ChangedFiles, DigestSources, TreeSource, head_bytes};
use crate::logging::LogSink;
use crate::s3::FileDigest;
use crate::time::now_unix;
use crate::workspace::{
    GitEnd, GitInput, WsError, git_bytes_with_env, git_dir_problem, git_fed_until, git_with_env,
    git_with_env_outside, git_with_env_until, git_with_env_until_input,
};
use rustix::fs::{FileType, Mode, OFlags, fstat, open};
use std::ffi::OsStr;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The most bytes read from an engine-controlled file.
const MAX_CONTROLLED_FILE: u64 = 1 << 20;

/// The index of a copy that holds the whole tree ([`ScratchRepo::whole_tree`]), made new for each such copy.
const WHOLE_INDEX: &str = "index-whole";

/// The line that leads the settings of a private repository in its own `config` ([`ScratchRepo::tune`]): a repository that
/// holds it has its settings.
const TUNE_MARK: &str = "# agentd: the settings of a private repository of a working session";
/// The settings of a private repository of a working session ([`ScratchRepo::tune`]).
const TUNE_BLOCK: &str =
    "[pack]\n\tthreads = 1\n\twindow = 0\n[gc]\n\tauto = 0\n[core]\n\tuntrackedCache = false\n";

/// The first reading of the tree in a session, made before the engine starts ([`Snapshotter::new_primed`]), is given up after
/// this long. The session starts later by the time the reading takes, so a tree that cannot be read in a minute is read by the first
/// look instead, as before.
pub const PRIME_LIMIT: Duration = Duration::from_secs(60);

/// The clean-up of a private repository runs once the repository has grown by this many KiB of loose objects, or of packs,
/// since the last clean-up: 64 MiB ([`tidy_needed`]).
pub const TIDY_AFTER_KIB: u64 = 65_536;
/// The clean-up of a private repository runs once the repository has grown by this many loose objects since the last clean-up
/// (git's own mark for a `gc` is 6,700 loose objects).
pub const TIDY_AFTER_OBJECTS: u64 = 6_700;
/// The clean-up of a private repository runs whatever the repository holds while its disk has fewer free bytes than this: 1 GiB.
pub const TIDY_FREE_BYTES: u64 = 1 << 30;
/// The clean-up of `goal.git`, `probe.git` and `facts.git` after a reading is given up after this long, with its git ended
/// ([`ScratchRepo::tidy_logged`]): the reading it follows is made already, and what waits for that reading must not wait for a
/// clean-up without a limit. It is the least the git work of a look of the copy task has ([`COPY_GIT_FLOOR`]), which is what bounds
/// the clean-up of `snapshot.git`. A clean-up that was given up is tried again after the next reading.
pub const TIDY_LIMIT: Duration = COPY_GIT_FLOOR;

/// What a private repository holds of its own, as `git count-objects -v` says it ([`ScratchRepo::loose`]): the engine's store
/// behind the alternate is not counted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Loose {
    /// The loose objects (`count`).
    pub count: u64,
    /// The KiB the loose objects take (`size`).
    pub size_kib: u64,
    /// The KiB the packs take (`size-pack`).
    pub pack_kib: u64,
}

impl Loose {
    /// The three numbers out of the lines of `git count-objects -v`; a number that is not there is 0.
    pub fn parse(text: &str) -> Self {
        let number = |name: &str| {
            text.lines()
                .find_map(|l| {
                    l.strip_prefix(name)?
                        .strip_prefix(": ")?
                        .trim()
                        .parse()
                        .ok()
                })
                .unwrap_or(0)
        };
        Self {
            count: number("count"),
            size_kib: number("size"),
            pack_kib: number("size-pack"),
        }
    }
}

/// What the clean-up of a private repository does when it is asked ([`tidy_needed`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tidy {
    /// Nothing: the repository has not grown by a mark since the last clean-up.
    No,
    /// `git prune --expire=now`.
    Prune,
    /// `git prune --expire=now`, and `git repack -a -d -l -q --window=0` while the repository holds a pack.
    PruneRepack,
}

/// The marks of the clean-up of a private repository: how much the repository grows before the next clean-up runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TidyMarks {
    /// KiB of loose objects, and KiB of packs.
    pub kib: u64,
    /// Loose objects.
    pub objects: u64,
    /// Free bytes of the repository's disk below which the clean-up runs whatever the growth.
    pub free_bytes: u64,
}

impl TidyMarks {
    /// The marks of a run: [`TIDY_AFTER_KIB`], [`TIDY_AFTER_OBJECTS`], [`TIDY_FREE_BYTES`].
    pub const RUN: Self = Self {
        kib: TIDY_AFTER_KIB,
        objects: TIDY_AFTER_OBJECTS,
        free_bytes: TIDY_FREE_BYTES,
    };
    /// Every clean-up that is asked for runs, as each did (tests of what a clean-up keeps).
    pub const AT_ONCE: Self = Self {
        kib: 0,
        objects: 0,
        free_bytes: 0,
    };

    /// What the clean-up does for a repository that holds `now`, held `after_last` after its last clean-up (nothing before the
    /// first), and whose disk has `free_bytes` free. Packs that grew by the mark ask for the prune and the repack; loose objects that
    /// grew by a mark, in bytes or in number, or a disk that is nearly full, ask for the prune.
    pub fn needed(&self, now: Loose, after_last: Loose, free_bytes: u64) -> Tidy {
        if now.pack_kib > 0 && now.pack_kib >= after_last.pack_kib.saturating_add(self.kib) {
            Tidy::PruneRepack
        } else if now.size_kib >= after_last.size_kib.saturating_add(self.kib)
            || now.count >= after_last.count.saturating_add(self.objects)
            || free_bytes < self.free_bytes
        {
            Tidy::Prune
        } else {
            Tidy::No
        }
    }
}

/// Whether the clean-up of a private repository runs now, by the marks of a run ([`TidyMarks::RUN`]). Before, `git prune`
/// ran at the start of every look after one that hashed a changed tree and walked what the repository can reach each time: on a
/// history of 20,000 small commits that was 0.32 s of processor time where the rest of the look cost 0.03 s. `git prune` stays git's
/// own; it runs when the repository has grown by 64 MiB of loose objects, by 6,700 loose objects or by 64 MiB of packs since the
/// last clean-up, or when its disk has less than 1 GiB free.
pub fn tidy_needed(now: Loose, after_last: Loose, free_bytes: u64) -> Tidy {
    TidyMarks::RUN.needed(now, after_last, free_bytes)
}

/// The free bytes of the disk that holds `dir`; `u64::MAX` when it cannot be asked (a disk that cannot be asked forces no clean-up).
fn free_bytes(dir: &Path) -> u64 {
    rustix::fs::statvfs(dir).map_or(u64::MAX, |s| s.f_bavail.saturating_mul(s.f_frsize))
}

/// One snapshot, ready to upload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotMade {
    pub commit: String,
    pub base: String,
    pub bundle: PathBuf,
    /// The number of the copy within the run: 1 for the first copy of the run, and a later session goes on counting.
    pub count: u32,
    /// The copy of the session's end ([`Snapshotter::final_copy`]); `snapshot.json` then carries `"final": true`.
    pub final_copy: bool,
    /// The size of the bundle in bytes.
    pub bundle_bytes: u64,
    /// The wall-clock second in which the look began to read the tree. The time the copy names is the second before it
    /// ([`cut_unix`]).
    pub read_unix: i64,
    /// The hash and the size of the bundle, once the look has made them ([`hash_bundle`]); the upload then sends the bundle under
    /// this hash and does not hash it again. `None` as git leaves the copy, and for the copy of the end, whose store hashes it.
    pub digest: Option<FileDigest>,
}

/// Hashes the bundle of the copy `made` as the last part of the look's work, within the look's limit `give_up`, and keeps the
/// hash in `made.digest`. The hash is processor time of the copy (1.96 s for 14 stores of 74.6 MB in the measurement), so the look makes
/// it before its work ends and the spacing of the looks counts it ([`CopyClock::looked`]); before, the upload hashed the bundle after
/// that work had ended. The file is read off the runtime's threads (`s3::digest_file`). A hash that the limit gives up is an error: the
/// look has failed, like a look whose git call the limit gives up.
pub async fn hash_bundle(made: &mut SnapshotMade, give_up: &GiveUp) -> Result<(), String> {
    match give_up.run(crate::s3::digest_file(&made.bundle)).await {
        Some(Ok(digest)) => {
            made.digest = Some(digest);
            Ok(())
        }
        Some(Err(e)) => Err(format!("snapshot: the bundle was not hashed: {e}")),
        None => Err("snapshot: hashing the bundle was given up before it had ended".to_string()),
    }
}

/// The one copy of a read of a stopped session's storage ([`Snapshotter::read_back`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadBack {
    pub commit: String,
    pub tree: String,
    /// The commit below it. `None` when the history could not be read: the copy then holds the whole tree itself.
    pub parent: Option<String>,
    /// Whether two passes over the tree gave the same tree.
    pub stable: bool,
    pub bundle: PathBuf,
    pub bundle_bytes: u64,
}

/// What the comparison of a copy read back with a saved copy found ([`Snapshotter::compare`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Compared {
    /// The two hold the same tree.
    pub same: bool,
    /// The files of which the saved copy holds more than the storage did: a file of the copy read back that is a strict prefix of the
    /// same file in the saved copy (a shorter file too large to read counts unread), and a file that the saved copy holds, the commit
    /// below it does not, and the copy read back lacks.
    pub regressed: u32,
    /// At most `MAX_COMPARE_PATHS_SHOWN` of those paths, each scrubbed to one line.
    pub regressed_paths: Vec<String>,
    /// The files of the copy read back that equal the file in the commit below the saved copy while the saved copy holds another version.
    pub rewritten: u32,
    pub rewritten_paths: Vec<String>,
}

/// What the bundle of a copy of the work holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BundleForm {
    /// Everything the copy's commit reaches: the whole history. Such a bundle clones alone.
    Whole,
    /// What the copy's commit reaches and the bundle the run started from does not ([`Snapshotter::set_floors`]): the run's own commits
    /// and its uncommitted changes. git names the commits it left out in the bundle's header, and a reader takes the base first.
    /// Without a floor, and whenever git fails on this path, the bundle is whole.
    AboveFloor,
}

impl BundleForm {
    /// The form of the copies of this release: a copy leaves out what the bundle the run started from holds. It is a constant of
    /// the release, not a setting of a stage: no path leads from an operator to the worker's environment, and every reader of this
    /// release takes such a copy (the restore of a session, the delivery, the download route and the client).
    pub const RELEASE: BundleForm = BundleForm::AboveFloor;

    /// The form the word of `AGENTD_DIRECT_COPY_FORM` names (tests only): `whole`, `base`; unset and any other word is
    /// [`Self::RELEASE`].
    pub fn from_word(word: Option<&str>) -> Self {
        match word.map(str::trim) {
            Some("whole") => BundleForm::Whole,
            Some("base") => BundleForm::AboveFloor,
            _ => Self::RELEASE,
        }
    }
}

/// The longest header a copy above the floor may have, in bytes. The download route reads the first
/// `harness_protocol::bundle_header::HEADER_BYTES` (8,192) bytes of a copy and refuses a header that does not end inside them; a copy
/// whose header would be longer than this (a boundary commit with a very long subject) is written whole.
pub const THIN_HEADER_MAX: usize = 4_096;

/// The files of a tree by path: the blob and its size in bytes.
type TreeFiles = std::collections::BTreeMap<Vec<u8>, (String, u64)>;

/// A look that has run this long without storing its copy is said to the run, once per streak of trouble ([`late_after`]).
/// `AGENTD_DIRECT_COPY_LATE_MS` replaces it, and [`TREE_ASK_EVERY`] with it.
pub const COPY_LATE_AFTER: Duration = Duration::from_secs(20);
/// A look is late only when it has also run this many times as long as the last look that stored a copy, so a repository whose
/// copies always take long is told once, not after every copy.
pub const COPY_LATE_FACTOR: u32 = 3;
/// The git work of one look is given up after this long at least, whatever the file system of the work tree answers ([`git_limit`]).
/// A storage can go on answering the question [`TreeAlive`] asks while a file read of git hangs: such a look ends here.
pub const COPY_GIT_FLOOR: Duration = Duration::from_secs(300);
/// The git work of a look has this many times what the git work of the last look that stored a copy took, when that is longer than
/// [`COPY_GIT_FLOOR`]: a repository whose copies take minutes keeps its copies.
pub const COPY_GIT_FACTOR: u32 = 10;
/// The git work of one look never has longer than this. A look that its own limit gave up has twice the time at the next try, up to
/// this ([`git_limit`]). `AGENTD_DIRECT_COPY_GIT_LIMIT_MS` replaces the whole of [`git_limit`] with one fixed time.
pub const COPY_GIT_LIMIT: Duration = Duration::from_secs(3_600);
/// While the git of a look works, the file system of the work tree is asked this often whether it still answers ([`TreeAlive`]).
/// `AGENTD_DIRECT_COPY_LATE_MS` replaces it with the late limit.
pub const TREE_ASK_EVERY: Duration = Duration::from_secs(20);
/// Storing one copy (the credentials, both uploads and their tries) has this long, and one second more for each
/// [`COPY_STORE_BYTES_PER_S`] bytes of its bundle ([`store_limit`]). `AGENTD_DIRECT_COPY_STORE_LIMIT_MS` replaces the whole of
/// [`store_limit`] with one fixed time.
pub const COPY_STORE_LIMIT: Duration = Duration::from_secs(30);
/// The slowest upload a copy is given time for (1 MiB a second).
pub const COPY_STORE_BYTES_PER_S: u64 = 1024 * 1024;
/// How long the file system of the work tree has to answer when the copy task asks it ([`TreeAlive::answers`]).
pub const TREE_ANSWER_LIMIT: Duration = Duration::from_secs(5);
/// When agentd is asked to end, who asked waits this long for the copy of the work as it is. In a process that ends after the copy,
/// a look in flight and the look that follows it end within it; the first process of its machine runs on, and its looks keep their own
/// limits. `AGENTD_DIRECT_STOP_COPY_BUDGET_MS` replaces it.
pub const STOP_COPY_BUDGET: Duration = Duration::from_secs(30);
/// When the copy that a request to end asked for could not be saved and the process runs on, the copy task looks again this long
/// after the look that failed, until a copy is stored ([`CopyTimer::try_again`]).
pub const STOP_COPY_RETRY: Duration = Duration::from_secs(5);

/// How long a look may run before the run is told that its copy is late: `base` ([`COPY_LATE_AFTER`]), or [`COPY_LATE_FACTOR`]
/// times what the last look that stored a copy took (`last`), when that is longer.
pub fn late_after(base: Duration, last: Option<Duration>) -> Duration {
    last.map_or(base, |took| base.max(took * COPY_LATE_FACTOR))
}

/// How long the git work of a look has before it is given up: [`COPY_GIT_FLOOR`], or [`COPY_GIT_FACTOR`] times what the git work of
/// the last look that stored a copy took (`last`) when that is longer; twice that for each look in a row that this limit gave up
/// (`given_up`), so a copy that needs longer than its limit is made at a later try; never longer than [`COPY_GIT_LIMIT`].
pub fn git_limit(last: Option<Duration>, given_up: u32) -> Duration {
    let base = last.map_or(COPY_GIT_FLOOR, |took| {
        COPY_GIT_FLOOR.max(took.saturating_mul(COPY_GIT_FACTOR))
    });
    base.saturating_mul(1_u32.checked_shl(given_up).unwrap_or(u32::MAX))
        .min(COPY_GIT_LIMIT)
}

/// What the copy task keeps for [`git_limit`]: what the git work of the last look that stored a copy took, and how many looks in a
/// row their own git limit gave up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GitBudget {
    last: Option<Duration>,
    given_up: u32,
}

impl GitBudget {
    /// How long the git work of the next look has.
    pub fn limit(&self) -> Duration {
        git_limit(self.last, self.given_up)
    }

    /// A look stored a copy whose git work took `git_took`.
    pub fn stored(&mut self, git_took: Duration) {
        self.last = Some(git_took);
        self.given_up = 0;
    }

    /// The git work of a look ended within its limit, and no copy was stored (the tree had not changed, or the copy could not be stored).
    pub fn ended(&mut self) {
        self.given_up = 0;
    }

    /// The git work of a look was given up at its own limit.
    pub fn gave_up(&mut self) {
        self.given_up = self.given_up.saturating_add(1);
    }
}

/// Whether a look that failed was given up by its own git limit: the limit has passed (`past_limit`), no silent tree ended the
/// git work first (`tree_silent`), and the git work had not ended (`git_ended`). A look whose git ended in time and whose copy could not
/// be stored afterwards failed for the store: its git limit gave nothing up, however long the store took, and the next look keeps the
/// limit ([`GitBudget::ended`]).
pub fn git_limit_gave_up(tree_silent: bool, git_ended: bool, past_limit: bool) -> bool {
    !tree_silent && !git_ended && past_limit
}

/// The timer of the copy task. It counts from the start of one look to the start of the next. A look that a request to end asked
/// for leaves the tick that was due where it is, so the copy of a stop never moves the next copy back; and after a copy of a stop that
/// could not be saved, a process that runs on looks again soon ([`STOP_COPY_RETRY`]). After any look that failed the tick of the next
/// one is due [`COPY_RETRY`] after that look started at the latest, whatever the timer.
#[derive(Clone, Copy, Debug)]
pub struct CopyTimer {
    every: Option<Duration>,
    next: Option<tokio::time::Instant>,
}

impl CopyTimer {
    /// A timer of `every` that starts at `now`; `None` when the invocation switched the copies off: no tick comes.
    pub fn new(every: Option<Duration>, now: tokio::time::Instant) -> Self {
        Self {
            every,
            next: every.map(|every| now + every),
        }
    }

    /// When the next look is due; `None`: none is.
    pub fn next(&self) -> Option<tokio::time::Instant> {
        self.next
    }

    /// A look starts at `now`: the timer is armed again. When a request to end asked for the look (`asked_to_end`), a tick that is still
    /// to come stays where it is.
    pub fn look_starts(&mut self, now: tokio::time::Instant, asked_to_end: bool) {
        if !asked_to_end || self.next.is_none_or(|next| next <= now) {
            self.next = self.every.map(|every| now + every);
        }
    }

    /// The next look is due `retry` after `from`, or at the tick of the timer when that comes sooner. `from` is the moment a copy of a
    /// stop failed ([`STOP_COPY_RETRY`]), or the start of a look that failed.
    pub fn try_again(&mut self, from: tokio::time::Instant, retry: Duration) {
        let at = from + retry;
        self.next = Some(self.next.map_or(at, |next| next.min(at)));
    }
}

/// What [`TreeAlive`] asks a work tree: `Ok` when the file system answered, else why not.
pub type TreeQuestion = Arc<dyn Fn(&Path) -> Result<(), String> + Send + Sync>;

/// The question [`TreeAlive`] asks. One `statvfs`, which asks the server of a network mount each time (file attributes can come from
/// a cache; this does not), and one read of a file every copy needs, the repository's `.git/HEAD`: a storage can answer the first while a
/// file read hangs. A file that is not there, or that is no regular file, is an answer too (the engine may have removed `.git`).
pub fn ask_tree(repo: &Path) -> Result<(), String> {
    rustix::fs::statvfs(repo)
        .map(|_| ())
        .map_err(|e| e.to_string())?;
    let _ = read_regular_nofollow(&repo.join(".git/HEAD"));
    Ok(())
}

/// Asks the file system of a work tree whether it answers ([`ask_tree`]). The question is asked on a thread of its own and waited for
/// at most the limit: on a mount whose server stopped answering it never returns and cannot be ended. While one such question has not
/// returned, the tree counts as silent and no further one is asked, so a tree that stays silent costs one thread.
///
/// A tree that answers can still stop answering in the next moment, and a server can answer this question while another call of it hangs:
/// the limits of the look hold then ([`git_limit`], [`store_limit`]).
#[derive(Clone)]
pub struct TreeAlive {
    repo: PathBuf,
    asking: Arc<AtomicBool>,
    question: TreeQuestion,
}

impl std::fmt::Debug for TreeAlive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TreeAlive")
            .field("repo", &self.repo)
            .field("asking", &self.asking)
            .finish_non_exhaustive()
    }
}

impl TreeAlive {
    pub fn new(repo: &Path) -> Self {
        Self::with_question(repo, Arc::new(ask_tree))
    }

    /// [`Self::new`] with another question (tests: a file system that does not answer).
    pub fn with_question(repo: &Path, question: TreeQuestion) -> Self {
        Self {
            repo: repo.to_path_buf(),
            asking: Arc::new(AtomicBool::new(false)),
            question,
        }
    }

    /// `Ok` when the file system of the tree answered within `limit`; else why not, in words for the log.
    pub async fn answers(&self, limit: Duration) -> Result<(), String> {
        if self.asking.swap(true, Ordering::SeqCst) {
            return Err("the work tree has not answered an earlier question".to_string());
        }
        let repo = self.repo.clone();
        let asking = self.asking.clone();
        let question = self.question.clone();
        let asked = tokio::task::spawn_blocking(move || {
            let answer = question(&repo);
            asking.store(false, Ordering::SeqCst);
            answer
        });
        match tokio::time::timeout(limit, asked).await {
            Ok(Ok(Ok(()))) => Ok(()),
            Ok(Ok(Err(e))) => Err(format!("the work tree: {e}")),
            Ok(Err(e)) => {
                // The question ended in a panic: it is not outstanding.
                self.asking.store(false, Ordering::SeqCst);
                Err(format!("the work tree: {e}"))
            }
            Err(_) => Err(format!(
                "the work tree did not answer within {} s",
                limit.as_secs_f32()
            )),
        }
    }
}

/// The longest storing a copy whose bundle has `bundle_bytes` bytes may take.
pub fn store_limit(bundle_bytes: u64) -> Duration {
    COPY_STORE_LIMIT + Duration::from_secs(bundle_bytes / COPY_STORE_BYTES_PER_S)
}

/// The time a copy names, for a look that began to read the tree in the second `read_unix`: the second before it. Every change made
/// up to and including the named second is in the copy, because the reading began after that second had ended. A change made in the second
/// of the reading itself may be in the copy or not, so the copy does not name that second: the client says "changes after <time> are not in
/// it", and a file written in the named second must never be missing. (Before, the copy named the second in which its upload had ended.)
pub fn cut_unix(read_unix: i64) -> i64 {
    read_unix - 1
}

/// When a look of the copy task gives up. The task sets the time before the look starts and may bring it forward while the look runs
/// (agentd was asked to end). Every git call of the look and every file call it makes on the work tree ends when that time comes, so a work
/// tree that stops answering cannot hold the copy task for good.
#[derive(Clone, Debug)]
pub struct GiveUp {
    at: Arc<tokio::sync::watch::Sender<Option<tokio::time::Instant>>>,
}

impl GiveUp {
    /// Gives up at `at`; `None` never does, until [`Self::no_later_than`] names a time.
    pub fn at(at: Option<tokio::time::Instant>) -> Self {
        Self {
            at: Arc::new(tokio::sync::watch::Sender::new(at)),
        }
    }

    /// Brings the time forward to `at`, when it is later than that or when there is none.
    pub fn no_later_than(&self, at: tokio::time::Instant) {
        self.at.send_if_modified(|now| match now {
            Some(t) if *t <= at => false,
            _ => {
                *now = Some(at);
                true
            }
        });
    }

    /// Whether the time to give up has come; never while there is none. The answer is for this instant and is given at once. The
    /// copy task asks the same of its look by waiting no time for [`Self::reached`] (`ScratchRepo::given_up`).
    pub fn has_come(&self) -> bool {
        let at = *self.at.borrow();
        at.is_some_and(|at| tokio::time::Instant::now() >= at)
    }

    /// Returns when the time to give up has come; never while there is none.
    pub async fn reached(&self) {
        let mut seen = self.at.subscribe();
        loop {
            let at = *seen.borrow_and_update();
            match at {
                Some(at) => {
                    tokio::select! {
                        () = tokio::time::sleep_until(at) => return,
                        changed = seen.changed() => {
                            if changed.is_err() {
                                tokio::time::sleep_until(at).await;
                                return;
                            }
                        }
                    }
                }
                None => {
                    if seen.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                }
            }
        }
    }

    /// The answer of `work`, or `None` when the time to give up came first.
    pub async fn run<F: std::future::Future>(&self, work: F) -> Option<F::Output> {
        tokio::select! {
            biased;
            out = work => Some(out),
            () = self.reached() => None,
        }
    }
}

/// A copy that a tool call asked for starts no sooner than this after the last look at the tree started: the default timer, which
/// is also the shortest timer a run may name. Under the default timer the tick comes as soon, so a tool call brings a look forward only
/// under a timer the user lengthened.
pub const COPY_FLOOR: Duration = Duration::from_secs(15);
/// After a look whose git work took D the next one starts no sooner than this many times D after that work ended, so that the
/// looks take a tenth of the session's time at the most ([`Cadence::delay`] has the formula and its numbers). The uploads are not counted
/// ([`CopyClock::looked`]); a look that failed counts with the time its git work took ([`CopyClock::failed`]).
///
/// A look of the timer or of a tool call whose git work makes this spacing hold the next look past its tick has left
/// the timer ([`Cadence::holds_past_tick`]). The spacing itself is unchanged: the looks after such a look come when it says. A keep of the
/// run's commits may follow that look at once ([`Snapshotter::keep_at_once`]), and a keep in flight runs on through the wait for
/// this spacing, until the next look starts.
pub const COPY_SPACING: u32 = 9;
/// A timer that a test set (`AGENTD_DIRECT_SNAPSHOT_EVERY_MS`) caps the spacing at this many of its own periods
/// ([`Cadence::with_space_max`]), as every timer did while the default timer was one minute, so that the whole-turn tests keep their
/// clocks. No run has it: the cap of a run is [`COPY_SPACING_MAX`].
pub const COPY_SPACING_CAP: u32 = 5;
/// The most the spacing holds a look back, whatever the timer of the run: five minutes, so that one slow look cannot leave
/// the work without a look for long. A user lengthens the timer (`run.copy_every_seconds`) to store fewer copies, and the timer alone
/// does that. While the default timer was one minute the cap was also five timer periods. At a timer of 15 s that would be 75 s: a look
/// of 30 s would come back after 75 s and take 29% of the time, and one of 120 s 62%. Five minutes keep the tenth for every look of at
/// most 33 s (a look of 120 s takes 29%).
pub const COPY_SPACING_MAX: Duration = Duration::from_secs(300);
/// A look that failed is tried again this long after it started, whatever the timer of the run: the default timer.
/// The run was told "ham keeps trying", and a longer timer
/// saves nothing on a copy that was not stored.
pub const COPY_RETRY: Duration = Duration::from_secs(15);
/// A tool call wakes the copy task only while the last bundle was at most this many bytes. A repository with a long history (its
/// bundle holds the whole history each time) stays on the timer.
pub const WAKE_MAX_BUNDLE_BYTES: u64 = 8 * 1024 * 1024;

/// When the copy task looked at the tree last, what that look cost, and how big the last bundle was.
#[derive(Clone, Copy, Debug, Default)]
pub struct CopyClock {
    /// When the last look started and when its git work ended.
    last: Option<(Instant, Instant)>,
    bundle_bytes: Option<u64>,
}

impl CopyClock {
    /// A look started at `started` and its git work ended at `git_ended`: the tree was read and, when it had changed, the bundle was
    /// written. The spacing counts this time alone. The uploads that follow are not counted, so a request to the bucket that hangs does
    /// not hold the next look back. `bundle_bytes` is the size of the bundle the look stored; `None` when the tree had not changed, which
    /// keeps the size of the bundle before.
    pub fn looked(&mut self, started: Instant, git_ended: Instant, bundle_bytes: Option<u64>) {
        self.last = Some((started, git_ended));
        if bundle_bytes.is_some() {
            self.bundle_bytes = bundle_bytes;
        }
    }

    /// A look could not make or store its copy, and what the spacing counts of it ran from `started` to `ended` ([`failed_look_counts`]):
    /// its git work, to the end of that work or to the moment the git was given up; a look that never started git counts as one of no
    /// length. It counts as a look that stored a copy does: a look whose git was given up after five minutes is not started
    /// again at once, and a look whose store failed after a short git work, or that ran no git at all, holds nothing back. The next look
    /// is the next tick of the timer, which comes [`COPY_RETRY`] after the start of this
    /// one at the latest ([`Cadence::period`]), or a tool call after the floor, and then waits for the spacing ([`Cadence::delay`]). The
    /// size of the bundle before is kept.
    pub fn failed(&mut self, started: Instant, ended: Instant) {
        self.last = Some((started, ended.max(started)));
    }
}

/// What the spacing counts of a look that failed ([`CopyClock::failed`]): its git work, from when that work began (`git_started`)
/// to when it ended (`git_ended`), or to `now` when it did not end (the git was given up). A look that never started git (`git_started` is
/// `None`: the file system of the work tree did not answer, or the copy before it had not ended) cost the engine nothing, however long it
/// waited: it counts as a look of no length at `started`, its own start, so the next try comes with the retry tick.
pub fn failed_look_counts(
    started: Instant,
    git_started: Option<Instant>,
    git_ended: Option<Instant>,
    now: Instant,
) -> (Instant, Instant) {
    match git_started {
        None => (started, started),
        Some(from) => (from, git_ended.unwrap_or(now).max(from)),
    }
}

/// When the copy task looks at the tree while the engine works. On the timer (`every`, counted from the start of one look to the
/// start of the next), and after a tool call ended ([`Cadence::wakes`]); a look that a tool call asked for waits for [`COPY_FLOOR`], and
/// every look waits for [`COPY_SPACING`] times the time git took for the look before it, at most [`COPY_SPACING_MAX`]
/// ([`Cadence::delay`]). A look that failed counts the same way ([`CopyClock::failed`]) and its timer is [`COPY_RETRY`] when that is
/// shorter ([`Cadence::period`]). A look copies only when the tree changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cadence {
    /// The timer; `None` when the invocation switched the copies off (`snapshotEveryS` 0): no look while the engine works.
    pub every: Option<Duration>,
    /// [`COPY_FLOOR`], or what a test set.
    pub floor: Duration,
    /// [`COPY_RETRY`], or what a test set.
    pub retry: Duration,
    /// [`COPY_SPACING_MAX`], or [`COPY_SPACING_CAP`] periods of a timer that a test set.
    pub space_max: Duration,
}

impl Cadence {
    pub fn new(every: Option<Duration>) -> Self {
        Self {
            every,
            floor: COPY_FLOOR,
            retry: COPY_RETRY,
            space_max: COPY_SPACING_MAX,
        }
    }

    /// [`Cadence::new`] with another cap of the spacing (the copy task, for a timer that a test set; tests).
    pub fn with_space_max(mut self, space_max: Duration) -> Self {
        self.space_max = space_max;
        self
    }

    /// [`Cadence::new`] with another floor (tests).
    pub fn with_floor(mut self, floor: Duration) -> Self {
        self.floor = floor;
        self
    }

    /// [`Cadence::new`] with another retry time (tests).
    pub fn with_retry(mut self, retry: Duration) -> Self {
        self.retry = retry;
        self
    }

    /// The time from the start of a look to the next tick of the timer; `None` when the looks are off. It is the timer of the run after a
    /// look that stored a copy or found the tree unchanged. After a look that `failed` it is the retry time when that is shorter:
    /// the timer the user lengthened does not put off the next try of a copy that was not stored.
    pub fn period(&self, failed: bool) -> Option<Duration> {
        self.every
            .map(|every| if failed { every.min(self.retry) } else { every })
    }

    /// Whether a tool call that ended wakes the task: the copies are on and the last bundle was small ([`WAKE_MAX_BUNDLE_BYTES`]).
    pub fn wakes(&self, clock: &CopyClock) -> bool {
        self.every.is_some()
            && clock
                .bundle_bytes
                .is_none_or(|bytes| bytes <= WAKE_MAX_BUNDLE_BYTES)
    }

    /// [`Cadence::wakes`] as the copy task asks it. While the task tries the copy of a stop again (`retrying`: the first process of its
    /// machine was asked to end, the copy could not be saved, and the task looks every [`STOP_COPY_RETRY`]) no tool call wakes it. Those
    /// looks have no floor and no spacing, so a wake would start one after each tool call, each with its full git work, for as long as
    /// the copies fail. Nothing is lost: the retry tick comes sooner than [`COPY_FLOOR`] would let a tool call's look start.
    pub fn wakes_now(&self, clock: &CopyClock, retrying: bool) -> bool {
        !retrying && self.wakes(clock)
    }

    /// How long the task waits at `now` before it looks; `wake` says that a tool call asked for the look, not the timer.
    ///
    /// The formula of the looks. With S the start of the last look, E the end of its git work, D = E - S and I the timer of the
    /// run ([`Cadence::period`]), the tick comes at S + I and this wait puts the next look at
    ///
    /// ```text
    /// max(S + I, E + min(9 * D, 300 s))        the timer
    /// max(S + 15 s, E + min(9 * D, 300 s))     a tool call that ended, when that is sooner
    /// ```
    ///
    /// so the looks take D of every 10 * D at the most, a tenth of the time, while D is at most 33 s; a look that takes longer is
    /// followed by five minutes without one ([`COPY_SPACING_MAX`]). At the default timer of 15 s: D = 0.2 s, the next look 15 s after
    /// the start of this one (1.3% of the time); D = 3 s, after 30 s (10%); D = 30 s, after 300 s (10%); D = 120 s, after 420 s (29%).
    /// The share is of the wall clock, the time one git works: git is given no lower priority than the engine's commands.
    pub fn delay(&self, clock: &CopyClock, wake: bool, now: Instant) -> Duration {
        let Some((started, ended)) = clock.last else {
            return Duration::ZERO;
        };
        let space = (ended.saturating_duration_since(started) * COPY_SPACING).min(self.space_max);
        let spaced = ended + space;
        let floored = if wake { started + self.floor } else { started };
        spaced.max(floored).saturating_duration_since(now)
    }

    /// Whether the spacing holds the look after a look of the timer or of a tool call past its tick: the look started at
    /// `started`, its git work ended at `git_ended`, and at the tick, one period of the timer after `started` (every look arms
    /// the timer again when it starts), [`Cadence::delay`] still asks for a
    /// wait. No number of its own: the timer and the spacing decide. At the default timer of 15 s it is a look whose git work
    /// took more than 1.5 s, whatever made it slow. `false` when the copies are off.
    pub fn holds_past_tick(&self, started: Instant, git_ended: Instant) -> bool {
        let Some(every) = self.period(false) else {
            return false;
        };
        let mut clock = CopyClock::default();
        clock.looked(started, git_ended, None);
        !self.delay(&clock, false, started + every).is_zero()
    }
}

fn io(e: std::io::Error) -> String {
    format!("snapshot: {e}")
}

fn ws(e: WsError) -> String {
    format!("snapshot: {e}")
}

/// The bytes of a regular file of at most [`MAX_CONTROLLED_FILE`] bytes, opened without following a link and without blocking;
/// `None` for a missing file, a link, a FIFO, a device, a directory or a file that is too big.
pub fn read_regular_nofollow(path: &Path) -> Option<Vec<u8>> {
    let fd = open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let st = fstat(&fd).ok()?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile
        || u64::try_from(st.st_size).ok()? > MAX_CONTROLLED_FILE
    {
        return None;
    }
    let mut out = Vec::new();
    std::fs::File::from(fd)
        .take(MAX_CONTROLLED_FILE)
        .read_to_end(&mut out)
        .ok()?;
    Some(out)
}

/// Issue 1345: a folder the worker lists in the repository's `.git/info/exclude` at set-up (`workspace::BUILD_OUTPUT`,
/// `workspace::INSTALL_OUTPUT`, `workspace::ROOT_BUILD`), whose files a commit of the engine can track all the same.
#[derive(Debug)]
struct ListedFolder {
    /// The line of the exclude file.
    entry: &'static str,
    /// The pathspec of the files under the folder, for `git diff-index`.
    pathspec: &'static str,
    /// The folder's name as the index stores it in a path (`<name>/`).
    name: &'static [u8],
}

/// Issue 1345: the folders of [`ListedFolder`], in the order of set-up.
const LISTED_FOLDERS: [ListedFolder; 3] = [
    ListedFolder {
        entry: crate::workspace::BUILD_OUTPUT,
        pathspec: ":(glob)**/target/**",
        name: b"target/",
    },
    ListedFolder {
        entry: crate::workspace::INSTALL_OUTPUT,
        pathspec: ":(glob)**/node_modules/**",
        name: b"node_modules/",
    },
    ListedFolder {
        entry: crate::workspace::ROOT_BUILD,
        pathspec: ":(glob)build/**",
        name: b"build/",
    },
];

/// Issue 1345: the file of the private repository that `git diff-index` writes the paths to and `git update-index` reads them from.
const LISTED_PATHS: &str = "listed-tracked.paths";

/// The most bytes of the engine's index that [`read_engine_index`] reads: an index above it is taken as one that may name every
/// folder, so the git calls ask.
const MAX_ENGINE_INDEX: u64 = 256 << 20;

/// Whether the exclude file `exclude` has a line that is `entry` (a Windows line end is read as a line end).
fn lists(exclude: &[u8], entry: &str) -> bool {
    exclude
        .split(|b| *b == b'\n')
        .any(|l| l.strip_suffix(b"\r").unwrap_or(l) == entry.as_bytes())
}

/// The bytes of the engine's index at `path`, read as a regular file without following a link and without blocking; `None` when it is
/// missing, is no regular file, cannot be read or is larger than [`MAX_ENGINE_INDEX`].
fn read_engine_index(path: &Path) -> Option<Vec<u8>> {
    let fd = open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let st = fstat(&fd).ok()?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile
        || u64::try_from(st.st_size).ok()? > MAX_ENGINE_INDEX
    {
        return None;
    }
    let mut out = Vec::new();
    std::fs::File::from(fd)
        .take(MAX_ENGINE_INDEX)
        .read_to_end(&mut out)
        .ok()?;
    Some(out)
}

/// Issue 1345: whether the engine's index `index` can name a path under a folder called `name` (`node_modules/`). An index of version 2
/// or 3 stores each path whole, so a path under such a folder holds the bytes of `name` and an index without them names none. An index
/// of version 4 stores a path as the part that differs from the path before it, so a name can be split: it is answered `true`, as is an
/// index that could not be read (`None`). So is a split index (`core.splitIndex`, `git update-index --split-index`): `.git/index` then
/// holds only the entries changed since the shared index was written, and the rest are in `.git/sharedindex.<hash>`; such an index has
/// the `link` extension, and `shared_beside` says that a `sharedindex.` file sits beside it. A `false` answer is certain for an index of
/// version 2 or 3 that is no split index; a `true` answer only says that the git call must ask.
fn index_may_name(index: Option<&[u8]>, name: &[u8], shared_beside: bool) -> bool {
    let Some(index) = index else {
        return true;
    };
    let version_4 = index.len() >= 8 && index[..4] == *b"DIRC" && index[4..8] == 4u32.to_be_bytes();
    version_4 || shared_beside || split_index(index) || index.windows(name.len()).any(|w| w == name)
}

/// Issue 1345: whether the index `index` has the `link` extension of a split index. The entries of an index of version 2 or 3 are
/// walked to the extensions after them (each entry is 62 bytes, 64 with the extended flags of version 3, then its NUL-ended path,
/// padded to a multiple of 8), and each extension's signature is read. An index of another version or one that ends in the middle is
/// answered `true`, which only makes the copy ask git.
fn split_index(index: &[u8]) -> bool {
    has_link(index).unwrap_or(true)
}

/// [`split_index`]: `None` when the bytes are no index of version 2 or 3 that can be walked.
fn has_link(index: &[u8]) -> Option<bool> {
    let be32 = |at: usize| -> Option<usize> {
        let b: [u8; 4] = index.get(at..at.checked_add(4)?)?.try_into().ok()?;
        usize::try_from(u32::from_be_bytes(b)).ok()
    };
    if index.get(..4)? != b"DIRC" {
        return None;
    }
    let version = be32(4)?;
    if version != 2 && version != 3 {
        return None;
    }
    // The checksum of the file is its last 20 bytes.
    let end = index.len().checked_sub(20)?;
    let mut at = 12usize;
    for _ in 0..be32(8)? {
        let flags = index.get(at.checked_add(60)?..at.checked_add(62)?)?;
        let extended = version == 3 && flags.first()? & 0x40 != 0;
        let path_at = if extended { 62 + 2 } else { 62 };
        let path = index.get(at.checked_add(path_at)?..end)?;
        let len = path.iter().position(|b| *b == 0)?;
        at = at.checked_add((path_at + len + 8) & !7)?;
    }
    while at.checked_add(8)? <= end {
        if index.get(at..at + 4)? == b"link" {
            return Some(true);
        }
        at = at.checked_add(8)?.checked_add(be32(at + 4)?)?;
    }
    // A walk that does not end at the checksum read no index of this form (a repository of SHA-256 objects has longer entries).
    (at == end).then_some(false)
}

/// Issue 1345, tests: [`index_may_name`] and [`split_index`] for the bytes of an index, with no shared index beside it: whether a
/// look on that index would ask git for the folder `name`, and whether it reads as a split index.
pub fn index_may_name_for_tests(index: &[u8], name: &[u8]) -> (bool, bool) {
    (index_may_name(Some(index), name, false), split_index(index))
}

/// Issue 1345: whether the folder `git_dir` (the engine's `.git`) holds a file whose name starts with `sharedindex.`, the shared part of
/// a split index. A folder that cannot be read is answered `true`.
fn shared_index_beside(git_dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    match std::fs::read_dir(git_dir) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .any(|e| e.file_name().as_bytes().starts_with(b"sharedindex.")),
        Err(_) => true,
    }
}

/// Issue 1345: the engine's `.git/index` as one stat saw it, before it was read: a write of the index renames a new file into place, so
/// another file has another stamp.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct IndexStamp {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

/// Issue 1345: what [`ScratchRepo::keep_listed_tracked`] asks the engine's index for: the pathspecs of the listed folders it may name,
/// and the stamp of the index file they were read from.
#[derive(Clone, Debug, Default)]
struct ListedAsk {
    specs: Vec<&'static str>,
    stamp: Option<IndexStamp>,
}

/// Issue 1345: what the engine's index can name under the listed folders, kept while its file stays the same, so a look whose index
/// did not change reads no byte of it again. Only the repository of the copies has one.
#[derive(Debug, Default)]
struct ListedGate {
    /// The stamp of the index file and, for each folder of [`LISTED_FOLDERS`], whether that index may name it ([`index_may_name`]).
    read: Option<(IndexStamp, [bool; 3])>,
    /// The last step whose `diff-index` listed nothing: the stamp of the index, the tree it was compared with and the pathspecs. The
    /// same three ask git nothing again, because `diff-index --cached` reads only the index and the tree. A step that listed paths is
    /// never kept here, also when its `update-index` left the tree as it was: that answer read the work tree, where a listed path that
    /// was gone can come back without a git call (an install that puts back a file the head tracks under `node_modules/`), so the next
    /// look asks again. A step that failed leaves nothing here either.
    clean: Option<(IndexStamp, String, Vec<&'static str>)>,
}

impl ListedGate {
    /// The pathspecs to ask for, given the repository's exclude file `exclude` and the engine's git directory `engine_git`. Nothing is
    /// asked while the exclude file lists no folder of [`LISTED_FOLDERS`], while `.git` is no folder of its own, or while the index is no
    /// regular file (a link is not followed; a repository without an index tracks nothing). The index is read only when its stamp is
    /// another than the one its answers were kept for, and one that could not be read asks for every listed folder.
    fn ask(&mut self, engine_git: &Path, exclude: &[u8]) -> ListedAsk {
        use std::os::unix::fs::MetadataExt;
        let listed: Vec<usize> = (0..LISTED_FOLDERS.len())
            .filter(|&i| lists(exclude, LISTED_FOLDERS[i].entry))
            .collect();
        if listed.is_empty()
            || !std::fs::symlink_metadata(engine_git).is_ok_and(|m| m.file_type().is_dir())
        {
            return ListedAsk::default();
        }
        let index_path = engine_git.join("index");
        let stamp = match std::fs::symlink_metadata(&index_path) {
            Ok(m) if m.file_type().is_file() => IndexStamp {
                dev: m.dev(),
                ino: m.ino(),
                size: m.size(),
                mtime: (m.mtime(), m.mtime_nsec()),
                ctime: (m.ctime(), m.ctime_nsec()),
            },
            _ => return ListedAsk::default(),
        };
        let may = match self.read {
            Some((seen, may)) if seen == stamp => may,
            _ => {
                let index = read_engine_index(&index_path);
                let shared = shared_index_beside(engine_git);
                let may = LISTED_FOLDERS
                    .each_ref()
                    .map(|f| index_may_name(index.as_deref(), f.name, shared));
                self.read = index.is_some().then_some((stamp, may));
                may
            }
        };
        ListedAsk {
            specs: listed
                .into_iter()
                .filter(|&i| may[i])
                .map(|i| LISTED_FOLDERS[i].pathspec)
                .collect(),
            stamp: Some(stamp),
        }
    }
}

/// Issue 1345: the NUL-separated paths `paths` of a `diff-index -z` that `update-index` refused as a whole, split into one input for each
/// listed folder of `specs` (a path joins the first folder whose pathspec takes it; [`ListedFolder::pathspec`]), each input
/// NUL-separated, an empty folder left out. A path no pathspec takes forms one input of its own. So does each path that is a folder in
/// the work tree `repo` (issue 1549): git refuses an empty submodule, which then keeps no file beside it out.
fn listed_groups(repo: &Path, paths: &[u8], specs: &[&'static str]) -> Vec<Vec<u8>> {
    let takes = |spec: &str, path: &[u8]| -> bool {
        let Some(folder) = LISTED_FOLDERS.iter().find(|f| f.pathspec == spec) else {
            return false;
        };
        if spec.starts_with(":(glob)**/") {
            let mut parts: Vec<&[u8]> = path.split(|b| *b == b'/').collect();
            parts.pop();
            parts.contains(&folder.name.strip_suffix(b"/").unwrap_or(folder.name))
        } else {
            path.starts_with(folder.name)
        }
    };
    let mut groups: Vec<Vec<u8>> = vec![Vec::new(); specs.len() + 1];
    for path in paths.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        let at = if std::fs::symlink_metadata(repo.join(OsStr::from_bytes(path)))
            .is_ok_and(|m| m.is_dir())
        {
            groups.push(Vec::new());
            groups.len() - 1
        } else {
            specs
                .iter()
                .position(|s| takes(s, path))
                .unwrap_or(specs.len())
        };
        groups[at].extend_from_slice(path);
        groups[at].push(0);
    }
    groups.retain(|g| !g.is_empty());
    groups
}

/// Issue 1345: a git call of [`ScratchRepo::keep_listed_tracked`] that did not end with 0, as the error of the look.
fn listed_step(ended: Result<GitEnd, WsError>, what: &str) -> Result<(), String> {
    match ended.map_err(ws)? {
        GitEnd::Done(_) => Ok(()),
        GitEnd::Refused(text) => Err(format!("snapshot: git {what}: {text}")),
        GitEnd::GivenUp { .. } => Err(format!(
            "snapshot: git {what}: given up before it had ended"
        )),
    }
}

/// The most bytes of `git log` lines a stop's facts carry.
pub const MAX_LOG_BYTES: usize = 64 * 1024;
/// The most bytes of `git diff --stat` a stop's facts carry.
pub const MAX_STAT_BYTES: usize = 64 * 1024;
/// The most file lines of `git diff --stat` a stop's facts carry.
pub const MAX_STAT_FILES: usize = 500;
/// The most paths or log lines one call returns, whatever `limit` asks.
pub const MAX_FACT_ITEMS: usize = 2_000;
/// The file at the top of the work tree that an agent keeps its progress in, by convention.
pub const PROGRESS_FILE: &str = "PROGRESS.md";
/// The most bytes of the progress file a stop's facts carry.
pub const MAX_PROGRESS_BYTES: usize = 32 * 1024;

/// `Ok` for an object id (7 to 64 hexadecimal digits), so a value that reaches git's command line can never be an option or a ref.
fn object_id(s: &str) -> Result<(), String> {
    if (7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(format!("snapshot: not an object id: {}", s.escape_debug()))
    }
}

/// The head of `PROGRESS.md` at the top of the work tree at `repo` (at most [`MAX_PROGRESS_BYTES`] bytes, cut at a character
/// boundary), when it is a regular file: engine-controlled, so opened as `read_regular_nofollow` does. `None` when absent or not
/// a regular file. Not scrubbed here; the digest builder scrubs the whole text.
pub fn progress_file(repo: &Path) -> Option<String> {
    let bytes = read_regular_nofollow(&repo.join(PROGRESS_FILE))?;
    let text = String::from_utf8_lossy(&bytes).replace('\0', "");
    let kept = head_bytes(&text, MAX_PROGRESS_BYTES);
    (!kept.trim().is_empty()).then(|| kept.to_string())
}

/// `lines` joined with newlines, whole lines only, at most `budget` bytes in all; `last` (a summary line) is always kept and counted.
fn bounded_lines(
    lines: impl Iterator<Item = String>,
    budget: usize,
    last: Option<String>,
) -> String {
    let reserve = last.as_ref().map_or(0, |l| l.len() + 1);
    let mut out = String::new();
    for line in lines {
        if out.len() + line.len() + 1 + reserve > budget {
            break;
        }
        out.push_str(&line);
        out.push('\n');
    }
    match last {
        Some(l) => out.push_str(&l),
        None => {
            out.pop();
        }
    }
    out
}

/// The most changed paths a stop's facts list (the digest lists them, the card shows the first twelve).
pub const MAX_FACT_PATHS: usize = 500;
/// The most `git log` lines a stop's facts carry.
pub const MAX_FACT_LOG_LINES: usize = 200;

/// What the work tree holds against the base commit when a stop is assessed: the git inputs of the digest of a fresh session and of
/// the card, gathered in one pass by [`ScratchRepo::git_facts`]. A part that could not be read is empty here and named in `errors`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitFacts {
    /// `<short id> <subject>` lines of the commits made since the base, newest first.
    pub git_log: Option<String>,
    /// `git diff --stat` of the work tree against the base.
    pub diff_stat: Option<String>,
    /// The first [`MAX_FACT_PATHS`] paths that differ from the base.
    pub changed_files: Vec<String>,
    /// How many paths differ from the base in all.
    pub files_total: u32,
    /// The head of `PROGRESS.md` at the top of the work tree.
    pub progress: Option<String>,
    /// One scrubbed line per part that failed.
    pub errors: Vec<String>,
}

impl GitFacts {
    /// Puts the git members of a digest's sources (`git_log`, `diff_stat`, `changed_files`, `files_total`, `progress_file`) into `into`;
    /// every other member is left as it is.
    pub fn fill(self, into: &mut DigestSources) {
        into.git_log = self.git_log;
        into.diff_stat = self.diff_stat;
        into.changed_files = self.changed_files;
        into.files_total = self.files_total;
        into.progress_file = self.progress;
    }
}

/// The real tree measurer and git half of the digest sources of a run: a [`ScratchRepo::facts`] repository, the base commit, and a lock
/// so that two callers never share the repository's index at once.
#[derive(Debug)]
pub struct GitSource {
    scratch: ScratchRepo,
    base: String,
    lock: tokio::sync::Mutex<()>,
}

impl GitSource {
    pub fn new(scratch: ScratchRepo, base: impl Into<String>) -> Self {
        Self {
            scratch,
            base: base.into(),
            lock: tokio::sync::Mutex::new(()),
        }
    }

    /// Opens `<agent_data>/facts.git` for the work tree at `repo`, seeded with `base`.
    pub async fn open(agent_data: &Path, repo: &Path, base: &str) -> Result<Self, String> {
        Ok(Self::new(
            ScratchRepo::facts(agent_data, repo, base).await?,
            base,
        ))
    }

    /// Every git fact of the work tree now. The engine's `HEAD` is read with the one `git rev-parse HEAD` agentd already runs in the
    /// engine's repository for the snapshot and the nudge (hooks, fsmonitor and the global configuration off); nothing else is.
    pub async fn facts(&self) -> GitFacts {
        let _guard = self.lock.lock().await;
        let facts = match git_with_env(&self.scratch.repo, &["rev-parse", "HEAD"], &[]).await {
            Ok(head) => self.scratch.git_facts(&self.base, &head).await,
            Err(e) => {
                // Without the head there is no log; the rest of the facts do not need it.
                let mut facts = self.scratch.git_facts(&self.base, &self.base).await;
                facts.errors.push(scrub_detail(&format!("head: {}", ws(e))));
                facts
            }
        };
        // Each reading of a changed tree leaves the new versions of the changed files in `facts.git`, and nothing removed them.
        // The clean-up runs when the repository has grown by a mark, under the lock of the readings; it fails no reading.
        self.scratch.tidy_logged().await;
        facts
    }

    /// Other marks for the clean-up of the private repository than those of a run ([`TidyMarks::RUN`]); tests.
    #[must_use]
    pub fn with_tidy_marks(mut self, marks: TidyMarks) -> Self {
        self.scratch.set_tidy_marks(marks);
        self
    }

    /// Another limit for the clean-up of the private repository than [`TIDY_LIMIT`]; tests.
    #[must_use]
    pub fn with_tidy_limit(mut self, limit: Duration) -> Self {
        self.scratch.set_tidy_limit(limit);
        self
    }
}

impl TreeSource for GitSource {
    fn changed_files(&self, limit: usize) -> BoxFuture<'_, Option<ChangedFiles>> {
        Box::pin(async move {
            let _guard = self.lock.lock().await;
            let found = self.scratch.changed_paths(&self.base, limit).await.ok();
            // The clean-up of `facts.git`, as after [`GitSource::facts`].
            self.scratch.tidy_logged().await;
            let (paths, total) = found?;
            Some(ChangedFiles { paths, total })
        })
    }
}

/// A private bare repository that can hash the working tree of the engine's repository without writing to it: its own index
/// and object store, the engine's objects as an alternate, the engine's work tree as `GIT_WORK_TREE`.
#[derive(Debug)]
pub struct ScratchRepo {
    git_dir: PathBuf,
    repo: PathBuf,
    /// When the look that uses this repository now gives up; `None` outside a look of the copy task (the facts, the copy of the end,
    /// whose callers set their own limits).
    give_up: Option<GiveUp>,
    /// A file call on the work tree has not returned ([`Self::on_tree`]); the thread that makes the call clears it.
    busy: Arc<AtomicBool>,
    /// The marks of this repository's clean-up ([`Self::tidy`]): [`TidyMarks::RUN`], or what a test set.
    marks: TidyMarks,
    /// What the repository held after its last clean-up; nothing before the first.
    after_last: std::sync::Mutex<Loose>,
    /// A clean-up of this repository failed and that was logged ([`Self::tidy_logged`]); it is logged again only after one
    /// that went through.
    tidy_said: AtomicBool,
    /// How long a clean-up of this repository after a reading may take ([`Self::tidy_logged`]): [`TIDY_LIMIT`], or what a
    /// test set.
    tidy_limit: Duration,
    /// The last clean-up found the disk of this repository below its free-space mark, and the log said so ([`Self::say_disk`]).
    disk_low: AtomicBool,
    /// Reads what the engine's store holds as packs ([`Self::engine_packs`]): [`engine_packs_of`], or what a test set.
    packs_reader: PacksQuestion,
    /// A read of the engine's packs has not returned ([`Self::engine_packs`]); the thread that makes the read clears it.
    packs_busy: Arc<AtomicBool>,
    /// Answers whether `.git` of the engine's repository is the repository's own directory: [`git_dir_is_own`], or what a
    /// test set ([`Snapshotter::set_git_dir_reader`]).
    git_dir_reader: GitDirQuestion,
    /// Issue 1345: what the engine's index can name under the listed folders ([`ListedGate`]); `None` for every repository but those of
    /// the copies ([`Snapshotter`]), which then never ask.
    listed_gate: Option<Arc<std::sync::Mutex<ListedGate>>>,
    /// Issue 1345: what the last copy of the ignore rules ([`Self::copy_exclude`]) said [`Self::keep_listed_tracked`] must ask for.
    listed_ask: std::sync::Mutex<ListedAsk>,
}

impl ScratchRepo {
    /// `<parent>/probe.git`, for the nudge's change test.
    pub async fn new(parent: &Path, repo: &Path) -> Result<Self, String> {
        Ok(Self::open(parent.join("probe.git"), repo)
            .await?
            .tuned()
            .await)
    }

    /// Writes the settings of a private repository of a working session into the repository's own `config`, once: one pack
    /// thread and no delta search (the pack of a copy is uploaded at once, and git otherwise packs on both processors of a session
    /// and searches deltas for it), no automatic `gc` and no untracked cache. Nothing else is set: the index preload, the index
    /// threads and the compression levels stay git's own. agentd's git calls read no system and no global configuration, so this
    /// file is all a private repository has. The four repositories of a working session call it (`snapshot.git`, `goal.git`,
    /// `probe.git`, `facts.git`); the repository of a read of a stopped session's storage does not
    /// ([`Snapshotter::for_read_back`]).
    pub async fn tune(&self) -> Result<(), String> {
        let path = self.git_dir.join("config");
        let config = tokio::fs::read_to_string(&path).await.map_err(io)?;
        if config.contains(TUNE_MARK) {
            return Ok(());
        }
        let mut tuned = config;
        if !tuned.is_empty() && !tuned.ends_with('\n') {
            tuned.push('\n');
        }
        tuned.push_str(TUNE_MARK);
        tuned.push('\n');
        tuned.push_str(TUNE_BLOCK);
        // Written beside the file and renamed: a worker that dies here leaves the file as it was or with its settings.
        let part = self.git_dir.join("config.tuned");
        tokio::fs::write(&part, tuned).await.map_err(io)?;
        tokio::fs::rename(&part, &path).await.map_err(io)
    }

    /// [`Self::tune`] for the makers of a private repository: a repository whose settings cannot be written is used as it is, and
    /// the failure is logged.
    pub(crate) async fn tuned(self) -> Self {
        if let Err(e) = self.tune().await {
            crate::logging::StderrLog.line(&format!(
                "direct turn private repository {}: its settings were not written: {}",
                self.git_dir
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy(),
                scrub_detail(&e)
            ));
        }
        self
    }

    /// Creates (or reuses) the repository at `git_dir` for the work tree at `repo`.
    pub async fn open(git_dir: PathBuf, repo: &Path) -> Result<Self, String> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::create_dir_all(&git_dir).map_err(io)?;
        std::fs::set_permissions(&git_dir, std::fs::Permissions::from_mode(0o700)).map_err(io)?;
        let gd: &Path = &git_dir;
        let parent = git_dir.parent().unwrap_or(Path::new("/"));
        // On a repository that an earlier worker made with git's default (SHA-1), git takes the same flag as a reinit of the
        // same format.
        git_with_env(
            parent,
            &[
                "init",
                "-q",
                "--bare",
                "--object-format=sha1",
                gd.to_str().unwrap_or_default(),
            ],
            &[],
        )
        .await
        .map_err(ws)?;
        // A work tree is set per call; the repository is not bare for the calls that add files.
        git_with_env(
            parent,
            &["config", "core.bare", "false"],
            &[("GIT_DIR", gd)],
        )
        .await
        .map_err(ws)?;
        let objects = repo.join(".git/objects");
        std::fs::create_dir_all(git_dir.join("objects/info")).map_err(io)?;
        std::fs::write(
            git_dir.join("objects/info/alternates"),
            format!("{}\n", objects.display()),
        )
        .map_err(io)?;
        Ok(Self {
            git_dir,
            repo: repo.to_path_buf(),
            give_up: None,
            busy: Arc::new(AtomicBool::new(false)),
            marks: TidyMarks::RUN,
            after_last: std::sync::Mutex::new(Loose::default()),
            tidy_said: AtomicBool::new(false),
            tidy_limit: TIDY_LIMIT,
            disk_low: AtomicBool::new(false),
            packs_reader: PacksQuestion {
                read: Arc::new(engine_packs_of),
                set: false,
            },
            packs_busy: Arc::new(AtomicBool::new(false)),
            git_dir_reader: GitDirQuestion(Arc::new(git_dir_is_own)),
            listed_gate: None,
            listed_ask: std::sync::Mutex::new(ListedAsk::default()),
        })
    }

    /// Issue 1345: this repository makes copies of the work, so its staging asks what the engine's index tracks under the listed folders
    /// ([`Self::keep_listed_tracked`]).
    #[must_use]
    fn with_listed_gate(mut self) -> Self {
        self.listed_gate = Some(Arc::new(std::sync::Mutex::new(ListedGate::default())));
        self
    }

    /// [`Self::tidy`] for the repositories whose readings must never fail for a clean-up (`goal.git`, `probe.git`,
    /// `facts.git`): what a clean-up could not do is logged once, until one goes through again, and the reading goes on. Called
    /// after a reading that is made, under the lock that serializes the owner's readings, never inside the time limit of the
    /// reading itself: the clean-up has a limit of its own ([`TIDY_LIMIT`]). One that takes longer is given up, which ends its git
    /// and what git started (`workspace::KillGroup`), is logged like one that failed, and is tried again after the next reading.
    pub async fn tidy_logged(&self) {
        let e = match tokio::time::timeout(self.tidy_limit, self.tidy()).await {
            Ok(Ok(())) => {
                self.tidy_said.store(false, Ordering::SeqCst);
                return;
            }
            Ok(Err(e)) => e,
            Err(_) => format!(
                "given up after {} s and its git ended; it is tried again after the next reading",
                self.tidy_limit.as_secs_f32()
            ),
        };
        if !self.tidy_said.swap(true, Ordering::SeqCst) {
            crate::logging::StderrLog.line(&format!(
                "direct turn private repository {}: clean-up failed: {}",
                self.git_dir
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy(),
                scrub_detail(&e)
            ));
        }
    }

    /// Other marks for this repository's clean-up than those of a run ([`TidyMarks::RUN`]); tests.
    pub fn set_tidy_marks(&mut self, marks: TidyMarks) {
        self.marks = marks;
    }

    /// Another limit for a clean-up of this repository after a reading than [`TIDY_LIMIT`]; tests.
    pub fn set_tidy_limit(&mut self, limit: Duration) {
        self.tidy_limit = limit;
    }

    /// What this repository holds of its own (`git count-objects -v`): its loose objects and its packs, never the engine's store.
    pub async fn loose(&self) -> Result<Loose, String> {
        let cwd = self.git_dir.parent().unwrap_or(Path::new("/"));
        self.git(cwd, &["count-objects", "-v"], &[("GIT_DIR", &self.git_dir)])
            .await
            .map(|text| Loose::parse(&text))
            .map_err(ws)
    }

    /// The clean-up of this repository, when its marks ask for one ([`TidyMarks::needed`]): `git prune --expire=now` removes
    /// what nothing in the repository names any more (for the copies: the commits of earlier copies and the versions of files that
    /// changed again), and only the repository's own loose objects, never the engine's store behind the alternate. `git add` streams a
    /// file above git's big-file threshold (512 MiB) into a pack of its own, which prune does not shrink: when the packs grew by the
    /// mark, `git repack -a -d -l` puts what is still needed into one pack and removes the others (`-l`: none of the engine's objects;
    /// `--window=0`: no new deltas, the old pack's data is reused). What the repository holds afterwards is what the next clean-up
    /// counts from. A clean-up that only a nearly full disk asks for is left out while the repository holds what it held after the
    /// last one, and the log says when the free-space mark starts and stops forcing clean-ups ([`Self::say_disk`]).
    /// One caller at a time: a prune beside a `git add` in flight can remove an object that add has just written, so each
    /// owner calls it under the lock that serializes its readings of the tree. The error names what could not be done; the owner
    /// logs it and goes on.
    pub async fn tidy(&self) -> Result<(), String> {
        let gd: &Path = &self.git_dir;
        let cwd = self.git_dir.parent().unwrap_or(Path::new("/"));
        let now = self.loose().await?;
        let after_last = *self.after_last.lock().unwrap_or_else(|p| p.into_inner());
        let free = free_bytes(gd);
        self.say_disk(free);
        let need = self.marks.needed(now, after_last, free);
        // A nearly full disk asks for the clean-up whatever the repository has grown by. When the repository holds exactly what it
        // held after its last clean-up, nothing was added since, and one more clean-up would walk what the repository can reach to
        // free nothing: it is left out. So a session on a nearly full disk pays for a clean-up only after a look or a reading that
        // added to the repository.
        let only_the_disk = self.marks.needed(now, after_last, u64::MAX) == Tidy::No;
        if need == Tidy::No || (only_the_disk && now == after_last) {
            return Ok(());
        }
        let mut failed = Vec::new();
        if let Err(e) = self
            .git(cwd, &["prune", "--expire=now"], &[("GIT_DIR", gd)])
            .await
        {
            failed.push(ws(e));
        }
        if need == Tidy::PruneRepack
            && has_pack(&self.git_dir.join("objects/pack"))
            && let Err(e) = self
                .git(
                    cwd,
                    &["repack", "-a", "-d", "-l", "-q", "--window=0"],
                    &[("GIT_DIR", gd)],
                )
                .await
        {
            failed.push(ws(e));
        }
        match self.loose().await {
            Ok(left) => *self.after_last.lock().unwrap_or_else(|p| p.into_inner()) = left,
            Err(e) => failed.push(e),
        }
        if failed.is_empty() {
            Ok(())
        } else {
            Err(failed.join("; "))
        }
    }

    /// Says in the worker's log, once, that the disk of this repository has fewer free bytes than its mark, so that the
    /// clean-up runs whatever the repository has grown by, and once more when the disk has room again. Before, nothing in the log
    /// said why a session on a nearly full disk started `git prune` again and again.
    fn say_disk(&self, free: u64) {
        let low = free < self.marks.free_bytes;
        if self.disk_low.swap(low, Ordering::SeqCst) == low {
            return;
        }
        let name = self
            .git_dir
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        crate::logging::StderrLog.line(&if low {
            format!(
                "direct turn private repository {name}: its disk has less than {} bytes free ({free} free): the clean-up runs \
                 after every reading that added to it",
                self.marks.free_bytes
            )
        } else {
            format!(
                "direct turn private repository {name}: its disk has room again ({free} bytes free): the clean-up waits for its \
                 marks again"
            )
        });
    }

    /// A git call of this repository: one that ends when the look in progress is given up ([`git_with_env_until`]), or the plain call
    /// outside a look. Either is started outside `dir` and changes to it itself (`git -C`): starting a process in a directory waits until
    /// the new process is there, and in a work tree that stopped answering that wait cannot be ended.
    async fn git(
        &self,
        dir: &Path,
        args: &[&str],
        envs: &[(&str, &Path)],
    ) -> Result<String, WsError> {
        match &self.give_up {
            Some(give_up) => git_with_env_until(dir, args, envs, give_up).await,
            None => git_with_env_outside(dir, args, envs).await,
        }
    }

    /// Runs `call`, a file call on the work tree, on a thread of its own and waits for it until the look in progress is given up.
    /// On a network mount whose server stops answering such a call never returns and cannot be ended: made on a thread of the runtime it
    /// held that thread, and the task that made it, for good. One such call is outstanding at most: while it has not returned, the next
    /// one is refused at once, so a tree that stays silent costs one thread, whatever the number of looks.
    async fn on_tree<T: Send + 'static>(
        &self,
        what: &'static str,
        call: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, String> {
        if self.busy.swap(true, Ordering::SeqCst) {
            return Err(format!(
                "snapshot: the work tree has not answered an earlier call; {what} was not read"
            ));
        }
        let busy = self.busy.clone();
        let made = tokio::task::spawn_blocking(move || {
            let out = call();
            busy.store(false, Ordering::SeqCst);
            out
        });
        let waited = match &self.give_up {
            Some(give_up) => give_up.run(made).await,
            None => Some(made.await),
        };
        match waited {
            Some(Ok(out)) => Ok(out),
            Some(Err(e)) => {
                // The call ended in a panic: it is not outstanding.
                self.busy.store(false, Ordering::SeqCst);
                Err(format!("snapshot: {what}: {e}"))
            }
            None => Err(format!(
                "snapshot: the work tree did not answer; {what} was not read"
            )),
        }
    }

    fn envs<'a>(&'a self, index: &'a Path) -> [(&'static str, &'a Path); 3] {
        [
            ("GIT_DIR", &self.git_dir),
            ("GIT_WORK_TREE", &self.repo),
            ("GIT_INDEX_FILE", index),
        ]
    }

    /// Fills the private index with the tree of `commit`, so what is tracked there stays tracked whatever an ignore rule says.
    pub async fn seed(&self, commit: &str) -> Result<(), String> {
        let index = self.git_dir.join("index");
        git_with_env(&self.repo, &["read-tree", commit], &self.envs(&index))
            .await
            .map(|_| ())
            .map_err(ws)
    }

    /// `<agent_data>/facts.git` for the work tree at `repo`, seeded with the tree of `base`: the repository the git facts of a
    /// stop are read from ([`Self::changed_paths`], [`Self::log_since`], [`Self::diff_stat`]). It is its own repository (its own
    /// index and object store) so that reading the facts never moves the nudge's `probe.git` fingerprint, and the seed keeps a file
    /// that is tracked at `base` tracked whatever an ignore rule says now (without it such a file would read as deleted).
    pub async fn facts(agent_data: &Path, repo: &Path, base: &str) -> Result<Self, String> {
        let scratch = Self::open(agent_data.join("facts.git"), repo)
            .await?
            .tuned()
            .await;
        scratch.seed(base).await?;
        Ok(scratch)
    }

    /// A read-only git call on this repository alone: `GIT_DIR` set, run from agentd's own directory (never from the engine's).
    async fn read(&self, args: &[&str]) -> Result<String, String> {
        let cwd = self.git_dir.parent().unwrap_or(Path::new("/"));
        self.git(cwd, args, &[("GIT_DIR", &self.git_dir)])
            .await
            .map_err(ws)
    }

    /// [`Self::read`] whose output comes back as bytes, untrimmed.
    async fn read_bytes(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        let cwd = self.git_dir.parent().unwrap_or(Path::new("/"));
        git_bytes_with_env(cwd, args, &[("GIT_DIR", &self.git_dir)])
            .await
            .map_err(ws)
    }

    /// The files of the tree `tree` by path, each with its blob and its size (`git ls-tree -r -l -z`). A submodule has no size
    /// and is left out.
    async fn files_of(&self, tree: &str) -> Result<TreeFiles, String> {
        object_id(tree)?;
        let raw = self
            .read_bytes(&["ls-tree", "-r", "-l", "-z", tree])
            .await?;
        let mut files = TreeFiles::new();
        for entry in raw.split(|b| *b == 0).filter(|e| !e.is_empty()) {
            // `<mode> <type> <object> <size>` TAB `<path>`
            let Some(tab) = entry.iter().position(|b| *b == b'\t') else {
                continue;
            };
            let meta = String::from_utf8_lossy(&entry[..tab]);
            let mut fields = meta.split_whitespace();
            let (Some(_mode), Some(kind), Some(blob), Some(size)) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            if kind != "blob" {
                continue;
            }
            let Ok(bytes) = size.parse::<u64>() else {
                continue;
            };
            files.insert(entry[tab + 1..].to_vec(), (blob.to_string(), bytes));
        }
        Ok(files)
    }

    /// The tree id of the commit `commit` (an object id, 7 to 64 hexadecimal digits, never a ref name).
    pub async fn tree_of(&self, commit: &str) -> Result<String, String> {
        object_id(commit)?;
        self.read(&["rev-parse", "--verify", &format!("{commit}^{{tree}}")])
            .await
    }

    /// The paths that differ between the commit `base` and the work tree as it is now (added, modified, deleted, type changed; no
    /// rename detection), in git's path order, at most `limit` of them (each scrubbed to one line), and how many differ in all.
    /// Read through this repository's own index: one caller at a time, and use a repository made by [`Self::facts`] with the same
    /// `base`, otherwise a tracked file an ignore rule matches would be listed as deleted. Nothing is run in the engine's repository.
    pub async fn changed_paths(
        &self,
        base: &str,
        limit: usize,
    ) -> Result<(Vec<String>, u32), String> {
        let base_tree = self.tree_of(base).await?;
        let work_tree = self.tree().await?;
        self.paths_between(&base_tree, &work_tree, limit).await
    }

    /// The paths that differ between two tree ids (see [`Self::changed_paths`]).
    async fn paths_between(
        &self,
        base_tree: &str,
        work_tree: &str,
        limit: usize,
    ) -> Result<(Vec<String>, u32), String> {
        if base_tree == work_tree {
            return Ok((Vec::new(), 0));
        }
        // `--name-status -z` prints `<status> NUL <path> NUL`; the status letter leads the output, so the trimming of the
        // output never eats the start of a path that begins with a space.
        let raw = self
            .read(&[
                "diff-tree",
                "-r",
                "-z",
                "--name-status",
                "--no-renames",
                base_tree,
                work_tree,
            ])
            .await?;
        let mut fields = raw.split('\0');
        let mut paths = Vec::new();
        let mut total: u32 = 0;
        while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
            if status.is_empty() {
                break;
            }
            total = total.saturating_add(1);
            if paths.len() < limit.min(MAX_FACT_ITEMS) {
                paths.push(scrub_detail(path));
            }
        }
        Ok((paths, total))
    }

    /// The commits from `base` (excluded) to `head` (included), one `<short id> <subject>` line each, newest first, at most `limit`
    /// lines and [`MAX_LOG_BYTES`] bytes, every line scrubbed. `head` is an object id the caller read (the engine's `HEAD`); this
    /// repository has no refs of the engine's.
    pub async fn log_since(&self, base: &str, head: &str, limit: usize) -> Result<String, String> {
        object_id(base)?;
        object_id(head)?;
        let count = limit.min(MAX_FACT_ITEMS);
        if count == 0 {
            return Ok(String::new());
        }
        let raw = self
            .read(&[
                "log",
                "--no-color",
                "--no-decorate",
                "--no-show-signature",
                "--format=%h %s",
                &format!("--max-count={count}"),
                &format!("{base}..{head}"),
            ])
            .await?;
        Ok(bounded_lines(
            raw.lines().map(scrub_detail),
            MAX_LOG_BYTES,
            None,
        ))
    }

    /// `git diff --stat` between two tree ids, at most [`MAX_STAT_FILES`] file lines then ` ...` and the summary line, bounded to
    /// [`MAX_STAT_BYTES`] bytes with every line scrubbed; empty when the trees are equal.
    pub async fn diff_stat(&self, base_tree: &str, work_tree: &str) -> Result<String, String> {
        object_id(base_tree)?;
        object_id(work_tree)?;
        if base_tree == work_tree {
            return Ok(String::new());
        }
        let raw = self
            .read(&[
                "diff-tree",
                "-r",
                "--no-renames",
                "--no-color",
                &format!("--stat=120,60,{MAX_STAT_FILES}"),
                base_tree,
                work_tree,
            ])
            .await?;
        let mut lines: Vec<String> = raw.lines().map(scrub_detail).collect();
        // The last line is the summary (`N files changed, ...`): it stays when the file lines are cut to the byte budget.
        let summary = lines.pop();
        Ok(bounded_lines(lines.into_iter(), MAX_STAT_BYTES, summary))
    }

    /// Every git fact of a stop in one pass: the work tree is hashed once, and a part that fails leaves the others intact. `base` is
    /// the base commit and `head` the engine's `HEAD` (object ids the caller read). Use a repository made by [`Self::facts`].
    pub async fn git_facts(&self, base: &str, head: &str) -> GitFacts {
        let mut f = GitFacts {
            progress: progress_file(&self.repo),
            ..GitFacts::default()
        };
        let mut errors: Vec<String> = Vec::new();
        let mut fail = |part: &str, e: String| errors.push(scrub_detail(&format!("{part}: {e}")));
        let trees = match self.tree_of(base).await {
            Ok(base_tree) => self.tree().await.map(|work| (base_tree, work)),
            Err(e) => Err(e),
        };
        match trees {
            Ok((base_tree, work_tree)) if base_tree != work_tree => {
                match self
                    .paths_between(&base_tree, &work_tree, MAX_FACT_PATHS)
                    .await
                {
                    Ok((paths, total)) => {
                        f.changed_files = paths;
                        f.files_total = total;
                    }
                    Err(e) => fail("changed files", e),
                }
                match self.diff_stat(&base_tree, &work_tree).await {
                    Ok(stat) if !stat.is_empty() => f.diff_stat = Some(stat),
                    Ok(_) => {}
                    Err(e) => fail("diff stat", e),
                }
            }
            Ok(_) => {}
            Err(e) => fail("work tree", e),
        }
        match self.log_since(base, head, MAX_FACT_LOG_LINES).await {
            Ok(log) if !log.is_empty() => f.git_log = Some(log),
            Ok(_) => {}
            Err(e) => fail("log", e),
        }
        f.errors = errors;
        f
    }

    /// The repository's ignore rules, as they are now, read as a regular file or not at all, as this repository's own. The file is on the
    /// work tree's file system: it is read off the runtime's threads ([`Self::on_tree`]). Issue 1345: the same call says which listed
    /// folders the engine's index may name, for [`Self::keep_listed_tracked`] (a repository without a [`ListedGate`] asks nothing).
    async fn copy_exclude(&self) -> Result<(), String> {
        std::fs::create_dir_all(self.git_dir.join("info")).map_err(io)?;
        let path = self.repo.join(".git/info/exclude");
        let engine_git = self.repo.join(".git");
        let gate = self.listed_gate.clone();
        let (exclude, ask) = self
            .on_tree("its ignore rules", move || {
                let exclude = read_regular_nofollow(&path).unwrap_or_default();
                let ask = gate
                    .map(|gate| {
                        gate.lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .ask(&engine_git, &exclude)
                    })
                    .unwrap_or_default();
                (exclude, ask)
            })
            .await?;
        *self.listed_ask.lock().unwrap_or_else(|p| p.into_inner()) = ask;
        std::fs::write(self.git_dir.join("info/exclude"), exclude).map_err(io)
    }

    /// Issue 1345: puts into the index this repository keeps the files that the engine's own index tracks under a folder the worker lists
    /// in the repository's `.git/info/exclude` ([`LISTED_FOLDERS`]) and that `tree` (the tree of that index as the caller just wrote it)
    /// lacks, with their content in the work tree now. `add -A` leaves an ignored path out unless the index tracks it, and the index was
    /// seeded with the run's base: without this, a file the engine committed under `node_modules/`, `target/` or the root `build/` after
    /// the base (`git add -f`), and a file it staged there with `git add -f` and did not commit yet, were missing from the copies, while
    /// the end commit takes them in because the engine's index tracks them. `true` when entries were put in, so the caller writes the tree
    /// of the index again.
    ///
    /// No git is started unless one can be needed: the file call that copies the ignore rules before each staging ([`Self::copy_exclude`])
    /// also says which listed folders the engine's own index may name ([`ListedGate`], [`index_may_name`]), and a folder that the exclude
    /// file does not list, or that the index cannot name, is not asked for. Otherwise one git call: `diff-index --cached` with the
    /// engine's index (read in place and never written: a split index finds its shared part beside it) lists the paths of that index
    /// under those folders that `tree` lacks, into a file of this repository; only when it lists any, `update-index --add --remove` reads
    /// that file and puts each path in as the work tree has it (a path the work tree no longer has stays out). Both end when the look in
    /// progress is given up.
    ///
    /// `update-index` is all or nothing: one path it refuses (a folder where the engine's index tracks a file) would keep every other
    /// listed path out. When it fails, it is called again once for each listed folder with that folder's paths and once for
    /// each path that is a folder, so the other paths reach the copy ([`listed_groups`]); the answer is then whether any group put entries
    /// in and the error of the first group that failed, which the caller notes for the worker's log.
    async fn keep_listed_tracked(&self, tree: &str) -> Result<(bool, Option<String>), String> {
        object_id(tree)?;
        let ListedAsk { specs, stamp } = self
            .listed_ask
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let (Some(gate), Some(stamp)) = (&self.listed_gate, stamp) else {
            return Ok((false, None));
        };
        if specs.is_empty() {
            return Ok((false, None));
        }
        let asked = (stamp, tree.to_string(), specs.clone());
        if gate
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clean
            .as_ref()
            == Some(&asked)
        {
            return Ok((false, None));
        }
        let listed = self.git_dir.join(LISTED_PATHS);
        match std::fs::remove_file(&listed) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io(e)),
        }
        let engine_index = self.repo.join(".git/index");
        let give_up = self.give_up.clone().unwrap_or_else(|| GiveUp::at(None));
        let output = format!("--output={}", listed.display());
        let mut args = vec![
            "diff-index",
            "--cached",
            "--no-renames",
            "--diff-filter=A",
            "--name-only",
            "-z",
            &output,
            tree,
            "--",
        ];
        args.extend(specs.iter().copied());
        let ended = git_fed_until(
            &self.repo,
            &args,
            &self.envs(&engine_index),
            GitInput::None,
            &give_up,
        )
        .await;
        listed_step(ended, "diff-index")?;
        let file = std::fs::File::open(&listed).map_err(io)?;
        if file.metadata().map_err(io)?.len() == 0 {
            gate.lock().unwrap_or_else(|p| p.into_inner()).clean = Some(asked);
            return Ok((false, None));
        }
        let index = self.git_dir.join("index");
        let update = async |input: GitInput<'_>| {
            let args = ["update-index", "--add", "--remove", "-z", "--stdin"];
            let envs = self.envs(&index);
            let ended = git_fed_until(&self.repo, &args, &envs, input, &give_up).await;
            listed_step(ended, "update-index")
        };
        let Err(first) = update(GitInput::File(file)).await else {
            let _ = std::fs::remove_file(&listed);
            return Ok((true, None));
        };
        let paths = std::fs::read(&listed);
        let _ = std::fs::remove_file(&listed);
        let paths = paths.map_err(io)?;
        let repo = self.repo.clone();
        let split = move || listed_groups(&repo, &paths, &specs);
        let mut put_in = false;
        let mut failed = None;
        for group in self.on_tree("the listed paths", split).await? {
            match update(GitInput::Bytes(&group)).await {
                Ok(()) => put_in = true,
                Err(e) => {
                    failed.get_or_insert(e);
                }
            }
        }
        Ok((put_in, Some(failed.unwrap_or(first))))
    }

    /// Whether this repository can read the commit `commit`, and so its history: from its own objects or from the engine's store
    /// through the alternate. Not after the engine removed or replaced `.git`.
    pub async fn has_commit(&self, commit: &str) -> bool {
        object_id(commit).is_ok()
            && self
                .read(&["cat-file", "-e", &format!("{commit}^{{commit}}")])
                .await
                .is_ok()
    }

    /// The tree hash of the work tree as it is now, hashed into a new index of its own. Every file is read again and its blob is
    /// written to this repository unless the alternate holds it, so the tree needs nothing of the base: a commit of it with no parent is a
    /// copy that holds the whole tree. A file the base tracked that an ignore rule matches now is left out, because the base cannot be read.
    pub async fn whole_tree(&self) -> Result<String, String> {
        let index = self.git_dir.join(WHOLE_INDEX);
        match std::fs::remove_file(&index) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io(e)),
        }
        self.copy_exclude().await?;
        let envs = self.envs(&index);
        self.git(&self.repo, &["add", "-A"], &envs)
            .await
            .map_err(ws)?;
        self.git(&self.repo, &["write-tree"], &envs)
            .await
            .map_err(ws)
    }

    /// The tree hash of the work tree as it is now (`add -A`, then `write-tree`). It is content-aware: a modified file edited
    /// again hashes differently, which `git status` does not show.
    pub async fn tree(&self) -> Result<String, String> {
        self.stage().await?;
        self.write_kept_tree().await
    }

    /// The first half of [`Self::tree`]: the work tree as it is now, staged in the index this repository keeps (`add -A`).
    async fn stage(&self) -> Result<(), String> {
        let index = self.git_dir.join("index");
        self.copy_exclude().await?;
        self.git(&self.repo, &["add", "-A"], &self.envs(&index))
            .await
            .map(|_| ())
            .map_err(ws)
    }

    /// The second half of [`Self::tree`]: the tree of the index this repository keeps (`write-tree`).
    async fn write_kept_tree(&self) -> Result<String, String> {
        let index = self.git_dir.join("index");
        self.git(&self.repo, &["write-tree"], &self.envs(&index))
            .await
            .map_err(ws)
    }

    /// Whether the look that uses this repository now has been given up (its time has come); never outside a look of the copy task.
    async fn given_up(&self) -> bool {
        match &self.give_up {
            Some(give_up) => tokio::time::timeout(Duration::ZERO, give_up.reached())
                .await
                .is_ok(),
            None => false,
        }
    }
}

#[derive(Debug)]
pub struct Snapshotter {
    scratch: ScratchRepo,
    git_dir: PathBuf,
    repo: PathBuf,
    base: String,
    last_tree: String,
    /// The engine's `HEAD` as the last periodic copy read it: the parent of a final copy that may read nothing in the engine's repository.
    /// The commit the session started on until a copy has read another, so the copy of the end of a session that restored a
    /// copy and made none stands on that copy and holds the commits of the sessions before it.
    last_parent: Option<String>,
    /// The engine's `HEAD` that the next look compares with ([`Self::snapshot_kept`]): that of the last copy this session
    /// made on a head, and the head the session started on while it has made none. A copy that could not be stored is forgotten
    /// ([`Self::forget_last`]) and the look after it copies whatever it finds, so this is the head of the last stored copy. It
    /// belongs to the session, never to the process: a session that restored a copy starts on that copy's commit and makes no
    /// copy until a file or the head changes. `None`: the session started on a head that names no commit.
    copy_head: Option<String>,
    /// What [`Self::copy_head`] was before the last copy of a look was made, until the next copy is made. A copy that
    /// could not be stored puts it back ([`Self::forget_last`]): a head whose copy was never stored is still another head than
    /// the one the session compares with, also when the look after it had to copy the files without it.
    head_before_copy: Option<Option<String>>,
    count: u32,
    /// What the last clean-up ([`ScratchRepo::tidy`]) could not do, for the caller's log ([`Self::take_tidy_error`]).
    tidy_error: Option<String>,
    /// A look hashed a changed tree since the last clean-up: the next look, or the copy of the end, starts with one.
    tidy_due: bool,
    /// The last look of the copy task ended in an error, so a git of it may have been ended in the middle: the next one clears the
    /// lock files first ([`Self::snapshot_until`]).
    gave_up: bool,
    /// What came of the first reading of the tree ([`Self::new_primed`]), for the caller's log ([`Self::take_prime_note`]).
    prime_note: Option<Result<Duration, String>>,
    /// Issue 1541: the tree the first reading found. It can differ from the base's although nobody worked: git converts line ends.
    first_tree: Option<String>,
    /// Issue 1541: [`Self::nobody_worked`] was called.
    untouched: bool,
    /// The copy just made holds the whole tree because the tree could not be staged in the index this repository keeps,
    /// twice ([`Self::current_tree`]): the reason, for the caller's log ([`Self::take_whole_note`]).
    whole_note: std::sync::Mutex<Option<String>>,
    /// What the bundles of this session's copies hold ([`Self::set_form`]); [`BundleForm::Whole`] until it is set.
    form: BundleForm,
    /// The commits a copy above the floor leaves out with everything they reach ([`Self::set_floors`]): heads of the bundle the
    /// run started from that this repository can read. Empty: every bundle is whole.
    floors: Vec<String>,
    /// What this repository knows for the keep of the run's commits ([`Self::keep_commits`]).
    keep: KeepState,
    /// How long the steps of the look in progress took, for the worker's log line of the look ([`Self::take_look_steps`]).
    steps: LookSteps,
    /// Issue 1345: why the step that puts in what the engine's index tracks under a listed folder failed, once for each streak of
    /// failures, for the caller's log ([`Self::take_listed_note`]).
    listed_note: std::sync::Mutex<Option<String>>,
    /// Issue 1345: the last such step failed and that was noted; it is noted again only after one that went through.
    listed_failing: AtomicBool,
    /// Issue 1428: the copies left the private repository on the root volume for one on the checkout's mount ([`Self::move_to`]).
    /// False while the copies are on the root volume; once set, it stays set for the session.
    moved: bool,
    /// Issue 1428: every step of the copy in progress that wrote this repository and was refused by the storage it is on, each with the
    /// part it wrote and the error it failed with, oldest first. Cleared when a copy starts (a look, the copy of the end) and by
    /// [`Self::take_refused_write`], which names the part of the one whose error the copy failed with.
    refused: std::sync::Mutex<Vec<(PrivateWrite, String)>>,
}

/// Issue 1428: the part of the private repository a step of a copy writes, named when the storage refused that write
/// ([`Snapshotter::take_refused_write`]). Only such a refusal moves the copies off the root volume. A step names its part when a line of
/// its error holds the words of a storage refusal and is no git line about a read of a file of the work tree ([`refused_own_write`]);
/// a git call that writes nothing here (the read of the engine's head, an upload) names none. An I/O error that a step which writes this
/// repository meets while git reads the engine's objects through the alternate is not told apart from a refusal of its own write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrivateWrite {
    /// The staging of the tree in the repository's own index (`add -A`, `write-tree`, the copy of the ignore rules it stages with).
    Index,
    /// The objects of the copy's commit (`commit-tree`), and the objects a staging writes when git's words name the object store.
    Objects,
    /// The ref of the copies (`update-ref refs/heads/snapshot`).
    Refs,
    /// The bundle of the copy (`snapshot.bundle`).
    Bundle,
}

impl PrivateWrite {
    /// The part a staging of the tree wrote when it failed with `e`: the objects when git's words name the object store (`adding an
    /// object to repository database`, `loose object`), else the index.
    fn of_staging(e: &str) -> Self {
        let t = e.to_lowercase();
        if t.contains("repository database") || t.contains("loose object") {
            Self::Objects
        } else {
            Self::Index
        }
    }

    /// The part's word, for the worker's log.
    pub fn word(self) -> &'static str {
        match self {
            Self::Index => "index",
            Self::Objects => "objects",
            Self::Refs => "refs",
            Self::Bundle => "bundle",
        }
    }
}

/// Issue 1428: whether `text`, the error of a step that writes the private repository at `git_dir`, says that the storage refused
/// that write: a line of it holds the words of a storage refusal (`end_files::storage_refusal_text`) and is no line of git's about a
/// read of a file of the work tree (`read error while indexing <file>: Input/output error`, `open("<file>")`, `lstat`, `readlink`,
/// `unable to stat '<file>'`, `could not stat '<file>'`, `could not stat file '<file>'`), unless it names the private repository itself.
/// A work tree whose device answers an I/O error to a read leaves the copies where they are.
pub fn refused_own_write(git_dir: &Path, text: &str) -> bool {
    const WORK_TREE_READS: [&str; 7] = [
        "while indexing",
        "open(\"",
        "stat(\"",
        "readlink(",
        "unable to read symlink",
        "unable to stat '",
        "could not stat",
    ];
    let own = git_dir.display().to_string();
    text.lines().any(|line| {
        let lower = line.to_lowercase();
        crate::direct::end_files::storage_refusal_text(line)
            && (line.contains(&own) || !WORK_TREE_READS.iter().any(|w| lower.contains(w)))
    })
}

/// The lock files a git that was killed in the middle can leave in the private repository: the index's, the ref's, the bundle's
/// (`git bundle create` writes `<file>.lock` and renames it) and the repository's own.
const STALE_LOCKS: [&str; 6] = [
    "index.lock",
    "index-whole.lock",
    "HEAD.lock",
    "config.lock",
    "refs/heads/snapshot.lock",
    "snapshot.bundle.lock",
];

impl Snapshotter {
    /// Creates the snapshot repository for the worktree at `repo`, whose branch starts at `base`, and reads the tree once
    /// ([`Self::new_primed`] with [`PRIME_LIMIT`]).
    pub async fn new(agent_data: &Path, repo: &Path, base: &str) -> Result<Self, String> {
        Self::new_primed(agent_data, repo, base, Some(PRIME_LIMIT)).await
    }

    /// [`Self::new`] with the limit of the first reading of the tree given: `prime`. `None` makes no first reading, as
    /// (tests: the reading changes no decision of the first look).
    ///
    /// The index of the repository is seeded with `git read-tree`, so it names every file of the base and knows the state of
    /// none. The first look of the copy task therefore read and hashed every file (3.65 s of git on the large repository of the
    /// measurement), and with no look made yet the first tool call that ended started it at once, in front of the engine's next tool
    /// call. So the tree is read once here (`git add -A` and `git write-tree` in the private repository), before the engine starts,
    /// where it competes with nothing: the index then knows the state of the files and the first look costs what a look at an
    /// unchanged tree costs. The result is dropped: the tree the first look compares with stays the tree of the commit the session
    /// starts on, so that look decides as it did. A reading that fails or runs longer than `prime` is given up, with its git ended,
    /// and is no failure: the first look then reads every file, as before ([`Self::take_prime_note`] says what came of it).
    pub async fn new_primed(
        agent_data: &Path,
        repo: &Path,
        base: &str,
        prime: Option<Duration>,
    ) -> Result<Self, String> {
        Self::new_primed_with_free(agent_data, repo, base, prime, None).await
    }

    /// [`Self::new_primed`] with the free bytes that the keep's rules read in place of those of the disk of the private
    /// repository, from the worker's start on: `None` reads the disk ([`Self::set_keep_free_bytes`]). Tests: a disk that is short
    /// when a worker starts cannot be had from a real one.
    pub async fn new_primed_with_free(
        agent_data: &Path,
        repo: &Path,
        base: &str,
        prime: Option<Duration>,
        free: Option<u64>,
    ) -> Result<Self, String> {
        Self::new_primed_with_kept_reader(
            agent_data,
            repo,
            base,
            prime,
            free,
            kept_checksums_reader(),
        )
        .await
    }

    /// Issue 947: [`Self::new_primed_with_free`] with the read of the checksums of the pack an earlier worker kept given
    /// ([`KeptReader`]; [`kept_checksums_reader`] in the product). Tests: a read that holds past the start's limit cannot be had
    /// from a real disk.
    pub async fn new_primed_with_kept_reader(
        agent_data: &Path,
        repo: &Path,
        base: &str,
        prime: Option<Duration>,
        free: Option<u64>,
        reader: KeptReader,
    ) -> Result<Self, String> {
        let git_dir = agent_data.join("snapshot.git");
        // Root invariant 9 wins over the keep at a worker's start too, before the start writes anything into the private
        // repository. The pack an earlier worker kept is looked at first, and it does not stay on a disk that has less free than
        // the keep's rule asks ([`Self::keep_rule_short`], the one function that a look asks too; at a start the last bundle is 0
        // and the marks are those of a run): its bytes are free before `git init`, the config calls, the seed and the first
        // reading write anything, and no check is paid for a pack that goes. Its head stays marked as tried, as after
        // [`Self::keep_gives_way`]. One question to the worker's own disk, asked only while a pack stands; no git call.
        let mut kept = kept_at_open(&git_dir);
        let short = kept.is_some()
            && Self::keep_rule_short(
                &TidyMarks::RUN,
                0,
                0,
                free.unwrap_or_else(|| free_bytes(&git_dir)),
            )
            .is_some();
        let gave_way = kept.take_if(|_| short).map(|pack| {
            remove_pack(&git_dir.join(KEPT_DIR).join("pack"), &pack.name);
            pack.head
        });
        let scratch = ScratchRepo::open(git_dir.clone(), repo)
            .await?
            .tuned()
            .await
            .with_listed_gate();
        // No reflog keeps the commit of an earlier copy, and so its files, from `git prune` ([`ScratchRepo::tidy`]); a
        // repository an earlier session made keeps none either.
        for args in [
            &["config", "core.logAllRefUpdates", "false"][..],
            &[
                "reflog",
                "expire",
                "--expire=now",
                "--expire-unreachable=now",
                "--all",
            ][..],
        ] {
            git_with_env(agent_data, args, &[("GIT_DIR", git_dir.as_path())])
                .await
                .map_err(ws)?;
        }
        scratch.seed(base).await?;
        let base_tree = git_with_env(repo, &["rev-parse", &format!("{base}^{{tree}}")], &[])
            .await
            .map_err(ws)?;
        // The tree the session starts on is the tree of the commit the repository stands at: the base in a first session, the
        // commit an earlier session saved in a later one. That work is saved already, so the session makes no copy until a file changes.
        // The commit it stands at is read with its tree, in the one git call that read the tree before. It is the head the
        // session's looks compare the engine's head with until the session has made a copy (a commit that changes no file moves
        // the head, and is copied), and the head a copy of the end that is given none stands on until a look has copied another.
        // A repository whose head names no commit, or whose commit cannot be read, gives neither: the tree is the base's then.
        let stands_at = git_with_env(repo, &["rev-parse", "HEAD", "HEAD^{tree}"], &[])
            .await
            .ok();
        let ids: Vec<&str> = stands_at
            .as_deref()
            .map(|out| out.lines().map(str::trim).collect())
            .unwrap_or_default();
        let (start_head, start_tree) = match ids.as_slice() {
            [head, tree] if object_id(head).is_ok() && object_id(tree).is_ok() => {
                (Some((*head).to_string()), (*tree).to_string())
            }
            _ => (None, base_tree),
        };
        let mut made = Self {
            scratch,
            git_dir,
            repo: repo.to_path_buf(),
            base: base.to_string(),
            last_tree: start_tree,
            last_parent: start_head.clone(),
            copy_head: start_head,
            head_before_copy: None,
            count: 0,
            tidy_error: None,
            tidy_due: false,
            gave_up: false,
            prime_note: None,
            first_tree: None,
            untouched: false,
            whole_note: std::sync::Mutex::new(None),
            form: BundleForm::Whole,
            floors: Vec::new(),
            keep: KeepState::default(),
            steps: LookSteps::default(),
            listed_note: std::sync::Mutex::new(None),
            listed_failing: AtomicBool::new(false),
            moved: false,
            refused: std::sync::Mutex::new(Vec::new()),
        };
        made.keep.kept = kept;
        made.keep.free = free.into_iter().collect();
        // A run whose check of a kept pack did not end once keeps no pack any more ([`KEPT_OFF`]).
        made.keep.run_off = std::fs::symlink_metadata(made.git_dir.join(KEPT_DIR).join(KEPT_OFF))
            .is_ok_and(|mark| mark.is_file());
        if made.keep.run_off {
            made.drop_kept();
        }
        made.check_kept(prime.unwrap_or(KEPT_CHECK_LIMIT), &reader)
            .await;
        made.keep.tried = made
            .keep
            .kept
            .as_ref()
            .map(|kept| kept.head.clone())
            .or(gave_way);
        if let Some(limit) = prime {
            made.prime(limit).await;
        }
        Ok(made)
    }

    /// The first reading of the tree ([`Self::new_primed`]), given up after `limit`. Its git calls and its file calls on the
    /// work tree end when it is given up, as those of a look do, and the lock files an ended git left are removed, so the first look
    /// finds the repository as a look finds it.
    async fn prime(&mut self, limit: Duration) {
        let started = Instant::now();
        self.scratch.give_up = Some(GiveUp::at(Some(tokio::time::Instant::now() + limit)));
        let read = self.scratch.tree().await;
        self.scratch.give_up = None;
        self.prime_note = Some(match read {
            Ok(tree) => {
                self.first_tree = Some(tree);
                Ok(started.elapsed())
            }
            Err(e) => {
                self.clear_stale_locks();
                Err(e)
            }
        });
    }

    /// Issue 1541: the engine process of a first session did not start, or ended before its prompt, so what the first reading found is no
    /// work. Whoever does not know that (a run that was cut off) does not call this, and every difference from the base stays work.
    pub fn nobody_worked(&mut self) {
        self.untouched = true;
    }

    /// Issue 1541: whether `tree` holds no work on the base: each path is as the base has it, or, after [`Self::nobody_worked`], as the first
    /// reading found it.
    async fn is_unworked(&self, tree: &str) -> Result<bool, String> {
        let scratch = &self.scratch;
        let differ = async |from: &str| {
            let names = [
                "diff-tree",
                "-r",
                "-z",
                "--name-only",
                "--no-renames",
                from,
                tree,
            ];
            let paths = scratch.read_bytes(&names).await?;
            let paths = paths.split(|b| *b == 0).filter(|p| !p.is_empty());
            Ok::<_, String>(
                paths
                    .map(<[u8]>::to_vec)
                    .collect::<std::collections::BTreeSet<_>>(),
            )
        };
        let changed = differ(&scratch.tree_of(&self.base).await?).await?;
        Ok(changed.is_empty()
            || match self.first_tree.as_ref().filter(|_| self.untouched) {
                Some(first) => changed.is_disjoint(&differ(first).await?),
                None => false,
            })
    }

    /// What came of the first reading of the tree, once: how long it took, or why it was given up. `None` when none was made.
    pub fn take_prime_note(&mut self) -> Option<Result<Duration, String>> {
        self.prime_note.take()
    }

    /// Why the copy just made holds the whole tree, once, when it does because the tree could not be staged in the index
    /// this repository keeps ([`Self::current_tree`]). Such a copy has no parent and lacks the files that only the base tracks and
    /// an ignore rule now matches; the run is told that a copy was stored, so the worker's log is where the difference is said.
    pub fn take_whole_note(&mut self) -> Option<String> {
        self.whole_note
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
    }

    /// Removes what no copy needs any more (the commits of earlier copies and the versions of files that changed again
    /// since), when a look hashed a changed tree since the last time and the marks of the repository ask for a clean-up
    /// ([`ScratchRepo::tidy`]: 64 MiB of loose objects, 6,700 loose objects or 64 MiB of packs more than after the last clean-up, or
    /// less than 1 GiB free on the disk). `git prune` keeps what `refs/heads/snapshot` and the private index name. It runs under the
    /// copy lock at the start of the look after one that hashed a changed tree, and of the copy of the end, never between a copy and
    /// its upload: the time from reading the tree to storing its copy is what it was without it, and the first copy of a session waits
    /// for nothing. The time it takes counts as git time for the spacing. What it could not do does not fail the copy: the caller logs
    /// it ([`Self::take_tidy_error`]). The repository of a read of a stopped session's storage never runs it.
    async fn tidy_if_due(&mut self) {
        if std::mem::take(&mut self.tidy_due) {
            self.tidy_error = self.scratch.tidy().await.err();
        }
    }

    /// What the last clean-up of the repository could not do ([`ScratchRepo::tidy`]), once.
    pub fn take_tidy_error(&mut self) -> Option<String> {
        self.tidy_error.take()
    }

    /// Other marks for the clean-up of this repository than those of a run ([`TidyMarks::RUN`]); tests.
    pub fn set_tidy_marks(&mut self, marks: TidyMarks) {
        self.scratch.set_tidy_marks(marks);
    }

    /// The copies of this session go on counting after `before`, the number of the newest copy the run saved before the session.
    /// Called once, before the first copy.
    pub fn count_from(&mut self, before: u32) {
        self.count = before;
    }

    /// Issue 1428: whether the copies left the root volume ([`Self::move_to`]).
    pub fn is_moved(&self) -> bool {
        self.moved
    }

    /// Issue 1428: the part of this repository whose write the storage refused in the last copy, once, when the copy failed with `e`
    /// and `e` holds the error of such a refusal: a step of that copy that wrote the part named it ([`PrivateWrite`],
    /// [`refused_own_write`]). Every refusal of the copy is kept, so a refusal that the copy got past (the staging tried again, the whole
    /// tree after a `write-tree` that failed) hides none that came after it, in that copy or in a later one. `None` only when no
    /// refusal of the copy is in `e`: the copy failed for another reason (a read of a file of the work tree, a git call that writes
    /// nothing here, a look that was given up, a lock another git holds), or it did not fail. Only such a refusal moves the copies. The
    /// refusals of the copy are forgotten with this call.
    pub fn take_refused_write(&self, e: &str) -> Option<PrivateWrite> {
        let tagged = std::mem::take(&mut *self.refused.lock().unwrap_or_else(|p| p.into_inner()));
        tagged
            .into_iter()
            .find(|(_, text)| !text.is_empty() && e.contains(text.as_str()))
            .map(|(part, _)| part)
    }

    /// Issue 1428: `e` is the error of a step of the copy in progress that writes `part` of this repository; when it says that the
    /// storage refused that write ([`refused_own_write`]), the part and `e` are kept for [`Self::take_refused_write`], beside every
    /// earlier refusal of the copy.
    fn tag_refusal(&self, part: PrivateWrite, e: String) -> String {
        if refused_own_write(&self.git_dir, &e) {
            self.refused
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push((part, e.clone()));
        }
        e
    }

    /// Issue 1428: a copy starts: no refusal of an earlier copy is one of this copy's.
    fn forget_refusals(&self) {
        self.refused
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }

    /// The private repository the copies are made in now: `<agent_data>/snapshot.git`, or the one of [`Self::move_to`].
    pub fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    /// Issue 1428: the copies leave the private repository on the root volume, which refused a write of a copy, for `git_dir` (the
    /// caller names `<workspace root>/<run>/copies.git`, in the run's own folder on the checkout's mount, beside the end bundle and
    /// outside the engine's folder). It is made by [`ScratchRepo::open`] as the root's is, with its alternate naming the work
    /// repository's objects only, never the root's repository, and its index is seeded with the base tree. The copies stay there
    /// for the rest of the session: a copy that fails there is tried again by the timer and never returns to the root volume.
    ///
    /// Its clean-up has the size marks only (64 MiB or 6,700 objects), never the free-space mark, because `statvfs` of the
    /// checkout's mount does not show its use. It keeps no pack ([`Self::set_keep_commits`]): the keep's rule reads `statvfs` too, and
    /// no later worker opens this repository. The next copy is made whatever changed. It stands on the parent a copy on the root volume
    /// would have (the engine's head when this repository reads it, else the last head a copy read, else the base; [`Self::commit_copy`]),
    /// so a later slice that the service starts from it finds the run's base behind it (`slice::check_restored`), and its bundle leaves
    /// out what the base holds. The numbers, the form and the floors are the session's. A move asked a second time does nothing.
    pub async fn move_to(&mut self, git_dir: PathBuf) -> Result<(), String> {
        if self.moved {
            return Ok(());
        }
        let mut scratch = ScratchRepo::open(git_dir.clone(), &self.repo)
            .await?
            .tuned()
            .await
            .with_listed_gate();
        scratch.set_tidy_marks(TidyMarks {
            free_bytes: 0,
            ..self.scratch.marks
        });
        let cwd = git_dir.parent().unwrap_or(Path::new("/")).to_path_buf();
        git_with_env(
            &cwd,
            &["config", "core.logAllRefUpdates", "false"],
            &[("GIT_DIR", &git_dir)],
        )
        .await
        .map_err(ws)?;
        scratch.seed(&self.base).await?;
        scratch.git_dir_reader = GitDirQuestion(self.scratch.git_dir_reader.0.clone());
        self.scratch = scratch;
        self.git_dir = git_dir;
        self.set_keep_commits(false);
        self.last_tree.clear();
        self.head_before_copy = None;
        self.gave_up = false;
        self.tidy_due = false;
        self.moved = true;
        Ok(())
    }

    /// What the bundles of this session's copies hold. Called once, before the first copy.
    pub fn set_form(&mut self, form: BundleForm) {
        self.form = form;
    }

    /// The commits a copy above the floor leaves out with everything they reach: heads of the bundle the run started from,
    /// read from that bundle's own header, each of which this repository can read ([`Self::has_commit`]). Every reader of a copy has
    /// everything those heads reach once it has taken the base, so any of them is a sound floor and no ancestor check is needed. Called
    /// once, before the first copy; an id that is no full object id is left out.
    pub fn set_floors(&mut self, floors: Vec<String>) {
        self.floors = floors
            .into_iter()
            .filter(|f| object_id(f).is_ok())
            .collect();
    }

    /// The copy just made could not be stored: the next look copies the tree again, whether it changed or not, so a tree whose
    /// upload failed is not left without a copy until its next change. Nor is the engine's head that copy was made on: the
    /// look after it reads the head and stands its copy on it, and the head the session compares with is again the one it compared
    /// with before the copy that was not stored ([`Self::copy_head`]), so that head stays another head until a copy of it is stored.
    pub fn forget_last(&mut self) {
        self.last_tree.clear();
        if let Some(before) = self.head_before_copy.take() {
            self.copy_head = before;
        }
    }

    /// Issue 1358: runs `work`, the step of a look between the number of the copy it just made and its store (the hash of its bundle),
    /// and gives that number back when the step fails or is dropped before it has ended (the end of the engine's turn aborts the copy
    /// task, and the look is dropped where it waits). Such a copy sent nothing to the bucket, so no record or bundle carries its number:
    /// the next copy takes it, and the tree is copied again as after a copy that was not stored ([`Self::forget_last`]). A step that
    /// ended keeps the number: from the store on, the bundle may be in the bucket under it, and giving it back would let two copies
    /// carry one number.
    pub async fn before_send<T, F: std::future::Future<Output = Result<T, String>>>(
        &mut self,
        work: F,
    ) -> Result<T, String> {
        /// Gives the number back when it is dropped armed: the step failed, or it was dropped before it ended.
        struct GiveBack<'a> {
            snapshotter: &'a mut Snapshotter,
            armed: bool,
        }
        impl Drop for GiveBack<'_> {
            fn drop(&mut self) {
                if self.armed {
                    self.snapshotter.count = self.snapshotter.count.saturating_sub(1);
                    self.snapshotter.forget_last();
                }
            }
        }
        let mut give_back = GiveBack {
            snapshotter: self,
            armed: true,
        };
        let done = work.await;
        give_back.armed = done.is_err();
        done
    }

    /// Removes the lock files a killed git left ([`STALE_LOCKS`]). The copy task is aborted when the engine stops and its git children are
    /// killed with it; only agentd uses this repository, one caller at a time, so a lock found here belongs to no living process.
    pub fn clear_stale_locks(&self) {
        for lock in STALE_LOCKS {
            let _ = std::fs::remove_file(self.git_dir.join(lock));
        }
    }

    /// [`ScratchRepo::tree`], or [`ScratchRepo::whole_tree`] when the index this repository keeps cannot be written as a tree any more (its
    /// entries name objects of the engine's store, and the engine removed it).
    ///
    /// A `git add` that failed is no such index. A git that died in the middle of it (a bus error on a file that was rewritten in
    /// place while git read it) leaves `index.lock`, and so does a git that was ended. The copy of the whole tree was then made in its
    /// place: it left out the files that only the kept index tracks, the look said that its copy was stored, the lock stayed, and the
    /// next look could not stage at all. So the lock files are removed as soon as a staging has failed (the git that held them has
    /// ended: only agentd uses this repository, one caller at a time) and the tree is staged once more in the kept index. Only when
    /// that fails too is the copy the whole tree, as before: a look that can make a copy never makes none. A look that was given up
    /// stages nothing a second time. No lock file is left behind by a staging that failed, whatever the look then says.
    ///
    /// A copy of the whole tree that is made because the staging failed twice lacks the files that only the base tracks and an
    /// ignore rule now matches, and the run is told that a copy was stored. The reason is kept for the worker's log
    /// ([`Self::take_whole_note`]), so that whoever reads why such a copy has no parent finds it.
    async fn current_tree(&self) -> Result<String, String> {
        // Issue 1428: the staging and the tree write the index this repository keeps and its objects.
        let staged = match self.scratch.stage().await {
            Ok(()) => Ok(()),
            Err(e) => {
                let e = self.tag_refusal(PrivateWrite::of_staging(&e), e);
                self.clear_stale_locks();
                if self.scratch.given_up().await {
                    Err(e)
                } else {
                    self.scratch.stage().await.map_err(|_| {
                        self.clear_stale_locks();
                        e
                    })
                }
            }
        };
        let (e, staging_failed) = match staged {
            Ok(()) => match self.scratch.write_kept_tree().await {
                Ok(tree) => return Ok(tree),
                Err(e) => (self.tag_refusal(PrivateWrite::of_staging(&e), e), false),
            },
            Err(e) => (e, true),
        };
        match self.scratch.whole_tree().await {
            Ok(whole) => {
                if staging_failed {
                    *self.whole_note.lock().unwrap_or_else(|p| p.into_inner()) = Some(format!(
                        "the tree could not be staged in the index the worker keeps, at two tries ({e}); the copy holds the whole \
                         tree as it is now, without a parent and without the files that only the base tracks"
                    ));
                }
                Ok(whole)
            }
            Err(whole_error) => {
                self.clear_stale_locks();
                // Issue 1428: a copy of the whole tree that the storage refused is the copy's refusal, whatever made the tree of the
                // kept index fail (an index whose entries name objects no store holds any more): its error is the copy's error, so
                // the refusal moves the copies ([`Self::take_refused_write`]).
                let whole_error =
                    self.tag_refusal(PrivateWrite::of_staging(&whole_error), whole_error);
                if refused_own_write(&self.git_dir, &whole_error)
                    && !refused_own_write(&self.git_dir, &e)
                {
                    // The kept index failed for another reason (its tree names objects no store holds): the copy failed with the
                    // whole tree's refusal. A kept index the storage refused keeps its own error, which `tag_refusal` named too.
                    Err(whole_error)
                } else {
                    Err(e)
                }
            }
        }
    }

    /// Issue 1345: [`Self::current_tree`], with what the engine's index tracks under a folder the worker lists put in first
    /// ([`ScratchRepo::keep_listed_tracked`]); when entries were put in, the tree is read once more. The step helps the copy and never
    /// fails it (root invariant 9): an error leaves the index as it was, the copy holds what it held before this step, the error is
    /// noted once for the worker's log ([`Self::take_listed_note`]) until a step goes through again, and nothing marks the step as
    /// done, so the next look and the copy of the end try it again.
    async fn tree_with_listed(&self) -> Result<String, String> {
        let tree = self.current_tree().await?;
        let (put_in, failed) = match self.scratch.keep_listed_tracked(&tree).await {
            Ok(answer) => answer,
            Err(e) => (false, Some(e)),
        };
        match failed {
            None => self.listed_failing.store(false, Ordering::SeqCst),
            Some(e) => {
                if !self.listed_failing.swap(true, Ordering::SeqCst) {
                    *self.listed_note.lock().unwrap_or_else(|p| p.into_inner()) = Some(e);
                }
            }
        }
        if put_in {
            return self.current_tree().await;
        }
        Ok(tree)
    }

    /// Issue 1345: why the step that puts in what the engine's index tracks under a listed folder failed, once for each streak of
    /// failures ([`Self::tree_with_listed`]). The copy was made all the same, without the files of that step.
    pub fn take_listed_note(&mut self) -> Option<String> {
        self.listed_note
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
    }

    /// The engine's `HEAD`, while `.git` is the repository's own directory ([`git_dir_problem`]) and this repository can read that commit.
    /// `None` when the engine removed or replaced `.git`: agentd then runs no git in the engine's repository.
    async fn engine_head(&self) -> Option<String> {
        let head = self.engine_head_named().await?;
        self.scratch.has_commit(&head).await.then_some(head)
    }

    /// What the engine's `HEAD` names, while `.git` is the repository's own directory: the one file call that asks so and
    /// one `git rev-parse` in the engine's repository ([`Self::engine_head_id`]). Whether this repository can read that commit is
    /// not asked: a look at an unchanged tree whose head stands where the last copy found it starts no second git call for the
    /// head. `None` when the engine removed or replaced `.git`, when the head names no commit yet and when it cannot be read.
    async fn engine_head_named(&self) -> Option<String> {
        let (repo, is_own) = (self.repo.clone(), self.scratch.git_dir_reader.0.clone());
        let own = self
            .scratch
            .on_tree("its git directory", move || is_own(&repo))
            .await
            .ok()?;
        if !own {
            return None;
        }
        self.engine_head_id().await
    }

    /// What the engine's `HEAD` names: one `git rev-parse` in the engine's repository and no file call of agentd. The caller has
    /// asked whether `.git` is the repository's own directory: a look under the flag of its file calls ([`Self::engine_head`]),
    /// the keep at once under the flag of the packs' read ([`ScratchRepo::engine_packs_if_own`]). Whether this repository can
    /// read that commit is not asked.
    async fn engine_head_id(&self) -> Option<String> {
        self.scratch
            .git(&self.repo, &["rev-parse", "HEAD"], &[])
            .await
            .ok()
    }

    /// The commit of copy `n` and its tree: `tree` on `parent` when this repository can read `parent`. Else
    /// a commit with no parent of the tree as
    /// [`ScratchRepo::whole_tree`] hashes it, whose bundle holds the whole tree itself. Run from agentd's own directory.
    async fn commit_copy(
        &self,
        tree: String,
        parent: Option<&str>,
        n: u32,
    ) -> Result<(String, String), String> {
        self.commit_with(tree, parent, &format!("harness: snapshot {n}"))
            .await
    }

    /// [`Self::commit_copy`] with the subject of the commit given. Issue 1428: a copy in the moved repository ([`Self::move_to`]), the
    /// first one too, is made the same way: its alternate reads the engine's commits, so it stands on `parent` as a copy on the root
    /// volume does.
    async fn commit_with(
        &self,
        tree: String,
        parent: Option<&str>,
        message: &str,
    ) -> Result<(String, String), String> {
        let gd: &Path = &self.git_dir;
        let cwd = self.git_dir.parent().unwrap_or(Path::new("/"));
        if let Some(parent) = parent
            && self.scratch.has_commit(parent).await
        {
            let commit = self
                .scratch
                .git(
                    cwd,
                    &["commit-tree", &tree, "-p", parent, "-m", message],
                    &[("GIT_DIR", gd)],
                )
                .await
                .map_err(|e| self.tag_refusal(PrivateWrite::Objects, ws(e)))?;
            return Ok((commit, tree));
        }
        let whole = self
            .scratch
            .whole_tree()
            .await
            .map_err(|e| self.tag_refusal(PrivateWrite::of_staging(&e), e))?;
        let commit = self
            .scratch
            .git(
                cwd,
                &["commit-tree", &whole, "-m", message],
                &[("GIT_DIR", gd)],
            )
            .await
            .map_err(|e| self.tag_refusal(PrivateWrite::Objects, ws(e)))?;
        Ok((commit, whole))
    }

    /// Writes the bundle of `refs/heads/snapshot` and returns where it is and its size. Run from agentd's own directory.
    ///
    /// With [`BundleForm::AboveFloor`] and a floor the bundle leaves out what the floors reach ([`Self::write_bundle_above`]).
    /// In every other case, and whenever that path fails or says that this copy must be whole, the bundle holds everything the copy's
    /// commit reaches, as it always did: a copy is never lost to the form it was to have.
    ///
    /// The answer also says which of the three bundles was written ([`Written`]): above the floors, with the length of
    /// its header, above the head's own parents, or whole. The form of the keep indexes only a bundle above the floors
    /// ([`Self::keep_commits`]).
    async fn write_bundle(&self, form: BundleForm) -> Result<(PathBuf, u64, Written), String> {
        let bundle = self.git_dir.join("snapshot.bundle");
        if form == BundleForm::AboveFloor
            && !self.floors.is_empty()
            && let Ok(Some((bytes, written))) = self.write_bundle_above(&bundle).await
        {
            return Ok((bundle, bytes, written));
        }
        let gd: &Path = &self.git_dir;
        let cwd = self.git_dir.parent().unwrap_or(Path::new("/"));
        let _ = std::fs::remove_file(&bundle);
        self.scratch
            .git(
                cwd,
                &[
                    "bundle",
                    "create",
                    "-q",
                    bundle.to_str().unwrap_or_default(),
                    "refs/heads/snapshot",
                ],
                &[("GIT_DIR", gd)],
            )
            .await
            .map_err(ws)?;
        let bytes = std::fs::metadata(&bundle).map_err(io)?.len();
        Ok((bundle, bytes, Written::Whole))
    }

    /// Writes the bundle of `refs/heads/snapshot` without what the floors reach, and returns its size and what was
    /// left out ([`Written`]); `None` when this copy must be whole. An error is a git call that failed, and the caller then writes the bundle whole too.
    ///
    /// What is left out: when the copy's commit is above the floors (`git rev-list --count refs/heads/snapshot ^<floor>...` answers 1
    /// or more), the floors. When it answers 0 the ref names a commit the base holds, which only the copy of the end does (a session
    /// that changed no file and made no commit, a continued run, a reset to an earlier commit): git refuses a bundle with nothing in
    /// it, so the head's own parents are left out instead (`refs/heads/snapshot^@`). The ref still names the session's final head, the
    /// bundle holds that one commit, and what it needs are the head's parents, which the base holds. A root commit has no parent: its
    /// copy is whole. A count that fails is no zero.
    ///
    /// git writes the commits it left out as prerequisite lines of the bundle's header (bundle version 2). The header is read back:
    /// one that cannot be read, or that is longer than [`THIN_HEADER_MAX`], makes the copy whole.
    async fn write_bundle_above(&self, bundle: &Path) -> Result<Option<(u64, Written)>, String> {
        let gd: &Path = &self.git_dir;
        let cwd = self.git_dir.parent().unwrap_or(Path::new("/"));
        let below_floors: Vec<String> = self.floors.iter().map(|f| format!("^{f}")).collect();
        // The two git calls of a look that walk the run's commits read the kept pack, when this look may
        // ([`Self::keep_check`]). It is an object folder beside this repository's own store, named for these calls alone.
        let kept_dir = self.git_dir.join(KEPT_DIR);
        let mut envs: Vec<(&str, &Path)> = vec![("GIT_DIR", gd)];
        if self.keep.use_kept {
            envs.push(("GIT_ALTERNATE_OBJECT_DIRECTORIES", &kept_dir));
        }
        let mut count_args = vec!["rev-list", "--count", "refs/heads/snapshot"];
        count_args.extend(below_floors.iter().map(String::as_str));
        let above: u64 = self
            .scratch
            .git(cwd, &count_args, &envs)
            .await
            .map_err(ws)?
            .trim()
            .parse()
            .map_err(|_| "snapshot: git rev-list --count answered no number".to_string())?;
        let above_floors = above >= 1;
        let left_out: Vec<String> = if above_floors {
            below_floors
        } else {
            let parents = self
                .scratch
                .git(
                    cwd,
                    &["rev-parse", "refs/heads/snapshot^@"],
                    &[("GIT_DIR", gd)],
                )
                .await
                .map_err(ws)?;
            let parents: Vec<String> = parents
                .split_whitespace()
                .filter(|p| object_id(p).is_ok())
                .map(|p| format!("^{p}"))
                .collect();
            if parents.is_empty() {
                return Ok(None);
            }
            parents
        };
        let _ = std::fs::remove_file(bundle);
        let mut args = vec![
            "bundle",
            "create",
            "-q",
            "--version=2",
            bundle.to_str().unwrap_or_default(),
            "refs/heads/snapshot",
        ];
        args.extend(left_out.iter().map(String::as_str));
        self.scratch.git(cwd, &args, &envs).await.map_err(ws)?;
        // The header as a reader will see it: it must end inside the bytes every reader takes, and say what the bundle needs.
        let mut prefix = Vec::new();
        std::fs::File::open(bundle)
            .map_err(io)?
            .take(harness_protocol::bundle_header::HEADER_BYTES_MAX)
            .read_to_end(&mut prefix)
            .map_err(io)?;
        let header_len = prefix
            .windows(2)
            .position(|w| w == b"\n\n")
            .map(|at| at + 2);
        let header = match (harness_protocol::bundle_header::needs(&prefix), header_len) {
            (Ok(_), Some(len)) if len <= THIN_HEADER_MAX => len as u64,
            _ => return Ok(None),
        };
        let written = if above_floors {
            Written::AboveFloors { header }
        } else {
            Written::AboveParents
        };
        Ok(Some((
            std::fs::metadata(bundle).map_err(io)?.len(),
            written,
        )))
    }

    /// The private repository of a read of a stopped session's storage, `<dir>/snapshot.git`, for the work tree at `repo`. Unlike
    /// [`Self::new`] it is made whether or not the history can be read: the engine may have removed or replaced `.git` before its session
    /// was stopped, and the tree is still the work. Nothing is run in the engine's repository here and nothing is written to it, ever.
    pub async fn for_read_back(dir: &Path, repo: &Path, base: &str) -> Result<Self, String> {
        let git_dir = dir.join("snapshot.git");
        let scratch = ScratchRepo::open(git_dir.clone(), repo)
            .await?
            .with_listed_gate();
        Ok(Self {
            scratch,
            git_dir,
            repo: repo.to_path_buf(),
            base: base.to_string(),
            last_tree: String::new(),
            last_parent: None,
            copy_head: None,
            head_before_copy: None,
            count: 0,
            tidy_error: None,
            tidy_due: false,
            gave_up: false,
            prime_note: None,
            first_tree: None,
            untouched: false,
            whole_note: std::sync::Mutex::new(None),
            form: BundleForm::Whole,
            floors: Vec::new(),
            keep: KeepState::default(),
            steps: LookSteps::default(),
            listed_note: std::sync::Mutex::new(None),
            listed_failing: AtomicBool::new(false),
            moved: false,
            refused: std::sync::Mutex::new(Vec::new()),
        })
    }

    /// The copy of a read of a stopped session's storage: the tree as the storage holds it, as one commit on `refs/heads/snapshot`
    /// and the bundle of that ref, made like a copy of the copy task. Its parent is the engine's `HEAD` when the run's base is behind
    /// it, else `start_head` (the commit the session started on) when this repository can read it. With neither, the history cannot be
    /// read and the copy holds the whole tree with no parent ([`ScratchRepo::whole_tree`]): the tree is never thrown away because
    /// `.git` is gone. The tree is hashed twice; equal trees are a stable copy, and when they differ the pair is hashed once more. The
    /// commit's subject names the session and carries no copy number. Every git call and every file call on the work tree ends when
    /// `give_up` says so.
    pub async fn read_back(
        &mut self,
        start_head: &str,
        session: u32,
        give_up: &GiveUp,
    ) -> Result<ReadBack, String> {
        self.scratch.give_up = Some(give_up.clone());
        let made = self.read_back_kept(start_head, session).await;
        self.scratch.give_up = None;
        made
    }

    async fn read_back_kept(&mut self, start_head: &str, session: u32) -> Result<ReadBack, String> {
        let gd: &Path = &self.git_dir;
        let cwd = self.git_dir.parent().unwrap_or(Path::new("/"));
        let base = self.base.clone();
        let parent = match self.engine_head().await {
            Some(head) if self.behind(&base, &head).await => Some(head),
            _ if self.scratch.has_commit(start_head).await => Some(start_head.to_string()),
            _ => None,
        };
        // What the base tracks stays tracked whatever an ignore rule says, while the base can be read.
        if parent.is_some() && self.scratch.has_commit(&base).await {
            let index = self.git_dir.join("index");
            let _ = self
                .scratch
                .git(cwd, &["read-tree", &base], &self.scratch.envs(&index))
                .await;
        }
        // Issue 1345: and so does what the engine's index tracks under a folder the worker lists ([`Self::tree_with_listed`]).
        let first = self.tree_with_listed().await?;
        let second = self.current_tree().await?;
        let (seen, mut stable) = if first == second {
            (second, true)
        } else {
            let third = self.current_tree().await?;
            let fourth = self.current_tree().await?;
            let same = third == fourth;
            (fourth, same)
        };
        let (commit, tree) = self
            .commit_with(
                seen.clone(),
                parent.as_deref(),
                &format!("harness: read back {session}"),
            )
            .await?;
        // A copy without a parent hashes the tree once more, into an index of its own: a tree that moved since is not a stable one.
        stable = stable && tree == seen;
        let parent = self
            .scratch
            .read(&["rev-parse", "--verify", "-q", &format!("{commit}^")])
            .await
            .ok()
            .filter(|p| !p.is_empty());
        self.scratch
            .git(
                cwd,
                &["update-ref", "refs/heads/snapshot", &commit],
                &[("GIT_DIR", gd)],
            )
            .await
            .map_err(ws)?;
        // The read-back bundle holds the whole history, whatever the form of a session's copies is.
        let (bundle, bundle_bytes, _) = self.write_bundle(BundleForm::Whole).await?;
        Ok(ReadBack {
            commit,
            tree,
            parent,
            stable,
            bundle,
            bundle_bytes,
        })
    }

    /// Whether the commit `ancestor` is behind the commit `head` in what this repository can read.
    async fn behind(&self, ancestor: &str, head: &str) -> bool {
        object_id(ancestor).is_ok()
            && object_id(head).is_ok()
            && self
                .scratch
                .read(&["merge-base", "--is-ancestor", ancestor, head])
                .await
                .is_ok()
    }

    /// How many files the tree `tree` holds and how many bytes they have.
    pub async fn totals(&self, tree: &str) -> Result<(u64, u64), String> {
        let files = self.scratch.files_of(tree).await?;
        let bytes = files.values().map(|(_, n)| *n).sum();
        Ok((files.len() as u64, bytes))
    }

    /// Whether this repository can read the commit `commit`, from its own objects or the engine's store.
    pub async fn has_commit(&self, commit: &str) -> bool {
        self.scratch.has_commit(commit).await
    }

    /// Brings the copy in the bundle `bundle` (its `refs/heads/snapshot`) into this repository and returns its commit: the saved
    /// copy a read compares with.
    pub async fn fetch_copy(&self, bundle: &Path) -> Result<String, String> {
        let gd: &Path = &self.git_dir;
        let cwd = self.git_dir.parent().unwrap_or(Path::new("/"));
        self.scratch
            .git(
                cwd,
                &[
                    "fetch",
                    "-q",
                    "--no-tags",
                    bundle.to_str().unwrap_or_default(),
                    "+refs/heads/snapshot:refs/baseline/snapshot",
                ],
                &[("GIT_DIR", gd)],
            )
            .await
            .map_err(ws)?;
        self.scratch
            .read(&["rev-parse", "--verify", "refs/baseline/snapshot^{commit}"])
            .await
    }

    /// Brings what the bundle the run started from holds into this repository (every ref of `bundle` under `refs/base/`),
    /// so that a saved copy that needs it can be fetched ([`Self::fetch_copy`]) when the stopped session's own store no longer
    /// holds it. Nothing reads those refs afterwards.
    pub async fn fetch_base(&self, bundle: &Path) -> Result<(), String> {
        let gd: &Path = &self.git_dir;
        let cwd = self.git_dir.parent().unwrap_or(Path::new("/"));
        self.scratch
            .git(
                cwd,
                &[
                    "fetch",
                    "-q",
                    "--no-tags",
                    bundle.to_str().unwrap_or_default(),
                    "+refs/*:refs/base/*",
                ],
                &[("GIT_DIR", gd)],
            )
            .await
            .map(|_| ())
            .map_err(ws)
    }

    /// Compares the tree `copy_tree` of a copy read back with the saved copy `baseline` (a commit this repository can read).
    ///
    /// A file of the copy read back that is a strict prefix of the same file in the saved copy is counted (`regressed`): the saved copy
    /// holds more of it than the storage did, which is what an open, unsynced file leaves. The bytes are compared only when the file on
    /// the storage is the shorter one; a pair whose longer side is above `max_prefix_bytes` is counted unread. A shorter file that is no
    /// prefix and a longer file are not counted.
    ///
    /// A file that the saved copy holds and the copy read back lacks is counted with them when the commit below the saved copy does
    /// not hold it either: the saved copy added the file, and the storage does not have it. A working session's copy reads the tree
    /// through the machine's file cache, so it can hold a file that never reached the storage. The same tree is left by an engine that
    /// removed a file it had just made, so this is doubt and no proof, and on doubt the run goes on from the saved copy. A file that
    /// the commit below already held and the storage lacks was removed since: a deletion, which is not counted. A saved copy without
    /// a commit below it has no earlier state to tell the two apart, and nothing is counted for it.
    ///
    /// A file of the copy read back that equals the file in the commit below the saved copy, while the saved copy holds another version,
    /// is counted too (`rewritten`): the storage holds the earlier version of a file that was rewritten in place. Only ids are compared.
    pub async fn compare(
        &self,
        copy_tree: &str,
        baseline: &str,
        max_prefix_bytes: u64,
        paths_shown: usize,
    ) -> Result<Compared, String> {
        let base_tree = self.scratch.tree_of(baseline).await?;
        if base_tree == copy_tree {
            return Ok(Compared {
                same: true,
                ..Compared::default()
            });
        }
        let base_files = self.scratch.files_of(&base_tree).await?;
        let copy_files = self.scratch.files_of(copy_tree).await?;
        // The commit below the saved copy, when it has one. A saved copy without a parent has no earlier version to compare with; a
        // parent that cannot be read is an error, so the comparison is unknown and never "done" with a check left out.
        let parents = self
            .scratch
            .read(&["rev-list", "--parents", "-n", "1", baseline])
            .await?;
        let below = match parents.split_whitespace().nth(1) {
            Some(parent) => {
                let tree = self.scratch.tree_of(parent).await?;
                Some(self.scratch.files_of(&tree).await?)
            }
            None => None,
        };
        let mut found = Compared::default();
        let show = |paths: &mut Vec<String>, path: &[u8]| {
            if paths.len() < paths_shown {
                paths.push(scrub_detail(&String::from_utf8_lossy(path)));
            }
        };
        for (path, (copy_blob, copy_bytes)) in &copy_files {
            let Some((base_blob, base_bytes)) = base_files.get(path) else {
                continue;
            };
            if base_blob == copy_blob {
                continue;
            }
            if below
                .as_ref()
                .and_then(|files| files.get(path))
                .is_some_and(|(blob, _)| blob == copy_blob)
            {
                found.rewritten += 1;
                show(&mut found.rewritten_paths, path);
            }
            if copy_bytes < base_bytes {
                let prefix = if *base_bytes > max_prefix_bytes || *copy_bytes == 0 {
                    true
                } else {
                    let long = self
                        .scratch
                        .read_bytes(&["cat-file", "blob", base_blob])
                        .await?;
                    let short = self
                        .scratch
                        .read_bytes(&["cat-file", "blob", copy_blob])
                        .await?;
                    long.starts_with(&short)
                };
                if prefix {
                    found.regressed += 1;
                    show(&mut found.regressed_paths, path);
                }
            }
        }
        // The files the saved copy added that the storage lacks.
        if let Some(below) = &below {
            for path in base_files.keys() {
                if !copy_files.contains_key(path) && !below.contains_key(path) {
                    found.regressed += 1;
                    show(&mut found.regressed_paths, path);
                }
            }
        }
        Ok(found)
    }

    /// The copy of the session's end, made when the engine and everything it started have stopped. With `head` (the session's
    /// final head, once the end commit is made) the `snapshot` ref names that commit itself: the copy is the head a delivery is planned
    /// from. Without one (the end commit failed, or agentd may run no git in the checkout) the copy is the tree as it is, on the last
    /// head a periodic copy read: no git call reads the engine's repository for it. When that head cannot
    /// be read any more (the engine removed or replaced `.git`) the copy holds the whole tree and has no parent ([`Self::commit_copy`]).
    /// A tree without work on the base ([`Self::is_unworked`]) makes no commit: the copy names the base (issue 1541).
    /// A copy is made whether or not the tree changed, so the newest record always says what the end state is.
    ///
    /// It starts with the clean-up a look left due ([`Self::tidy_if_due`]), after the lock files are cleared. Before
    /// both, a kept pack gives way on a short disk ([`Self::keep_gives_way`]).
    pub async fn final_copy(&mut self, head: Option<&str>) -> Result<SnapshotMade, String> {
        self.final_copy_with(head, false).await
    }

    /// Issue 1148: [`Self::final_copy`] for an end commit that left untracked files out of `head`. The copy holds the tree as it is, as a copy
    /// commit (`harness: snapshot <n>`) on top of `head`, so the files the commit left out are in it (root invariant 9); a tree that equals
    /// the head's is the head itself.
    pub async fn final_copy_whole(&mut self, head: &str) -> Result<SnapshotMade, String> {
        self.final_copy_with(Some(head), true).await
    }

    async fn final_copy_with(
        &mut self,
        head: Option<&str>,
        whole: bool,
    ) -> Result<SnapshotMade, String> {
        // The copy of the end times its steps as a look does, for the worker's save line ([`Self::take_look_steps`]); it reads no
        // head of the engine, so `head` stays 0.
        self.steps = LookSteps::default();
        // Issue 1428: a refusal a step of an earlier copy named is no refusal of this one.
        self.forget_refusals();
        let at = Instant::now();
        // The copy of the end has its caller's budget; a look that was aborted in the middle must not leave its own limit behind.
        self.scratch.give_up = None;
        // Root invariant 9 over the keep comes first: on a short disk the bytes of a kept pack are the copy's.
        self.keep_gives_way();
        self.clear_stale_locks();
        // The copy of the end reads no kept pack and keeps none: nothing is in front of it, and a delivery is planned from it.
        self.keep.use_kept = false;
        self.tidy_if_due().await;
        self.steps.tidy = at.elapsed();
        let made = self.final_copy_kept(head, whole).await;
        self.tidy_due = true;
        made
    }

    async fn final_copy_kept(
        &mut self,
        head: Option<&str>,
        whole: bool,
    ) -> Result<SnapshotMade, String> {
        let gd: &Path = &self.git_dir;
        let cwd = self.git_dir.parent().unwrap_or(Path::new("/"));
        let n = self.count + 1;
        let read_unix = now_unix();
        let at = Instant::now();
        // Issue 1345: a copy of the tree holds every file the engine's index tracks under a folder the worker lists
        // ([`Self::tree_with_listed`]).
        let tree = match head {
            Some(head) if !whole => self.scratch.tree_of(head).await?,
            _ => self.tree_with_listed().await?,
        };
        self.steps.tree = at.elapsed();
        let at = Instant::now();
        let (commit, tree) = match head {
            Some(head) if !whole => (head.to_string(), tree),
            Some(head) => {
                if tree == self.scratch.tree_of(head).await? {
                    (head.to_string(), tree)
                } else {
                    // Issue 1428: also after a move, the copy on top of the end commit stands on it: a later session carries the
                    // files it adds only from a copy whose one parent is that head (`slice::carry_into_tree`).
                    self.commit_copy(tree, Some(head), n).await?
                }
            }
            None => {
                let parent = self
                    .last_parent
                    .clone()
                    .unwrap_or_else(|| self.base.clone());
                // Issue 1541: a tree without work on the base is the base, so the copy of a session that changed nothing is no work.
                if parent == self.base && self.is_unworked(&tree).await == Ok(true) {
                    (parent, tree)
                } else {
                    self.commit_copy(tree, Some(&parent), n).await?
                }
            }
        };
        self.scratch
            .git(
                cwd,
                &["update-ref", "refs/heads/snapshot", &commit],
                &[("GIT_DIR", gd)],
            )
            .await
            .map_err(|e| self.tag_refusal(PrivateWrite::Refs, ws(e)))?;
        self.steps.commit = at.elapsed();
        let at = Instant::now();
        let (bundle, bundle_bytes, _) = self
            .write_bundle(self.form)
            .await
            .map_err(|e| self.tag_refusal(PrivateWrite::Bundle, e))?;
        self.steps.bundle = at.elapsed();
        self.last_tree = tree;
        // The copy of the end is no copy of a look: nothing is put back for it.
        self.head_before_copy = None;
        self.count = n;
        Ok(SnapshotMade {
            commit,
            base: self.base.clone(),
            bundle,
            count: n,
            final_copy: true,
            bundle_bytes,
            read_unix,
            digest: None,
        })
    }

    /// Takes a snapshot of the tree as it is now; `None` when it equals the last one and the engine's HEAD is the commit the
    /// session compares with. Its parent is the engine's HEAD
    /// ([`Self::engine_head`]); without one, the last head a copy read, as for the copy of the end; a parent
    /// this repository cannot read makes the copy hold the whole tree ([`Self::commit_copy`]).
    ///
    /// It starts with [`Self::tidy_if_due`] when the look before it hashed a changed tree, also when a later step of that look failed,
    /// so the objects of earlier copies never pile up; after a look at an unchanged tree, which wrote nothing, there is none.
    pub async fn snapshot(&mut self) -> Result<Option<SnapshotMade>, String> {
        self.scratch.give_up = None;
        self.look().await
    }

    /// [`Self::snapshot`] for a look of the copy task: every git call and every file call on the work tree ends when `give_up`
    /// says so, with an error that names the call. Lock files that a git which was ended in an earlier look left are removed first.
    pub async fn snapshot_until(
        &mut self,
        give_up: &GiveUp,
    ) -> Result<Option<SnapshotMade>, String> {
        self.scratch.give_up = Some(give_up.clone());
        if std::mem::take(&mut self.gave_up) {
            self.clear_stale_locks();
        }
        let made = self.look().await;
        self.scratch.give_up = None;
        if made.is_err() {
            // A git of this look may have been ended in the middle: the next look starts from a repository without its lock files.
            self.gave_up = true;
        }
        made
    }

    async fn look(&mut self) -> Result<Option<SnapshotMade>, String> {
        self.steps = LookSteps::default();
        // Issue 1428: a refusal a step of an earlier copy named is no refusal of this one.
        self.forget_refusals();
        let at = Instant::now();
        // Root invariant 9 over the keep comes first, before anything is written into the private repository.
        self.keep_gives_way();
        // What the engine's packs are when a look of the timer starts, for the keep that may follow it at once.
        let packs_read = self.note_look_packs().await;
        self.tidy_if_due().await;
        self.steps.tidy = at.elapsed().saturating_sub(packs_read);
        self.steps.head = packs_read;
        let made = self.snapshot_kept().await;
        if !matches!(made, Ok(None)) {
            self.tidy_due = true;
        }
        made
    }

    async fn snapshot_kept(&mut self) -> Result<Option<SnapshotMade>, String> {
        let read_unix = now_unix();
        self.keep.rest_head = None;
        self.keep.due_at_once = false;
        let at = Instant::now();
        // Issue 1345: with what the engine's index tracks under a folder the worker lists in `.git/info/exclude` that the index this
        // repository keeps lacks (the engine committed or staged them with `git add -f`), so the copy holds every file the end commit
        // would take in from there; a file only staged there changes no file of the tree that `add -A` reads.
        let tree = self.tree_with_listed().await?;
        self.steps.tree = at.elapsed();
        // A commit that changes no file is work of the run, and the engine's `.git` is no part of the tree. So the engine's
        // head is read before the trees are compared, with the one git call a copy makes for it anyway, and a look whose tree is
        // the last copy's goes on to a copy when the head is another commit than the one the session compares with
        // ([`Self::copy_head`]): a commit of files that a copy holds, an amended message, a rebase to the same tree, a reset. A
        // head that names no commit yet or that cannot be read is no other commit: such a look stores nothing for the head,
        // fails nothing, and leaves what the next look compares with. The read is part of the look's git work.
        let at = Instant::now();
        let named = self.engine_head_named().await;
        self.steps.head += at.elapsed();
        let same_tree = tree == self.last_tree;
        let moved = named
            .as_ref()
            .is_some_and(|id| self.copy_head.as_ref() != Some(id));
        if same_tree && !moved {
            return Ok(None);
        }
        let gd: &Path = &self.git_dir;
        let at = Instant::now();
        let head = match named {
            Some(id) if self.scratch.has_commit(&id).await => Some(id),
            _ => None,
        };
        self.steps.head += at.elapsed();
        // A head this repository cannot read is nothing a copy can stand on, so with the tree as the last copy has it
        // there is nothing to store.
        if same_tree && head.is_none() {
            return Ok(None);
        }
        if self.keep.look_packs.is_some() {
            self.keep.look_head.clone_from(&head);
        }
        let parent = head
            .clone()
            .or_else(|| self.last_parent.clone())
            .unwrap_or_else(|| self.base.clone());
        let n = self.count + 1;
        let at = Instant::now();
        let (commit, tree) = self.commit_copy(tree, Some(&parent), n).await?;
        self.scratch
            .git(
                self.git_dir.parent().unwrap_or(Path::new("/")),
                &["update-ref", "refs/heads/snapshot", &commit],
                &[("GIT_DIR", gd)],
            )
            .await
            .map_err(|e| self.tag_refusal(PrivateWrite::Refs, ws(e)))?;
        self.steps.commit = at.elapsed();
        let at = Instant::now();
        self.keep_check(head.as_deref()).await;
        let (bundle, bundle_bytes, written) = self
            .write_bundle(self.form)
            .await
            .map_err(|e| self.tag_refusal(PrivateWrite::Bundle, e))?;
        self.steps.bundle = at.elapsed();
        // A look that read the kept pack is followed by no keep at once.
        self.keep.look_read_kept = self.keep.use_kept;
        self.steps.engine = self.keep.note_head(head.as_deref(), bundle_bytes, written);
        self.last_tree = tree;
        // The head this copy stands on is what the next look compares the engine's head with, once the copy is stored:
        // the head the session compared with until now is kept for a copy that is not ([`Self::forget_last`]).
        self.head_before_copy = Some(self.copy_head.clone());
        if head.is_some() {
            self.copy_head.clone_from(&head);
            self.last_parent = head;
        }
        self.count = n;
        Ok(Some(SnapshotMade {
            commit,
            base: self.base.clone(),
            bundle,
            count: n,
            final_copy: false,
            bundle_bytes,
            read_unix,
            digest: None,
        }))
    }
}

// ----: the kept pack of the run's commits -----------------------------------------------------------------------------------
//
// What costs in a look is loose objects: every copy above the base packs every commit the run made again, and git opens each loose
// object of those commits in the engine's store on the session's storage. So the objects of the run's commits that are in no pack
// are packed once into a folder of this repository on the worker's own disk (the keep), and the two git calls of a look that walk
// the run's commits read them there. Root invariant 9 binds every line: a keep never fails, delays, thins or loses a copy.
//
// - The pack is no part of this repository's own object store. It lies in `kept/pack/`, an object folder of its own that only
//   `rev-list --count` and `bundle create` of a look are given (`GIT_ALTERNATE_OBJECT_DIRECTORIES`). `add -A`, `write-tree`,
//   `commit-tree`, `prune`, `repack` and `count-objects` never see it, so the index, the refs and the loose objects of this
//   repository are what they are without a keep, and removing the kept pack at any moment leaves the repository of release 5.25.
//   In `objects/pack` the pack would make `git prune` remove the loose copy of a blob that it also holds, and when the pack is
//   replaced no store would hold a blob the index still names.
// - It holds what is in no pack (`pack-objects --revs --unpacked --incremental`): what the engine has packed is read from the
//   engine's pack, in the form the engine's pack has it, as in release 5.25. A pack of every commit of the run would hold whole
//   objects where the engine's pack holds deltas against objects below the floors, and the copy would grow.
// - A kept pack and a pack of the engine never hold the same object when a bundle is written. The names of the engine's packs
//   are read before a keep and after it (a keep during which the engine repacked is a miss) and at every look that would read
//   the kept pack ([`Snapshotter::keep_check`]): when they have changed, the kept pack is removed before the bundle is written and
//   the next look at rest keeps again. Once the engine packs its own commits (`git gc`), its pack holds them as deltas where it
//   can; a bundle that took the kept pack's whole objects instead would be many times the copy of release 5.25. Which of two
//   packs git reads first differs between git versions (by the files' times in one, by the order of the object folders in
//   another), so nothing here rests on it.
// - The keep runs between two looks, never inside one, and the start of the next look ends it.
// - A keep follows the second look in a row that found the same head, and it follows a look at once when that look left
//   the timer while the engine's head and packs stood still ([`Snapshotter::keep_at_once`]): after a burst of commits that
//   nothing packed, one look reads the loose objects, not two.

/// The folder of the private repository of the copies that holds the kept pack, an object folder of its own.
const KEPT_DIR: &str = "kept";
/// How the first line of the marker of a kept pack starts; the engine's head the pack was kept for follows.
const KEPT_LINE: &str = "agentd kept ";
/// How the second line of the marker starts; what the engine's own packs were when the pack was kept follows
/// ([`ScratchRepo::engine_packs`]).
const KEPT_PACKS_LINE: &str = "engine packs ";
/// How the first line of the marker of a kept pack that was made from a look's bundle goes on behind [`KEPT_LINE`], in
/// front of the head: `agentd kept bundle <head>`. A worker of releases 5.28 to 5.31 reads `bundle <head>` as no object id,
/// removes the pack and keeps by its own rule.
const KEPT_BUNDLE_WORD: &str = "bundle ";
/// The folder under [`KEPT_DIR`] that the form indexes a look's bundle into: an object folder of its own that holds
/// nothing else and has no alternates, so git refuses a bundle that is thin.
const FORM_INDEXED: &str = "indexed";
/// The largest bundle of a look that the form indexes, in bytes: the largest one whose form was timed on a session
/// machine (5,000 commits that git had not packed: the form took 1,221 to 1,238 ms where release 5.28's keep took 18,411 to
/// 18,856 ms). No time is borrowed for a size above it: a keep after a look with a larger bundle is release 5.28's
/// ([`Snapshotter::set_keep_form_limit`] names another limit; tests).
pub const FORM_BUNDLE_MAX: u64 = 37_456_492;
/// The most packs of the engine's store whose names are read ([`ScratchRepo::engine_packs`]); a store with more keeps no pack.
const ENGINE_PACKS_MAX: usize = 4_096;
/// What a read of the engine's packs answers while an earlier read has not returned ([`ScratchRepo::off_the_looks_flag`]).
/// A keep that gets this answer to its first read has tried nothing ([`Snapshotter::keep_commits`]).
const PACKS_READ_OUTSTANDING: &str =
    "snapshot: an earlier read of the engine's packs has not returned; they were not read";
/// The longest the git of one keep may run before it is given up; whatever starts the next look ends it sooner. It is the
/// least the git work of a look has ([`COPY_GIT_FLOOR`]).
pub const KEEP_LIMIT: Duration = COPY_GIT_FLOOR;
/// The longest the check of the checksums of a pack that an earlier worker kept may run ([`Snapshotter::check_kept`])
/// before it is given up and the pack is removed. The check runs where the first reading of the tree runs, before the engine
/// starts, and has that reading's limit: [`PRIME_LIMIT`] in a session, and the limit a caller of [`Snapshotter::new_primed`]
/// names. No size of a pack decides it.
pub const KEPT_CHECK_LIMIT: Duration = PRIME_LIMIT;
/// The mark, a file in the folder [`KEPT_DIR`], that switches the keep off for the rest of the run: the check of the
/// checksums of a kept pack did not end within its limit when a worker started ([`Snapshotter::check_kept`]). A pack that cannot
/// be checked within the limit is never kept twice, whatever its size.
const KEPT_OFF: &str = "off";

/// Which bundle a look wrote ([`Snapshotter::write_bundle`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Written {
    /// Everything the copy's commit reaches.
    #[default]
    Whole,
    /// What is above the floors, the commits the run started from; `header` is the length of the bundle's header in bytes:
    /// the pack begins at that byte.
    AboveFloors { header: u64 },
    /// What is above the head's own parents: the one commit of a copy whose commit the base holds.
    AboveParents,
}

/// What came of a keep of the run's commits ([`Snapshotter::keep_commits`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Keep {
    /// No keep was due.
    NotDue,
    /// The pack is kept: its size in bytes.
    Kept { bytes: u64 },
    /// The keep's git ran and the run's commits hold nothing to keep: the engine has packed every object of them.
    Nothing,
    /// The keep was missed: why. No pack and no marker are left, and no copy is affected.
    Missed(String),
}

/// What a look found of the engine's head, for the worker's log line of the look.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EngineHead {
    /// The head could not be read: the engine removed or replaced `.git`.
    #[default]
    Gone,
    /// Another head than the look before found, or the first head a look of this worker found.
    Moved,
    /// The head the look before found.
    Same,
}

impl EngineHead {
    /// The word of the log line.
    pub fn word(self) -> &'static str {
        match self {
            EngineHead::Gone => "gone",
            EngineHead::Moved => "moved",
            EngineHead::Same => "same",
        }
    }
}

/// How long the steps of the last look took and what it found of the engine's head ([`Snapshotter::take_look_steps`]), for
/// the worker's log line of the look.
#[derive(Clone, Copy, Debug, Default)]
pub struct LookSteps {
    /// The clean-up of the private repository, when one was due.
    pub tidy: Duration,
    /// Reading the tree (`add -A`, `write-tree`).
    pub tree: Duration,
    /// Reading the engine's head.
    pub head: Duration,
    /// The copy's commit and its ref.
    pub commit: Duration,
    /// The bundle, with the read of the engine's packs while a pack is kept.
    pub bundle: Duration,
    /// What the look found of the engine's head.
    pub engine: EngineHead,
}

/// The pack this repository keeps.
#[derive(Clone, Debug, PartialEq, Eq)]
struct KeptPack {
    /// The engine's head the pack was kept for.
    head: String,
    /// `pack-<hash>`, the name its files share.
    name: String,
    /// The size of the pack file.
    bytes: u64,
    /// What the engine's own packs were when the pack was kept ([`ScratchRepo::engine_packs`]).
    engine_packs: String,
}

/// What a [`Snapshotter`] knows for the keep of the run's commits.
#[derive(Debug, Default)]
struct KeepState {
    /// The keep is switched off (`AGENTD_DIRECT_KEEP_COMMITS=0`).
    off: bool,
    /// The engine's head as the last look that read it found it.
    seen_head: Option<String>,
    /// The engine's head when a keep is due after the look that just made a copy: that look found the head the look before it
    /// had found, or it is a look of the timer or of a tool call that left the timer and during which neither the
    /// engine's head nor its packs changed ([`Snapshotter::keep_at_once`]). Neither shows that the engine is at rest: the keep
    /// reads the commit it was given, and a read that fails is a miss.
    rest_head: Option<String>,
    /// The keep that is due is a keep at once ([`Snapshotter::keep_at_once`]), not the keep after a second look of the
    /// same head. It marks the head as tried only when it ends as kept.
    due_at_once: bool,
    /// A keep at once was started and no keep has ended as kept since. While the mark
    /// stands, no keep at once follows any look ([`Snapshotter::keep_at_once_may_follow`]): a keep at once that was missed,
    /// was cut or was refused for a short disk is tried once and not again until a keep is kept. The keep after a second
    /// look of the same head does not ask the mark, and when it ends as kept it clears it. So between two kept packs at most
    /// one keep at once is missed, cut or refused. A keep that found nothing to pack leaves the
    /// mark as it was before that keep; it read no loose object of the run, and costs two git calls.
    at_once_spent: bool,
    /// The look that starts next is one that a keep at once may follow: the timer or a tool call started it, and
    /// agentd was not asked to end before ([`Snapshotter::look_is_spaced`]); taken when the look starts.
    spaced_look: bool,
    /// The look that just stored its copy left the timer: the spacing holds the look after it past its tick
    /// ([`Snapshotter::look_left_the_timer`]).
    left_timer: bool,
    /// What the engine's packs were when the look in progress started, read for a look of the timer or of a tool call
    /// while a keep is possible at all; unset for every other look and when the folder could not be read.
    look_packs: Option<String>,
    /// The engine's head as the look in progress read it, while [`Self::look_packs`] is set.
    look_head: Option<String>,
    /// The look that just made a copy read the kept pack at its bundle step. No keep at
    /// once follows such a look ([`Snapshotter::keep_at_once_may_follow`]): once a pack is kept, the looks keep the rule of
    /// the second look.
    look_read_kept: bool,
    /// The pack that is kept.
    kept: Option<KeptPack>,
    /// The head a keep was last tried for: this worker does not try it again until the head has moved. The mark is in
    /// memory: a worker that starts takes it from the pack that stands, or from the pack a short disk took at that start
    /// ([`Snapshotter::new_primed_with_free`]), and has none on a private repository without a pack.
    tried: Option<String>,
    /// The head of a keep that is in flight; still set when the keep was cut ([`Snapshotter::keep_cut`]).
    keeping: Option<String>,
    /// The size of the bundle of the last copy.
    last_bundle_bytes: u64,
    /// Which bundle the last look wrote ([`Snapshotter::write_bundle`]). A keep is due only after a look that wrote its
    /// own bundle, so while a keep is due this is the bundle of the head that is kept, and it stands on the worker's disk
    /// until the next look writes its own.
    last_bundle: Written,
    /// The form's session mark, in memory only: git refused the form's own work in this worker (an indexing or a
    /// filter that ended with a non-zero exit while the engine's packs stood still, or a filtered pack whose index the worker
    /// cannot read). No `index-pack --stdin` is started for the rest of the worker's session; release 5.28's keep runs alone.
    /// Running out of time, a cut, a row at which the form is off and git's own `gc` in flight never set it.
    form_refused: bool,
    /// The session was restored from a saved copy ([`Snapshotter::set_session_restored`]): the form is off for the
    /// session (row d of the build brief).
    form_restored: bool,
    /// The largest bundle the form indexes, when a test set one ([`Snapshotter::set_keep_form_limit`]); else
    /// [`FORM_BUNDLE_MAX`].
    form_limit: Option<u64>,
    /// What came of the form at the keep that just ended, for the worker's log line, until the caller has taken it
    /// ([`Snapshotter::take_form_note`]). Cleared when a keep starts.
    form_note: Option<String>,
    /// The look in progress may read the kept pack ([`Snapshotter::keep_check`]).
    use_kept: bool,
    /// Why the pack an earlier worker kept was not adopted ([`Snapshotter::check_kept`]), until the caller has taken it
    /// ([`Snapshotter::take_kept_note`]).
    note: Option<String>,
    /// The free bytes the keep's rules read in place of those of the disk of the private repository, one answer for each
    /// question in order, the last one for every question after it; without one the disk is read
    /// ([`Snapshotter::set_keep_free_bytes`], [`Snapshotter::set_keep_free_answers`]); tests.
    free: Vec<u64>,
    /// The size of the pack an earlier worker kept and how long the check of its checksums ran when this repository was opened
    /// ([`Snapshotter::check_kept`]), until the caller has taken them ([`Snapshotter::take_kept_check`]).
    checked: Option<(u64, Duration)>,
    /// This run keeps no pack any more: the private repository carries the mark [`KEPT_OFF`].
    run_off: bool,
}

impl KeepState {
    /// The look that just made a copy found the engine's head at `head`, and its bundle has `bundle_bytes` bytes and is the
    /// bundle `written` says.
    fn note_head(&mut self, head: Option<&str>, bundle_bytes: u64, written: Written) -> EngineHead {
        self.last_bundle_bytes = bundle_bytes;
        self.last_bundle = written;
        let found = match head {
            Some(head) if self.seen_head.as_deref() == Some(head) => {
                self.rest_head = Some(head.to_string());
                EngineHead::Same
            }
            Some(_) => EngineHead::Moved,
            None => EngineHead::Gone,
        };
        self.seen_head = head.map(str::to_string);
        found
    }
}

/// Removes the files of the pack `name` in `dir`: the index first, so that git stops reading the pack, the marker last.
fn remove_pack(dir: &Path, name: &str) {
    for ext in ["idx", "pack", "rev", "keep"] {
        let _ = std::fs::remove_file(dir.join(format!("{name}.{ext}")));
    }
}

/// Removes every file in the folder `dir`.
fn clear_folder(dir: &Path) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The folder a keep writes its pack into before the pack stands. It is emptied when a keep starts and when the keep ends in
/// any way, also when the keep's future is dropped: a keep that failed, met a full disk or was cut leaves no file behind.
struct Incoming(PathBuf);

impl Drop for Incoming {
    fn drop(&mut self) {
        clear_folder(&self.0);
    }
}

/// Empties the folders a keep writes into before its pack stands, under the folder `kept` of the kept pack:
/// `incoming/` (the pack of release 5.28's keep and the form's filtered pack) and `indexed/pack/` (the look's bundle as the
/// form indexed it; git leaves a `tmp_pack_*` there when it is cut). Plain calls on the worker's own disk.
fn clear_keep_folders(kept: &Path) {
    clear_folder(&kept.join("incoming"));
    clear_folder(&kept.join(FORM_INDEXED).join("pack"));
}

/// The folders the form writes into ([`clear_keep_folders`], given the folder of the kept pack). They are emptied when
/// the form ends in any way, also when the keep's future is dropped: a form that gave way, was refused or was cut leaves no
/// file behind. Declared before the form's git calls, so git's group is ended first.
struct FormFolders(PathBuf);

impl Drop for FormFolders {
    fn drop(&mut self) {
        clear_keep_folders(&self.0);
    }
}

/// How the form ended at one keep ([`Snapshotter::keep_by_form`]).
enum FormEnd {
    /// The form's pack stands: the kept pack.
    Stands(KeptPack),
    /// The form did not run at this keep: release 5.28's keep runs with the keep's give-up.
    Off,
    /// The form started and its pack does not stand: release 5.28's keep runs in the same wait, with a give-up of its own.
    GaveWay,
    /// The form's own read of the engine's store ended in an error: that error is the keep's answer, and release 5.28's
    /// keep is not run.
    Read(String),
}

/// What the engine's store at `dir` (its `objects/pack`) holds as packs: their number and a hash over their names. A store
/// without that folder holds none.
fn engine_packs_of(dir: &Path) -> Result<String, String> {
    engine_packs_listed(dir).map(|(packs, _)| packs)
}

/// One listing of the engine's pack folder `dir`: what [`engine_packs_of`] answers, and every name in it that ends in
/// `.pack`, sorted, each with whether its `.idx` name stands in the same listing.
fn engine_packs_listed(dir: &Path) -> Result<(String, Vec<(String, bool)>), String> {
    use sha2::{Digest, Sha256};
    let mut names: Vec<String> = Vec::new();
    let mut indexes: std::collections::HashSet<String> = std::collections::HashSet::new();
    match std::fs::read_dir(dir) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.ends_with(".pack") {
                    names.push(name);
                    if names.len() > ENGINE_PACKS_MAX {
                        break;
                    }
                } else if name.ends_with(".idx") && indexes.len() <= ENGINE_PACKS_MAX {
                    indexes.insert(name);
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io(e)),
    }
    if names.len() > ENGINE_PACKS_MAX {
        return Err(format!(
            "snapshot: the engine's store holds more than {ENGINE_PACKS_MAX} packs"
        ));
    }
    names.sort();
    let mut hash = Sha256::new();
    for name in &names {
        hash.update(name.as_bytes());
        hash.update(b"\n");
    }
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    let packs = format!("{}:{digest}", names.len());
    let listed = names
        .into_iter()
        .map(|name| {
            let index = format!("{}.idx", name.strip_suffix(".pack").unwrap_or(&name));
            let has_index = indexes.contains(&index);
            (name, has_index)
        })
        .collect();
    Ok((packs, listed))
}

/// What the keep's head is as a loose object file of the engine's own object folder ([`engine_store`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LooseHead {
    /// A regular file: the head is a loose object. It may stand in a pack as well.
    File,
    /// No such file: the head stands in a pack only.
    Missing,
    /// Anything else, with what the system said: the question has no answer.
    Unreadable(String),
}

/// What one read of the engine's store answered ([`engine_store`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineStore {
    /// The number of the engine's packs and a hash over their names ([`ScratchRepo::engine_packs`]), or what a reader that a
    /// test set answered.
    pub packs: String,
    /// Every name in the engine's pack folder that ends in `.pack`, sorted, each with whether its `.idx` stands in the same
    /// listing; `None` when a reader that a test set answered, which names none.
    pub names: Option<Vec<(String, bool)>>,
    /// Whether the store has alternates of its own (`objects/info/alternates`); `None` when that was not asked.
    pub alternates: Option<bool>,
    /// What the head is as a loose object file; `None` when that was not asked.
    pub loose: Option<LooseHead>,
}

/// Where the object `id` stands as a loose object file of the repository at `repo`:
/// `<repo>/.git/objects/<first two characters>/<the other 38>` of a full id of 40 hexadecimal characters. `None` for any other
/// text: a shorter id, an id of 64 characters, no id.
pub fn loose_object_path(repo: &Path, id: &str) -> Option<PathBuf> {
    (id.len() == 40 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| repo.join(".git/objects").join(&id[..2]).join(&id[2..]))
}

/// The engine's store at `repo` as agentd's own file calls find it, one read for a keep: what `.git` is first, then one
/// listing of the pack folder, and for a keep by the form (`head` is the head that is kept) whether the store has alternates
/// of its own and whether the head stands as a loose object file. `None` when `.git` is not the repository's own directory
/// ([`git_dir_problem`]): nothing else is read then. Each later question is asked only while every answer before it leaves the
/// form on: a store without a pack is asked nothing more, and a store with alternates is not asked for the head.
pub fn engine_store(repo: &Path, head: Option<&str>) -> Result<Option<EngineStore>, String> {
    let is_own: GitDirReader = Arc::new(git_dir_is_own);
    engine_store_with(repo, head, &is_own, None)
}

/// [`engine_store`] with the readers of a [`ScratchRepo`]: `read` is the reader of the packs that a test set, which answers
/// one string and no names.
fn engine_store_with(
    repo: &Path,
    head: Option<&str>,
    is_own: &GitDirReader,
    read: Option<&PacksReader>,
) -> Result<Option<EngineStore>, String> {
    if !is_own(repo) {
        return Ok(None);
    }
    let dir = repo.join(".git/objects/pack");
    let (packs, names) = match read {
        Some(read) => (read(&dir)?, None),
        None => {
            let (packs, names) = engine_packs_listed(&dir)?;
            (packs, Some(names))
        }
    };
    let mut store = EngineStore {
        packs,
        names,
        alternates: None,
        loose: None,
    };
    let Some(head) = head else {
        return Ok(Some(store));
    };
    if store.names.as_ref().is_none_or(Vec::is_empty) {
        return Ok(Some(store));
    }
    let alternates = !matches!(
        std::fs::symlink_metadata(repo.join(".git/objects/info/alternates")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound
    );
    store.alternates = Some(alternates);
    if alternates {
        return Ok(Some(store));
    }
    store.loose = Some(match loose_object_path(repo, head) {
        None => LooseHead::Unreadable("the id is not 40 hexadecimal characters".to_string()),
        Some(path) => match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_file() => LooseHead::File,
            Ok(_) => LooseHead::Unreadable("it is no regular file".to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => LooseHead::Missing,
            Err(e) => LooseHead::Unreadable(io(e)),
        },
    });
    Ok(Some(store))
}

/// The engine's packs that the form's filter call names with `^` in front, from the listing of step a: every name that
/// ends in `.pack`. The error is the first name the form does not take: one that is not `pack-<40 hexadecimal characters>.pack`
/// or that stands without its index (git's own `gc` in flight writes such files).
fn form_pack_names(names: &[(String, bool)]) -> Result<Vec<&str>, &str> {
    names
        .iter()
        .map(|(name, has_index)| {
            let hash = name
                .strip_prefix("pack-")
                .and_then(|rest| rest.strip_suffix(".pack"))
                .unwrap_or_default();
            if *has_index && hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                Ok(name.as_str())
            } else {
                Err(name.as_str())
            }
        })
        .collect()
}

/// Whether the index of a pack at `idx` names the object `id` (40 hexadecimal characters). The index is read as
/// version 2: a header of 8 bytes, 256 counts of 4 bytes, then the ids in order, 20 bytes each; the count before the id's first
/// byte and the count at it bound the ids that are read. No git is started. An index that is not version 2, or that is shorter
/// than its counts say, is an error.
pub fn pack_index_has(idx: &Path, id: &str) -> Result<bool, String> {
    use std::io::{Seek, SeekFrom};
    const COUNTS: u64 = 8 + 256 * 4;
    if loose_object_path(Path::new(""), id).is_none() {
        return Err(format!(
            "snapshot: not an id of 40 characters: {}",
            id.escape_debug()
        ));
    }
    let want: Vec<u8> = (0..20)
        .filter_map(|i| u8::from_str_radix(&id[2 * i..2 * i + 2], 16).ok())
        .collect();
    let mut file = std::fs::File::open(idx).map_err(io)?;
    let length = file.metadata().map_err(io)?.len();
    let mut head = [0u8; COUNTS as usize];
    file.read_exact(&mut head).map_err(io)?;
    if head[..8] != [0xff, b't', b'O', b'c', 0, 0, 0, 2] {
        return Err("snapshot: the index of the pack is not version 2".to_string());
    }
    let count = |n: usize| {
        let at = 8 + 4 * n;
        u64::from(u32::from_be_bytes([
            head[at],
            head[at + 1],
            head[at + 2],
            head[at + 3],
        ]))
    };
    let first = usize::from(want[0]);
    let (from, to) = (if first == 0 { 0 } else { count(first - 1) }, count(first));
    if to < from || to > count(255) || length < COUNTS + count(255) * 20 {
        return Err("snapshot: the index of the pack is shorter than its counts say".to_string());
    }
    let mut ids = vec![0u8; ((to - from) * 20) as usize];
    file.seek(SeekFrom::Start(COUNTS + from * 20)).map_err(io)?;
    file.read_exact(&mut ids).map_err(io)?;
    Ok(ids
        .as_chunks::<20>()
        .0
        .iter()
        .any(|one| one.as_slice() == want.as_slice()))
}

/// What reads the packs of an engine's store, given the store's `objects/pack` ([`engine_packs_of`]; a test gives a storage
/// that answers slowly, [`Snapshotter::set_engine_packs_reader`]).
pub type PacksReader = Arc<dyn Fn(&Path) -> Result<String, String> + Send + Sync>;

/// Issue 947: what reads the checksums of the pack an earlier worker kept when a worker starts, given the pack file and its index
/// ([`Snapshotter::new_primed_with_kept_reader`]; a test gives a read that holds). `Ok` when the files pass; the error says
/// which checksum did not. The start stops the read by dropping its future.
pub type KeptReader =
    Arc<dyn Fn(PathBuf, PathBuf) -> BoxFuture<'static, Result<(), String>> + Send + Sync>;

/// Issue 947: the bytes one read of [`kept_checksums`] takes from a file before it looks whether the read was stopped: the
/// buffer of the read, no limit of it.
const KEPT_READ_CHUNK: usize = 1 << 20;

/// Issue 947: the product's [`KeptReader`]: [`kept_checksums`] on one of the runtime's blocking threads. When the start drops the
/// future (its limit has come), the read is told to stop and stops before its next chunk.
pub fn kept_checksums_reader() -> KeptReader {
    Arc::new(|pack, index| Box::pin(read_kept_checksums(pack, index)))
}

/// Sets its flag when it is dropped: the read of [`read_kept_checksums`] is to stop.
struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Issue 947: [`kept_checksums`] of `pack` and `index`, off the runtime's worker threads.
async fn read_kept_checksums(pack: PathBuf, index: PathBuf) -> Result<(), String> {
    let stop = Arc::new(AtomicBool::new(false));
    let _stops = StopOnDrop(stop.clone());
    tokio::task::spawn_blocking(move || kept_checksums(&pack, &index, &stop))
        .await
        .unwrap_or_else(|e| Err(format!("snapshot: the read of the checksums ended: {e}")))
}

/// Issue 947: the file at `path`, opened as the module opens a controlled file ([`read_regular_nofollow`]: no link followed, a
/// regular file only, a non-blocking open), with its size from `fstat`.
fn open_regular_nofollow(path: &Path) -> Result<(std::fs::File, u64), String> {
    let fd = open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| io(e.into()))?;
    let st = fstat(&fd).map_err(|e| io(e.into()))?;
    if FileType::from_raw_mode(st.st_mode) != FileType::RegularFile {
        return Err(format!("snapshot: {} is no regular file", path.display()));
    }
    let size = u64::try_from(st.st_size).map_err(|e| format!("snapshot: {e}"))?;
    Ok((std::fs::File::from(fd), size))
}

/// Issue 947: the SHA-1 of the first `n` bytes of `file`, read in chunks of [`KEPT_READ_CHUNK`]; between two chunks the read
/// ends when `stop` is set. `after_read` is called after each read with the bytes of `file` read so far ([`kept_checksums_with_hook`]).
fn sha1_of_head(
    file: &mut std::fs::File,
    n: u64,
    stop: &AtomicBool,
    after_read: &dyn Fn(u64),
) -> Result<[u8; 20], String> {
    use sha1::{Digest, Sha1};
    // nosemgrep: insecure-hashes -- git names a pack's trailer and its index by SHA-1, and this only checks that a file it wrote is whole against that trailer, so this SHA-1 guards no secret and no trust decision
    let mut hash = Sha1::new();
    let mut buf = vec![0_u8; KEPT_READ_CHUNK];
    let mut left = n;
    while left > 0 {
        if stop.load(Ordering::SeqCst) {
            return Err("snapshot: the read of the checksums was stopped".to_string());
        }
        let want = usize::try_from(left.min(KEPT_READ_CHUNK as u64)).unwrap_or(KEPT_READ_CHUNK);
        let got = file.read(&mut buf[..want]).map_err(io)?;
        if got == 0 {
            return Err("snapshot: the file ended before its size".to_string());
        }
        hash.update(&buf[..got]);
        left -= got as u64;
        after_read(n - left);
    }
    Ok(hash.finalize().into())
}

/// Issue 947: the only check of a pack an earlier worker kept when a worker starts ([`Snapshotter::check_kept`]): its checksums.
/// (a) The last 20 bytes of the pack are the SHA-1 of every byte of the pack before them. (b) The last 40 bytes of the index are
/// the pack's 20-byte trailer followed by the SHA-1 of every byte of the index before its own last 20. (c) When the reverse index
/// (`.rev` beside the pack) stands, its last 40 bytes are the same: git reads it when it writes a bundle from the pack, and a
/// wrong one fails every bundle beside the pack ("bad offset for revindex"); release 5.74's `git index-pack --verify` checked
/// it. A pack without one is checked by (a) and (b), and git then computes the order itself. A file too short to hold its
/// checksums fails. Nothing else is read: no object is inflated, no object id is computed, nothing of the engine's store is
/// opened and no git process starts. SHA-1, because the private repository is made with that object format named
/// (`git init --bare --object-format=sha1` in [`ScratchRepo::open`]), so neither git's default nor the environment can make it
/// another; a repository an earlier worker made with git's default is SHA-1 too, and the same init opens it. Between two chunks
/// of a read the check ends when `stop` is set. The error names
/// what did not pass: `the pack's trailer`, `the index's record of the pack`, `the index's trailer`, `the reverse index's
/// record of the pack`, `the reverse index's trailer`, or the read that failed.
pub fn kept_checksums(pack: &Path, index: &Path, stop: &AtomicBool) -> Result<(), String> {
    kept_checksums_with_hook(pack, index, stop, &|_| {})
}

/// Issue 947: [`kept_checksums`] with a hook that is called after each read of a file with the bytes of that file read so far, before
/// the read looks at `stop` again. The product passes a hook that does nothing; a test holds the read in it (after its first chunk) and
/// sets `stop` meanwhile, so the stop between two chunks is seen without a timing window.
pub fn kept_checksums_with_hook(
    pack: &Path,
    index: &Path,
    stop: &AtomicBool,
    after_read: &dyn Fn(u64),
) -> Result<(), String> {
    use std::os::unix::fs::FileExt;
    let (mut file, size) = open_regular_nofollow(pack)?;
    if size < 20 {
        return Err(format!("the pack's trailer: the pack has {size} bytes"));
    }
    let body = sha1_of_head(&mut file, size - 20, stop, after_read)?;
    let mut trailer = [0_u8; 20];
    file.read_exact_at(&mut trailer, size - 20).map_err(io)?;
    if body != trailer {
        return Err("the pack's trailer".to_string());
    }
    trailed_by_the_pack(index, "the index", &trailer, stop, after_read)?;
    let rev = pack.with_extension("rev");
    match std::fs::symlink_metadata(&rev) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        _ => trailed_by_the_pack(&rev, "the reverse index", &trailer, stop, after_read),
    }
}

/// Issue 947: the check of a file git writes beside a pack (its index, its reverse index): its last 40 bytes are the pack's
/// trailer `pack` and the SHA-1 of every byte of the file before its own last 20. `what` names the file in the error.
fn trailed_by_the_pack(
    path: &Path,
    what: &str,
    pack: &[u8; 20],
    stop: &AtomicBool,
    after_read: &dyn Fn(u64),
) -> Result<(), String> {
    use std::os::unix::fs::FileExt;
    let (mut file, size) = open_regular_nofollow(path)?;
    if size < 40 {
        return Err(format!("{what}'s trailer: {what} has {size} bytes"));
    }
    let body = sha1_of_head(&mut file, size - 20, stop, after_read)?;
    let mut tail = [0_u8; 40];
    file.read_exact_at(&mut tail, size - 40).map_err(io)?;
    if tail[..20] != pack[..] {
        return Err(format!("{what}'s record of the pack"));
    }
    if tail[20..] != body {
        return Err(format!("{what}'s trailer"));
    }
    Ok(())
}

/// A [`PacksReader`] as a member of [`ScratchRepo`]. `set` says that a test set the reader
/// ([`Snapshotter::set_engine_packs_reader`]): such a reader answers one string and names no pack, so the form is off.
struct PacksQuestion {
    read: PacksReader,
    set: bool,
}

impl std::fmt::Debug for PacksQuestion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PacksQuestion")
    }
}

/// Whether `<repo>/.git` is the repository's own plain directory ([`git_dir_problem`] finds nothing): file calls on the work
/// tree's file system.
fn git_dir_is_own(repo: &Path) -> bool {
    git_dir_problem(repo).is_none()
}

/// What answers whether `.git` of an engine's repository is the repository's own directory, given the repository
/// ([`git_dir_is_own`]; a test gives a storage that answers slowly, [`Snapshotter::set_git_dir_reader`]).
pub type GitDirReader = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// A [`GitDirReader`] as a member of [`ScratchRepo`].
struct GitDirQuestion(GitDirReader);

impl std::fmt::Debug for GitDirQuestion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("GitDirQuestion")
    }
}

/// What a worker finds when it opens the private repository at `git_dir` that an earlier worker left.
/// Everything in the folder a keep writes into is removed: a keep that was cut before its marker
/// stood left it. Of the packs whose marker carries the worker's own line, the one with the newest marker that has its pack and its
/// index is the kept pack; one that lacks a file (a keep that was cut after its marker stood) and every older one (a keep that was
/// cut while the pack before was replaced) are removed. A pack with another marker, or with none, is not the worker's: it stays.
fn kept_at_open(git_dir: &Path) -> Option<KeptPack> {
    let kept = git_dir.join(KEPT_DIR);
    // The form's folder too: a form that was cut left the bundle it indexed, or git's `tmp_pack_*`.
    clear_keep_folders(&kept);
    let packs = kept.join("pack");
    let mut own: Vec<(std::time::SystemTime, KeptPack)> = Vec::new();
    for entry in std::fs::read_dir(&packs).ok()?.flatten() {
        let file = entry.file_name().to_string_lossy().into_owned();
        let Some(name) = file.strip_suffix(".keep") else {
            continue;
        };
        let Some(text) =
            read_regular_nofollow(&entry.path()).and_then(|b| String::from_utf8(b).ok())
        else {
            continue;
        };
        let mut lines = text.lines();
        let Some(head) = lines.next().and_then(|l| l.strip_prefix(KEPT_LINE)) else {
            continue;
        };
        // Both first lines are the worker's own: `agentd kept <head>` of release 5.28's keep and
        // `agentd kept bundle <head>` of a pack that was made from a look's bundle.
        let head = head.strip_prefix(KEPT_BUNDLE_WORD).unwrap_or(head).trim();
        let engine_packs = lines
            .next()
            .and_then(|l| l.strip_prefix(KEPT_PACKS_LINE))
            .unwrap_or_default()
            .trim()
            .to_string();
        let pack = packs.join(format!("{name}.pack"));
        let bytes = std::fs::metadata(&pack).map(|m| m.len()).ok();
        match bytes {
            Some(bytes)
                if object_id(head).is_ok() && packs.join(format!("{name}.idx")).is_file() =>
            {
                let written = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                own.push((
                    written,
                    KeptPack {
                        head: head.to_string(),
                        name: name.to_string(),
                        bytes,
                        engine_packs,
                    },
                ));
            }
            _ => remove_pack(&packs, name),
        }
    }
    own.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
    let newest = own.pop().map(|(_, kept)| kept);
    for (_, older) in own {
        remove_pack(&packs, &older.name);
    }
    newest
}

impl ScratchRepo {
    /// What the engine's store holds as packs now ([`engine_packs_of`]): one read of a folder on the work tree's file
    /// system, made off the runtime's threads and given up with the keep or the look in progress, like the file calls of a look
    /// ([`Self::on_tree`]). A keep makes it before and after it packs, and a look makes it once while a pack is kept
    /// ([`Snapshotter::keep_check`]). A look of the timer or of a tool call makes it once when it starts, and the keep at once makes it once
    /// more, with its question about the engine's `.git` in the same call ([`Self::engine_packs_if_own`]). It has a flag of its
    /// own. A keep is dropped when the next look starts, and its read may not
    /// have returned then: under the flag of the look's file calls that look would be refused its own first call and fail, and
    /// the copy of a stop would be lost to a keep. So one read of the packs is outstanding at most, a second one is refused at
    /// once, and a look whose read is refused reads no kept pack. No file call of a look waits for it or is refused because of it.
    async fn engine_packs(&self) -> Result<String, String> {
        let dir = self.repo.join(".git/objects/pack");
        let read = self.packs_reader.read.clone();
        self.off_the_looks_flag(move || read(&dir)).await
    }

    /// [`Self::engine_packs`] for the keep at once, which also asks whether the engine's `.git` is still the repository's
    /// own directory: both are answered by one call off the runtime's threads, under the flag of the packs' read. `None` when
    /// `.git` is not the repository's own directory: no git is then run in the engine's repository, and the packs are not read.
    ///
    /// The keep at once makes no call under the flag of a look's file calls ([`Self::on_tree`]). Its future is dropped when the
    /// next look starts, and a call of it that has not returned then would refuse that look its first file call: the look that
    /// a request to end asks for would fail, and the work written before the request would be in no stored copy.
    ///
    /// The same call is the form's own read of the engine's store ([`engine_store`]): with the keep's head it also
    /// asks, in the one call, whether the store has alternates of its own and whether the head stands as a loose object
    /// file (step a of the form), and without a head it is the read behind the form's filter (step d). The keep at once
    /// calls it without a head and makes the file calls it always made.
    async fn engine_packs_if_own(&self, head: Option<&str>) -> Result<Option<EngineStore>, String> {
        let (repo, head) = (self.repo.clone(), head.map(str::to_string));
        let is_own = self.git_dir_reader.0.clone();
        let read = self
            .packs_reader
            .set
            .then(|| self.packs_reader.read.clone());
        self.off_the_looks_flag(move || {
            engine_store_with(&repo, head.as_deref(), &is_own, read.as_ref())
        })
        .await
    }

    /// Runs `call`, file calls of a keep or of a look's question about the engine's packs, on a thread of its own
    /// under the flag of the packs' read, never under the flag of a look's file calls ([`Self::on_tree`]). It is given up with
    /// the keep or the look in progress. One such call is outstanding at most: while it has not returned, the next one is
    /// refused at once.
    async fn off_the_looks_flag<T: Send + 'static>(
        &self,
        call: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        if self.packs_busy.swap(true, Ordering::SeqCst) {
            return Err(PACKS_READ_OUTSTANDING.to_string());
        }
        let busy = self.packs_busy.clone();
        let made = tokio::task::spawn_blocking(move || {
            let out = call();
            busy.store(false, Ordering::SeqCst);
            out
        });
        let waited = match &self.give_up {
            Some(give_up) => give_up.run(made).await,
            None => Some(made.await),
        };
        match waited {
            Some(Ok(out)) => out,
            Some(Err(e)) => {
                // The read ended in a panic: it is not outstanding.
                self.packs_busy.store(false, Ordering::SeqCst);
                Err(format!("snapshot: the engine's packs: {e}"))
            }
            None => Err(
                "snapshot: the work tree did not answer; the engine's packs were not read"
                    .to_string(),
            ),
        }
    }
}

impl Snapshotter {
    /// Whether this repository keeps the run's commits (`AGENTD_DIRECT_KEEP_COMMITS`, tests and the bench only). Switched
    /// off, the pack the worker kept is removed, no look reads a kept pack and no keep is made: the looks are those of release 5.25.
    pub fn set_keep_commits(&mut self, on: bool) {
        self.keep.off = !on;
        if !on {
            self.drop_kept();
        }
    }

    /// Another reader of the engine's packs than [`engine_packs_of`]; tests.
    pub fn set_engine_packs_reader(&mut self, reader: PacksReader) {
        self.scratch.packs_reader = PacksQuestion {
            read: reader,
            set: true,
        };
    }

    /// Another answer to whether the engine's `.git` is the repository's own directory than [`git_dir_is_own`]; tests.
    pub fn set_git_dir_reader(&mut self, reader: GitDirReader) {
        self.scratch.git_dir_reader = GitDirQuestion(reader);
    }

    /// The bytes of the kept pack; 0 without one.
    pub fn kept_bytes(&self) -> u64 {
        self.keep.kept.as_ref().map_or(0, |kept| kept.bytes)
    }

    /// Issue 947: the check of the pack an earlier worker kept ([`kept_at_open`]) before this worker adopts it: its checksums only, read
    /// through `reader` ([`kept_checksums`] in the product). The pack's trailer is the SHA-1 of every byte of the pack before it, and the
    /// index (and the reverse index, when one stands) ends with that trailer and with the SHA-1 of every byte of it before its own. No git
    /// process starts, no object is inflated, and no file of the engine's store is opened. The cost is one read of the two files on the
    /// worker's own disk, and no size limits it. A pack that fails the check is removed: the looks are those of release 5.25, the head is
    /// kept again at its next rest, and [`Self::take_kept_note`] says why, once.
    ///
    /// A check that has not ended after `limit` is given up: its read is stopped (the future is dropped, and the read stops
    /// before its next chunk). The pack is removed, and the keep is switched off for the rest of the run by a mark in the
    /// private repository ([`KEPT_OFF`]): a later worker would keep the same commits again and pay the same check at its start,
    /// so a pack that cannot be checked within the limit is not kept twice. [`Self::take_kept_note`] says so, once. How long the
    /// check ran is kept for the caller's log ([`Self::take_kept_check`]). It runs once, when the repository is opened, before
    /// the engine starts.
    async fn check_kept(&mut self, limit: Duration, reader: &KeptReader) {
        let Some(kept) = &self.keep.kept else {
            return;
        };
        let bytes = kept.bytes;
        let folder = self.git_dir.join(KEPT_DIR);
        let pack = folder.join("pack").join(format!("{}.pack", kept.name));
        let index = pack.with_extension("idx");
        let began = Instant::now();
        let checked = tokio::time::timeout(limit, reader(pack, index)).await;
        let took = began.elapsed();
        self.keep.checked = Some((bytes, took));
        let note = match checked {
            Ok(Ok(())) => return,
            Err(_) => {
                self.keep.run_off = true;
                let marked = std::fs::write(
                    folder.join(KEPT_OFF),
                    "agentd keeps no pack in this run: the check of the checksums of a kept pack did not end within its \
                     limit\n",
                );
                format!(
                    "the check of the checksums of the pack an earlier worker kept did not end in {} s; the pack was removed \
                     and no pack is kept for the rest of this run{}",
                    limit.as_secs(),
                    marked.err().map_or(String::new(), |e| format!(
                        " (the mark that says so could not be written: {})",
                        io(e)
                    ))
                )
            }
            Ok(Err(why)) => format!(
                "the pack an earlier worker kept did not pass the check of its checksums and was removed: {why}"
            ),
        };
        self.keep.note = Some(note);
        self.drop_kept();
    }

    /// Why the pack an earlier worker kept was not adopted when this repository was opened ([`Self::check_kept`]), once;
    /// `None` when it was adopted or there was none. The caller logs it.
    pub fn take_kept_note(&mut self) -> Option<String> {
        self.keep.note.take()
    }

    /// The size of the pack an earlier worker kept and how long the check of its checksums ran when this repository was
    /// opened ([`Self::check_kept`]), once; `None` when the repository held no kept pack, so that nothing was checked. The caller
    /// logs it in the line of the first reading of the tree: it is what the start of a turn pays for a kept pack.
    pub fn take_kept_check(&mut self) -> Option<(u64, Duration)> {
        self.keep.checked.take()
    }

    /// The free bytes the keep's rules read in place of those of the disk of the private repository; `None` reads the
    /// disk. Tests: a disk whose free space lies between the two rules of the keep cannot be had from a real one.
    pub fn set_keep_free_bytes(&mut self, free: Option<u64>) {
        self.keep.free = free.into_iter().collect();
    }

    /// [`Self::set_keep_free_bytes`] with one answer for each question of the keep's rules from now on, in order; the
    /// last answer stands for every question after it. Tests: the free space of a disk that changes between the start of a
    /// look and its bundle.
    pub fn set_keep_free_answers(&mut self, answers: Vec<u64>) {
        self.keep.free = answers;
    }

    /// The keep's free-space rule, in one place: what the rule asks a disk to have free, when `free` is less. The rule
    /// asks for the mark below which the clean-up runs whatever the growth ([`TidyMarks::free_bytes`]), twice the last bundle,
    /// and `more`; a disk that has exactly that much free is not short. Every question of the keep comes here: that of a look,
    /// of the copy of the end and of a keep before it starts ([`Self::keep_short_disk`]), and that of a worker that starts,
    /// where no snapshotter exists yet ([`Self::new_primed_with_free`]: the marks of a run and no bundle yet). No file call
    /// and no git call is made.
    fn keep_rule_short(
        marks: &TidyMarks,
        last_bundle_bytes: u64,
        more: u64,
        free: u64,
    ) -> Option<u64> {
        let need = marks
            .free_bytes
            .saturating_add(last_bundle_bytes.saturating_mul(2))
            .saturating_add(more);
        (free < need).then_some(need)
    }

    /// The keep's free-space rule asked of the disk of the private repository: its free bytes and what the rule asks
    /// for, when the disk has less ([`Self::keep_rule_short`], with the marks of this repository and its last bundle). A pack
    /// that is kept does not stay on a disk that is short of the rule ([`Self::keep_gives_way`], `more` is 0). No keep is
    /// started on a disk that is short of the rule and of the pack the keep is about to write, which is about as large as the
    /// last bundle ([`Self::keep_commits`], `more` is the size of the last bundle): the pack that is then written leaves the
    /// disk above the rule, so no look removes it for the room it took.
    fn keep_short_disk(&mut self, more: u64) -> Option<(u64, u64)> {
        let free = self.keep_free();
        Self::keep_rule_short(&self.scratch.marks, self.keep.last_bundle_bytes, more, free)
            .map(|need| (free, need))
    }

    /// One question to the disk of the private repository: its free bytes, or the next answer a test set
    /// ([`Self::set_keep_free_answers`]). A keep asks once and decides both its own rule and the form's from the one answer.
    fn keep_free(&mut self) -> u64 {
        match self.keep.free.len() {
            0 => free_bytes(&self.git_dir),
            1 => self.keep.free[0],
            _ => self.keep.free.remove(0),
        }
    }

    /// The session was restored from a saved copy (`restored`): the form is off for the session, and release 5.28's
    /// keep makes every pack. The form pays for the whole bundle of a look, and in a restored session most of that bundle
    /// stands in the engine's packs, where release 5.28's keep pays only for what is loose. The copy task says so where it
    /// switches the keep on. Tests also switch the form off with it.
    pub fn set_session_restored(&mut self, restored: bool) {
        self.keep.form_restored = restored;
    }

    /// Another limit than [`FORM_BUNDLE_MAX`] for the bundle the form indexes; `None` is that constant. Tests.
    pub fn set_keep_form_limit(&mut self, bytes: Option<u64>) {
        self.keep.form_limit = bytes;
    }

    /// What came of the form at the keep that just ended ([`Self::keep_commits`]), once, for the worker's log line
    /// `direct turn copy keep form: `: `made index=<ms> filter=<ms>` when the form's pack stands, `gave way index=<ms>
    /// filter=<ms>: <why>` when the form started and release 5.28's keep ran in its place (with `; off for this session` when
    /// git refused the form), and `off: <why>` when the form did not run. `None` when no keep was due and when the form's own
    /// read of the engine's store ended the keep: the keep's own line says why then.
    pub fn take_form_note(&mut self) -> Option<String> {
        self.keep.form_note.take()
    }

    /// How long the steps of the last look took and what it found of the engine's head.
    pub fn take_look_steps(&mut self) -> LookSteps {
        std::mem::take(&mut self.steps)
    }

    /// Whether a keep would start after the look that just made a copy ([`Self::keep_commits`]): that look found the head the
    /// look before it had found, or a keep at once is due after it ([`Self::keep_at_once`]); that head is no commit the
    /// run started from (an engine that made no commit has nothing above the base), the copies are above a floor, the keep is on
    /// (the switch, and no check of a kept pack was given up in this run), and no keep was tried for that head. No git call and
    /// no file call is made for the answer.
    pub fn keep_is_due(&self) -> bool {
        self.keep
            .rest_head
            .as_deref()
            .is_some_and(|head| self.keep_wanted(head))
    }

    /// Whether this repository keeps a pack at all: the keep is on, and the copies are above a floor.
    fn keep_possible(&self) -> bool {
        !self.keep.off
            && !self.keep.run_off
            && self.form == BundleForm::AboveFloor
            && !self.floors.is_empty()
    }

    fn keep_wanted(&self, head: &str) -> bool {
        self.keep_possible()
            && !self.floors.iter().any(|floor| floor == head)
            && self.keep.tried.as_deref() != Some(head)
    }

    /// The look that starts next is one that the spacing places (`yes`): the timer or a tool call started it, and
    /// agentd was not asked to end before. These are the looks a keep at once may follow.
    /// The copy task says so before each of its looks; a look that nobody announced is none, and
    /// neither is the look that a request to end asks for or a look that tries the copy of a stop again.
    pub fn look_is_spaced(&mut self, yes: bool) {
        self.keep.spaced_look = yes;
    }

    /// When the look that starts is a look of the timer or of a tool call ([`Self::look_is_spaced`]) and this
    /// repository keeps a pack at all, what the engine's packs are now ([`ScratchRepo::engine_packs`], one read of a folder
    /// on the session's storage): the keep at once asks whether they changed while the look ran ([`Self::keep_at_once`]).
    /// The answer is the time the read took, which is part of the look's git work; every other look makes no read.
    async fn note_look_packs(&mut self) -> Duration {
        self.keep.look_head = None;
        self.keep.look_packs = None;
        self.keep.left_timer = false;
        self.keep.look_read_kept = false;
        if !std::mem::take(&mut self.keep.spaced_look) || !self.keep_possible() {
            return Duration::ZERO;
        }
        let at = Instant::now();
        self.keep.look_packs = self.scratch.engine_packs().await.ok();
        at.elapsed()
    }

    /// The copy task says whether the look that just stored its copy left the timer: the timer or a tool call started
    /// it, agentd was not asked to end, and the spacing holds the look after it past its tick ([`Cadence::holds_past_tick`]).
    pub fn look_left_the_timer(&mut self, left: bool) {
        self.keep.left_timer = left;
    }

    /// Whether a keep at once may follow the look that just stored its copy ([`Self::keep_at_once`]): the look left the
    /// timer, it read the engine's head and its packs when it started, it read no kept pack, no
    /// keep at once was missed, cut or refused since the last kept pack (the mark
    /// `at_once_spent`; one that found nothing to pack does not count), no keep is due by the
    /// rule of the second look, and a keep is wanted for that head. No git call and no file call is made for the answer.
    ///
    /// A look that read the kept pack is followed by no keep at once, whatever made it slow: the rule adds one earlier keep
    /// for a burst of commits that no pack holds, and never a keep after every look of the timer. While commits keep coming
    /// under a kept pack, each such keep would pack every unpacked object of the run again
    /// (`b932_steady_commits_get_one_keep_for_their_first_burst`); a second burst under a kept pack keeps the rule of the
    /// second look (`b932_a_second_burst_after_a_kept_pack_keeps_the_rule_of_the_second_look`).
    ///
    /// The mark bounds what a keep at once that fails can cost. While commits keep coming and no pack gets kept, each look
    /// that left the timer on a new head would start one more `pack-objects` over every unpacked object of the run. One is
    /// tried, and none again until a keep has ended as kept
    /// (`b932_steady_commits_whose_keeps_at_once_fail_get_one_keep_at_once`).
    pub fn keep_at_once_may_follow(&self) -> bool {
        self.keep.left_timer
            && !self.keep.look_read_kept
            && !self.keep.at_once_spent
            && self.keep.rest_head.is_none()
            && self.keep.look_packs.is_some()
            && self
                .keep
                .look_head
                .as_deref()
                .is_some_and(|head| self.keep_wanted(head))
    }

    /// The keep at once. A look of the timer or of a tool call that
    /// left the timer ([`Self::look_left_the_timer`]) is followed by looks that the spacing holds back, and until a pack is kept every one of
    /// them reads each loose object of the run's commits again. The copy task calls this in the wait that follows such a look,
    /// right before [`Self::keep_commits`]: after the copy of the look is stored and the look is counted, never between a copy
    /// and its store, and it ends with the keep's future. A keep is then due at once when the engine's `.git` is still the
    /// repository's own directory and its packs, read once more now, are those the look found when it started (git's own `gc`
    /// in flight changes them), and the engine's head, read once more now (one `git rev-parse`), is the head the look read at
    /// its start. That shows that no commit landed and nothing was packed while the look ran; it does not show that the engine
    /// is at rest, and the keep does not need it ([`Self::keep_commits`]).
    ///
    /// None of these questions is a call under the flag of a look's file calls
    /// ([`ScratchRepo::on_tree`]). What `.git` is and what the packs are is one call under the flag of the packs' read
    /// ([`ScratchRepo::engine_packs_if_own`]), and the head is a git call that ends with this future. So a question that has not
    /// returned when the next look starts, also the look that a request to end asks for, refuses that look no file call
    /// (`b932_a_question_of_the_keep_at_once_that_has_not_returned_fails_no_look`).
    ///
    /// The rule only adds an earlier keep. Nothing is read when the keep is already due by the rule of the second look, when
    /// the look was not announced as the timer's or a tool call's ([`Self::look_is_spaced`]), when it stayed on the timer, or when no keep
    /// is wanted for the head ([`Self::keep_at_once_may_follow`]). A keep at once that does not end as kept (missed, cut,
    /// refused for a short disk, nothing to pack) leaves the head unmarked, so the keep after a second look of the same
    /// head follows as it always did, once. One that was missed, was cut or was refused for a short disk leaves the mark
    /// behind ([`Self::keep_commits`]): no keep at once follows any look until a keep has ended as kept.
    /// One that found nothing to pack leaves the mark as it was.
    pub async fn keep_at_once(&mut self, give_up: &GiveUp) {
        let may = self.keep_at_once_may_follow();
        self.keep.left_timer = false;
        let (Some(head), Some(packs)) = (self.keep.look_head.take(), self.keep.look_packs.take())
        else {
            return;
        };
        if !may {
            return;
        }
        self.scratch.give_up = Some(give_up.clone());
        // No question of the keep at once is asked under the flag of a look's file calls. What the
        // engine's `.git` is and what its packs are is one call under the flag of the packs' read; the head is one git call,
        // which ends with this future.
        let still = matches!(
            self.scratch.engine_packs_if_own(None).await,
            Ok(Some(now)) if now.packs == packs
        ) && self.engine_head_id().await.as_deref() == Some(head.as_str());
        self.scratch.give_up = None;
        if still {
            self.keep.rest_head = Some(head);
            self.keep.due_at_once = true;
        }
    }

    /// A keep that was in flight was cut before the look that starts now. When the timer started that look (`by_timer`),
    /// the keep is not tried again until the head has moved: a keep that does not fit between two looks of the timer is not paid
    /// for at every look. When a tool call or a request to end cut it, it is tried again at the next look that qualifies.
    /// A keep at once that was cut never marked the head ([`Self::keep_commits`]), so nothing is cleared for it and the
    /// keep after a second look of the same head follows.
    pub fn keep_cut(&mut self, by_timer: bool) {
        if let Some(head) = self.keep.keeping.take()
            && !by_timer
            && self.keep.tried.as_deref() == Some(head.as_str())
        {
            self.keep.tried = None;
        }
    }

    /// Removes the kept pack. The repository is then what it is without a keep.
    fn drop_kept(&mut self) {
        self.keep.use_kept = false;
        if let Some(kept) = self.keep.kept.take() {
            remove_pack(&self.git_dir.join(KEPT_DIR).join("pack"), &kept.name);
        }
    }

    /// Root invariant 9 wins over the keep, in one place. It is the first thing a look does, before anything is written
    /// into the private repository ([`Self::look`]), the first thing the copy of the end does ([`Self::final_copy`]), and what the
    /// check before the bundle starts with ([`Self::keep_check`]). A worker that starts asks the same rule, the one function
    /// [`Self::keep_rule_short`], before its first write, where no snapshotter exists yet ([`Self::new_primed_with_free`]).
    ///
    /// A kept pack is removed when the disk of the private repository has less free than the keep's rule asks
    /// ([`Self::keep_short_disk`], one question to the worker's own disk while a pack is kept). The pack is about as large as a
    /// bundle, and on a disk that has run short since the keep its bytes are free before the tree is read: the copy that
    /// release 5.26 stores there is stored. The head stays marked as tried, so this worker does not keep it again until it has
    /// moved, and no pack is written and removed look after look.
    ///
    /// The folder a keep writes into is emptied too. The git of a keep that was cut is told to end and is not waited for, and a
    /// file it made after the sweep of [`Incoming`] would stay on a disk where no keep starts. No keep is in flight here: a keep
    /// holds the repository, and what starts a look or the copy of the end drops it first. No git call is made.
    fn keep_gives_way(&mut self) {
        // The form's folder too ([`clear_keep_folders`]).
        clear_keep_folders(&self.git_dir.join(KEPT_DIR));
        if self.keep.kept.is_some() && self.keep_short_disk(0).is_some() {
            self.drop_kept();
        }
    }

    /// Whether the look in progress, which found the engine's head at `head`, reads the kept pack: while a pack is kept,
    /// the engine's `.git` is the repository's own, the head is above the floors, and the engine's store holds the packs it held
    /// when the pack was kept ([`ScratchRepo::engine_packs`], one read of a folder on the session's storage). A kept pack that the
    /// engine's packs overtook (a repack, a fetch, a pack a tool left) is removed here, before the bundle is written, and its head
    /// stays marked as tried: this worker packs the run's commits again only when the head has moved, so an engine whose packs
    /// change under a head that rests costs a worker one keep and one removal at the most, never a pack written and removed look
    /// after look. The mark holds for this worker: a worker that starts later on a private repository without a pack keeps the
    /// head once more. So is the pack of an engine whose `.git` is gone, and the pack of a head that is back at a commit the run
    /// started from: nothing of the run is above the floors then, and that mark is cleared. When the folder cannot be read, or
    /// an earlier read of it has not returned, this look reads no kept pack and is the look of release 5.25. No git call is
    /// made for it.
    ///
    /// Root invariant 9 wins over the keep: before anything else the short-disk question is asked once more
    /// ([`Self::keep_gives_way`]). The look asked it when it started, and has written the files that changed into the private
    /// repository since.
    async fn keep_check(&mut self, head: Option<&str>) {
        self.keep.use_kept = false;
        self.keep_gives_way();
        let Some(kept) = &self.keep.kept else {
            return;
        };
        let fresh = match head {
            Some(head) if !self.floors.iter().any(|floor| floor == head) => self
                .scratch
                .engine_packs()
                .await
                .ok()
                .map(|now| now == kept.engine_packs),
            _ => {
                self.drop_kept();
                self.keep.tried = None;
                return;
            }
        };
        match fresh {
            Some(true) => self.keep.use_kept = true,
            Some(false) => self.drop_kept(),
            None => {}
        }
    }

    /// The keep of the run's commits. The caller calls it
    /// after a look that the timer started has stored its
    /// copy, never before the store and never inside a look, and drops it when
    /// the next look starts, which a request to end brings at
    /// once: the git of a dropped keep is ended with its
    /// group and what it wrote is removed ([`Incoming`]).
    ///
    /// A keep is due when that look found the head the look before it had found, or at once after a look that left the
    /// timer while the engine's head and packs stood still ([`Self::keep_is_due`], [`Self::keep_at_once`]). It reads the commit
    /// ids it was given, the head that look read and the floors, never a ref that can move. One `git pack-objects --revs --unpacked
    /// --incremental --non-empty` writes the objects of the run's commits that are in no pack into `kept/incoming/`; the marker
    /// (`agentd kept <head>`, and what the engine's packs were) is written beside it; then the marker, the pack, its reverse index
    /// and last its index are renamed into `kept/pack/`, where git sees a pack by its index; then the pack kept before is removed.
    /// The marker is the only state. What the keep holds on the worker's disk is one pack, two while it is replaced, and it is not
    /// started while the disk has less free than the mark of the clean-up and three times the last bundle: the keep's rule, and
    /// the pack that is about to be written ([`Self::keep_short_disk`]).
    ///
    /// A keep is tried once for a head: a short disk, a git that failed (an object the engine pruned under it, a
    /// disk that filled in the middle of the write), an engine that repacked while the pack was written, and nothing to pack are
    /// all the one try, and none of them changes a copy. [`Keep::Missed`] says why, for the caller's log. A keep at once
    /// ([`Self::keep_at_once`]) is not that one try unless it ends as kept: after one that was missed, was cut or found nothing
    /// to pack, the keep after a second look of the same head is still tried, once.
    ///
    /// A keep at once that starts here sets the mark `at_once_spent`, before its first call, so
    /// that one whose future is dropped in the middle leaves it too. A keep that ends as kept, at once or after a second
    /// look, clears it. While it stands no keep at once follows any look ([`Self::keep_at_once_may_follow`]); the keep after
    /// a second look of the same head never asks it.
    ///
    /// A keep that found nothing to pack leaves the mark as it was before that keep. The mark
    /// bounds the keeps at once that can read every loose object of the run before they fail; one that finds nothing has
    /// read none and costs two git calls. So a keep at once in a store that the engine has packed does not take the keep
    /// at once from a later burst that nothing packs
    /// (`b932_a_burst_after_a_keep_at_once_that_found_nothing_to_pack_gets_its_keep_at_once`), and nothing to pack never
    /// clears a mark that stands (`b932_a_keep_that_found_nothing_to_pack_leaves_a_mark_that_stands`).
    ///
    /// A keep whose first read of the engine's packs is refused because an earlier read has not
    /// returned ([`ScratchRepo::off_the_looks_flag`]) is no try. No git ran and the storage was not asked again, so both
    /// marks are set back to what they were: the head stays unmarked, and the keep after the next look of the timer that
    /// finds that head is tried. Before, a read that one slow call left outstanding spent the head's one try, and a head
    /// that rested got no pack in that worker
    /// (`b932_a_keep_whose_first_read_of_the_packs_is_refused_is_no_try`).
    ///
    /// The pack is made from the bundle the look just wrote where that is cheaper ([`Self::keep_by_form`], the form):
    /// git indexes the bundle on the worker's own disk and a filter call leaves out what the engine's own packs hold, so no
    /// loose object of the run is read again from the session's storage. The form starts after the head is noted as being
    /// kept and the give-up is set, and before release 5.28's keep. Its pack is a kept pack like any other and ends the keep
    /// through the same arm. Where the form is off, or gives way, release 5.28's keep runs in the same wait and its answer
    /// is the keep's: the form never writes a mark. A form that gave way has used its own time, so the keep behind
    /// it gets a give-up of its own ([`KEEP_LIMIT`] from then): the git of one wait is given up after twice that limit at
    /// the latest, and the start of the next look ends whichever runs. One case ends the keep without release 5.28's keep:
    /// an error of the form's own read of the engine's store is the keep's answer.
    pub async fn keep_commits(&mut self, give_up: &GiveUp) -> Keep {
        // What the form of an earlier keep left for the log is not this keep's.
        self.keep.form_note = None;
        let at_once = std::mem::take(&mut self.keep.due_at_once);
        let Some(head) = self.keep.rest_head.take() else {
            return Keep::NotDue;
        };
        if !self.keep_wanted(&head) {
            return Keep::NotDue;
        }
        // What the marks were, for a keep that turns out to have tried nothing.
        let marks = (self.keep.tried.clone(), self.keep.at_once_spent);
        if at_once {
            self.keep.at_once_spent = true;
        } else {
            self.keep.tried = Some(head.clone());
        }
        // One question to the disk for both rules. The keep's rule asks for room for the pack it is about to write,
        // about one bundle; the form holds the indexed and the filtered pack for a moment and asks for two.
        let (last, free) = (self.keep.last_bundle_bytes, self.keep_free());
        if let Some(need) = Self::keep_rule_short(&self.scratch.marks, last, last, free) {
            return Keep::Missed(format!(
                "the disk of the private repository has {free} bytes free; a pack is kept only above {need}"
            ));
        }
        let form_short =
            Self::keep_rule_short(&self.scratch.marks, last, last.saturating_mul(2), free)
                .map(|need| (free, need));
        self.keep.keeping = Some(head.clone());
        self.scratch.give_up = Some(give_up.clone());
        let made = match self.keep_by_form(&head, give_up, form_short).await {
            FormEnd::Stands(kept) => Ok(Some(kept)),
            FormEnd::Read(e) => Err(e),
            FormEnd::Off => self.keep_pack(&head, give_up).await,
            FormEnd::GaveWay => {
                // The form's time never eats the keep's: release 5.28's keep behind a form that gave way has its own.
                let own = GiveUp::at(Some(tokio::time::Instant::now() + KEEP_LIMIT));
                self.scratch.give_up = Some(own.clone());
                self.keep_pack(&head, &own).await
            }
        };
        self.scratch.give_up = None;
        self.keep.keeping = None;
        match made {
            Ok(Some(kept)) => {
                let bytes = kept.bytes;
                self.keep.kept = Some(kept);
                self.keep.tried = Some(head);
                self.keep.at_once_spent = false;
                Keep::Kept { bytes }
            }
            Ok(None) => {
                self.drop_kept();
                // Nothing to pack leaves the mark as it was.
                self.keep.at_once_spent = marks.1;
                Keep::Nothing
            }
            Err(e) => {
                if e == PACKS_READ_OUTSTANDING {
                    // The keep's first read of the engine's packs was refused: a read after it cannot be, because one read
                    // is outstanding at most and the first one had returned. Nothing was tried.
                    (self.keep.tried, self.keep.at_once_spent) = marks;
                }
                Keep::Missed(e)
            }
        }
    }

    /// The form did not run at this keep, and why (the line `direct turn copy keep form: off: `).
    fn form_off(&mut self, why: impl std::fmt::Display) -> FormEnd {
        self.keep.form_note = Some(format!("off: {why}"));
        FormEnd::Off
    }

    /// The form started and gives way at this keep: how long its two git calls ran in milliseconds (0 for one that did
    /// not run), why, and whether git refused the form's own work (`refused`), which sets the session mark.
    fn form_gave_way(
        &mut self,
        (index, filter): (u128, u128),
        why: impl std::fmt::Display,
        refused: bool,
    ) -> FormEnd {
        self.keep.form_refused |= refused;
        self.keep.form_note = Some(format!(
            "gave way index={index} filter={filter}: {why}{}",
            if refused {
                "; off for this session"
            } else {
                ""
            }
        ));
        FormEnd::GaveWay
    }

    /// The form: the kept pack for the head `head` made from the bundle the look just wrote
    /// (`<private>/snapshot.bundle`, which stands until the next look writes its own). `short` is the form's disk rule when
    /// the disk is short of it. What came of the form is noted for the worker's log ([`Self::take_form_note`]).
    ///
    /// The form is off, and release 5.28's keep runs alone, when git refused the form earlier in this session (the session
    /// mark), in a session restored from a saved copy, after a look whose bundle is whole or above the head's parents or
    /// larger than [`FORM_BUNDLE_MAX`], on a disk short of the form's rule, for a head whose id is not 40 hexadecimal
    /// characters, and, after the one read of the engine's store (step a, [`ScratchRepo::engine_packs_if_own`]), when
    /// `.git` is not the repository's own directory, when the store holds no pack (the filter would read every loose commit
    /// and tree below the floors) or a test's reader answers for it, when the store has alternates of its own, and when the
    /// head does not stand as a loose object file there: a head that stands in a pack only cannot be in the filtered pack.
    /// Off is no refusal: the next keep asks again.
    ///
    /// Then, all inside the wait and ended when this future is dropped:
    /// - `git index-pack --stdin` reads the bundle from the byte after its header, as an open file, into `kept/indexed/`, an
    ///   object folder that holds nothing else: no byte of the bundle passes through agentd's memory.
    /// - `git pack-objects --stdin-packs` writes the objects of the indexed pack that no pack of the engine holds into
    ///   `kept/incoming/`: every pack of the engine is named with `^` in front, and the engine's store is the call's only
    ///   other object folder. A name in the engine's pack folder that is no pack with its index makes the form give way.
    /// - The engine's store is read once more (step d): when its packs changed, or `.git` is no longer the repository's own
    ///   directory, the form gives way and leaves no pack.
    /// - The index of the filtered pack is read for the head ([`pack_index_has`], no third git call): a pack without it holds
    ///   only the copy's own commit and the files no commit holds, and is not installed.
    /// - The marker (`agentd kept bundle <head>`, and what the engine's packs were) is written, and marker, pack, reverse
    ///   index and index are renamed into `kept/pack/` in that order; the pack kept before is removed.
    ///
    /// The form has no limit of its own: its git calls and reads use the keep's give-up. Git's refusal of the form's own
    /// work (a non-zero exit of the indexing, or of the filter while the engine's packs stood still, or a filtered pack whose
    /// index cannot be read) sets the session mark. Any end of `git index-pack` other than exit 0 sets it, also a disk of
    /// the worker that fills during the write and a process that a signal ended: the worker does not tell these from
    /// git's own refusal. An indexing that ends 0 and names no pack, or names one that does not stand in the form's folder,
    /// sets it too, and so does a filter that ends 0 and prints something that is no pack name. The one exception is a
    /// filter that ends 0 and prints nothing: the form gives way for that keep without the mark (step e; that branch
    /// cannot be reached today). Running out of time, a named pack that is gone (`could not find pack`),
    /// packs that changed, a head missing from the filtered pack and a failing file call on the worker's own disk set none.
    /// An error of the form's own read (step a or step d: an earlier read has not returned, the give-up came, the listing
    /// failed, the read's thread ended) is the keep's answer.
    async fn keep_by_form(
        &mut self,
        head: &str,
        give_up: &GiveUp,
        short: Option<(u64, u64)>,
    ) -> FormEnd {
        if self.keep.form_refused {
            return self.form_off("git refused the form earlier in this session");
        }
        if self.keep.form_restored {
            return self.form_off("the session was restored from a saved copy");
        }
        let header = match self.keep.last_bundle {
            Written::AboveFloors { header } => header,
            Written::Whole => return self.form_off("the look's bundle is whole"),
            Written::AboveParents => {
                return self.form_off("the look's bundle is above the head's parents");
            }
        };
        let (bytes, limit) = (
            self.keep.last_bundle_bytes,
            self.keep.form_limit.unwrap_or(FORM_BUNDLE_MAX),
        );
        if bytes > limit {
            return self.form_off(format!(
                "the look's bundle has {bytes} bytes, and the form indexes at most {limit}"
            ));
        }
        if let Some((free, need)) = short {
            return self.form_off(format!(
                "the disk of the private repository has {free} bytes free; the form runs only above {need}"
            ));
        }
        if loose_object_path(&self.repo, head).is_none() {
            return self.form_off("the head's id is not 40 hexadecimal characters");
        }
        // Step a: the keep's first read of the engine's store, one call under the flag of the packs' read.
        let store = match self.scratch.engine_packs_if_own(Some(head)).await {
            Err(e) => return FormEnd::Read(e),
            Ok(None) => {
                return self.form_off("the engine's .git is not the repository's own directory");
            }
            Ok(Some(store)) => store,
        };
        let Some(names) = &store.names else {
            return self.form_off("the engine's packs are read by a reader that names none");
        };
        if names.is_empty() {
            return self.form_off("the engine's store holds no pack");
        }
        if store.alternates != Some(false) {
            return self.form_off("the engine's store has alternates of its own");
        }
        match &store.loose {
            Some(LooseHead::File) => {}
            Some(LooseHead::Missing) => {
                return self.form_off("the head stands in a pack only");
            }
            Some(LooseHead::Unreadable(why)) => {
                return self.form_off(format!(
                    "the head's loose object file could not be read: {why}"
                ));
            }
            None => return self.form_off("the head's loose object file was not asked for"),
        }
        let mut times = (0, 0);
        let mut input = String::new();
        match form_pack_names(names) {
            Ok(engine) => {
                for name in engine {
                    input.push_str(&format!("^{name}\n"));
                }
            }
            Err(name) => {
                let why = format!(
                    "the engine's pack folder holds {}, which is no pack with its index",
                    name.escape_debug()
                );
                return self.form_gave_way(times, why, false);
            }
        }
        let gd = self.git_dir.clone();
        let cwd = gd.parent().unwrap_or(Path::new("/")).to_path_buf();
        let kept = gd.join(KEPT_DIR);
        let (indexed, incoming, packs) = (
            kept.join(FORM_INDEXED),
            kept.join("incoming"),
            kept.join("pack"),
        );
        for dir in [&indexed.join("pack"), &incoming, &packs] {
            if let Err(e) = std::fs::create_dir_all(dir) {
                return self.form_gave_way(times, io(e), false);
            }
        }
        clear_keep_folders(&kept);
        // Declared before the git calls: when this future is dropped, git's group is ended first and its files are removed after.
        let _left = FormFolders(kept.clone());
        // Step b: the bundle as an open file at the byte after its header.
        let fed = std::fs::File::open(gd.join("snapshot.bundle")).and_then(|mut file| {
            use std::io::{Seek, SeekFrom};
            file.seek(SeekFrom::Start(header)).map(|_| file)
        });
        let fed = match fed {
            Ok(file) => file,
            Err(e) => {
                let why = format!("the look's bundle could not be opened: {}", io(e));
                return self.form_gave_way(times, why, false);
            }
        };
        let at = Instant::now();
        let ended = git_fed_until(
            &cwd,
            &["index-pack", "--stdin"],
            &[("GIT_DIR", &gd), ("GIT_OBJECT_DIRECTORY", &indexed)],
            GitInput::File(fed),
            give_up,
        )
        .await;
        times.0 = at.elapsed().as_millis().max(1);
        let indexed_pack = match ended {
            Ok(GitEnd::Done(out)) => {
                let hash = out.split_whitespace().last().unwrap_or_default();
                let name = format!("pack-{hash}.pack");
                if hash.len() == 40
                    && object_id(hash).is_ok()
                    && indexed.join("pack").join(&name).is_file()
                {
                    name
                } else {
                    return self.form_gave_way(times, "git index-pack named no pack", true);
                }
            }
            Ok(GitEnd::Refused(text)) => {
                return self.form_gave_way(times, format!("git index-pack: {text}"), true);
            }
            Ok(GitEnd::GivenUp { .. }) => {
                return self.form_gave_way(
                    times,
                    "git index-pack was given up before it had ended",
                    false,
                );
            }
            Err(e) => return self.form_gave_way(times, ws(e), false),
        };
        // Step c: the filter. The indexed pack, less what the engine's own packs hold.
        input.insert_str(0, &format!("{indexed_pack}\n"));
        let engine_objects = self.repo.join(".git/objects");
        let base = incoming.join("pack");
        let at = Instant::now();
        let ended = git_fed_until(
            &cwd,
            &[
                "pack-objects",
                "--stdin-packs",
                "--non-empty",
                "-q",
                base.to_str().unwrap_or_default(),
            ],
            &[
                ("GIT_DIR", &gd),
                ("GIT_OBJECT_DIRECTORY", &indexed),
                ("GIT_ALTERNATE_OBJECT_DIRECTORIES", &engine_objects),
            ],
            GitInput::Bytes(input.as_bytes()),
            give_up,
        )
        .await;
        times.1 = at.elapsed().as_millis().max(1);
        let (hash, refusal) = match ended {
            Ok(GitEnd::Done(out)) => (out, None),
            // A pack the call names is gone: git's own `gc` in flight.
            Ok(GitEnd::Refused(text)) if text.contains("could not find pack") => {
                return self.form_gave_way(times, format!("git pack-objects: {text}"), false);
            }
            Ok(GitEnd::Refused(text)) => (String::new(), Some(text)),
            Ok(GitEnd::GivenUp { .. }) => {
                return self.form_gave_way(
                    times,
                    "git pack-objects was given up before it had ended",
                    false,
                );
            }
            Err(e) => return self.form_gave_way(times, ws(e), false),
        };
        // Step d: the engine's store once more. Packs that changed around the filter are git's own `gc` in flight.
        match self.scratch.engine_packs_if_own(None).await {
            Err(e) => return FormEnd::Read(e),
            Ok(Some(now)) if now.packs == store.packs => {}
            Ok(_) => {
                return self.form_gave_way(
                    times,
                    "the engine's packs changed while the pack was made",
                    false,
                );
            }
        }
        if let Some(text) = refusal {
            return self.form_gave_way(times, format!("git pack-objects: {text}"), true);
        }
        // Step e: the head in the index of the filtered pack. No pack name: the filter wrote nothing.
        // This branch cannot be reached today: the look's bundle always holds the copy's own commit, and no pack of the
        // engine holds it, so the filter always writes a pack. The branch stays so that a filter with `--non-empty` that
        // printed no pack name is read as a give-way for this keep, with no session mark, and never as a pack without a
        // name.
        if hash.is_empty() {
            return self.form_gave_way(
                times,
                "the filtered pack would be empty: the engine's packs hold the head",
                false,
            );
        }
        if hash.len() != 40 || object_id(&hash).is_err() {
            return self.form_gave_way(times, "git pack-objects named no pack", true);
        }
        let name = format!("pack-{hash}");
        match pack_index_has(&incoming.join(format!("{name}.idx")), head) {
            Ok(true) => {}
            Ok(false) => {
                return self.form_gave_way(
                    times,
                    "the filtered pack lacks the head: the engine's packs hold it",
                    false,
                );
            }
            Err(e) => {
                let why = format!("the index of the filtered pack could not be read: {e}");
                return self.form_gave_way(times, why, true);
            }
        }
        // Step f: the marker, then marker, pack, reverse index and index into the folder of the kept pack.
        let bytes = match std::fs::metadata(incoming.join(format!("{name}.pack"))) {
            Ok(meta) => meta.len(),
            Err(e) => return self.form_gave_way(times, io(e), false),
        };
        if let Err(e) = std::fs::write(
            incoming.join(format!("{name}.keep")),
            format!(
                "{KEPT_LINE}{KEPT_BUNDLE_WORD}{head}\n{KEPT_PACKS_LINE}{}\n",
                store.packs
            ),
        ) {
            return self.form_gave_way(times, io(e), false);
        }
        for ext in ["keep", "pack", "rev", "idx"] {
            let from = incoming.join(format!("{name}.{ext}"));
            if !from.exists() {
                continue;
            }
            if let Err(e) = std::fs::rename(&from, packs.join(format!("{name}.{ext}"))) {
                remove_pack(&packs, &name);
                self.keep.kept = self.keep.kept.take().filter(|kept| kept.name != name);
                return self.form_gave_way(times, io(e), false);
            }
        }
        if let Some(old) = &self.keep.kept
            && old.name != name
        {
            remove_pack(&packs, &old.name);
        }
        self.keep.form_note = Some(format!("made index={} filter={}", times.0, times.1));
        FormEnd::Stands(KeptPack {
            head: head.to_string(),
            name,
            bytes,
            engine_packs: store.packs,
        })
    }

    async fn keep_pack(
        &mut self,
        head: &str,
        give_up: &GiveUp,
    ) -> Result<Option<KeptPack>, String> {
        let gd: &Path = &self.git_dir;
        let cwd = self.git_dir.parent().unwrap_or(Path::new("/"));
        let incoming = self.git_dir.join(KEPT_DIR).join("incoming");
        let packs = self.git_dir.join(KEPT_DIR).join("pack");
        std::fs::create_dir_all(&incoming).map_err(io)?;
        std::fs::create_dir_all(&packs).map_err(io)?;
        clear_folder(&incoming);
        // Declared before the git call: when this future is dropped, git's group is ended first and its files are removed after.
        let _left = Incoming(incoming.clone());
        let engine_packs = self.scratch.engine_packs().await?;
        let mut input = format!("{head}\n");
        for floor in &self.floors {
            input.push_str(&format!("^{floor}\n"));
        }
        let base = incoming.join("pack");
        let hash = git_with_env_until_input(
            cwd,
            &[
                "pack-objects",
                "--revs",
                "--unpacked",
                "--incremental",
                "--non-empty",
                "-q",
                base.to_str().unwrap_or_default(),
            ],
            &[("GIT_DIR", gd)],
            Some(input.as_bytes()),
            give_up,
        )
        .await
        .map_err(ws)?;
        if self.scratch.engine_packs().await? != engine_packs {
            return Err(
                "snapshot: the engine repacked its store while the pack was written".to_string(),
            );
        }
        if hash.is_empty() {
            return Ok(None);
        }
        object_id(&hash)?;
        let name = format!("pack-{hash}");
        let bytes = std::fs::metadata(incoming.join(format!("{name}.pack")))
            .map_err(io)?
            .len();
        if !incoming.join(format!("{name}.idx")).is_file() {
            return Err("snapshot: git pack-objects left no index of its pack".to_string());
        }
        std::fs::write(
            incoming.join(format!("{name}.keep")),
            format!("{KEPT_LINE}{head}\n{KEPT_PACKS_LINE}{engine_packs}\n"),
        )
        .map_err(io)?;
        for ext in ["keep", "pack", "rev", "idx"] {
            let from = incoming.join(format!("{name}.{ext}"));
            if !from.exists() {
                continue;
            }
            if let Err(e) = std::fs::rename(&from, packs.join(format!("{name}.{ext}"))) {
                remove_pack(&packs, &name);
                self.keep.kept = self.keep.kept.take().filter(|kept| kept.name != name);
                return Err(io(e));
            }
        }
        if let Some(old) = &self.keep.kept
            && old.name != name
        {
            remove_pack(&packs, &old.name);
        }
        Ok(Some(KeptPack {
            head: head.to_string(),
            name,
            bytes,
            engine_packs,
        }))
    }
}

/// Whether the folder `dir` holds a pack file.
fn has_pack(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries
            .flatten()
            .any(|e| e.file_name().to_string_lossy().ends_with(".pack"))
    })
}

/// `snapshot.json`, written after the bundle so a reader that sees it finds the bundle.
///
/// The copy of the session's end adds `"final": true`; a periodic copy has no such member, so its record is what it always was.
pub fn snapshot_json(made: &SnapshotMade, at_rfc3339: &str) -> String {
    let mut record = serde_json::json!({
        "schemaVersion": 1,
        "headSha": made.commit,
        "baseSha": made.base,
        "at": at_rfc3339,
        "count": made.count,
    });
    if made.final_copy {
        record["final"] = serde_json::json!(true);
    }
    record.to_string()
}
