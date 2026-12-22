//! The review round of a direct run.
//!
//! When Cline ends its turn with a message and the harness counted at least one changed file, agentd sends ONE more prompt in the same
//! session: the review prompt. It asks Cline to look over its own delivery as the maintainer who must merge it. The prompt is the user's
//! own file (`~/.config/ham/review.md`, written by `ham rules init` with the default below); `ham` sends its body with the run unread, as it
//! sends `continue.md`. The harness fills in `{{base}}` (the commit the run started from) and `{{facts}}` (lines it computed from the work
//! tree), sends the prompt once, accepts the turn that follows under the normal rules and records the round in the summary
//! ([`DirectReview`]). The label of the run does not change because of the round: it is still "Cline reported done" only when Cline ends its
//! turn with a message and the tree has a changed file, and a round that fails leaves the outcome the turn before it had. Since protocol 1.69.0
//! the record also names the paths outside `.ham/` that differ between the head when the round began and the delivered head, so that the pull
//! request and EVIDENCE.md say that what the work turn ran ran on an earlier head.
//!
//! `StartDirectRunRequest.review` ([`ReviewOptions`]) is the user's switch and file. Absent means the stage default, which is on (`auto`);
//! `ham` sends the member only when the user switched the round off (`run.review_round = off`) or has a review file. [`check_review`] is the
//! ONE check: `ham` (before a run starts), control-api (400 `invalid-review`) and agentd (the run ends `stopped_setup_failed` before any model
//! call) call it, and its messages never repeat a value.
//!
//! Everything here is re-exported from [`crate::direct`].

use crate::direct_continue::is_commit_id;
use crate::direct_goal::GoalRange;
use crate::direct_skills::sha256_hex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::fmt;

/// `guardS`: the least time, in seconds, a run must have left for the round to start (stage `AGENTD_DIRECT_REVIEW_GUARD_S`). The default is
/// 20 minutes. `ham` takes it from the `guard_minutes` key of `review.md`.
pub const REVIEW_GUARD_S: GoalRange = GoalRange {
    default: 1200,
    min: 60,
    max: 28_800,
};

/// The default review prompt: the six points of the review as a maintainer, for any repository and language. `{{base}}` and `{{facts}}` are
/// filled in by agentd. `ham rules init` writes it to `review.md`; agentd uses it when the request carries no text.
pub const DEFAULT_REVIEW_PROMPT: &str = "Review this delivery as the maintainer who must merge it, and assume it has defects. BASE is the commit you started from: {{base}}.
Facts the harness computed:
{{facts}}
1 Scope: run git status --porcelain and git diff --stat BASE. Remove what the task did not need: scratch files, new top-level folders and unrelated edits. Leave the lifecycle records under .ham/ in place, because the harness reads them; remove them only when the repository's own checks reject them. When this review changes code or tests, update each statement in those records that names a final commit, a test count or a result, or mark it as superseded and give the new commit and counts; the run log LOG.md only gets new rows.
2 Other users: for each changed file, symbol and claim, git grep -n its name and its old wording, and fix stale copies. If a script gained an import or a dependency, find the other scripts, build files and fixtures that use it and run their tests.
3 Clean base: make a scratch worktree of BASE outside the repository (git worktree add --detach \"$(mktemp -d)/base\" BASE), run the repository's own checks there and here, and compare the NAMES of the failing tests and any build or setup error, never counts and never git stash. A failure here that is not there is yours.
4 Red first: in a second scratch worktree that holds your work (HEAD plus any change you have not committed) put the non-test files back to BASE and run the new tests. They must fail on an assertion about the reported problem, not on an import, a setup or an environment variable; try the relevant variables set and unset. When your diff changes no non-test code file (only tests, docs or records), make the new tests fail on one mutant instead: change one line of the code they pin in that worktree, run them and quote the failing assertion; if they pin code that was already right, say so. When you log the runs of points 3 and 4 that ran outside your work tree in .ham/lifecycle/LOG.md, write the note (at BASE) after each command.
5 Every line this review rewrites needs a test that fails when it is reverted. A test of text in a data file or a document pins only what holds for every valid file (a key, a path that exists), never its wording, and each new assertion must pass after every edit the repository's README or AGENTS.md documents for that file: try each such edit once in a scratch worktree. Never edit the work tree for a try and never write a script that loops over files or reverts: revert one change at a time in a scratch worktree that holds your work and run only the focused test command for it. Time that command once on your unchanged work; then run each try as timeout <limit> <the test command>, with a limit you choose from that time, and say the measured time and the limit in your final message. A try that reaches the limit goes into your final message as a NOT RUN line, never as a pass; go on.
6 Claims: list each claim in your commit messages, docs and last message and prove it with a command you ran now, or remove it.
Checks: run the checks for the modules you touched and for the scripts, tests and callers that use them; do not build or test the whole workspace of a large project. Before your final message, run the full test suite of every package this review changed (a crate, module or library). A check goes into your final message as a NOT RUN line only when this session cannot run it, such as a program or an access it lacks; outside a point 5 try, a lack of time is never a reason.
When this review changes a file outside .ham/, run every check of the run's goal again on your final commit (the numbered MEASURABLE checks of its goal card, as its VERIFY does, when the run has one), even when a goal check builds or tests the whole workspace, and write a new VERIFY table for that commit in your final message: each check with its command, its exit code and its last output line; a check goes into that table as NOT RUN only when this session cannot run it.
Scratch worktrees live outside the repository: remove them (git worktree remove, then git worktree prune) when you finish. Fix what you find, rerun the checks, commit in new commits (do not rewrite commits that exist), and give the final message stating only what you ran and saw; end it with any closing line that the run's rules ask of every message that ends a prompt.
";

/// The token the harness replaces with the commit the run started from.
pub const REVIEW_TOKEN_BASE: &str = "{{base}}";
/// The token the harness replaces with the lines it computed from the work tree.
pub const REVIEW_TOKEN_FACTS: &str = "{{facts}}";

/// How many paths `DirectReview.deliveredChangedPaths` keeps (protocol 1.69.0): as many as a facts line of the round lists before "and N more".
pub const REVIEW_DELIVERED_PATHS: usize = 12;
/// The longest path the record keeps, in characters: the longest path a facts line of the round shows.
pub const REVIEW_PATH_CHARS: usize = 160;
/// The folder whose paths `DirectReview.deliveredChangedPathCount` leaves out: the records the harness reads (the lifecycle log, the test command).
pub const REVIEW_RECORDS_DIR: &str = ".ham";

/// Whether `path` is the records folder [`REVIEW_RECORDS_DIR`] or a path under it (`.hamlet/x` is not).
pub fn under_review_records(path: &str) -> bool {
    path == REVIEW_RECORDS_DIR
        || path
            .strip_prefix(REVIEW_RECORDS_DIR)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// `run.review_round`: whether the round runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewMode {
    /// The round runs under the conditions above. The default.
    Auto,
    /// No round.
    Off,
}

impl ReviewMode {
    /// The word of the setting and of the wire.
    pub fn word(self) -> &'static str {
        match self {
            ReviewMode::Auto => "auto",
            ReviewMode::Off => "off",
        }
    }

    /// The mode a word names; `None` for anything else.
    pub fn parse(word: &str) -> Option<ReviewMode> {
        match word {
            "auto" => Some(ReviewMode::Auto),
            "off" => Some(ReviewMode::Off),
            _ => None,
        }
    }
}

/// `StartDirectRunRequest.review` (protocol 1.44.0): the user's switch for the review round and, when the user has a review file, its body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReviewOptions {
    pub mode: ReviewMode,
    /// The body of `~/.config/ham/review.md`, with `{{base}}` and `{{facts}}` left as typed. Absent: agentd uses [`DEFAULT_REVIEW_PROMPT`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// SHA-256 of `text` (lowercase hex); present exactly when `text` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Seconds the run must have left for the round to start (60 to 28,800); absent: the stage's own, 20 minutes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard_s: Option<u32>,
}

impl ReviewOptions {
    /// The member that switches the round off.
    pub fn off() -> ReviewOptions {
        ReviewOptions {
            mode: ReviewMode::Off,
            text: None,
            sha256: None,
            guard_s: None,
        }
    }

    /// The member of a user who has a review file: the round on, the body and its hash, and the guard when the file names one.
    pub fn with_text(text: &str, guard_s: Option<u32>) -> ReviewOptions {
        ReviewOptions {
            mode: ReviewMode::Auto,
            text: Some(text.to_string()),
            sha256: Some(sha256_hex(text.as_bytes())),
            guard_s,
        }
    }
}

/// Why a `review` member was refused. The messages name the member and the rule and never a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewProblem {
    /// `text` is empty or only white space.
    TextEmpty,
    /// `text` holds a NUL byte.
    TextNul,
    /// `sha256` is missing, is there without `text`, or is not the hash of `text`.
    Sha,
    /// `guardS` is outside [`REVIEW_GUARD_S`].
    Guard,
}

impl ReviewProblem {
    /// The member's name on the wire.
    pub fn key(self) -> &'static str {
        match self {
            ReviewProblem::TextEmpty | ReviewProblem::TextNul => "text",
            ReviewProblem::Sha => "sha256",
            ReviewProblem::Guard => "guardS",
        }
    }

    /// A stable word for the kind of problem.
    pub fn code(self) -> &'static str {
        match self {
            ReviewProblem::TextEmpty => "empty",
            ReviewProblem::TextNul => "nul",
            ReviewProblem::Sha => "sha_mismatch",
            ReviewProblem::Guard => "out_of_range",
        }
    }
}

impl fmt::Display for ReviewProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReviewProblem::TextEmpty => write!(f, "review: text must not be empty"),
            ReviewProblem::TextNul => write!(f, "review: text must not hold a NUL byte"),
            ReviewProblem::Sha => write!(
                f,
                "review: sha256 must be the SHA-256 of text, and is sent only with text"
            ),
            ReviewProblem::Guard => write!(
                f,
                "review: guardS must be a whole number from {} to {}",
                REVIEW_GUARD_S.min, REVIEW_GUARD_S.max
            ),
        }
    }
}

impl std::error::Error for ReviewProblem {}

/// The ONE check of the `review` member. Pure; the first problem in the order `text`, `sha256`, `guardS` is returned. A member that switches
/// the round off is checked like any other: a hand-made request that could not run with the round on is no request to store.
pub fn check_review(r: &ReviewOptions) -> Result<(), ReviewProblem> {
    match (&r.text, &r.sha256) {
        (Some(text), sha) => {
            if text.trim().is_empty() {
                return Err(ReviewProblem::TextEmpty);
            }
            if text.contains('\0') {
                return Err(ReviewProblem::TextNul);
            }
            match sha {
                Some(s) if s.eq_ignore_ascii_case(&sha256_hex(text.as_bytes())) => {}
                _ => return Err(ReviewProblem::Sha),
            }
        }
        (None, Some(_)) => return Err(ReviewProblem::Sha),
        (None, None) => {}
    }
    if let Some(g) = r.guard_s
        && !REVIEW_GUARD_S.contains(g)
    {
        return Err(ReviewProblem::Guard);
    }
    Ok(())
}

// ---- summary: what the round did ------------------------------------------------------------------------------------------------

/// `DirectReview.status` of a round that was sent.
pub const REVIEW_RAN: &str = "ran";
/// `DirectReview.status` of a round that was not sent.
pub const REVIEW_SKIPPED: &str = "skipped";

/// The reasons a round is skipped, as `DirectReview.reason` words (a reader older than the writer must accept a new word, so the field is text).
pub const REVIEW_SKIP_OFF: &str = "off";
pub const REVIEW_SKIP_FORCED_STOP: &str = "forced_stop";
pub const REVIEW_SKIP_CANCELLED: &str = "cancelled";
pub const REVIEW_SKIP_NOT_DONE: &str = "not_done";
pub const REVIEW_SKIP_BLOCKED: &str = "blocked";
pub const REVIEW_SKIP_QUESTION: &str = "question";
pub const REVIEW_SKIP_NO_CHANGED_FILE: &str = "no_changed_file";
pub const REVIEW_SKIP_FILES_UNKNOWN: &str = "files_unknown";
pub const REVIEW_SKIP_NO_TIME: &str = "no_time";
/// Protocol 1.78.0 (issue 1163): the engine's last turn answered a message of the user that ended the goal loop (a message that orders a
/// stop), so no prompt follows that answer, the review prompt included.
pub const REVIEW_SKIP_STOP_MESSAGE: &str = "stop_message";

/// `DirectReview.result` of a round whose turn ended with a final message from Cline: `end_turn` with text the engine wrote after the
/// round's last tool call (issue 1489).
pub const REVIEW_COMPLETED: &str = "completed";
/// `DirectReview.result` of a round whose turn ended any other way (no message, an error, a stop, or words only before its last tool call):
/// the run keeps the outcome the turn before the round had, unless the round changed files (issue 1378).
pub const REVIEW_FAILED: &str = "failed";
/// `DirectReview.result` of a round the user's cancel ended: the run ends as the user's stop.
pub const REVIEW_CANCELLED: &str = "cancelled";

/// What the review round did in a run (protocol 1.44.0), in `summary.json` and in the evidence. A fact the harness read, never a claim about the
/// work: the round asks Cline to look again, and the harness makes no judgment of the result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DirectReview {
    /// [`REVIEW_RAN`] or [`REVIEW_SKIPPED`].
    pub status: String,
    /// A skipped round: why (`REVIEW_SKIP_*`). Since protocol 1.78.0 the words include `stop_message`: the last turn answered a message of
    /// the user that ended the goal loop. A reader takes a word it has no name for as a reason of a later writer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The commit `HEAD` pointed to when the round began (40 or 64 lowercase hex digits); left out when it could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_before: Option<String>,
    /// The commit `HEAD` pointed to when the round ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_after: Option<String>,
    /// Whether the round changed any file (the work tree after differs from the work tree before); left out when the harness could not tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_files: Option<bool>,
    /// How long the round took.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u64>,
    /// Input tokens the round used, when the engine reported them: the input that was not read from the cache, as the run's own
    /// Tokens row counts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_tokens: Option<u64>,
    /// Output tokens the round used, when the engine reported them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_tokens: Option<u64>,
    /// Protocol 1.73.0: the input tokens the round read from the cache, when the engine reported its usage (issue 1094). Absent in a
    /// record an older worker wrote and in a round that was not sent; a reader of an earlier version ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_input_tokens: Option<u64>,
    /// Protocol 1.73.0: the input tokens the round wrote to the cache, when the engine reported its usage (issue 1094).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_input_tokens: Option<u64>,
    /// A round that ran: [`REVIEW_COMPLETED`], [`REVIEW_FAILED`] or [`REVIEW_CANCELLED`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    /// Protocol 1.69.0: how many paths outside `.ham/` differ between `commitBefore` and the delivered head, the commit the zip and the pull
    /// request carry once the harness has committed what the tree held. The worker sets it only for a round that ran and changed the work tree,
    /// together with `deliveredChangedPaths`, and leaves both out when it could not compare the two commits (never a zero for "not known").
    /// What the engine left uncommitted before the round counts too: the harness commits it with the round's changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_changed_path_count: Option<u32>,
    /// Protocol 1.69.0: the first [`REVIEW_DELIVERED_PATHS`] of those paths in sorted order, each on one line and cut to [`REVIEW_PATH_CHARS`]
    /// characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_changed_paths: Option<Vec<String>>,
}

/// A word of the summary: 1 to 32 lowercase letters, digits or underscores.
fn plain_word(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

impl DirectReview {
    /// A round that was not sent, with the reason.
    pub fn skipped(reason: &str) -> DirectReview {
        DirectReview {
            status: REVIEW_SKIPPED.to_string(),
            reason: Some(reason.to_string()),
            commit_before: None,
            commit_after: None,
            changed_files: None,
            seconds: None,
            input_tokens: None,
            output_tokens: None,
            cache_read_input_tokens: None,
            cache_write_input_tokens: None,
            result: None,
            delivered_changed_path_count: None,
            delivered_changed_paths: None,
        }
    }

    /// The record holds no more than the rules allow: plain words, commit ids in the form git writes them, and the paths of the delivered head
    /// in their limits.
    pub fn is_valid(&self) -> bool {
        plain_word(&self.status)
            && self.reason.as_deref().is_none_or(plain_word)
            && self.result.as_deref().is_none_or(plain_word)
            && [&self.commit_before, &self.commit_after]
                .into_iter()
                .flatten()
                .all(|c| is_commit_id(c) || is_long_commit_id(c))
            && self.delivered_fits()
    }

    /// The two members of the delivered head (protocol 1.69.0) are set together. The paths are the first of the count, at most
    /// [`REVIEW_DELIVERED_PATHS`], each a line of 1 to [`REVIEW_PATH_CHARS`] characters with no control character, outside `.ham/`.
    fn delivered_fits(&self) -> bool {
        match (
            self.delivered_changed_path_count,
            &self.delivered_changed_paths,
        ) {
            (None, None) => true,
            (Some(n), Some(paths)) => {
                let n = usize::try_from(n).unwrap_or(usize::MAX);
                paths.len() == n.min(REVIEW_DELIVERED_PATHS)
                    && paths.iter().all(|p| {
                        !p.is_empty()
                            && p.chars().count() <= REVIEW_PATH_CHARS
                            && !p.chars().any(char::is_control)
                            && !under_review_records(p)
                    })
            }
            _ => false,
        }
    }

    /// Records the paths outside `.ham/` among `changed`, every path that differs between `commitBefore` and the delivered head as git names
    /// them (protocol 1.69.0): their count, and the first [`REVIEW_DELIVERED_PATHS`] in sorted order, each put on one line (a control character
    /// reads `?`) and cut to [`REVIEW_PATH_CHARS`] characters.
    pub fn set_delivered<I: IntoIterator<Item = String>>(&mut self, changed: I) {
        let mut outside: Vec<String> = changed
            .into_iter()
            .filter(|p| !p.is_empty() && !under_review_records(p))
            .collect();
        outside.sort();
        outside.dedup();
        self.delivered_changed_path_count = Some(u32::try_from(outside.len()).unwrap_or(u32::MAX));
        self.delivered_changed_paths = Some(
            outside
                .iter()
                .take(REVIEW_DELIVERED_PATHS)
                .map(|p| one_line_path(p))
                .collect(),
        );
    }

    /// The sentence about the delivered head (protocol 1.69.0), for EVIDENCE.md and the pull request: how many paths outside `.ham/` differ between
    /// the head when the round began and the delivered head, and the first of them. `None` when the record holds no count or no commit before. A
    /// fact the harness read from git, never a claim about the work.
    pub fn delivered_sentence(&self) -> Option<String> {
        let n = self.delivered_changed_path_count?;
        let before: String = self.commit_before.as_deref()?.chars().take(12).collect();
        if n == 0 {
            return Some(format!(
                "No path outside .ham/ differs between {before}, the head when the round began, and the delivered head."
            ));
        }
        let listed = self.delivered_changed_paths.as_deref().unwrap_or_default();
        let mut list = listed.join(", ");
        let more = usize::try_from(n)
            .unwrap_or(usize::MAX)
            .saturating_sub(listed.len());
        if more > 0 && !list.is_empty() {
            list.push_str(&format!(", and {more} more"));
        }
        let word = if n == 1 { "path" } else { "paths" };
        let named = if list.is_empty() {
            String::new()
        } else {
            format!(": {list}")
        };
        Some(format!(
            "The delivered head differs from {before}, the head when the round began, in {n} {word} outside .ham/{named}."
        ))
    }

    /// The sentence about the goal checks of the delivered head (issue 1293): when paths outside `.ham/` differ between the head the round
    /// began at and the delivered head, goal checks that ran before the round ran on an earlier head. It says that the heads differ (the
    /// delivered sentence before it gives the count, so the line does not repeat it), and names the round's last message only as the place
    /// where a VERIFY table of the final commit would be, if the round gave one: the paths that differ hold what the work turn left
    /// uncommitted too, and the round may have been sent a prompt that asks for no such table, so the harness never says that the message
    /// holds the goal checks. A round that failed or was cancelled has no such message: the sentence ends after its first part, and the
    /// round's own sentence in [`sentence_for`](Self::sentence_for) says the rest. `None` when the record holds no such count above zero
    /// or no commit before (the same record [`delivered_sentence`](Self::delivered_sentence) reads). A fact the harness read from git, never a
    /// claim about the work.
    pub fn goal_checks_sentence(&self) -> Option<String> {
        self.delivered_changed_path_count.filter(|n| *n > 0)?;
        self.commit_before.as_ref()?;
        // Issue 1293: the delivered sentence before this line gives the count of the paths; this line says only that the heads differ.
        let head = "Goal checks that ran before the round ran on an earlier head: the delivered head differs, outside .ham/, from the head \
             the round began at."
            .to_string();
        Some(match self.result.as_deref() {
            Some(REVIEW_FAILED | REVIEW_CANCELLED) => head,
            _ => format!(
                "{head} A VERIFY table for the final commit, if the round gave one, is in the round's last message."
            ),
        })
    }

    /// The one or two sentences EVIDENCE.md and the card carry. They say what the round was and what it did, and claim nothing about the work:
    /// no word of [`crate::direct::BANNED_CLAIM_WORDS`].
    pub fn sentence(&self) -> String {
        self.sentence_for("Cline")
    }

    /// [`sentence`](Self::sentence) for a run of the engine `name`. For `Cline` it is the same text, byte for byte.
    pub fn sentence_for(&self, name: &str) -> String {
        if self.status != REVIEW_RAN {
            let why = match self.reason.as_deref() {
                Some(REVIEW_SKIP_OFF) => "you switched the round off".to_string(),
                Some(REVIEW_SKIP_FORCED_STOP) => "the harness ended the run".to_string(),
                Some(REVIEW_SKIP_CANCELLED) => "you cancelled the run".to_string(),
                Some(REVIEW_SKIP_NOT_DONE) => {
                    format!("{name}'s last turn did not end with a message")
                }
                Some(REVIEW_SKIP_BLOCKED) => {
                    format!("{name} ended its message with a BLOCKED line")
                }
                Some(REVIEW_SKIP_QUESTION) => {
                    format!("{name} ended its message with a question for you")
                }
                Some(REVIEW_SKIP_NO_CHANGED_FILE) => "no file had changed".to_string(),
                Some(REVIEW_SKIP_FILES_UNKNOWN) => {
                    "the harness could not count the changed files".to_string()
                }
                Some(REVIEW_SKIP_NO_TIME) => "the run had too little time left".to_string(),
                Some(REVIEW_SKIP_STOP_MESSAGE) => "your message ended the goal loop".to_string(),
                _ => "the round did not apply".to_string(),
            };
            return format!("The harness did not ask {name} to review its delivery: {why}.");
        }
        let mut s = format!(
            "The harness asked {name} once to review its own delivery as the maintainer who must merge it."
        );
        let mut facts: Vec<String> = Vec::new();
        if let Some(sec) = self.seconds {
            facts.push(format!("It took {sec} s"));
        }
        // The four counts of the run's own Tokens row, each when the record has it (issue 1094).
        let used: Vec<String> = [
            self.input_tokens.map(|i| format!("{i} input (not cached)")),
            self.output_tokens.map(|o| format!("{o} output")),
            self.cache_read_input_tokens
                .map(|r| format!("{r} cache read")),
            self.cache_write_input_tokens
                .map(|w| format!("{w} cache write")),
        ]
        .into_iter()
        .flatten()
        .collect();
        if let Some((last, rest)) = used.split_last() {
            let list = if rest.is_empty() {
                last.clone()
            } else {
                format!("{} and {last}", rest.join(", "))
            };
            facts.push(format!("it used {list} tokens"));
        }
        if !facts.is_empty() {
            s.push(' ');
            s.push_str(&facts.join(", "));
            s.push('.');
        }
        match self.changed_files {
            Some(true) => s.push_str(" The round changed files."),
            Some(false) => s.push_str(" The round changed no file."),
            None => {}
        }
        if let (Some(b), Some(a)) = (&self.commit_before, &self.commit_after) {
            let short = |c: &str| c.chars().take(12).collect::<String>();
            if b == a {
                s.push_str(&format!(" The head commit stayed {}.", short(b)));
            } else {
                s.push_str(&format!(
                    " The head commit went from {} to {}.",
                    short(b),
                    short(a)
                ));
            }
        }
        if let Some(d) = self.delivered_sentence() {
            s.push(' ');
            s.push_str(&d);
        }
        if let Some(g) = self.goal_checks_sentence() {
            s.push(' ');
            s.push_str(&g);
        }
        match self.result.as_deref() {
            Some(REVIEW_FAILED) if self.changed_files == Some(true) => {
                // Issue 1378: a failed round that changed files keeps its own end, so the label is the round's, and the engine's message
                // before the round predates the tree the run delivers. The sentence before this one says that the round changed files; a
                // round can end after partial text, so it says that the round did not end with a final message.
                s.push_str(&format!(
                    " The round did not end with a final message from {name}, so the outcome of the run is the round's own end. {name}'s message before the round does not describe the delivered head."
                ));
            }
            Some(REVIEW_FAILED) => {
                // Issue 1489: the round did not end with a final message (none, an error, or words only before its last tool call), so the
                // turn before it was put back: its message is the run's last message, and the round's own words stay in the conversation.
                s.push_str(&format!(
                    " The round did not end with a final message from {name}, so the outcome of the run is the one the turn before it had, and the run's last message is {name}'s message from before the round; {name}'s words in the round are kept in the run's conversation."
                ));
            }
            Some(REVIEW_CANCELLED) => s.push_str(" You cancelled the run during the round."),
            _ => {}
        }
        s.push_str(" The harness made no judgment of the result.");
        s
    }
}

/// A path on one line, as the record keeps it: a control character reads `?`, and the path is cut to [`REVIEW_PATH_CHARS`] characters.
fn one_line_path(path: &str) -> String {
    let line: String = path
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect();
    crate::direct::head_chars(&line, REVIEW_PATH_CHARS).to_string()
}

fn is_long_commit_id(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
