//! The words of the pull request. They say what Cline reported and that
//! the harness checked nothing: no sentence here claims the work was verified, tested, gated or evaluated.

use harness_protocol::common::Engine;
use harness_protocol::direct::{
    DirectAttempt, DirectOutcome, DirectReview, DirectSummary, DirectSwitch, REVIEW_FAILED,
    REVIEW_RAN, TestReportStatus, TestReportSummary, head_chars,
};

/// CodeCommit limits (`delivery::checks`): a title of 150 characters, a description or comment of 10,240.
pub const PR_TITLE_MAX_CHARS: usize = 150;
pub const PR_DESCRIPTION_MAX_CHARS: usize = 10_240;
pub const COMMENT_MAX_CHARS: usize = 10_240;
/// The most characters of Cline's message in the description; a longer message goes whole into comments of at most [`COMMENT_MAX_CHARS`].
pub const DESCRIPTION_MESSAGE_CHARS: usize = 6_000;
/// The most characters of the prompt in the package request (`objective`), which travels in the state of the run's machine. EVIDENCE.md
/// quotes the plan's record instead when it can ([`OBJECTIVE_RECORD_MAX_BYTES`]).
pub const OBJECTIVE_MAX_CHARS: usize = 8_000;
/// Issue 1100: the most bytes of JSON text of the prompt in the plan's record (`objective` of `evidence/direct.json`). The readers of the
/// record (control-api's route to the engine's last message, `ham`'s flow read) take at most 2 MiB of it, and the summary in it is at most
/// 1 MiB; this is the Goal item's own limit of the prompt.
pub const OBJECTIVE_RECORD_MAX_BYTES: usize = 256 * 1024;
/// The branch a pull request that is no follow-up targets when the run started from it, or when the branch the run started from is gone or no
/// longer holds its commit, or `run.pr_into_base` is off (`delivery::checks::DESTINATION_BRANCH`; a test holds the two equal).
pub const PR_DESTINATION_BRANCH: &str = "main";
/// The first line of the prompt, or the task of its one `Task:` line (issue 1191), cut to this many characters in the title.
pub const TITLE_LINE_CHARS: usize = 120;

fn one_line(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

/// `line` without the marks of a Markdown heading (issue 1081): an opening run of one to six `#` that a space or the end of the line
/// follows, and a closing run of `#` that a space precedes. A heading with no text gives an empty line; any other line is returned as
/// it is (`#tag`, seven `#`, `C#`).
fn without_heading_marks(line: &str) -> &str {
    let hashes = line.bytes().take_while(|b| *b == b'#').count();
    let rest = &line[hashes..];
    if hashes == 0 || hashes > 6 || !(rest.is_empty() || rest.starts_with(' ')) {
        return line;
    }
    let rest = rest.trim();
    let body = rest.trim_end_matches('#');
    if body.len() < rest.len() && (body.is_empty() || body.ends_with(' ')) {
        body.trim_end()
    } else {
        rest
    }
}

/// The verbs, the words before the file name and the nouns after it of a line that holds only the ban of the docs ([`only_the_ban`]).
const BAN_VERBS: &[&str] = &["write", "create", "add", "make", "generate", "include"];
const BAN_ARTICLES: &[&str] = &["a", "an", "any", "the", "root"];
const BAN_NOUNS: &[&str] = &["doc", "docs", "file", "files", "documentation"];

/// Issue 1105: whether `line` holds only the ban of the docs that the harness reads in the request (`agentd::direct::dox::bans`, the
/// pattern the DOX starter obeys), and nothing else: an optional `please`; `do not`, `don't` or `never` and a verb, a verb and `no`, `no`,
/// or `without`; any of `a`, `an`, `any`, `the` and `root`; `AGENTS.md`; an optional `doc`, `docs`, `file`, `files` or `documentation`;
/// and a closing `.` or `!`. Case does not matter. A line that says anything more (`Fix the parser and write no AGENTS.md.`,
/// `Write no AGENTS.md docs; create documentation.`) is not such a line.
fn only_the_ban(line: &str) -> bool {
    if !agentd::direct::dox::bans(line) {
        return false;
    }
    let words: Vec<String> = line
        .trim()
        .trim_end_matches(['.', '!'])
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    let at = |i: usize, set: &[&str]| words.get(i).is_some_and(|w| set.contains(&w.as_str()));
    let mut i = usize::from(at(0, &["please"]));
    if at(i, &["do"]) && at(i + 1, &["not"]) && at(i + 2, BAN_VERBS) {
        i += 3;
    } else if (at(i, &["don't", "never"]) && at(i + 1, BAN_VERBS))
        || (at(i, BAN_VERBS) && at(i + 1, &["no"]))
    {
        i += 2;
    } else if at(i, &["no", "without"]) {
        i += 1;
    } else {
        return false;
    }
    while at(i, BAN_ARTICLES) {
        i += 1;
    }
    if !at(i, &["agents.md"]) {
        return false;
    }
    i += 1;
    if at(i, BAN_NOUNS) {
        i += 1;
    }
    i == words.len()
}

/// `ham: ` and the first non-blank line of the prompt without the marks of a Markdown heading, cut to [`TITLE_LINE_CHARS`] characters
/// with `…`. A heading with no text counts as a blank line. Leading lines that hold only the ban of the docs ([`only_the_ban`], issue
/// 1105) are left out, so the title names the work; a prompt that holds nothing else keeps its first such line. A prompt with no text
/// gives `ham: direct run`. Issue 1191: a prompt that holds exactly one `Task:` line (`ham_core::runname::own_task`) gives `ham: ` and
/// that line's task in place of the first line, cut the same way, so parallel runs with a shared header get titles of their own tasks.
/// Never starts `[goal:`.
pub fn title(prompt: &str) -> String {
    title_for(prompt, DirectOutcome::ReportedDone)
}

/// [`title`] for a run that ended with `outcome`. Issue 1151: a run the model provider stopped reads `ham: [provider error] <line>`, so the
/// pull request does not read like finished work.
pub fn title_for(prompt: &str, outcome: DirectOutcome) -> String {
    let mut lines = prompt
        .lines()
        .map(one_line)
        .map(|l| without_heading_marks(&l).to_string())
        .filter(|l| !l.is_empty());
    let first = match ham_core::runname::own_task(prompt) {
        Some(task) => one_line(&task),
        None => match lines.next() {
            Some(f) if only_the_ban(&f) => lines.find(|l| !only_the_ban(l)).unwrap_or(f),
            Some(f) => f,
            None => "direct run".to_string(),
        },
    };
    let cut = if first.chars().count() > TITLE_LINE_CHARS {
        format!("{}…", head_chars(&first, TITLE_LINE_CHARS))
    } else {
        first
    };
    let mark = if outcome == DirectOutcome::StoppedProviderError {
        "[provider error] "
    } else {
        ""
    };
    let t = format!("ham: {mark}{cut}");
    head_chars(&t, PR_TITLE_MAX_CHARS).to_string()
}

/// Issue 1151: the paragraph the description of a run the model provider stopped begins with, under the label and the run line: the work is
/// not finished, the provider's text (the label's detail) as a quote, and the command that goes on from the work.
fn provider_paragraph(f: &PrFacts<'_>) -> String {
    let name = f.engine.display_name();
    let mut p = format!(
        "The model provider stopped the run before {name} finished. This pull request keeps the work so far; it is not finished work."
    );
    if let Some(d) = f.detail.map(str::trim).filter(|d| !d.is_empty()) {
        p.push_str("\nThe provider's text:\n");
        p.push_str(&quote(d));
    }
    p.push_str(&format!(
        "\n`ham continue {}` goes on from this work; `--model` picks another model.",
        f.run_id
    ));
    p
}

/// `3731` as `1h 2m 11s`; the units that are zero at the front are left out.
pub fn wall_time(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    match (h, m) {
        (0, 0) => format!("{s}s"),
        (0, _) => format!("{m}m {s}s"),
        _ => format!("{h}h {m}m {s}s"),
    }
}

/// `text` as a block quote, every line (an empty one as a bare `>`).
pub fn quote(text: &str) -> String {
    text.trim_end_matches(['\n', '\r'])
        .lines()
        .map(|l| {
            let l = l.trim_end_matches('\r');
            if l.is_empty() {
                ">".to_string()
            } else {
                format!("> {l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// What the pull request is made of.
#[derive(Debug)]
pub struct PrFacts<'a> {
    pub run_id: &'a str,
    /// The engine that ran the session: its display name is in the label and in the lines that say whose message this is.
    pub engine: Engine,
    pub outcome: DirectOutcome,
    pub model_id: &'a str,
    pub wall_s: Option<u64>,
    /// Issue 1359: `wall_s` is the whole run's time, from the start of its first session to the plan of its delivery, over this many
    /// sessions (more than one): the run line says so. `None` when `wall_s` is the time of the run's one session.
    pub sessions: Option<u32>,
    /// Issue 1359: the last session's own time (the summary's `timing.wallS`), shown beside the whole time as the last session's.
    pub last_session_s: Option<u64>,
    pub message: Option<&'a str>,
    /// The engine's last message of the turn before the review round (protocol 1.69.0), when the summary kept one: the description quotes it
    /// first, under its own heading, and `message` after it.
    pub message_before_review: Option<&'a str>,
    /// The specifics behind the outcome; a stop by the harness reads in the label (`DirectOutcome::label_for`).
    pub detail: Option<&'a str>,
    /// The head is the session's last saved snapshot, not its final bundle (a lost session).
    pub from_snapshot: bool,
    /// Issue 1122: that head is the copy the service read back from the session's storage after the session ended, not a snapshot
    /// the worker saved: the description says so in place of the sentence about the last saved snapshot.
    pub read_back: bool,
    /// When that snapshot was taken, as `2026-10-13 18:50 UTC`.
    pub snapshot_at: Option<&'a str>,
    /// The earlier run this run continues.
    pub continues: Option<Continues<'a>>,
    /// Issue 1114: the branch a run that is no follow-up started from, when it is not [`PR_DESTINATION_BRANCH`], and the commit it had. The
    /// pull request targets that branch ([`StartedFrom::aimed`]), or [`PR_DESTINATION_BRANCH`] when the request keeps it there, and then also
    /// lists the starting branch's commits that branch lacks.
    pub started_from: Option<StartedFrom<'a>>,
    /// Issue 1095: the DOX starter commit agentd measured the run from and the head the repository had, which the pull request
    /// compares with. `None` for a run measured from that head and for a follow-up.
    pub starter: Option<StarterCommit<'a>>,
    /// Issue 1111: the commit agentd measured a follow-up from, which took the earlier request's records out of the work tree before the
    /// first prompt, and the head it was made on. `None` for a first request and for a follow-up measured from that head.
    pub records_commit: Option<StarterCommit<'a>>,
    /// What the review round did, from the summary: when it changed files and paths outside `.ham/` differ between the head when it began and
    /// the delivered head, the header says so ([`review_line`]).
    pub review: Option<&'a DirectReview>,
    /// Issue 1131: the switches of route or model the summary records ([`switched`]): the run line then names the chosen model as chosen and
    /// the model the run ended on, and [`switch_paragraph`] follows it. `None` for a run that did not switch or has no summary.
    pub switched: Option<Switched<'a>>,
    /// The end sequence committed what the tree still held uncommitted (`summary.git.committedByHarness`): the review line says that the
    /// delivered head includes that commit (issues 1137 and 1141).
    pub committed_by_harness: bool,
}

/// Issue 1131: what the summary records of a run that switched route or model.
#[derive(Clone, Copy, Debug)]
pub struct Switched<'a> {
    /// The model id the run ended on (`summary.finalModel`).
    pub final_model: &'a str,
    /// Every confirmed switch, in order; at least one.
    pub switches: &'a [DirectSwitch],
    /// Every try of the prompt, in order (`summary.attempts`; empty when the summary lists none).
    pub attempts: &'a [DirectAttempt],
}

/// The switches of a run whose summary records at least one and the model it ended on.
pub fn switched(s: &DirectSummary) -> Option<Switched<'_>> {
    let final_model = s.final_model.as_deref()?;
    (!s.switches.is_empty()).then_some(Switched {
        final_model,
        switches: &s.switches,
        attempts: &s.attempts,
    })
}

/// `a`, `a and b`, `a, b and c`.
fn and_list(items: &[&str]) -> String {
    match items {
        [] => String::new(),
        [one] => (*one).to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// `Attempt 3` or `Attempts 3 to 7` (`one` and `many` carry the capital or not) for a stretch of attempts in order.
fn attempt_span(stretch: &[(u32, &str)], one: &str, many: &str) -> String {
    match stretch {
        [] => String::new(),
        [(a, _)] => format!("{one} {a}"),
        [(a, _), .., (b, _)] => format!("{many} {a} to {b}"),
    }
}

/// Which attempts ran on which model: the attempts before the last stretch on the model the run ended on, with the models they used in
/// the order of first use, then that stretch. `None` when no attempt names its model.
fn attempts_sentence(s: &Switched<'_>) -> Option<String> {
    let tried: Vec<(u32, &str)> = s
        .attempts
        .iter()
        .filter_map(|a| a.model_id.as_deref().map(|m| (a.n, m)))
        .collect();
    let tail_from = tried
        .iter()
        .rposition(|(_, m)| *m != s.final_model)
        .map_or(0, |i| i + 1);
    let (earlier, tail) = tried.split_at(tail_from);
    let mut models: Vec<&str> = Vec::new();
    for &(_, m) in earlier {
        if !models.contains(&m) {
            models.push(m);
        }
    }
    let before = attempt_span(earlier, "Attempt", "Attempts");
    match (earlier.is_empty(), tail.is_empty()) {
        (true, true) => None,
        (false, true) => Some(format!("{before} ran on {}.", and_list(&models))),
        (true, false) => Some(format!(
            "{} ran on {}.",
            attempt_span(tail, "Attempt", "Attempts"),
            s.final_model
        )),
        (false, false) => Some(format!(
            "{before} ran on {}; {} ran on {}.",
            and_list(&models),
            attempt_span(tail, "attempt", "attempts"),
            s.final_model
        )),
    }
}

/// Issue 1131: the paragraph below the run line of a run that switched: which attempts ran on which model, and the failure the last
/// switch followed (its detail, else its class). It names no model as the writer of the work: the records do not say which attempt
/// changed which file.
pub fn switch_paragraph(s: &Switched<'_>) -> String {
    let mut parts: Vec<String> = attempts_sentence(s).into_iter().collect();
    if let Some(last) = s.switches.last() {
        let cause = match last
            .detail
            .as_deref()
            .map(str::trim)
            .filter(|d| !d.is_empty())
        {
            Some(d) if d.ends_with(['.', '!', '?', '…']) => format!("followed this failure: {d}"),
            Some(d) => format!("followed this failure: {d}."),
            None => {
                let class = last.class.as_str();
                let article = if class.starts_with(['a', 'e', 'i', 'o', 'u']) {
                    "an"
                } else {
                    "a"
                };
                format!("followed {article} {class} failure.")
            }
        };
        parts.push(format!(
            "The last switch, from {} to {}, {cause}",
            last.from, last.to
        ));
    }
    parts.join(" ")
}

/// The commit the harness made on the repository's head before the first prompt, and that head.
#[derive(Clone, Copy, Debug)]
pub struct StarterCommit<'a> {
    pub commit: &'a str,
    pub base: &'a str,
}

/// Issue 1095: the harness's sentence on the starter commit. The pull request holds every change from the head the repository had, the
/// starter's own files among them unless the engine took them out, and the reader learns which files those are from the commit. Issue 888:
/// a first request can instead start on the commit that took records that earlier runs wrote out of the work tree, and the summary does not
/// say which of the two it is, so the sentence names both and says what `git show --stat` lists for either.
fn starter_sentence(s: &StarterCommit<'_>) -> String {
    let short = |sha: &str| sha.chars().take(12).collect::<String>();
    let (commit, base) = (short(s.commit), short(s.base));
    format!(
        "Before the first prompt the harness committed `{commit}` on top of the repository's head `{base}`: the DOX starter, or the removal \
         of lifecycle records that earlier runs wrote. This pull request shows the net changes from `{base}`; `git show --stat {commit}` lists \
         the files that commit wrote or removed."
    )
}

/// Issue 1111: the harness's sentence on a follow-up's records commit. The pull request holds the removals, and the session summary counts
/// its changed files from the commit, so the reader learns both ranges.
fn records_sentence(s: &StarterCommit<'_>) -> String {
    let short = |sha: &str| sha.chars().take(12).collect::<String>();
    let (commit, base) = (short(s.commit), short(s.base));
    format!(
        "Before the first prompt the harness committed `{commit}` on top of `{base}`: it took the earlier request's records out of the work \
         tree, and this pull request holds those removals. The session summary counts its changed files from `{commit}`; `git show --stat \
         {commit}` lists the files the commit removed."
    )
}

/// Issue 1114: the branch and commit a run started from (the staged `baseRef` and `baseSha`).
#[derive(Clone, Copy, Debug)]
pub struct StartedFrom<'a> {
    pub branch: &'a str,
    pub commit: &'a str,
    /// The pull request targets `branch` (the default); `false` when `run.pr_into_base` is off and it targets [`PR_DESTINATION_BRANCH`].
    pub aimed: bool,
    /// Issue 1161: `branch` is an earlier run's (`harness/<runId>`) and that run opened a pull request, which the gateway reads: once it is
    /// merged, this pull request targets [`PR_DESTINATION_BRANCH`].
    pub earlier_pr: bool,
}

/// Issue 1114: the sentence on the branch the run started from. A run started with `--base <branch>` is no follow-up: its pull request
/// targets that branch, which the gateway checks still holds the commit (else it targets [`PR_DESTINATION_BRANCH`] and comments why), or
/// [`PR_DESTINATION_BRANCH`] when `run.pr_into_base` is off. Issue 1161: for an earlier run's branch with a pull request, also when that
/// pull request is merged.
fn started_from_sentence(s: &StartedFrom<'_>) -> String {
    let commit = s.commit.chars().take(12).collect::<String>();
    let (branch, main) = (s.branch, PR_DESTINATION_BRANCH);
    if s.aimed {
        let merged = if s.earlier_pr {
            format!(" When the pull request of that run is merged, it targets `{main}` too.")
        } else {
            String::new()
        };
        format!(
            "This run started from the branch `{branch}` at `{commit}`. This pull request targets `{branch}`, so it lists only the commits \
             this run made. When that branch no longer exists or no longer holds `{commit}`, it targets `{main}` and a comment says why.{merged}"
        )
    } else {
        format!(
            "This run started from the branch `{branch}` at `{commit}`. This pull request targets `{main}` because `run.pr_into_base` is off, so \
             it also lists any commits of `{branch}` that `{main}` does not have."
        )
    }
}

/// The earlier run a follow-up run continues, and the link of its pull request when it opened one.
#[derive(Clone, Copy, Debug)]
pub struct Continues<'a> {
    pub run_id: &'a str,
    pub pull_request_url: Option<&'a str>,
}

/// The header line about the review round: when the round ran and changed files, and paths outside `.ham/` differ between the head when it
/// began and the delivered head, the user learns that the delivered head is not the head the work turn ended on, how many paths differ and
/// which. Never for a head that is a snapshot: the record describes the session's final head. The label does not change because of it. When
/// the end sequence committed what the tree still held uncommitted ([`PrFacts::committed_by_harness`]), the line says that the delivered
/// head includes that commit; the record does not say which turn left those files, or which of the listed paths the commit holds, so the
/// sentence claims neither (issues 1137 and 1141).
pub fn review_line(f: &PrFacts<'_>) -> Option<String> {
    let r = f.review?;
    if f.from_snapshot
        || r.status != REVIEW_RAN
        || r.changed_files != Some(true)
        || r.delivered_changed_path_count.unwrap_or(0) == 0
    {
        return None;
    }
    let sentence = r.delivered_sentence()?;
    let end_commit = if f.committed_by_harness {
        " The delivered head includes the harness's commit, at the end of the session, of what the tree still held uncommitted."
    } else {
        ""
    };
    Some(format!(
        "After {}'s work turn, the review round changed files. {sentence}{end_commit}",
        f.engine.display_name()
    ))
}

/// Issue 1321: the review round's goal-check line in the header, the paragraph right after [`review_line`] and under exactly its conditions:
/// [`DirectReview::goal_checks_sentence`], the one sentence EVIDENCE.md carries after the delivered sentence (goal checks that ran before the
/// round ran on an earlier head). `None` whenever [`review_line`] is `None` (a snapshot head, a round that did not run or changed no file, a
/// count of zero) and when the record has no such sentence.
pub fn review_goal_line(f: &PrFacts<'_>) -> Option<String> {
    review_line(f)?;
    f.review?.goal_checks_sentence()
}

/// Issue 1489: the paragraph right before "<engine>'s last message:" when the summary's review record says the round ran and failed (it did not
/// end with a final message: none, an error, or words only before its last tool call) and did not change files (`changedFiles` false or
/// unknown), so the turn before the round was put back and the last message is the engine's message from before the round. Never for a head that
/// is a snapshot. A failed round that changed files gets none: its description quotes both messages and carries [`review_line`].
pub fn unfinished_round_paragraph(f: &PrFacts<'_>) -> Option<String> {
    let r = f.review?;
    if f.from_snapshot
        || r.status != REVIEW_RAN
        || r.result.as_deref() != Some(REVIEW_FAILED)
        || r.changed_files == Some(true)
    {
        return None;
    }
    let name = f.engine.display_name();
    Some(format!(
        "{name}'s review round did not end with a final message, so the last message below is {name}'s message from before the round."
    ))
}

/// The description: the label on its own line; `Run <runId>. Model <modelId>. Wall time <h m s>.`; a blank line; the line about the review
/// round ([`review_line`]) and a blank line when there is one, then the round's goal-check line ([`review_goal_line`], issue 1321) and a blank
/// line when there is one; for a follow-up run, the sentence
/// that names the run it continues and that run's pull request, and a blank line; for a run that started from another branch than
/// [`PR_DESTINATION_BRANCH`], the sentence that names it (issue 1114), and a blank line;
/// `Cline's last message:` and the message as a quote, cut to [`DESCRIPTION_MESSAGE_CHARS`]; a blank line; for a head that is
/// a snapshot, the sentence that says so and when it was taken (for the files the service read back, the sentence that says that), and a
/// blank line; for a run measured from the DOX starter commit, the sentence
/// that names it and the head it was made on (issue 1095), and a blank line; for a follow-up measured from the commit that took the earlier
/// request's records out, the sentence that names it (issue 1111), and a blank line; and the sentence that the harness checked nothing. At most
/// [`PR_DESCRIPTION_MAX_CHARS`] characters.
pub fn description(f: &PrFacts<'_>) -> String {
    description_with(f, false)
}

/// What the pull request says about the clean-checkout test report (issue 1373): the description's closing, the report comment and the
/// switch comment all read this one choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportCase {
    /// No report, or the user switched it off: the pull request names none.
    NoReport,
    /// The report was made (`ran`, `timed_out`): the repository's own test commands ran in a clean checkout of the head.
    Made,
    /// The report was not made (`not_run`, `no_command`): no test command ran, and the summary's sentence says why.
    NotMade,
}

impl ReportCase {
    /// The case of the summary `plan-delivery` puts in the evidence.
    pub fn of(report: Option<&TestReportSummary>) -> Self {
        match report.map(|s| s.status) {
            None | Some(TestReportStatus::Off) => Self::NoReport,
            Some(TestReportStatus::Ran | TestReportStatus::TimedOut) => Self::Made,
            Some(TestReportStatus::NotRun | TestReportStatus::NoCommand) => Self::NotMade,
        }
    }

    /// The case of the older `with_report` flag: a report, or none.
    fn of_flag(with_report: bool) -> Self {
        if with_report {
            Self::Made
        } else {
            Self::NoReport
        }
    }
}

/// The closing sentence of the description. With a report that was made the harness ran the repository's own test commands and
/// recorded what they did, so "nothing was checked" would be wrong; it still made no judgment of the work. With a report that was not made
/// (issue 1373) nothing ran, the zip holds no report of test commands, and the report comment says why.
fn closing(name: &str, report: ReportCase) -> String {
    match report {
        ReportCase::Made => format!(
            "The harness made no judgment of the work. The zip carries what {name} reported and the clean-checkout test report (EVIDENCE.md); a comment below gives the report's result."
        ),
        ReportCase::NotMade => format!(
            "Nothing in this pull request was checked by the harness. The zip carries what {name} reported (EVIDENCE.md); no clean-checkout test report was made, and a comment below says why."
        ),
        ReportCase::NoReport => format!(
            "Nothing in this pull request was checked by the harness. The zip carries what {name} reported (EVIDENCE.md)."
        ),
    }
}

/// [`description`], with the closing sentence for a run that has a clean-checkout test report when `with_report` is set.
pub fn description_with(f: &PrFacts<'_>, with_report: bool) -> String {
    description_for(f, ReportCase::of_flag(with_report))
}

/// [`description`], with the closing sentence of `report`. Issue 1131: when the description of a run that switched would pass
/// [`PR_DESCRIPTION_MAX_CHARS`], the paragraph about the switches gives up its end first, so that the closing sentence stays.
pub fn description_for(f: &PrFacts<'_>, report: ReportCase) -> String {
    let whole = description_parts(f, report, usize::MAX);
    if whole.chars().count() <= PR_DESCRIPTION_MAX_CHARS {
        return whole;
    }
    let without = description_parts(f, report, 0).chars().count();
    let room = PR_DESCRIPTION_MAX_CHARS.saturating_sub(without);
    head_chars(
        &description_parts(f, report, room),
        PR_DESCRIPTION_MAX_CHARS,
    )
    .to_string()
}

/// Issue 1196: the comment that holds the whole paragraph about the switches, the failure the last switch followed included, when
/// [`description_with`] had to cut that paragraph for length; `None` when the description holds it whole or the run did not switch. Its
/// heading says why it is there; the paragraph follows as the description would have held it, cut only at [`COMMENT_MAX_CHARS`] (a
/// paragraph of the longest record the summary allows is shorter).
pub fn switch_comment(f: &PrFacts<'_>, with_report: bool) -> Option<String> {
    switch_comment_for(f, ReportCase::of_flag(with_report))
}

/// [`switch_comment`] beside the description of [`description_for`] with `report`.
pub fn switch_comment_for(f: &PrFacts<'_>, report: ReportCase) -> Option<String> {
    let s = f.switched.as_ref()?;
    let p = switch_paragraph(s);
    if description_for(f, report).contains(&p) {
        return None;
    }
    let body = format!(
        "The description was cut for length; the models of the attempts and the failure the last switch followed, whole:\n\n{p}"
    );
    Some(head_chars(&body, COMMENT_MAX_CHARS).to_string())
}

/// The description before its cut, with at most `switch_room` characters for the paragraph about the switches.
fn description_parts(f: &PrFacts<'_>, report: ReportCase, switch_room: usize) -> String {
    let name = f.engine.display_name();
    let mut out = String::new();
    out.push_str(&f.outcome.label_for_engine(f.engine, f.detail));
    out.push('\n');
    match &f.switched {
        Some(s) => out.push_str(&format!(
            "Run {}. Chosen model {}. Ran on {} after {} switch{}.",
            f.run_id,
            f.model_id,
            s.final_model,
            s.switches.len(),
            if s.switches.len() == 1 { "" } else { "es" }
        )),
        None => out.push_str(&format!("Run {}. Model {}.", f.run_id, f.model_id)),
    }
    if let Some(w) = f.wall_s {
        match f.sessions.filter(|n| *n > 1) {
            // Issue 1359: the whole run's time, with the last session's own time labelled as such.
            Some(n) => {
                out.push_str(&format!(" Wall time {} over {n} sessions", wall_time(w)));
                if let Some(l) = f.last_session_s {
                    out.push_str(&format!(" (last session {})", wall_time(l)));
                }
                out.push('.');
            }
            None => out.push_str(&format!(" Wall time {}.", wall_time(w))),
        }
    }
    out.push_str("\n\n");
    if f.outcome == DirectOutcome::StoppedProviderError {
        out.push_str(&provider_paragraph(f));
        out.push_str("\n\n");
    }
    // Issue 1131: the paragraph and the blank line after it take at most `switch_room` characters; cut, it ends with `…`.
    if let Some(s) = &f.switched {
        let p = switch_paragraph(s);
        if switch_room >= p.chars().count() + 2 {
            out.push_str(&p);
            out.push_str("\n\n");
        } else if switch_room > 3 {
            out.push_str(head_chars(&p, switch_room - 3));
            out.push_str("…\n\n");
        }
    }
    if let Some(line) = review_line(f) {
        out.push_str(&line);
        out.push_str("\n\n");
    }
    if let Some(line) = review_goal_line(f) {
        out.push_str(&line);
        out.push_str("\n\n");
    }
    if let Some(c) = &f.continues {
        match c.pull_request_url {
            Some(url) => out.push_str(&format!(
                "Follow-up of run {}; it continues the pull request {url}.",
                c.run_id
            )),
            None => out.push_str(&format!(
                "Follow-up of run {}; that run opened no pull request.",
                c.run_id
            )),
        }
        out.push_str("\n\n");
    }
    if let Some(s) = &f.started_from {
        out.push_str(&started_from_sentence(s));
        out.push_str("\n\n");
    }
    let last = f.message.map(str::trim).filter(|m| !m.is_empty());
    match f
        .message_before_review
        .map(str::trim)
        .filter(|m| !m.is_empty())
    {
        None => match last {
            Some(m) => {
                // Issue 1489: a review round that did not end with a final message and changed no file (or whose change is unknown) put back
                // the turn before it, so the last message is the work turn's report: the paragraph says so right before the quote.
                if let Some(p) = unfinished_round_paragraph(f) {
                    out.push_str(&p);
                    out.push_str("\n\n");
                }
                out.push_str(&format!("{name}'s last message:\n"));
                if m.chars().count() > DESCRIPTION_MESSAGE_CHARS {
                    out.push_str(&quote(head_chars(m, DESCRIPTION_MESSAGE_CHARS)));
                    out.push_str("\n> … (cut here; the whole message is in the first comment and in EVIDENCE.md)");
                } else {
                    out.push_str(&quote(m));
                }
            }
            None => out.push_str(&format!("{name} left no final message.")),
        },
        // A run whose summary kept the message before the review round (protocol 1.69.0): the work turn's message first, then the last one.
        Some(before) => {
            let (room_before, room_last) = message_rooms(before, last);
            out.push_str(&format!("{name}'s message before the review round:\n"));
            push_cut_quote(&mut out, before, room_before);
            out.push_str("\n\n");
            match last {
                Some(m) => {
                    out.push_str(&format!("{name}'s last message:\n"));
                    push_cut_quote(&mut out, m, room_last);
                }
                None => out.push_str(&format!("{name} left no final message.")),
            }
        }
    }
    if f.from_snapshot && f.read_back {
        out.push_str(&format!(
            "\n\nThis pull request holds the files the service read back from the session's storage after the session ended, not \
             {name}'s final result."
        ));
    } else if f.from_snapshot {
        out.push_str("\n\nThis pull request holds the last saved snapshot of the work");
        if let Some(t) = f.snapshot_at {
            out.push_str(&format!(", taken at {t}"));
        }
        out.push_str(&format!(", not {name}'s final result."));
    }
    if let Some(s) = &f.starter {
        out.push_str("\n\n");
        out.push_str(&starter_sentence(s));
    }
    if let Some(c) = &f.records_commit {
        out.push_str("\n\n");
        out.push_str(&records_sentence(c));
    }
    out.push_str("\n\n");
    out.push_str(&closing(name, report));
    out
}

/// The whole message, quoted, as comments of at most [`COMMENT_MAX_CHARS`] characters each: one comment headed `Cline's last message, whole:` when it
/// fits, else parts headed `Cline's last message, whole (part i of n):`, each filled to the limit. Joined without their headers the parts are the
/// quoted message.
fn whole_message_comments(title: &str, m: &str) -> Vec<String> {
    let quoted: Vec<char> = quote(m).chars().collect();
    let one = format!("{title}, whole:\n");
    if one.chars().count() + quoted.len() <= COMMENT_MAX_CHARS {
        return vec![format!("{one}{}", quoted.iter().collect::<String>())];
    }
    let header = |i: usize, n: usize| format!("{title}, whole (part {i} of {n}):\n");
    // The fewest parts whose room, after their headers, holds the message.
    let mut n = 2;
    while (1..=n)
        .map(|i| COMMENT_MAX_CHARS - header(i, n).chars().count())
        .sum::<usize>()
        < quoted.len()
    {
        n += 1;
    }
    let mut out = Vec::new();
    let mut at = 0;
    for i in 1..=n {
        let h = header(i, n);
        let room = COMMENT_MAX_CHARS - h.chars().count();
        let end = (at + room).min(quoted.len());
        if end == at {
            break;
        }
        out.push(format!("{h}{}", quoted[at..end].iter().collect::<String>()));
        at = end;
    }
    out
}

/// Two texts share `total`: the shorter takes what it needs, up to half, and the longer the rest. `a` and `b` are what each needs (0 for one
/// that is absent), and the answer is the room of `a` and of `b`, in that order.
pub fn share_room(a: usize, b: usize, total: usize) -> (usize, usize) {
    let half = total / 2;
    if a <= b {
        let ra = a.min(half);
        (ra, total - ra)
    } else {
        let rb = b.min(half);
        (total - rb, rb)
    }
}

/// The rooms of the message before the review round and of the last message in the description: they share the
/// [`DESCRIPTION_MESSAGE_CHARS`] characters one message had, so the description does not grow.
fn message_rooms(before: &str, last: Option<&str>) -> (usize, usize) {
    share_room(
        before.chars().count(),
        last.map_or(0, |m| m.chars().count()),
        DESCRIPTION_MESSAGE_CHARS,
    )
}

/// `m` as a quote, cut to `room` characters with a line that says where the whole message is (a run with two messages).
fn push_cut_quote(out: &mut String, m: &str, room: usize) {
    if m.chars().count() > room {
        out.push_str(&quote(head_chars(m, room)));
        out.push_str(
            "\n> … (cut here; the whole message is in a comment below and in EVIDENCE.md)",
        );
    } else {
        out.push_str(&quote(m));
    }
}

/// Comments with the whole message when the description had to cut it; none otherwise.
pub fn comments(message: Option<&str>) -> Vec<String> {
    comments_with_report(message, None)
}

/// [`comments`], then one comment with the sentence of the clean-checkout test report when there is one. The report only records what the
/// repository's own commands did in a clean checkout of this head.
pub fn comments_with_report(message: Option<&str>, report: Option<&str>) -> Vec<String> {
    comments_for(Engine::CLINE, message, report)
}

/// [`comments_for`] for a run whose summary kept the message before the review round (protocol 1.69.0).
pub fn comments_for_run(
    engine: Engine,
    before: Option<&str>,
    message: Option<&str>,
    report: Option<&str>,
) -> Vec<String> {
    comments_for_case(engine, before, message, report, ReportCase::Made)
}

/// [`comments_for_run`], with the report comment of `case` (issue 1373): the sentence `report` of a report that was not made
/// ([`ReportCase::NotMade`]) stands alone, with no line about what the test commands did.
pub fn comments_for_case(
    engine: Engine,
    before: Option<&str>,
    message: Option<&str>,
    report: Option<&str>,
    case: ReportCase,
) -> Vec<String> {
    let name = engine.display_name();
    let mut out = Vec::new();
    match before.map(str::trim).filter(|m| !m.is_empty()) {
        None => {
            if let Some(m) = message
                .map(str::trim)
                .filter(|m| m.chars().count() > DESCRIPTION_MESSAGE_CHARS)
            {
                out.extend(whole_message_comments(&format!("{name}'s last message"), m));
            }
        }
        // Each message the description cut goes whole under its own heading, the one before the round first.
        Some(b) => {
            let last = message.map(str::trim).filter(|m| !m.is_empty());
            let (room_before, room_last) = message_rooms(b, last);
            if b.chars().count() > room_before {
                out.extend(whole_message_comments(
                    &format!("{name}'s message before the review round"),
                    b,
                ));
            }
            if let Some(m) = last.filter(|m| m.chars().count() > room_last) {
                out.extend(whole_message_comments(&format!("{name}'s last message"), m));
            }
        }
    }
    if let Some(sentence) = report {
        out.push(report_comment(sentence, case));
    }
    out
}

/// [`comments_with_report`] for a run of `engine`: the headings of the whole message name the engine. For Cline it is byte for byte the same.
pub fn comments_for(engine: Engine, message: Option<&str>, report: Option<&str>) -> Vec<String> {
    comments_for_run(engine, None, message, report)
}

/// The comment with the sentence of the clean-checkout test report; the line about what the test commands did only for a report that was
/// made (issue 1373).
fn report_comment(sentence: &str, case: ReportCase) -> String {
    let body = if case == ReportCase::NotMade {
        format!("Clean-checkout test report: {sentence}")
    } else {
        format!(
            "Clean-checkout test report: {sentence}\nIt records what the repository's own test commands did in a clean checkout of this head. It does not say the tests are meaningful."
        )
    };
    head_chars(&body, COMMENT_MAX_CHARS).to_string()
}
