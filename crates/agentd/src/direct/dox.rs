//! The DOX starter is written into the work tree and committed before the first prompt of a run.
//!
//! The engine builds its rules text from the root `AGENTS.md` when its session starts. A root file created later in the run reaches no request of
//! that run, and a run that ends early, or is cut at its time limit, used to leave no docs tree. So the harness writes the starter first and the
//! engine loads the DOX rules from its first request. The harness adds no check, no gate and no setting: the engine and the model keep the docs.
//! The user's way out stays: `DOX off` as the first line of their copy of the starter, a request that says to write
//! no AGENTS.md, and a run with no skills (`--no-skills`, or `--no-rules` without `--skills`) has no starter to write.
//!
//! What is written is the user's own file: `references/dox-root.md` of the skill `lifecycle-delivery`, which `ham` sends in the request's `skills`
//! member, and, when the starter holds the DOX framework, its notice `references/dox-notice.md` as `THIRD-PARTY-NOTICES.md`. The text is never
//! interpreted here.
//!
//! The commit comes before the run's base commit is read ([`settle`]), so the starter is not the run's own change: the count of changed files,
//! the "no changes" label, the review round and the summary all measure from it. The commit is built with git plumbing only (a blob without
//! filters, a private index, a tree, a commit with the parent's own commit time and the harness as author), so the same inputs give the same
//! commit and no program a repository names can run. It is made only in a checkout this invocation just cloned, on a head with no work on it:
//! the first slice, and a later slice that restores the original bundle (nothing was saved). A later slice that restores its predecessor's work
//! finds the commit in the restored history: the service names the head of the original bundle as the run's base, and the commit the harness
//! would make on it is the base when it is an ancestor of the restored head, else that original head. A commit that only looks like it (the same
//! subject) is not taken for it: the commit is recomputed, never searched for.
//!
//! Best effort: a starter that cannot be written safely (a link, an ignored path, a changed index, a refused git call) leaves the tree as it was
//! and the run goes on without it; the delivery skill still writes the root at the end of the run when none exists. Only an undo that fails ends
//! the run before the prompt, because the work tree is then not known.

use crate::checked_write::{FileCalls, Host};
use crate::workspace::{self, Worktree, WsError};
use harness_protocol::direct::{Skill, check_skills};
use regex::Regex;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// The subject of the commit that holds the starter.
pub const SEED_SUBJECT: &str = "harness: DOX starter";

/// The skill that carries the starter, and the files of it that are read.
pub const SKILL: &str = "lifecycle-delivery";
const ROOT_FILE: &str = "references/dox-root.md";
const NOTICE_FILE: &str = "references/dox-notice.md";

/// The files the commit holds.
const ROOT_PATH: &str = "AGENTS.md";
const NOTICE_PATH: &str = "THIRD-PARTY-NOTICES.md";

/// The heading that marks a root file as a DOX root, and the first line of a root `ham lifecycle init` wrote.
const FRAMEWORK_LINE: &str = "# DOX framework";
const LIFECYCLE_LINE: &str = "# Development lifecycle";

/// The most bytes of an existing root or notice file the harness reads to decide.
const MAX_TRACKED_BYTES: u64 = 1 << 20;

/// The message of the commit. It is a constant: the commit is a function of the head it sits on and of the user's starter.
const MESSAGE: &str = "harness: DOX starter\n\n\
The harness wrote the root AGENTS.md (the DOX rules for the docs of this project) and the notice THIRD-PARTY-NOTICES.md before the first prompt \
of the run, from the starter in your lifecycle-delivery skill (references/dox-root.md). The text is yours: the engine reads it from its first \
request and keeps the docs current as it works. `DOX off` as the first line of that file switches this off.\n";

/// The user's starter and its notice, from the delivery skill of the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Starter {
    pub root: String,
    pub notice: Option<String>,
}

/// The starter the request carries: the file `references/dox-root.md` of the skill `lifecycle-delivery`, and its notice when the skill has one.
/// `None` for a request with no skills, with other skills only, with no such file, with a blank one, or whose skills the shared check refuses
/// (the `skills` module ends that run at its own startup).
pub fn starter(skills: &[Skill]) -> Option<Starter> {
    if skills.is_empty() || check_skills(skills).is_err() {
        return None;
    }
    let skill = skills.iter().find(|s| s.name == SKILL)?;
    let text = |path: &str| {
        skill
            .files
            .iter()
            .find(|f| f.path == path)
            .map(|f| f.content.clone())
            .filter(|t| !t.trim().is_empty())
    };
    Some(Starter {
        root: text(ROOT_FILE)?,
        notice: text(NOTICE_FILE),
    })
}

/// The ban of the docs in the user's request, in the words of the pack's own self-check.
/// The list is short on purpose: "DOX off", "no DOX", "no
/// framework" and "no docs" are no prohibition of the file, and a sentence that only says there is none ("The repository has no AGENTS.md yet.") is
/// not one. Five forms: a refusal and a verb, a verb or a report of the request and "no", "without", and "no" that begins a sentence, a clause, a
/// quotation or a list item. Between the word and the file name only "a", "an", "any", "the" and "root" may stand. Only the user's request is read:
/// the rule files carry the lifecycle contract, which names the opt-out in the same words. A ban in other words is for the model to follow: the
/// delivery skill takes the starter out again.
static BAN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r#"(?mi)(?:\b(?:do not|don't|never)\s+(?:write|create|add|make|generate|include)"#,
        r#"|\b(?:write|create|add|make|generate|include|requested|asked for|wants?)\s+no"#,
        r#"|\bwithout"#,
        r#"|(?:^|[.;:!?\n("'`*-])\s*no)"#,
        r#"\s+(?:(?:a|an|any|the|root)\s+)*agents\.md\b"#
    ))
    .expect("the ban pattern is a valid regular expression")
});

/// Whether the request's text bans the docs ([`BAN`]).
pub fn bans(prompt: &str) -> bool {
    BAN.is_match(prompt)
}

/// Whether the starter switches the docs off for every project: its first line is `DOX off` (a byte order mark, spaces, a trailing carriage return
/// and the case of the letters do not matter; nothing else on the line, and nothing else of the file, does).
pub fn is_off(root: &str) -> bool {
    let first = root.trim_start_matches('\u{feff}').lines().next();
    first.is_some_and(|l| l.trim().eq_ignore_ascii_case("DOX off"))
}

/// Why nothing was written. The words go to agentd's log, never to the run's event stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    NoStarter,
    ContinueRun,
    Off,
    Banned,
    HasFramework,
    OwnText,
    NotAFile,
    Ignored,
    ReusedCheckout,
    NotClean(String),
    Failed(String),
}

impl Why {
    pub(super) fn words(&self) -> String {
        match self {
            Self::NoStarter => "the request carries no starter".to_string(),
            Self::ContinueRun => {
                "a continue run starts on the head the earlier run delivered".to_string()
            }
            Self::Off => "the first line of the starter is DOX off".to_string(),
            Self::Banned => "the request says to write no AGENTS.md".to_string(),
            Self::HasFramework => "the root file already holds the DOX framework".to_string(),
            Self::OwnText => "the root file is the user's own".to_string(),
            Self::NotAFile => "AGENTS.md is not a plain file of the repository".to_string(),
            Self::Ignored => "the repository ignores AGENTS.md".to_string(),
            Self::ReusedCheckout => "the checkout was made by an earlier invocation".to_string(),
            Self::NotClean(what) => format!("the checkout is not as the bundle left it: {what}"),
            Self::Failed(what) => format!("not written, tree put back: {what}"),
        }
    }
}

/// A path as the head the run restored tracks it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Tracked {
    Absent,
    /// A regular file: its mode, its blob and its text (`None`: not UTF-8 or too big to read here).
    File {
        mode: String,
        text: Option<String>,
    },
    /// A link, a submodule, a folder.
    Other,
}

/// One file the commit adds or extends.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Put {
    path: &'static str,
    mode: String,
    /// What the file holds after the commit.
    text: String,
    /// What it held before (the extended file), `None` for a new file.
    was: Option<String>,
}

/// `existing` with `add` below it, a blank line between.
fn below(existing: &str, add: &str) -> String {
    let mut s = existing.to_string();
    if !s.ends_with('\n') {
        s.push('\n');
    }
    s.push('\n');
    s.push_str(add);
    s
}

fn holds_line(text: &str, line: &str) -> bool {
    text.lines().any(|l| l.trim_end() == line)
}

/// A tracked file with no text in it (nothing, white space, a byte order mark alone). The project's own tools read it as no root
/// file.
fn is_blank(text: &str) -> bool {
    text.trim_start_matches('\u{feff}').trim().is_empty()
}

/// What to write, from what the head tracks. `Err` is the reason there is nothing to write. A root with no text counts as none: the starter replaces it.
fn decide(
    starter: &Starter,
    prompt: &str,
    root: &Tracked,
    notice: &Tracked,
) -> Result<Vec<Put>, Why> {
    if is_off(&starter.root) {
        return Err(Why::Off);
    }
    if bans(prompt) {
        return Err(Why::Banned);
    }
    let mut puts = Vec::new();
    match root {
        Tracked::Absent => puts.push(Put {
            path: ROOT_PATH,
            mode: "100644".to_string(),
            text: starter.root.clone(),
            was: None,
        }),
        Tracked::File {
            mode,
            text: Some(text),
        } if is_blank(text) => puts.push(Put {
            path: ROOT_PATH,
            mode: mode.clone(),
            text: starter.root.clone(),
            was: Some(text.clone()),
        }),
        Tracked::File {
            mode,
            text: Some(text),
        } => {
            if holds_line(text, FRAMEWORK_LINE) {
                return Err(Why::HasFramework);
            }
            if text
                .trim_start_matches('\u{feff}')
                .lines()
                .next()
                .map(str::trim_end)
                != Some(LIFECYCLE_LINE)
            {
                return Err(Why::OwnText);
            }
            puts.push(Put {
                path: ROOT_PATH,
                mode: mode.clone(),
                text: below(text, &starter.root),
                was: Some(text.clone()),
            });
        }
        Tracked::File { text: None, .. } | Tracked::Other => return Err(Why::NotAFile),
    }
    // The notice goes with the framework text, as the delivery skill writes it: a new file, or below the text of one that does not name DOX.
    if let Some(text) = starter
        .notice
        .as_deref()
        .filter(|_| holds_line(&starter.root, FRAMEWORK_LINE))
    {
        match notice {
            Tracked::Absent => puts.push(Put {
                path: NOTICE_PATH,
                mode: "100644".to_string(),
                text: text.to_string(),
                was: None,
            }),
            Tracked::File {
                mode,
                text: Some(existing),
            } if !existing.contains("DOX") => puts.push(Put {
                path: NOTICE_PATH,
                mode: mode.clone(),
                text: below(existing, text),
                was: Some(existing.clone()),
            }),
            _ => {}
        }
    }
    Ok(puts)
}

/// What [`settle`] needs from the invocation.
#[derive(Debug)]
pub struct Request<'a> {
    pub skills: &'a [Skill],
    /// The user's prompt as typed (the request's `prompt`, never a slice's continuation prompt).
    pub prompt: &'a str,
    /// A `ham continue` run: it starts on a head that must be the one the earlier run delivered, so nothing is added to it.
    pub continue_run: bool,
    /// The run's folder under agentd's private data directory (the private index is made there, never in the work tree).
    pub agent_data: &'a Path,
}

/// The base commit of the run's own work, and what was done about the starter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settled {
    pub base: String,
    /// One line for agentd's log, when a starter was in play.
    pub note: Option<String>,
    /// The starter commit when it is the base: made by this invocation or found in the restored history (issue 1095).
    pub made: Option<Made>,
}

/// Issue 1095: the starter commit the run's work is measured from, the head it was made on, and the root files it wrote. The engine is told
/// all three (`delivery_word::block_with`), because a delivery compares with `origin`, and the summary counts only the files that differ
/// from `origin` as well (`mod.rs`, the end sequence).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Made {
    pub commit: String,
    pub origin: String,
    pub files: Vec<String>,
}

fn settled(base: &str, note: Option<String>) -> Settled {
    Settled {
        base: base.to_string(),
        note,
        made: None,
    }
}

/// The base is the starter commit `seed`, made on `origin` with `puts`.
fn settled_on(seed: &str, origin: &str, puts: &[Put], note: String) -> Settled {
    Settled {
        base: seed.to_string(),
        note: Some(note),
        made: Some(Made {
            commit: seed.to_string(),
            origin: origin.to_string(),
            files: puts.iter().map(|p| p.path.to_string()).collect(),
        }),
    }
}

fn skipped(base: &str, why: &Why) -> Settled {
    let note = match why {
        Why::NoStarter => None,
        other => Some(format!("not written: {}", other.words())),
    };
    settled(base, note)
}

fn git_err(e: &WsError) -> Why {
    Why::Failed(e.to_string())
}

/// The base commit of the run's work, after the starter commit is made when it is due.
///
/// `origin` is the head the run started from: the head of the restored bundle in the first slice, and the original base the service names in a later
/// one. `fresh` is true when this invocation just cloned the checkout. The three results:
///
/// * the checkout is at `origin`, was just cloned and takes the starter: the commit is made on it and is the base;
/// * the checkout holds work on top of `origin` (a later slice): the base is the commit the harness would have made on `origin` when that commit
///   is in the restored history, else `origin`;
/// * anything else (no starter, a skip rule, a reused checkout, a refused git call): `origin`.
///
/// `Err` only when an undo failed, so the work tree is not known; the run does not start.
pub async fn settle(
    wt: &Worktree,
    req: &Request<'_>,
    origin: &str,
    fresh: bool,
) -> Result<Settled, String> {
    let Some(starter) = starter(req.skills) else {
        return Ok(skipped(origin, &Why::NoStarter));
    };
    if req.continue_run {
        return Ok(skipped(origin, &Why::ContinueRun));
    }
    if let Err(e) = workspace::check_git_dir(&wt.repo) {
        return Ok(skipped(origin, &git_err(&e)));
    }
    let puts = match tracked_and_decide(wt, &starter, req.prompt, origin).await {
        Ok(p) => p,
        Err(why) => return Ok(skipped(origin, &why)),
    };
    let seed = match build_commit(wt, req.agent_data, origin, &puts).await {
        Ok(s) => s,
        Err(why) => return Ok(skipped(origin, &why)),
    };
    let head = match git_text(&wt.repo, &["rev-parse", "HEAD"], &[], None).await {
        Ok(h) => h,
        Err(e) => return Ok(skipped(origin, &git_err(&e))),
    };
    if head != origin {
        // Work on top of the origin: a later slice. The commit is in its history or it is not; nothing is made.
        let answer = git_run(
            &wt.repo,
            &["merge-base", "--is-ancestor", &seed, &head],
            &[],
            None,
        )
        .await;
        return Ok(match answer.map(|o| o.status.code()) {
            Ok(Some(0)) => settled_on(
                &seed,
                origin,
                &puts,
                format!("the run's base is the starter commit {}", short(&seed)),
            ),
            Ok(Some(1)) => settled(origin, None),
            Ok(other) => settled(
                origin,
                Some(format!(
                    "the starter commit could not be placed in the restored history (git exited {other:?})"
                )),
            ),
            Err(e) => settled(
                origin,
                Some(format!(
                    "the starter commit could not be placed in the restored history: {e}"
                )),
            ),
        });
    }
    if !fresh {
        return Ok(skipped(origin, &Why::ReusedCheckout));
    }
    match apply(wt, origin, &seed, &puts).await {
        Ok(Ok(())) => Ok(settled_on(
            &seed,
            origin,
            &puts,
            format!("written, commit {}", short(&seed)),
        )),
        Ok(Err(why)) => Ok(skipped(origin, &why)),
        Err(fatal) => Err(fatal),
    }
}

pub(super) fn short(sha: &str) -> String {
    sha.chars().take(12).collect()
}

/// What the head tracks at the root path `path`. A tracked name that differs from it only in the case of its letters counts as `Other`: the
/// project would hold two names that collide on a checkout that folds case.
async fn tracked(wt: &Worktree, head: &str, path: &str) -> Result<Tracked, Why> {
    let listing = git_bytes(&wt.repo, &["ls-tree", "-z", head])
        .await
        .map_err(|e| git_err(&e))?;
    // `<mode> <type> <blob>\t<name>` for each entry of the root
    let mut found: Option<(String, String, String)> = None;
    for entry in listing.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        let Ok(entry) = std::str::from_utf8(entry) else {
            continue;
        };
        let Some((meta, name)) = entry.split_once('\t') else {
            continue;
        };
        if !name.eq_ignore_ascii_case(path) {
            continue;
        }
        if name != path {
            return Ok(Tracked::Other);
        }
        let mut parts = meta.split(' ');
        let (Some(mode), Some(kind), Some(blob)) = (parts.next(), parts.next(), parts.next())
        else {
            return Ok(Tracked::Other);
        };
        found = Some((mode.to_string(), kind.to_string(), blob.to_string()));
    }
    let Some((mode, kind, blob)) = found else {
        return Ok(Tracked::Absent);
    };
    if kind != "blob" || !matches!(mode.as_str(), "100644" | "100755") {
        return Ok(Tracked::Other);
    }
    let size = git_text(&wt.repo, &["cat-file", "-s", &blob], &[], None)
        .await
        .map_err(|e| git_err(&e))?;
    let text = if size.parse::<u64>().is_ok_and(|n| n <= MAX_TRACKED_BYTES) {
        let bytes = git_bytes(&wt.repo, &["cat-file", "blob", &blob])
            .await
            .map_err(|e| git_err(&e))?;
        String::from_utf8(bytes).ok()
    } else {
        None
    };
    Ok(Tracked::File { mode, text })
}

async fn tracked_and_decide(
    wt: &Worktree,
    starter: &Starter,
    prompt: &str,
    head: &str,
) -> Result<Vec<Put>, Why> {
    // The cheap rules first: they need no git call.
    if is_off(&starter.root) {
        return Err(Why::Off);
    }
    if bans(prompt) {
        return Err(Why::Banned);
    }
    let root = tracked(wt, head, ROOT_PATH).await?;
    let notice = tracked(wt, head, NOTICE_PATH).await?;
    decide(starter, prompt, &root, &notice)
}

// ---- the commit ---------------------------------------------------------------------------------------------------------------------

/// Builds the commit with plumbing only: no file of the work tree is read through a filter, no hook, no attribute and no setting of the repository
/// is consulted. The result is a function of `origin`, of its commit time and of `puts`.
async fn build_commit(
    wt: &Worktree,
    agent_data: &Path,
    origin: &str,
    puts: &[Put],
) -> Result<String, Why> {
    let index = index_path(agent_data);
    let result = build_commit_in(wt, agent_data, &index, origin, puts).await;
    let _ = std::fs::remove_file(&index);
    result.map_err(|e| git_err(&e))
}

async fn build_commit_in(
    wt: &Worktree,
    agent_data: &Path,
    index: &Path,
    origin: &str,
    puts: &[Put],
) -> Result<String, WsError> {
    let repo = wt.repo.as_path();
    let _ = std::fs::remove_file(index);
    git_text(repo, &["read-tree", origin], &[], Some(index)).await?;
    for (i, put) in puts.iter().enumerate() {
        let blob = agent_data.join(format!("dox-starter-{i}.blob"));
        // A file a killed run left is agentd's own: it goes before the new one is made, and again whatever happens next.
        let _ = std::fs::remove_file(&blob);
        let made = match write_new(&blob, put.text.as_bytes()) {
            Ok(()) => {
                git_text(
                    repo,
                    &[
                        "hash-object",
                        "-w",
                        "--no-filters",
                        &blob.display().to_string(),
                    ],
                    &[],
                    None,
                )
                .await
            }
            Err(e) => Err(e),
        };
        let _ = std::fs::remove_file(&blob);
        let entry = format!("{},{},{}", put.mode, made?, put.path);
        git_text(
            repo,
            &["update-index", "--add", "--cacheinfo", &entry],
            &[],
            Some(index),
        )
        .await?;
    }
    let tree = git_text(repo, &["write-tree"], &[], Some(index)).await?;
    // The commit time of the head the commit sits on, read from the raw object (no setting of the repository can change how it is shown): a fixed
    // value, so the same inputs give the same commit in every session.
    let raw = git_bytes(repo, &["cat-file", "commit", origin]).await?;
    let when = committer_time(&raw)
        .ok_or_else(|| WsError::Git("cat-file: the head has no committer time".to_string()))?;
    let date = format!("{when} +0000");
    git_text(
        repo,
        &[
            "-c",
            "i18n.commitEncoding=UTF-8",
            "commit-tree",
            &tree,
            "-p",
            origin,
            "-m",
            MESSAGE,
        ],
        &[("GIT_AUTHOR_DATE", &date), ("GIT_COMMITTER_DATE", &date)],
        None,
    )
    .await
}

/// The Unix time in the `committer` line of a raw commit object (`committer Name <mail> <seconds> <zone>`).
pub(super) fn committer_time(raw: &[u8]) -> Option<u64> {
    let text = String::from_utf8_lossy(raw);
    let header = text.split("\n\n").next()?;
    let line = header.lines().find(|l| l.starts_with("committer "))?;
    let mut tail = line.rsplit(' ');
    let _zone = tail.next()?;
    tail.next()?.parse().ok()
}

/// A new private file; it must not be there.
fn write_new(path: &Path, bytes: &[u8]) -> Result<(), WsError> {
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| WsError::Io(e.to_string()))?;
    f.write_all(bytes).map_err(|e| WsError::Io(e.to_string()))
}

/// Puts the commit on the checkout: the files, the index entries and, last, the branch. `Ok(Err(why))` is a refusal with the tree as it was;
/// `Err` is an undo that failed. It runs only in a checkout this invocation just cloned, so the repository's own settings are the clone's.
async fn apply(
    wt: &Worktree,
    origin: &str,
    seed: &str,
    puts: &[Put],
) -> Result<Result<(), Why>, String> {
    apply_with(wt, origin, seed, puts, &Host).await
}

/// [`apply`] with the file calls of its writes given, so that a test can answer one as the session's storage did.
async fn apply_with(
    wt: &Worktree,
    origin: &str,
    seed: &str,
    puts: &[Put],
    calls: &dyn FileCalls,
) -> Result<Result<(), Why>, String> {
    let repo = wt.repo.as_path();
    if let Err(why) = preconditions(wt, puts).await {
        return Ok(Err(why));
    }
    // 1. the files, each a checked write that follows no link (issue 1025): a write that fails or that the storage refuses leaves its path as
    // it stood, so only the files written before it are undone.
    let mut touched: Vec<&Put> = Vec::new();
    for put in puts {
        match write_file(calls, repo, put) {
            Ok(()) => touched.push(put),
            Err(why) => {
                undo_files(calls, repo, &touched)?;
                return Ok(Err(Why::Failed(why)));
            }
        }
    }
    // 2. the index of the checkout: the tree of the commit. `read-tree` runs no clean filter; `update-index --cacheinfo` does, for a path whose file is
    // already in the work tree and a filter that the repository's configuration names. The index was equal to the head's tree (preconditions), so the
    // entries other than the starter's are the ones it had; only their stat data is read again by the next `git status`.
    if let Err(e) = git_text(repo, &["read-tree", seed], &[], None).await {
        return undone(calls, repo, origin, &touched, git_err(&e)).await;
    }
    // 3. the branch, last: a compare-and-swap on the head the checkout is at
    let branch = format!("refs/heads/{}", wt.branch);
    if let Err(e) = git_text(
        repo,
        &["update-ref", "-m", SEED_SUBJECT, &branch, seed, origin],
        &[],
        None,
    )
    .await
    {
        return undone(calls, repo, origin, &touched, git_err(&e)).await;
    }
    Ok(Ok(()))
}

/// Both undos run whatever the first one says; a failure of either is the fatal answer, because the tree is then not known.
async fn undone(
    calls: &dyn FileCalls,
    repo: &Path,
    origin: &str,
    touched: &[&Put],
    why: Why,
) -> Result<Result<(), Why>, String> {
    let index = undo_index(repo, origin).await;
    let files = undo_files(calls, repo, touched);
    match (index, files) {
        (Ok(()), Ok(())) => Ok(Err(why)),
        (a, b) => Err([a.err(), b.err()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("; ")),
    }
}

/// HEAD is the run's branch and the index equals the head, as the clone left them. The step that takes an earlier request's lifecycle
/// records out of the work tree asks the same before it touches a checkout.
pub(super) async fn as_cloned(wt: &Worktree) -> Result<(), Why> {
    let repo = wt.repo.as_path();
    let head_ref = git_text(repo, &["symbolic-ref", "-q", "HEAD"], &[], None)
        .await
        .map_err(|e| git_err(&e))?;
    if head_ref != format!("refs/heads/{}", wt.branch) {
        return Err(Why::NotClean(format!("HEAD is {head_ref}")));
    }
    if !git_ok(repo, &["diff-index", "--cached", "--quiet", "HEAD", "--"]).await {
        return Err(Why::NotClean("the index differs from the head".to_string()));
    }
    Ok(())
}

/// The checkout is as the bundle left it, and the paths may be written.
async fn preconditions(wt: &Worktree, puts: &[Put]) -> Result<(), Why> {
    let repo = wt.repo.as_path();
    as_cloned(wt).await?;
    for put in puts {
        // exit 0: ignored; exit 1: not ignored; anything else is a refusal too. A tracked path is never reported as ignored.
        match git_run(
            repo,
            &[
                "-c",
                "core.excludesFile=/dev/null",
                "check-ignore",
                "-q",
                "--",
                put.path,
            ],
            &[],
            None,
        )
        .await
        {
            Ok(out) if out.status.code() == Some(1) => {}
            Ok(out) if out.status.code() == Some(0) => return Err(Why::Ignored),
            Ok(out) => return Err(Why::Failed(format!("git check-ignore: {}", out.status))),
            Err(e) => return Err(git_err(&e)),
        }
        let path = repo.join(put.path);
        match (&put.was, std::fs::symlink_metadata(&path)) {
            (None, Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {}
            (None, _) => return Err(Why::NotAFile),
            (Some(was), Ok(meta)) => {
                let on_disk = crate::direct::snapshot::read_regular_nofollow(&path);
                if on_disk.as_deref() != Some(was.as_bytes()) {
                    return Err(Why::NotClean(format!("{} differs from the head", put.path)));
                }
                let executable =
                    std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 != 0;
                if executable != (put.mode == "100755") {
                    return Err(Why::NotClean(format!(
                        "{} has another mode than the head",
                        put.path
                    )));
                }
            }
            (Some(_), Err(_)) => return Err(Why::NotAFile),
        }
    }
    Ok(())
}

/// Writes the file `put` names with a checked write (issue 1025, [`checked_put`]): a new file is made only where nothing stands (the
/// preconditions saw none), an extended file is replaced whole and keeps its permission bits. A write that failed or was refused leaves
/// the path as it stood, so a file of the user's repository is never left cut or empty.
fn write_file(calls: &dyn FileCalls, repo: &Path, put: &Put) -> Result<(), String> {
    let path = repo.join(put.path);
    let kept = match &put.was {
        Some(_) => {
            // The file must be one the worker may write, as when it was opened for the write: opened for writing without following a
            // link, and not cut (no truncate). What is read is its permission set, from the open file.
            let file = OpenOptions::new()
                .write(true)
                .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
                .open(&path)
                .map_err(|e| format!("{}: {e}", put.path))?;
            Some(
                file.metadata()
                    .map_err(|e| format!("{}: {e}", put.path))?
                    .permissions(),
            )
        }
        None => None,
    };
    checked_put(calls, &path, kept.as_ref(), 0o644, put.text.as_bytes())
        .map_err(|e| format!("{}: {e}", put.path))
}

/// What follows a file's name in the name beside it that its new bytes are written to before they are renamed over it.
pub(super) const BESIDE_SUFFIX: &str = workspace::NEW_SUFFIX;

/// The checked write of a file of the checkout (issue 1025, `crate::checked_write::replace`): the bytes go to a new file beside `path`
/// (`<name>.agentd-new`, made with `O_EXCL` and `O_NOFOLLOW`, so a name that stands there already is an error and is left alone), it is
/// synced, its close is read, and only then is it put at `path`. `keep` is the permission set of the file it replaces: the new file gets
/// it outright and is renamed over `path` (a link at `path` is replaced, never followed). Without `keep` the file is new: it is made with
/// `mode` under the umask, as a plain create was, and is put at `path` only where nothing stands ([`NoReplace`]). Any failure leaves
/// `path` as it stood and takes the file beside it away again. The error names the step and the system's words, and says when errno 28
/// there was the storage's refusal (`crate::checked_write::refused`).
pub(super) fn checked_put(
    calls: &dyn FileCalls,
    path: &Path,
    keep: Option<&std::fs::Permissions>,
    mode: u32,
    bytes: &[u8],
) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt as _;
    let mut name = path
        .file_name()
        .map_or_else(std::ffi::OsString::new, std::ffi::OsStr::to_os_string);
    name.push(BESIDE_SUFFIX);
    let beside = path.with_file_name(name);
    let done = match keep {
        Some(perms) => crate::checked_write::replace(
            &crate::checked_write::ExactMode(calls),
            &beside,
            path,
            perms.mode() & 0o7777,
            bytes,
        ),
        None => crate::checked_write::replace(
            &NoReplace { calls, mode, bytes },
            &beside,
            path,
            mode,
            bytes,
        ),
    };
    done.map_err(|failed| {
        if crate::checked_write::refused(&failed) {
            format!(
                "the session's storage refused the write ({}: {})",
                failed.0, failed.1
            )
        } else {
            format!("{}: {}", failed.0, failed.1)
        }
    })
}

/// The file calls of a checked write of a new file: the last step puts the new file at its name only where nothing stands there, so a
/// file that appeared at the name since the preconditions looked is never replaced, as the plain create with `O_EXCL` before it never
/// did. Three ways, each of which refuses a name that exists (a link among them) and follows none (issue 1025):
/// 1. a hard link ([`FileCalls::link`]), then the name beside it is taken away;
/// 2. where the storage makes no hard links ([`link_unsupported`]), a rename that replaces nothing ([`FileCalls::rename_new`]:
///    `renameat2` with `RENAME_NOREPLACE`);
/// 3. where the storage knows no such rename either ([`rename_unsupported`]), the file is made at its name itself: `create` (`O_EXCL`,
///    `O_NOFOLLOW`) with `mode`, `bytes` written, synced and closed with the close read. On any failure after the create the name is
///    removed again: the file is the worker's own, made by this call, so its removal takes nothing of the user's. Then the name beside it
///    is taken away. Unlike ways 1 and 2 this way is not atomic: a worker killed between the create and the close leaves the file at its
///    name with part of its bytes (a write that fails or is refused is cleaned up).
///
/// A name that stands (`EEXIST`) and every other error end the write at the way that met it.
#[derive(Debug)]
struct NoReplace<'a> {
    calls: &'a dyn FileCalls,
    mode: u32,
    bytes: &'a [u8],
}

/// The kernel's `ENOTSUPP` (524), which has no name in libc ("Unknown error 524" in user space). The NFS client returns it for a hard link
/// the server does not make: the microVM session's checkout (nfs4, vers=4.0) answers every `link` with it (issue 1025).
const ENOTSUPP: i32 = 524;

/// A hard link the file system does not make: `EPERM`, `EOPNOTSUPP`, `ENOSYS`, `EXDEV`, `EMLINK` or the kernel's [`ENOTSUPP`]. `EEXIST`
/// is never one of them.
fn link_unsupported(e: &std::io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(libc::EPERM | libc::EOPNOTSUPP | libc::ENOSYS | libc::EXDEV | libc::EMLINK | ENOTSUPP)
    )
}

/// A no-replace rename the file system does not make: `EINVAL` (it does not know the flag), `ENOSYS`, `EOPNOTSUPP`, `EPERM` or `EXDEV`.
/// `EEXIST` is never one of them.
fn rename_unsupported(e: &std::io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP | libc::EPERM | libc::EXDEV)
    )
}

impl NoReplace<'_> {
    /// Way 3: the file made at `to` itself. A failure after the create removes `to` again; a create that failed made nothing to remove.
    fn create_at(&self, to: &Path) -> std::io::Result<()> {
        let mut file = self.calls.create(to, self.mode)?;
        let written = self
            .calls
            .write(&mut file, self.bytes)
            .and_then(|()| self.calls.sync(&file));
        // The close ends the descriptor whatever came before it. What the write or the sync met comes first.
        let closed = self.calls.close(file);
        let done = written.and(closed);
        if done.is_err() {
            let _ = std::fs::remove_file(to);
        }
        done
    }
}

impl FileCalls for NoReplace<'_> {
    fn create(&self, path: &Path, mode: u32) -> std::io::Result<std::fs::File> {
        self.calls.create(path, mode)
    }

    fn write(&self, file: &mut std::fs::File, bytes: &[u8]) -> std::io::Result<()> {
        self.calls.write(file, bytes)
    }

    fn sync(&self, file: &std::fs::File) -> std::io::Result<()> {
        self.calls.sync(file)
    }

    fn close(&self, file: std::fs::File) -> std::io::Result<()> {
        self.calls.close(file)
    }

    fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        match self.calls.link(from, to) {
            Ok(()) => {}
            Err(e) if link_unsupported(&e) => {
                return match self.calls.rename_new(from, to) {
                    Err(e) if rename_unsupported(&e) => {
                        self.create_at(to)?;
                        // The caller takes the name beside it away when this fails, so only the new name goes again here.
                        std::fs::remove_file(from).inspect_err(|_| {
                            let _ = std::fs::remove_file(to);
                        })
                    }
                    other => other,
                };
            }
            Err(e) => return Err(e),
        }
        if let Err(e) = std::fs::remove_file(from) {
            // Two names for one file are never left: the new one goes again, and the caller takes the one beside it away.
            let _ = std::fs::remove_file(to);
            return Err(e);
        }
        Ok(())
    }
}

/// Puts the files back: an extended file gets its text again in a checked write ([`checked_put`]), a new file is removed. Every file is
/// tried; the first failure is reported.
fn undo_files(calls: &dyn FileCalls, repo: &Path, touched: &[&Put]) -> Result<(), String> {
    let mut failed: Option<String> = None;
    for put in touched.iter().rev() {
        let path = repo.join(put.path);
        let done = match &put.was {
            Some(was) => std::fs::symlink_metadata(&path)
                .map_err(|e| e.to_string())
                .and_then(|meta| {
                    checked_put(
                        calls,
                        &path,
                        Some(&meta.permissions()),
                        0o644,
                        was.as_bytes(),
                    )
                }),
            None => std::fs::remove_file(&path).map_err(|e| e.to_string()),
        };
        if let Err(e) = done {
            failed.get_or_insert(format!("{}: {e}", put.path));
        }
    }
    failed.map_or(Ok(()), |why| {
        Err(format!("DOX starter: the undo failed: {why}"))
    })
}

/// Puts the index back to the tree of the head the run started from (`read-tree` runs no clean filter); the checkout's files are not touched.
async fn undo_index(repo: &Path, origin: &str) -> Result<(), String> {
    git_text(repo, &["read-tree", origin], &[], None)
        .await
        .map(|_| ())
        .map_err(|e| format!("DOX starter: the undo failed: {e}"))
}

// ---- git ---------------------------------------------------------------------------------------------------------------------------

pub(super) async fn git_run(
    repo: &Path,
    args: &[&str],
    vars: &[(&str, &str)],
    index: Option<&Path>,
) -> Result<std::process::Output, WsError> {
    workspace::git_plumbing(repo, args, vars, index).await
}

/// The trimmed text of a git call that must succeed.
pub(super) async fn git_text(
    repo: &Path,
    args: &[&str],
    vars: &[(&str, &str)],
    index: Option<&Path>,
) -> Result<String, WsError> {
    let out = git_run(repo, args, vars, index).await?;
    if !out.status.success() {
        return Err(WsError::Git(format!(
            "git {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// [`git_text`] whose arguments may be paths that are no UTF-8 text: a file of the run's private folder handed to git by its path.
pub(super) async fn git_text_os(
    repo: &Path,
    args: &[&std::ffi::OsStr],
    vars: &[(&str, &str)],
    index: Option<&Path>,
) -> Result<String, WsError> {
    let out = workspace::git_plumbing_os(repo, args, vars, index).await?;
    if !out.status.success() {
        return Err(WsError::Git(format!(
            "git {}: {}",
            args.first()
                .map_or_else(Default::default, |a| a.to_string_lossy()),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub(super) async fn git_bytes(repo: &Path, args: &[&str]) -> Result<Vec<u8>, WsError> {
    let out = git_run(repo, args, &[], None).await?;
    if !out.status.success() {
        return Err(WsError::Git(format!(
            "git {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(out.stdout)
}

/// Whether a git call exits 0.
pub(super) async fn git_ok(repo: &Path, args: &[&str]) -> bool {
    git_run(repo, args, &[], None)
        .await
        .is_ok_and(|o| o.status.success())
}

/// The path of the run's private index, in the run's private data folder; it is removed as soon as the tree is written.
pub(super) fn index_path(agent_data: &Path) -> PathBuf {
    agent_data.join("dox-starter.index")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn starter_text() -> Starter {
        Starter {
            root: "<!-- DOX -->\n\n# DOX framework\n\n# Project\n\nReplace this paragraph.\n"
                .to_string(),
            notice: Some("# Third-party notices\n\nMIT, Agent Zero.\n".to_string()),
        }
    }

    fn file(text: &str) -> Tracked {
        Tracked::File {
            mode: "100644".to_string(),
            text: Some(text.to_string()),
        }
    }

    // Issue 1025, the lead's review: the answers that lead to the next way are exactly the ones a file system gives when it does not make
    // the call. A name that stands (EEXIST), a refused permission (EACCES) and a full disk (ENOSPC) never do.
    #[test]
    fn i1025_only_an_unsupported_answer_leads_to_the_next_way() {
        let e = std::io::Error::from_raw_os_error;
        for errno in [
            libc::EPERM,
            libc::EOPNOTSUPP,
            libc::ENOSYS,
            libc::EXDEV,
            libc::EMLINK,
            524,
        ] {
            assert!(link_unsupported(&e(errno)), "link errno {errno}");
        }
        for errno in [
            libc::EINVAL,
            libc::ENOSYS,
            libc::EOPNOTSUPP,
            libc::EPERM,
            libc::EXDEV,
        ] {
            assert!(rename_unsupported(&e(errno)), "rename errno {errno}");
        }
        for errno in [libc::EEXIST, libc::EACCES, libc::ENOSPC, libc::ENOENT] {
            assert!(!link_unsupported(&e(errno)), "link errno {errno}");
            assert!(!rename_unsupported(&e(errno)), "rename errno {errno}");
        }
        assert!(!link_unsupported(&std::io::ErrorKind::Other.into()));
    }

    #[test]
    fn b766_a_root_is_read_by_its_lines_with_a_byte_order_mark_and_carriage_returns() {
        let s = starter_text();
        // the framework line with a carriage return still counts as the line
        let dox = file("# DOX framework\r\nrest\r\n");
        assert_eq!(
            decide(&s, "", &dox, &Tracked::Absent),
            Err(Why::HasFramework)
        );
        // a lifecycle root with a byte order mark and a carriage return is still a lifecycle root
        let life = file("\u{feff}# Development lifecycle\r\nsteps\r\n");
        let puts = decide(&s, "", &life, &Tracked::Absent).unwrap();
        assert_eq!(puts[0].path, "AGENTS.md");
        assert!(
            puts[0]
                .text
                .starts_with("\u{feff}# Development lifecycle\r\nsteps\r\n\n<!-- DOX -->")
        );
        assert_eq!(
            puts[0].was.as_deref(),
            Some("\u{feff}# Development lifecycle\r\nsteps\r\n")
        );
        // the line has to be the whole line
        let own = file("Our # DOX framework notes\n");
        assert_eq!(decide(&s, "", &own, &Tracked::Absent), Err(Why::OwnText));
    }

    #[test]
    fn b766_a_blank_root_counts_as_none_and_is_given_the_starter_alone() {
        let s = starter_text();
        for blank in ["", "\n", "  \n\t\n", "\u{feff}", "\u{feff}\r\n"] {
            let puts = decide(&s, "", &file(blank), &Tracked::Absent)
                .unwrap_or_else(|why| panic!("{blank:?}: {why:?}"));
            assert_eq!(
                puts.iter().map(|p| p.path).collect::<Vec<_>>(),
                ["AGENTS.md", "THIRD-PARTY-NOTICES.md"],
                "{blank:?}"
            );
            assert_eq!(
                puts[0].text, s.root,
                "{blank:?}: nothing of a blank file is kept"
            );
            assert_eq!(
                puts[0].was.as_deref(),
                Some(blank),
                "{blank:?}: the undo puts the blank file back"
            );
            assert_eq!(puts[0].mode, "100644");
        }
        // the mode of the tracked file is kept
        let exec = Tracked::File {
            mode: "100755".to_string(),
            text: Some("\n".to_string()),
        };
        assert_eq!(
            decide(&s, "", &exec, &Tracked::Absent).unwrap()[0].mode,
            "100755"
        );
        // a file with any text is not blank
        assert_eq!(
            decide(&s, "", &file(" x \n"), &Tracked::Absent),
            Err(Why::OwnText)
        );
    }

    #[test]
    fn b766_a_root_that_is_not_text_a_link_or_a_folder_is_left_alone() {
        let s = starter_text();
        let binary = Tracked::File {
            mode: "100644".to_string(),
            text: None,
        };
        assert_eq!(
            decide(&s, "", &binary, &Tracked::Absent),
            Err(Why::NotAFile)
        );
        assert_eq!(
            decide(&s, "", &Tracked::Other, &Tracked::Absent),
            Err(Why::NotAFile)
        );
    }

    #[test]
    fn b766_the_notice_goes_with_the_framework_text_and_below_a_notices_file_that_does_not_name_it()
    {
        let s = starter_text();
        let puts = decide(&s, "", &Tracked::Absent, &Tracked::Absent).unwrap();
        assert_eq!(
            puts.iter().map(|p| p.path).collect::<Vec<_>>(),
            ["AGENTS.md", "THIRD-PARTY-NOTICES.md"]
        );
        // a starter without the framework line is the user's own default: no notice
        let own = Starter {
            root: "Our default.\n".to_string(),
            notice: s.notice.clone(),
        };
        let puts = decide(&own, "", &Tracked::Absent, &Tracked::Absent).unwrap();
        assert_eq!(puts.len(), 1);
        // a notices file that is not text, a link or a folder is not touched, and the root is still written
        let puts = decide(&s, "", &Tracked::Absent, &Tracked::Other).unwrap();
        assert_eq!(puts.len(), 1);
        // an existing file that names DOX is kept as it is
        let puts = decide(&s, "", &Tracked::Absent, &file("DOX is used here\n")).unwrap();
        assert_eq!(puts.len(), 1);
        let puts = decide(&s, "", &Tracked::Absent, &file("Left pad, MIT\n")).unwrap();
        assert_eq!(
            puts[1].text,
            "Left pad, MIT\n\n# Third-party notices\n\nMIT, Agent Zero.\n"
        );
    }

    #[test]
    fn b766_the_off_switch_and_a_ban_come_before_the_root_is_read() {
        let off = Starter {
            root: "DOX off\n".to_string(),
            notice: None,
        };
        assert_eq!(
            decide(&off, "", &Tracked::Absent, &Tracked::Absent),
            Err(Why::Off)
        );
        assert_eq!(
            decide(
                &starter_text(),
                "Write no AGENTS.md docs.",
                &Tracked::Absent,
                &Tracked::Absent
            ),
            Err(Why::Banned)
        );
    }

    #[test]
    fn b766_text_is_added_below_text_with_one_blank_line() {
        assert_eq!(below("a\n", "b\n"), "a\n\nb\n");
        assert_eq!(below("a", "b\n"), "a\n\nb\n");
        assert_eq!(below("", "b\n"), "\n\nb\n");
    }
}

#[cfg(test)]
mod repo_tests {
    use super::*;
    use std::process::Command;
    use std::sync::atomic::{AtomicU32, Ordering};

    const DATE: &str = "1700000000 +0000";
    const BRANCH: &str = "harness/run/direct";

    fn git_in(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .env("GIT_AUTHOR_DATE", DATE)
            .env("GIT_COMMITTER_DATE", DATE)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// Where these tests make their repositories: the folder `TMPDIR` names (every run of this project's tests sets it), else the working directory.
    fn scratch_root() -> PathBuf {
        std::env::var_os("TMPDIR").map_or_else(|| PathBuf::from("."), PathBuf::from)
    }

    /// The counter in the names of this process's test folders.
    static NEXT: AtomicU32 = AtomicU32::new(0);

    /// The name of a test folder: the label, the process id and a counter. The id is unique among the processes that run now, not over
    /// time: the kernel hands an id out again and nextest starts one process for each test, so a later run can ask for a name that an
    /// earlier run used.
    fn folder_name(label: &str, n: u32) -> String {
        format!("dox-unit-{label}-{}-{n}", std::process::id())
    }

    /// A new, empty folder below `root` for one test, named by the counter `next`. `create_dir` refuses a folder that exists, so a folder
    /// that an earlier process with this process id left behind (these tests remove nothing) is passed over and never handed to a test
    /// with its old repository.
    fn new_dir_in(root: &Path, label: &str, next: &AtomicU32) -> PathBuf {
        loop {
            let dir = root.join(folder_name(label, next.fetch_add(1, Ordering::SeqCst)));
            let made = std::fs::create_dir(&dir);
            if made
                .as_ref()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::AlreadyExists)
            {
                continue;
            }
            made.unwrap();
            return dir;
        }
    }

    /// A repository of one commit at a fixed time, checked out on the run's branch, and a private folder for agentd's own files.
    fn repo(label: &str, files: &[(&str, &str)]) -> (Worktree, PathBuf) {
        filled(new_dir_in(&scratch_root(), label, &NEXT), files)
    }

    /// The repository and the private folder in `base`, as a test of this module leaves them behind.
    fn filled(base: PathBuf, files: &[(&str, &str)]) -> (Worktree, PathBuf) {
        let repo = base.join("repo");
        std::fs::create_dir(&repo).unwrap();
        git_in(&repo, &["init", "-q", "-b", "main"]);
        for (path, text) in files {
            let file = repo.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        git_in(&repo, &["add", "-A"]);
        git_in(&repo, &["commit", "-q", "-m", "base"]);
        git_in(&repo, &["checkout", "-q", "-B", BRANCH]);
        let data = base.join("data");
        std::fs::create_dir(&data).unwrap();
        (
            Worktree {
                root: base,
                repo,
                branch: BRANCH.to_string(),
            },
            data,
        )
    }

    fn starter() -> Starter {
        Starter {
            root: "<!-- DOX -->\n\n# DOX framework\n\n# Project\n\nReplace this paragraph.\n"
                .to_string(),
            notice: Some("# Third-party notices\n\nMIT, Agent Zero.\n".to_string()),
        }
    }

    async fn puts_for(wt: &Worktree, origin: &str) -> Vec<Put> {
        tracked_and_decide(wt, &starter(), "", origin)
            .await
            .unwrap()
    }

    /// A test process is handed the process id of an earlier one, and that one's repository still stands under the name the
    /// fixture asks for first. The same files are committed there, so `git commit` has nothing to commit and a test fails in its fixture.
    #[test]
    fn b947_a_repository_is_new_even_when_an_earlier_process_with_this_id_left_one() {
        let files = [
            ("AGENTS.md", "# Development lifecycle\nsteps\n"),
            ("THIRD-PARTY-NOTICES.md", "Left pad, MIT.\n"),
        ];
        // What a reused process id finds: nextest starts one process for each test, so the fixture asks for the counter 0 in every test,
        // and under that name stands the repository an earlier process with this id left: the files committed, the run's branch checked
        // out. The next name is taken as well, by a folder that holds nothing. Both are planted in a base of this test's own and asked for
        // with a counter of this test's own, so no other test of this binary is handed one or takes a name between them.
        let base = new_dir_in(&scratch_root(), "left", &NEXT);
        let own = AtomicU32::new(0);
        let left = base.join(folder_name("moved", 0));
        std::fs::create_dir(&left).unwrap();
        filled(left, &files);
        std::fs::create_dir(base.join(folder_name("moved", 1))).unwrap();
        let (wt, data) = filled(new_dir_in(&base, "moved", &own), &files);
        // the trigger: the two names the fixture asked for first were taken, and it was handed the third
        assert_eq!(
            wt.root,
            base.join(folder_name("moved", 2)),
            "a test was handed the folder of an earlier run"
        );
        // the repository is the fixture's own: its one commit on the run's branch, nothing to commit, and a private folder that holds nothing
        assert_eq!(git_in(&wt.repo, &["rev-list", "--count", "HEAD"]), "1");
        assert_eq!(
            git_in(&wt.repo, &["symbolic-ref", "--short", "HEAD"]),
            BRANCH
        );
        assert_eq!(git_in(&wt.repo, &["status", "--porcelain"]), "");
        assert_eq!(std::fs::read_dir(&data).unwrap().count(), 0);
        // The base is this test's own and new: its planted folders do not stay behind.
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn b766_the_commit_time_is_read_from_the_raw_commit() {
        let raw = b"tree abc\nparent def\nauthor A B <a@b> 100 +0200\ncommitter C D <c@d> 1700000000 -0700\n\nmessage 1 2 3\n";
        assert_eq!(committer_time(raw), Some(1_700_000_000));
        assert_eq!(committer_time(b"tree abc\n\nno committer\n"), None);
        // a line in the message that looks like the header is not read
        let tricky = b"tree abc\nauthor A <a@b> 1 +0000\ncommitter C <c@d> 2 +0000\n\ncommitter X <x@y> 3 +0000\n";
        assert_eq!(committer_time(tricky), Some(2));
    }

    #[tokio::test]
    async fn b766_the_commit_is_a_pure_function_of_its_inputs() {
        let (wt, data) = repo("pure", &[("README.md", "hello\n")]);
        let origin = git_in(&wt.repo, &["rev-parse", "HEAD"]);
        let puts = puts_for(&wt, &origin).await;
        let first = build_commit(&wt, &data, &origin, &puts).await.unwrap();
        // a leftover file of a killed run does not stop the next one, and the id does not change
        std::fs::write(data.join("dox-starter-0.blob"), "left over").unwrap();
        std::fs::write(data.join("dox-starter.index"), "left over").unwrap();
        let second = build_commit(&wt, &data, &origin, &puts).await.unwrap();
        assert_eq!(first, second);
        assert!(!data.join("dox-starter-0.blob").exists());
        assert!(!data.join("dox-starter.index").exists());
        // what the commit holds: the head's tree and the two files, by the harness, at the head's commit time
        assert_eq!(
            git_in(
                &wt.repo,
                &[
                    "log",
                    "-1",
                    "--format=%an|%ae|%cn|%ce|%at|%ct|%s|%P",
                    &first
                ]
            ),
            format!(
                "ham harness|harness@harness.invalid|ham harness|harness@harness.invalid|1700000000|1700000000|{SEED_SUBJECT}|{origin}"
            )
        );
        assert_eq!(
            git_in(&wt.repo, &["ls-tree", "-r", "--name-only", &first]),
            "AGENTS.md\nREADME.md\nTHIRD-PARTY-NOTICES.md"
        );
        // the id of fixed inputs is pinned: a change of the message, the identity or the encoding changes a run in flight
        assert_eq!(
            first, "024dfc9322ecc43b167a1a434ddf0a42edfea7d6",
            "the id of the commit for the pinned inputs"
        );
    }

    #[tokio::test]
    async fn b766_a_file_that_cannot_be_written_puts_the_earlier_one_back() {
        let (wt, data) = repo(
            "unwritable",
            &[("THIRD-PARTY-NOTICES.md", "Left pad, MIT.\n")],
        );
        let notices = wt.repo.join("THIRD-PARTY-NOTICES.md");
        let mut perms = std::fs::metadata(&notices).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o444);
        std::fs::set_permissions(&notices, perms).unwrap();
        if OpenOptions::new().write(true).open(&notices).is_ok() {
            return; // running as root: a read-only file can be written, so the case cannot be made here
        }
        let origin = git_in(&wt.repo, &["rev-parse", "HEAD"]);
        let puts = puts_for(&wt, &origin).await;
        assert_eq!(
            puts.len(),
            2,
            "the trigger: the root is new, the notices file is extended"
        );
        let seed = build_commit(&wt, &data, &origin, &puts).await.unwrap();
        let answer = apply(&wt, &origin, &seed, &puts).await.unwrap();
        assert!(matches!(answer, Err(Why::Failed(_))), "{answer:?}");
        assert!(
            !wt.repo.join("AGENTS.md").exists(),
            "the first file is gone again"
        );
        assert_eq!(
            std::fs::read_to_string(&notices).unwrap(),
            "Left pad, MIT.\n"
        );
        assert_eq!(git_in(&wt.repo, &["rev-parse", "HEAD"]), origin);
        assert_eq!(git_in(&wt.repo, &["status", "--porcelain"]), "");
    }

    #[tokio::test]
    async fn b766_a_branch_that_moved_undoes_the_files_and_the_index_of_a_new_and_an_extended_file()
    {
        let (wt, data) = repo(
            "moved",
            &[
                ("AGENTS.md", "# Development lifecycle\nsteps\n"),
                ("THIRD-PARTY-NOTICES.md", "Left pad, MIT.\n"),
            ],
        );
        let origin = git_in(&wt.repo, &["rev-parse", "HEAD"]);
        // the branch moves on, to a commit of the same tree: the compare-and-swap on the head the commit was made for must fail
        git_in(&wt.repo, &["commit", "-q", "--allow-empty", "-m", "later"]);
        let moved = git_in(&wt.repo, &["rev-parse", "HEAD"]);
        let puts = puts_for(&wt, &origin).await;
        assert!(
            puts.iter().all(|p| p.was.is_some()),
            "the trigger: both files are extended"
        );
        let seed = build_commit(&wt, &data, &origin, &puts).await.unwrap();
        let answer = apply(&wt, &origin, &seed, &puts).await.unwrap();
        assert!(matches!(answer, Err(Why::Failed(_))), "{answer:?}");
        assert_eq!(git_in(&wt.repo, &["rev-parse", "HEAD"]), moved);
        assert_eq!(
            std::fs::read_to_string(wt.repo.join("AGENTS.md")).unwrap(),
            "# Development lifecycle\nsteps\n"
        );
        assert_eq!(
            std::fs::read_to_string(wt.repo.join("THIRD-PARTY-NOTICES.md")).unwrap(),
            "Left pad, MIT.\n"
        );
        assert_eq!(
            git_in(&wt.repo, &["status", "--porcelain"]),
            "",
            "the index agrees with the head again"
        );
    }

    #[tokio::test]
    async fn b766_a_success_leaves_the_tree_the_index_and_the_head_in_agreement() {
        let (wt, data) = repo("agree", &[("README.md", "hello\n")]);
        let origin = git_in(&wt.repo, &["rev-parse", "HEAD"]);
        let puts = puts_for(&wt, &origin).await;
        let seed = build_commit(&wt, &data, &origin, &puts).await.unwrap();
        assert_eq!(apply(&wt, &origin, &seed, &puts).await.unwrap(), Ok(()));
        assert_eq!(git_in(&wt.repo, &["rev-parse", "HEAD"]), seed);
        assert_eq!(git_in(&wt.repo, &["status", "--porcelain"]), "");
        assert_eq!(
            std::fs::read_to_string(wt.repo.join("AGENTS.md")).unwrap(),
            starter().root
        );
    }

    #[tokio::test]
    async fn b766_no_program_the_repository_names_runs() {
        let (wt, data) = repo(
            "hostile",
            &[
                ("README.md", "hello\n"),
                (".gitattributes", "* filter=mark\n"),
            ],
        );
        // a clean filter that would leave a marker if git ever ran it
        let marker = wt.root.join("filter-used");
        let script = wt.root.join("filter.sh");
        std::fs::write(
            &script,
            format!("#!/bin/sh\necho used > {}\ncat\n", marker.display()),
        )
        .unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
        std::fs::set_permissions(&script, perms).unwrap();
        git_in(
            &wt.repo,
            &["config", "filter.mark.clean", &script.display().to_string()],
        );
        let origin = git_in(&wt.repo, &["rev-parse", "HEAD"]);
        let puts = puts_for(&wt, &origin).await;
        let seed = build_commit(&wt, &data, &origin, &puts).await.unwrap();
        assert_eq!(apply(&wt, &origin, &seed, &puts).await.unwrap(), Ok(()));
        assert!(!marker.exists(), "the filter of the repository ran");
    }

    /// Every name in the root of the checkout, so that a test sees a file left beside a target.
    fn root_names(wt: &Worktree) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&wt.repo)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    // Issue 1025: the session's storage refuses the data of the extended file at its close. The write is a checked one, so the refusal is
    // seen: the starter is not made, the new root goes again, and the user's file keeps its text; it is never left cut to nothing.
    #[tokio::test]
    async fn i1025_a_refusal_at_the_close_of_an_extended_file_is_seen_and_the_file_keeps_its_text()
    {
        use crate::checked_write::stand_in::RefusedAtClose;
        let (wt, data) = repo(
            "refused-extended",
            &[("THIRD-PARTY-NOTICES.md", "Left pad, MIT.\n")],
        );
        let notices = wt.repo.join("THIRD-PARTY-NOTICES.md");
        let origin = git_in(&wt.repo, &["rev-parse", "HEAD"]);
        let puts = puts_for(&wt, &origin).await;
        assert_eq!(
            puts.iter()
                .map(|p| (p.path, p.was.is_some()))
                .collect::<Vec<_>>(),
            [("AGENTS.md", false), ("THIRD-PARTY-NOTICES.md", true)],
            "the trigger: the root is new, the notices file is extended"
        );
        let names = root_names(&wt);
        let seed = build_commit(&wt, &data, &origin, &puts).await.unwrap();
        // The root is taken, the notices file is refused at its close.
        let calls = RefusedAtClose::after(1, 1);
        let answer = apply_with(&wt, &origin, &seed, &puts, &calls)
            .await
            .unwrap();
        assert!(
            matches!(&answer, Err(Why::Failed(why)) if why.contains("THIRD-PARTY-NOTICES.md")),
            "the refusal at the close was not seen: {answer:?}"
        );
        assert_eq!(calls.refused(), 1);
        assert_eq!(
            std::fs::read_to_string(&notices).unwrap(),
            "Left pad, MIT.\n",
            "the user's file keeps its text"
        );
        assert_eq!(
            root_names(&wt),
            names,
            "the new root and every file beside a target are gone"
        );
        assert_eq!(git_in(&wt.repo, &["rev-parse", "HEAD"]), origin);
        assert_eq!(git_in(&wt.repo, &["status", "--porcelain"]), "");
    }

    // Issue 1025: a refusal at the close of the new root leaves no empty root behind.
    #[tokio::test]
    async fn i1025_a_refusal_at_the_close_of_a_new_file_leaves_no_file() {
        use crate::checked_write::stand_in::RefusedAtClose;
        let (wt, data) = repo("refused-new", &[("README.md", "hello\n")]);
        let origin = git_in(&wt.repo, &["rev-parse", "HEAD"]);
        let puts = puts_for(&wt, &origin).await;
        let names = root_names(&wt);
        let seed = build_commit(&wt, &data, &origin, &puts).await.unwrap();
        let calls = RefusedAtClose::after(0, 1);
        let answer = apply_with(&wt, &origin, &seed, &puts, &calls)
            .await
            .unwrap();
        assert!(
            matches!(&answer, Err(Why::Failed(why)) if why.contains("AGENTS.md")),
            "the refusal at the close was not seen: {answer:?}"
        );
        assert_eq!(
            root_names(&wt),
            names,
            "no empty root and no file beside it"
        );
        assert_eq!(git_in(&wt.repo, &["status", "--porcelain"]), "");
    }

    // Issue 1025, the lead's finding: the session's storage may make no hard links. The hard link that puts a new file at its name answers
    // EPERM; the file is put there by a rename that replaces nothing (renameat2 RENAME_NOREPLACE), and the starter is made.
    #[tokio::test]
    async fn i1025_a_new_file_is_put_at_its_name_by_a_no_replace_rename_when_the_storage_makes_no_hard_links()
     {
        use crate::checked_write::stand_in::NoHardLinks;
        let (wt, data) = repo("no-links-rename", &[("README.md", "hello\n")]);
        let origin = git_in(&wt.repo, &["rev-parse", "HEAD"]);
        let puts = puts_for(&wt, &origin).await;
        let seed = build_commit(&wt, &data, &origin, &puts).await.unwrap();
        let calls = NoHardLinks::over(&Host, true);
        let answer = apply_with(&wt, &origin, &seed, &puts, &calls)
            .await
            .unwrap();
        assert_eq!(
            answer,
            Ok(()),
            "the starter was not made without a hard link"
        );
        assert_eq!(
            calls.links_asked(),
            2,
            "each new file asked for a hard link"
        );
        assert_eq!(
            calls.renames_asked(),
            2,
            "each new file was renamed instead"
        );
        for put in &puts {
            assert_eq!(
                std::fs::read_to_string(wt.repo.join(put.path)).unwrap(),
                put.text
            );
        }
        assert_eq!(
            root_names(&wt),
            [".git", "AGENTS.md", "README.md", "THIRD-PARTY-NOTICES.md"],
            "no file is left beside a target"
        );
        assert_eq!(git_in(&wt.repo, &["rev-parse", "HEAD"]), seed);
        assert_eq!(git_in(&wt.repo, &["status", "--porcelain"]), "");
    }

    // Issue 1025, the lead's finding: neither a hard link (EPERM) nor a no-replace rename (EINVAL: a file system without the flag) is
    // made. The file is made at its name itself (O_EXCL, O_NOFOLLOW), written, synced and closed with the close read, and the starter is
    // made with the mode a plain create gives.
    #[tokio::test]
    async fn i1025_a_new_file_is_made_at_its_name_when_neither_a_hard_link_nor_a_no_replace_rename_is_made()
     {
        use crate::checked_write::stand_in::NoHardLinks;
        use std::os::unix::fs::PermissionsExt;
        let (wt, data) = repo("no-links-create", &[("README.md", "hello\n")]);
        let origin = git_in(&wt.repo, &["rev-parse", "HEAD"]);
        let puts = puts_for(&wt, &origin).await;
        let seed = build_commit(&wt, &data, &origin, &puts).await.unwrap();
        let calls = NoHardLinks::over(&Host, false);
        let answer = apply_with(&wt, &origin, &seed, &puts, &calls)
            .await
            .unwrap();
        assert_eq!(answer, Ok(()), "the starter was not made by the fallback");
        assert_eq!(calls.links_asked(), 2);
        assert_eq!(calls.renames_asked(), 2);
        for put in &puts {
            let path = wt.repo.join(put.path);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), put.text);
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o7777;
            assert_eq!(mode & !0o644, 0, "no bit beyond 0644: {mode:o}");
        }
        assert_eq!(
            root_names(&wt),
            [".git", "AGENTS.md", "README.md", "THIRD-PARTY-NOTICES.md"],
            "no file is left beside a target"
        );
        assert_eq!(git_in(&wt.repo, &["status", "--porcelain"]), "");
    }

    // Issue 1025, the lead's finding: in the fallback the storage refuses the data of the file made at its name, at the close. The refusal
    // is seen, the name is removed again, the file beside it is gone, and the tree stands as it stood: no empty root.
    #[tokio::test]
    async fn i1025_a_refusal_at_the_close_in_the_fallback_leaves_no_file() {
        use crate::checked_write::stand_in::{NoHardLinks, RefusedAtClose};
        let (wt, data) = repo("no-links-refused", &[("README.md", "hello\n")]);
        let origin = git_in(&wt.repo, &["rev-parse", "HEAD"]);
        let puts = puts_for(&wt, &origin).await;
        let names = root_names(&wt);
        let seed = build_commit(&wt, &data, &origin, &puts).await.unwrap();
        // The file beside the root is taken; the file the fallback makes at the root's name is refused at its close.
        let refusing = RefusedAtClose::after(1, 1);
        let calls = NoHardLinks::over(&refusing, false);
        let answer = apply_with(&wt, &origin, &seed, &puts, &calls)
            .await
            .unwrap();
        assert!(
            matches!(&answer, Err(Why::Failed(why)) if why.contains("AGENTS.md") && why.contains("refused the write")),
            "the refusal at the close in the fallback was not seen: {answer:?}"
        );
        assert_eq!(refusing.refused(), 1, "the fallback's own file was refused");
        assert_eq!(
            root_names(&wt),
            names,
            "no empty root and no file beside it"
        );
        assert_eq!(git_in(&wt.repo, &["rev-parse", "HEAD"]), origin);
        assert_eq!(git_in(&wt.repo, &["status", "--porcelain"]), "");
    }

    // Issue 1025, the maintainers' measurement on the microVM runtime (checkout on nfs4, vers=4.0): a hard link answers errno 524, the
    // kernel's ENOTSUPP, and renameat2 RENAME_NOREPLACE onto a free name answers EINVAL and makes no file. The new file is put at its name
    // by the plain create, and the starter is made.
    #[tokio::test]
    async fn i1025_a_hard_link_that_answers_524_leads_on_and_the_file_is_made_at_its_name() {
        use crate::checked_write::stand_in::NoHardLinks;
        let (wt, data) = repo("no-links-524", &[("README.md", "hello\n")]);
        let origin = git_in(&wt.repo, &["rev-parse", "HEAD"]);
        let puts = puts_for(&wt, &origin).await;
        let seed = build_commit(&wt, &data, &origin, &puts).await.unwrap();
        let calls = NoHardLinks::over(&Host, false).link_answers(524);
        let answer = apply_with(&wt, &origin, &seed, &puts, &calls)
            .await
            .unwrap();
        assert_eq!(
            answer,
            Ok(()),
            "the starter was not made when the hard link answered 524"
        );
        assert_eq!(
            calls.links_asked(),
            2,
            "each new file asked for a hard link"
        );
        assert_eq!(
            calls.renames_asked(),
            2,
            "each new file tried the no-replace rename"
        );
        for put in &puts {
            assert_eq!(
                std::fs::read_to_string(wt.repo.join(put.path)).unwrap(),
                put.text
            );
        }
        assert_eq!(
            root_names(&wt),
            [".git", "AGENTS.md", "README.md", "THIRD-PARTY-NOTICES.md"],
            "no file is left beside a target"
        );
        assert_eq!(git_in(&wt.repo, &["rev-parse", "HEAD"]), seed);
        assert_eq!(git_in(&wt.repo, &["status", "--porcelain"]), "");
    }

    // Issue 1025, the lead's finding: the fallback never replaces a name that stands at the path. A file that appeared there keeps its
    // text, the answer says the name exists, and no file is left beside it.
    #[test]
    fn i1025_the_fallback_replaces_no_name_that_stands() {
        use crate::checked_write::stand_in::NoHardLinks;
        let dir = new_dir_in(&scratch_root(), "no-links-stands", &NEXT);
        let path = dir.join("AGENTS.md");
        std::fs::write(&path, "someone else's\n").unwrap();
        for renames in [true, false] {
            let calls = NoHardLinks::over(&Host, renames);
            let answer = checked_put(&calls, &path, None, 0o644, b"# DOX framework\n");
            let why = answer.expect_err("a name that stands was replaced");
            assert!(why.contains("File exists"), "renames {renames}: {why}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "someone else's\n");
            let names: Vec<String> = std::fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            assert_eq!(
                names,
                ["AGENTS.md"],
                "renames {renames}: no file is left beside it"
            );
        }
    }

    // Issue 1025, the lead's review: the session's storage can refuse the data at the sync as well. In the fallback the sync of the
    // file made at its name is asked and its refusal seen: the name is removed again and no file is left.
    #[test]
    fn i1025_a_refusal_at_the_sync_in_the_fallback_leaves_no_file() {
        use crate::checked_write::stand_in::NoHardLinks;
        /// The host's calls, with the sync of the second file made (the fallback's own, after the one beside it) answered errno 28.
        #[derive(Debug, Default)]
        struct RefusedAtSecondSync {
            made: AtomicU32,
            syncs_refused: AtomicU32,
        }
        impl FileCalls for RefusedAtSecondSync {
            fn create(&self, path: &Path, mode: u32) -> std::io::Result<std::fs::File> {
                self.made.fetch_add(1, Ordering::SeqCst);
                Host.create(path, mode)
            }
            fn sync(&self, file: &std::fs::File) -> std::io::Result<()> {
                if self.made.load(Ordering::SeqCst) == 2 {
                    self.syncs_refused.fetch_add(1, Ordering::SeqCst);
                    return Err(std::io::Error::from_raw_os_error(
                        crate::checked_write::ENOSPC,
                    ));
                }
                Host.sync(file)
            }
        }
        let dir = new_dir_in(&scratch_root(), "no-links-sync", &NEXT);
        let path = dir.join("AGENTS.md");
        let refusing = RefusedAtSecondSync::default();
        let calls = NoHardLinks::over(&refusing, false);
        let why = checked_put(&calls, &path, None, 0o644, b"# DOX framework\n")
            .expect_err("the refusal at the sync in the fallback was not seen");
        assert!(why.contains("refused the write"), "{why}");
        assert_eq!(refusing.syncs_refused.load(Ordering::SeqCst), 1);
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            0,
            "no file at the name and none beside it"
        );
    }

    // Issue 1025: the undo of an extended file is a checked write too. The branch moved, so both files are put back; the storage refuses
    // the put-back of the notices file at its close. The undo says that it failed (the run does not start), and the user's file is never
    // left cut to nothing: it holds the whole text it had before the undo.
    #[tokio::test]
    async fn i1025_a_refused_undo_is_seen_and_leaves_no_file_cut_to_nothing() {
        use crate::checked_write::stand_in::RefusedAtClose;
        let (wt, data) = repo(
            "refused-undo",
            &[
                ("AGENTS.md", "# Development lifecycle\nsteps\n"),
                ("THIRD-PARTY-NOTICES.md", "Left pad, MIT.\n"),
            ],
        );
        let origin = git_in(&wt.repo, &["rev-parse", "HEAD"]);
        git_in(&wt.repo, &["commit", "-q", "--allow-empty", "-m", "later"]);
        let puts = puts_for(&wt, &origin).await;
        assert!(
            puts.iter().all(|p| p.was.is_some()),
            "the trigger: both files are extended"
        );
        let seed = build_commit(&wt, &data, &origin, &puts).await.unwrap();
        // Both writes are taken; the first file the undo writes (the notices file: the undo goes backwards) is refused at its close.
        let calls = RefusedAtClose::after(2, 1);
        let answer = apply_with(&wt, &origin, &seed, &puts, &calls).await;
        let fatal = answer.expect_err("the refused undo was not seen");
        assert!(fatal.contains("THIRD-PARTY-NOTICES.md"), "{fatal}");
        assert_eq!(calls.refused(), 1);
        assert_eq!(
            std::fs::read_to_string(wt.repo.join("THIRD-PARTY-NOTICES.md")).unwrap(),
            puts[1].text,
            "the notices file holds the whole text it had before the undo"
        );
        assert_eq!(
            std::fs::read_to_string(wt.repo.join("AGENTS.md")).unwrap(),
            "# Development lifecycle\nsteps\n",
            "the root was put back"
        );
        assert_eq!(
            root_names(&wt),
            [".git", "AGENTS.md", "THIRD-PARTY-NOTICES.md"],
            "no file is left beside a target"
        );
    }

    // Issue 1025: an extended file keeps its permission bits through the checked write.
    #[tokio::test]
    async fn i1025_an_extended_file_keeps_its_permission_bits() {
        use std::os::unix::fs::PermissionsExt;
        let (wt, data) = repo(
            "mode-kept",
            &[("THIRD-PARTY-NOTICES.md", "Left pad, MIT.\n")],
        );
        let notices = wt.repo.join("THIRD-PARTY-NOTICES.md");
        std::fs::set_permissions(&notices, std::fs::Permissions::from_mode(0o640)).unwrap();
        let origin = git_in(&wt.repo, &["rev-parse", "HEAD"]);
        let puts = puts_for(&wt, &origin).await;
        let seed = build_commit(&wt, &data, &origin, &puts).await.unwrap();
        assert_eq!(apply(&wt, &origin, &seed, &puts).await.unwrap(), Ok(()));
        assert_eq!(
            std::fs::metadata(&notices).unwrap().permissions().mode() & 0o7777,
            0o640
        );
        assert!(
            std::fs::read_to_string(&notices)
                .unwrap()
                .starts_with("Left pad, MIT.\n\n")
        );
    }

    #[tokio::test]
    async fn b766_a_tracked_name_in_another_case_is_not_given_a_twin() {
        let (wt, _data) = repo("case", &[("agents.md", "mine\n")]);
        let origin = git_in(&wt.repo, &["rev-parse", "HEAD"]);
        assert_eq!(tracked(&wt, &origin, "AGENTS.md").await, Ok(Tracked::Other));
        assert_eq!(
            tracked_and_decide(&wt, &starter(), "", &origin).await,
            Err(Why::NotAFile)
        );
        // a tracked name of another file is no match
        assert_eq!(
            tracked(&wt, &origin, "THIRD-PARTY-NOTICES.md").await,
            Ok(Tracked::Absent)
        );
    }

    #[tokio::test]
    async fn b766_a_root_listing_reads_a_file_a_link_and_a_folder() {
        let (wt, _data) = repo(
            "kinds",
            &[("AGENTS.md", "own text\n"), ("sub/x.txt", "x\n")],
        );
        let origin = git_in(&wt.repo, &["rev-parse", "HEAD"]);
        assert_eq!(
            tracked(&wt, &origin, "AGENTS.md").await,
            Ok(Tracked::File {
                mode: "100644".to_string(),
                text: Some("own text\n".to_string())
            })
        );
        assert_eq!(tracked(&wt, &origin, "sub").await, Ok(Tracked::Other));
        assert_eq!(
            tracked(&wt, &origin, "missing.md").await,
            Ok(Tracked::Absent)
        );
    }
}
