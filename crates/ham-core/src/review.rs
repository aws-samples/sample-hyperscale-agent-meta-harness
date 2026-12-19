//! Review runs (issue 1209): a follow-up of a delivered run that reads the change the run delivered and writes its findings, and nothing else.
//!
//! `ham continue <runId> --review [<text>]` reads the run's head route (`GET /v1/runs/{runId}/head`) and binds the new run to two commits: the
//! base `B` of the delivery's change record and the head `P` the run delivered. It sends one start with the zip-only target (a review run never
//! writes a branch of any repository, opens no pull request and merges nothing), `continueFrom` with that run and `headSha` `P` (control-api
//! refuses the start with 409 when `P` is not the run's delivered head), the review round off, and a prompt that is this module's fixed
//! contract ([`prompt`]), a blank line and the coordinator's own text. The first line of the contract is the header ([`header_line`]): it
//! names the run, `B` and `P` in fixed words, and it is the one mark of a review run; `ham pull <runId> --artifact findings` reads the three
//! values back from the stored prompt with [`parse_header`] and writes the record of [`FINDINGS_SCHEMA`].
//!
//! Issue 1437: the review run starts on `P`, or, when the reviewed run reported done, on the one commit the harness makes on `P` before the
//! first prompt (its only change takes that run's lifecycle and research records out of the work tree). The contract names both starts,
//! says how to tell them apart (`git rev-parse HEAD^` prints `P`) and asks for the start commit on the report's first line; the change
//! under review stays `git diff B P` either way.
//!
//! The text is the client's own and is sent with the run like the user's text (root invariant 5: `ham` keeps no state). It names no engine.
//! Nothing here calls a run or a change approved: acceptance stays with the coordinator, who reviews the change itself and runs the tests.

/// Where the review run writes its report, relative to the root of the work tree.
pub const FINDINGS_PATH: &str = "review/FINDINGS.md";

/// The folder of the report; a path of the delivery under it is the review's own.
pub const FINDINGS_DIR: &str = "review/";

/// The records folder of a run; a path of the delivery under it is the run's own records (and the harness's removal of the earlier run's).
pub const RECORDS_DIR: &str = ".ham/";

/// The four headings the report holds, in this order.
pub const HEADINGS: [&str; 4] = [
    "Files and lines examined",
    "Findings",
    "Evidence",
    "Coverage gaps",
];

/// `schema` of the findings record `ham pull --artifact findings` writes, and its `schemaVersion`.
pub const FINDINGS_SCHEMA: &str = "ham-review-findings";
pub const FINDINGS_SCHEMA_VERSION: u32 = 1;

/// git's empty tree, the base of a run that started from nothing: with SHA-1 object names.
pub const EMPTY_TREE_SHA1: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// git's empty tree with SHA-256 object names.
pub const EMPTY_TREE_SHA256: &str =
    "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321";

/// The base of a run whose change record compares from the empty tree: git's empty tree in the hash of `head` (40 or 64 hex digits), so
/// `git diff <base> <head>` lists every file of the head as an addition.
pub fn empty_tree_for(head: &str) -> &'static str {
    if head.len() == 64 {
        EMPTY_TREE_SHA256
    } else {
        EMPTY_TREE_SHA1
    }
}

/// The three values a review run is bound to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewHeader {
    /// The delivered run under review.
    pub run_id: String,
    /// The base of that run's change record (a commit, or git's empty tree).
    pub base: String,
    /// The head that run delivered: the proposed head.
    pub head: String,
}

const HEADER_START: &str = "Review of run ";
const HEADER_BASE: &str = ": base ";
const HEADER_HEAD: &str = ", proposed head ";

/// The first line of a review run's prompt: `Review of run <runId>: base <B>, proposed head <P>.`
pub fn header_line(run_id: &str, base: &str, head: &str) -> String {
    format!("{HEADER_START}{run_id}{HEADER_BASE}{base}{HEADER_HEAD}{head}.")
}

/// The header of a stored prompt: its first line in the words of [`header_line`], with a run id and two full commit ids. `None` for any other
/// prompt, which is then not a review run.
pub fn parse_header(prompt: &str) -> Option<ReviewHeader> {
    let line = prompt.lines().next()?;
    let rest = line.strip_prefix(HEADER_START)?.strip_suffix('.')?;
    let (run_id, rest) = rest.split_once(HEADER_BASE)?;
    let (base, head) = rest.split_once(HEADER_HEAD)?;
    let ok = harness_protocol::common::is_ulid(run_id)
        && crate::snapshot::is_object_id(base)
        && crate::snapshot::is_object_id(head);
    ok.then(|| ReviewHeader {
        run_id: run_id.to_string(),
        base: base.to_string(),
        head: head.to_string(),
    })
}

/// The prompt of a review run: the header, the contract, then a blank line and the coordinator's `text` when there is any.
pub fn prompt(run_id: &str, base: &str, head: &str, text: &str) -> String {
    let mut p = header_line(run_id, base, head);
    p.push('\n');
    p.push_str(&contract(run_id, base, head));
    let text = text.trim();
    if !text.is_empty() {
        p.push_str("\n\n");
        p.push_str(text);
    }
    p
}

/// The fixed text after the header.
fn contract(run_id: &str, base: &str, head: &str) -> String {
    let from_nothing = if base == EMPTY_TREE_SHA1 || base == EMPTY_TREE_SHA256 {
        format!(
            " Run {run_id} started from nothing, so the base is git's empty tree and every file of {head} is an addition."
        )
    } else {
        String::new()
    };
    let headings: String = HEADINGS.iter().map(|h| format!("\n## {h}")).collect();
    format!(
        "This is a review run: it reads a change and reports on it, and it changes nothing.\n\
The change under review is what run {run_id} delivered: git diff {base} {head}.{from_nothing} \
Your checkout starts at {head}, or, when run {run_id} reported done, at the one commit the harness made on it whose parent is {head} and \
whose only change takes that run's lifecycle and research records out of the work tree: git rev-parse HEAD^ then prints {head}, and \
git log -1 --format=%s prints harness: earlier request's records removed from the work tree. Either start is expected, and the change \
under review stays git diff {base} {head}: read the records, and any file of the change, with git show {head}:<path> and \
git diff {base} {head} -- <path>.\n\
Run git rev-parse HEAD first. The first line of {FINDINGS_PATH} names the commit git rev-parse HEAD printed before you read anything \
and, when it is not {head}, says that it is the harness's commit on {head} that took run {run_id}'s records out.\n\
Write your report to {FINDINGS_PATH}, under these four headings, each on a line of its own:{headings}\n\
Under Files and lines examined, list every file and line range you read. Under Findings, give each finding its severity (high, medium \
or low), the file and line, what is wrong, the scenario in which it fails, and the evidence. Under Evidence, give the commands you ran \
and what they printed, and the links you read. Under Coverage gaps, say what you did not examine or could not run, and why. Write None \
under a heading that has nothing.\n\
Change no other file: write no code and no test, and add, edit or remove no file of the project. The lifecycle steps that write code or \
tests do not apply to this run; your own records under .ham/ are fine.\n\
Never write that the change is approved, verified or certified: whether to accept it is the coordinator's decision alone, after its own \
line-by-line review and test run.\n\
Answer the research questions of the text below under the same four headings."
    )
}

/// The headings of [`HEADINGS`] that `report` holds as heading lines (a line that starts with `#`; the case, a trailing colon and the
/// number of `#` do not matter), and the ones it lacks.
pub fn headings_in(report: &str) -> (Vec<&'static str>, Vec<&'static str>) {
    let found: Vec<String> = report
        .lines()
        .filter_map(|l| l.trim_start().strip_prefix('#'))
        .map(|l| {
            l.trim_start_matches('#')
                .trim()
                .trim_end_matches(':')
                .trim()
                .to_lowercase()
        })
        .collect();
    HEADINGS
        .iter()
        .partition(|h| found.iter().any(|f| *f == h.to_lowercase()))
}

/// Whether a changed path of a review run's delivery is its own: under the report's folder or the records folder.
pub fn is_review_path(path: &str) -> bool {
    path.starts_with(FINDINGS_DIR) || path.starts_with(RECORDS_DIR)
}

/// The sentence every findings record carries.
pub const NOT_APPROVAL: &str = "This record is evidence for the coordinator's own review and is no approval: the coordinator accepts or rejects the change after its own line-by-line review and a test rerun, and a missing or partial report never counts as approval.";

/// The refusal of `--review` with `--repo cc:<name>`.
pub const REVIEW_REPO_REFUSAL: &str = "ham continue --review never pushes, merges or opens a pull request: a review run delivers its findings in a zip in the stage's bucket alone, so it takes --s3-only or no target, not --repo cc:<name>";

/// The refusal of `--review` on a new run.
pub const REVIEW_NEW_RUN_REFUSAL: &str = "--review is an option of ham continue <runId>: a review run reviews the change a delivered run made";
