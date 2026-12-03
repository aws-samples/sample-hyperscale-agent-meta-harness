//! The flow a run declared.
//!
//! The lifecycle contract asks a run to end the message of its final commit with a `Flow:` trailer. At the end of the run agentd reads the
//! messages of the run's own commits and records the word (`quick`, `full`, or `none` when the run declared neither) in `summary.json`,
//! from where it reaches `evidence/direct.json`, EVIDENCE.md and the delivery card. It is a fact recorded beside the label: nothing here
//! changes an outcome, a label, a check or a setting, and commits that cannot be read leave the last message in charge.
//!
//! The run's own commits are the commits that the commit the engine left last has and the commit the run started from has not. They are
//! read before agentd's own end-of-run commit is made. The newest of them whose message declares `quick` or `full` counts, so a run that
//! ends its last work commit with the trailer keeps that flow when later commits of the same run carry none: the repairs of the review
//! round, or the commit the harness makes at the end of an earlier session. "Newest" is git's order by commit time in which no commit
//! comes before one that descends from it (`git rev-list --date-order`), so a commit the run merged from a branch of its own counts like
//! any other. The commit the run started from and everything before it never count: a repository's earlier history is not the run's
//! declaration. A trailer whose word is neither `quick` nor `full` is no declaration, as for the reader of one message, so the next
//! older commit is asked.
//!
//! The walk has no count of its own: one git call lists the messages of the run's own commits, so it ends where they end. When the
//! commit the run started from is not known (a session that failed before it was settled), or git refuses the walk, the run's own
//! commits cannot be told from the history before them: no commit counts, and the last message is asked.

use crate::workspace::{self, Worktree};
use harness_protocol::direct::{DirectFlow, tail_chars};

/// The most characters of a commit message that are read: the trailer block is at its end.
const MESSAGE_TAIL_CHARS: usize = 16_384;

/// The messages of the run's own commits, newest first: of the commits `task_head` has and `base` has not. Empty when either is not
/// known, when the run made no commit, and when git refuses the walk.
async fn messages_of_run(
    wt: &Worktree,
    task_head: Option<&str>,
    base: Option<&str>,
) -> Vec<String> {
    let (Some(head), Some(base)) = (task_head, base) else {
        return Vec::new();
    };
    workspace::commit_messages_between(wt, base, head)
        .await
        .unwrap_or_default()
}

/// The flow of a run: the trailer of the newest of the run's own commits that declares one (`task_head` is the engine's last commit,
/// `None` when it could not be read; `base` is the commit the run started from, which is not one of them), else the first line of
/// `last_message`, else `none`.
pub async fn of_run(
    wt: &Worktree,
    task_head: Option<&str>,
    base: Option<&str>,
    last_message: &str,
) -> DirectFlow {
    let messages = messages_of_run(wt, task_head, base).await;
    let declaring = messages
        .iter()
        .map(|m| tail_chars(m, MESSAGE_TAIL_CHARS))
        .find(|tail| DirectFlow::from_commit_message(tail).is_some());
    DirectFlow::read(declaring, Some(last_message))
}
