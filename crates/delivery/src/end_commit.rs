//! Issue 1259: what the harness's end commit took in on top of the engine's last commit.
//!
//! At the end of a session the worker commits what the work tree still holds as `harness: turn <n>` (agentd `workspace.rs`, staged with
//! `git add -A`, which leaves the files the repository ignores out). A file the engine left untracked and an edit it never committed so
//! reach the delivered head after the engine's last commit. The delivery names them: EVIDENCE.md in the section [`HEADING`] (the
//! packager, when the zip's record says the end of the session made the delivered head) and the pull request description (`push-pr`).
//!
//! The end commit is the delivered head when its subject is `harness: turn <n>`. The commit below it is found down the first parents past
//! every copy of the work tree ([`crate::copy_differs::is_copy`]: a second end commit of issue 1119, a copy a later session restored):
//! the first commit that is no copy is the engine's last commit, or the one the run started from when it is a commit of the run's start
//! (a start subject, or one of the `starts` the caller knows, or an ancestor of one). The files that differ between that commit and the
//! head are named.
//!
//! This is an aid to the reader and changes no delivery: the end commit stays as it is, and a read that fails says nothing.

use crate::copy_differs::{MOST_COMMITS, SUBJECT_CHARS, is_copy, is_start};
use crate::error::DeliveryError;
use crate::git::{Change, Git};
use harness_protocol::direct::shown_path;
use std::path::Path;

/// The heading of the section in EVIDENCE.md and in the pull request description.
pub const HEADING: &str = "## What the end commit took in";

/// The subject of the worker's end commit, followed by the number of the turn (agentd `workspace::turn_message`).
pub const END_SUBJECT: &str = "harness: turn ";

/// The most paths the section names; the counts are exact whatever this is.
pub const MOST_NAMES: usize = 20;

/// The paragraph that closes the section.
pub const GITIGNORE: &str = "A file a project keeps untracked on purpose belongs in `.gitignore`: the end commit stages the work tree with `git add -A`, which leaves ignored files out.";

/// Whether `subject` is the subject of an end commit: [`END_SUBJECT`] and a number, and nothing else.
pub fn is_end(subject: &str) -> bool {
    subject.strip_prefix(END_SUBJECT).is_some_and(|n| {
        !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && n.parse::<u32>().is_ok()
    })
}

/// What the end commit took in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EndCommit {
    /// The commit below the end commit (and below every copy under it).
    pub below: String,
    /// `true`: [`Self::below`] is the engine's last commit. `false`: the engine made no commit, and it is the commit the run started from.
    pub engine_commit: bool,
    /// The files that differ between [`Self::below`] and the head, in path order (`git diff-tree --no-renames`).
    pub changes: Vec<Change>,
}

impl EndCommit {
    /// The end commit at `head`, or `None` when `head` is no end commit, when no commit below it is found within the commits a run can
    /// leave, or when it changed no file. `starts` are commits the run started from (the staged base, the commit the session counts from):
    /// a commit below the end commit that is one of them, or an ancestor of one that the repository holds, is the run's start.
    pub async fn read(
        git: &Git,
        repo: &Path,
        head: &str,
        starts: &[&str],
    ) -> Result<Option<EndCommit>, DeliveryError> {
        let chain = git
            .first_parents(repo, head, MOST_COMMITS, SUBJECT_CHARS)
            .await?;
        let mut commits = chain.into_iter();
        match commits.next() {
            Some((commit, subject)) if commit == head && is_end(&subject) => {}
            _ => return Ok(None),
        }
        let Some((below, subject)) = commits.find(|(_, subject)| !is_copy(subject)) else {
            return Ok(None);
        };
        let changes = git.diff_tree(repo, &below, head).await?;
        if changes.is_empty() {
            return Ok(None);
        }
        let mut end = EndCommit {
            engine_commit: !is_start(&subject),
            below,
            changes,
        };
        for s in starts {
            end.mark_start(git, repo, s).await?;
        }
        Ok(Some(end))
    }

    /// Marks [`Self::below`] as the commit the run started from when it is `start` or an ancestor of it (a `start` the repository does
    /// not hold changes nothing).
    pub async fn mark_start(
        &mut self,
        git: &Git,
        repo: &Path,
        start: &str,
    ) -> Result<(), DeliveryError> {
        if self.engine_commit
            && (start == self.below
                || (git.rev_parse(repo, start).await?.is_some()
                    && git.is_ancestor(repo, &self.below, start).await?))
        {
            self.engine_commit = false;
        }
        Ok(())
    }

    /// The lines under [`HEADING`]: one paragraph with the counts, the files one on a line (at most [`MOST_NAMES`], then how many more),
    /// and [`GITIGNORE`]. `engine` names the engine as the text writes it (`Cline`, or `the engine` where the name is not known).
    pub fn lines(&self, engine: &str) -> Vec<String> {
        let counts = counts(&self.changes);
        let sha7 = &self.below[..7.min(self.below.len())];
        let intro = if self.engine_commit {
            format!(
                "When {engine} stopped, the work tree held changes that {engine} had not committed. The harness committed them into the delivered head on top of `{sha7}`: {counts}. These changes came after {engine}'s last commit:"
            )
        } else {
            format!(
                "{} made no commit in this run. When it stopped, the harness committed what the work tree held into the delivered head on top of `{sha7}`, the commit the run started from: {counts}:",
                capital(engine)
            )
        };
        let mut lines = vec![intro, String::new()];
        lines.extend(
            self.changes
                .iter()
                .take(MOST_NAMES)
                .map(|c| format!("- {} ({})", shown_path(&c.path), kind(c.status))),
        );
        if self.changes.len() > MOST_NAMES {
            lines.push(format!("- and {} more", self.changes.len() - MOST_NAMES));
        }
        lines.push(String::new());
        lines.push(GITIGNORE.to_string());
        lines
    }

    /// The section as one text: [`HEADING`], a blank line and [`Self::lines`].
    pub fn section(&self, engine: &str) -> String {
        let mut s = format!("{HEADING}\n\n");
        s.push_str(&self.lines(engine).join("\n"));
        s
    }
}

/// What became of a file: `new` (A), `removed` (D), `changed` (M, T and anything else).
fn kind(status: char) -> &'static str {
    match status {
        'A' => "new",
        'D' => "removed",
        _ => "changed",
    }
}

/// `1 new file and 1 changed file`, `25 new files, 1 changed file and 1 removed file`: the kinds that occur, in that order.
fn counts(changes: &[Change]) -> String {
    let mut parts = Vec::new();
    for word in ["new", "changed", "removed"] {
        let n = changes.iter().filter(|c| kind(c.status) == word).count();
        if n > 0 {
            parts.push(format!(
                "{n} {word} {}",
                if n == 1 { "file" } else { "files" }
            ));
        }
    }
    match parts.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// `engine` with its first letter in capitals, for the start of a sentence.
fn capital(engine: &str) -> String {
    let mut chars = engine.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(status: char) -> Change {
        Change {
            status,
            path: "a".into(),
        }
    }

    /// The private helpers of the sentence, run in process (issue 1259): the counts of no change at all, which [`EndCommit::read`] never
    /// passes them, and the capital of an empty, a lower-case, a capital and a non-ASCII first letter.
    #[test]
    fn i1259_cov_counts_and_capital() {
        assert_eq!(counts(&[]), "");
        assert_eq!(counts(&[change('T')]), "1 changed file");
        assert_eq!(
            counts(&[change('D'), change('A'), change('A'), change('M')]),
            "2 new files, 1 changed file and 1 removed file"
        );
        assert_eq!(capital(""), "");
        assert_eq!(capital("the engine"), "The engine");
        assert_eq!(capital("Cline"), "Cline");
        assert_eq!(capital("ßtage"), "SStage");
    }
}
