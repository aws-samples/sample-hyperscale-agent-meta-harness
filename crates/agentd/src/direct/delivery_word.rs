//! What the harness says to the engine about how the run delivers, at the start of every session.
//!
//! The rules every run gets say that a delivery to a repository (a pull request) refuses a run that adds or changes a file under
//! `.github/workflows/` or a root `buildspec.yml`, and that a run that delivers only a zip takes such files. Nothing told the engine which
//! of the two its run was, so an engine that was asked for a workflow file in a zip run could hold the file back. The run's target says
//! which it is, and the worker reads it from the stored request. A service of protocol 1.61.0 wrote
//! the fact into the invocation of every session instead (`DirectInvocationRequest.delivery`); such a member is still read, and one that
//! differs from the stored target means that nothing is said. This module turns the delivery into ONE short block of the harness's own
//! words, and the block comes before whatever the engine reads first:
//!
//! * the first prompt of a session (`direct/mod.rs`, the prompt plan): the user's text in the first session of a run, and the harness's
//!   continuation prompt ([`crate::direct::slice::first_prompt`]) in every later session;
//! * the first prompt of a fresh engine session inside a session (`direct/driver.rs`, `fresh_spec`), which starts without the earlier
//!   conversation.
//!
//! A follow-up run (`ham continue`), a resumed run (`ham resume`) and a blocked run started again are new runs with invocations of their
//! own, so their first prompt is the first case.
//!
//! The block is a fact about the run. It is no outcome label and it judges nothing: the engine still decides when the work is done. The
//! block does not depend on the DOX starter, so `DOX off` as the first line of the starter does not switch it off. When the run's work is
//! measured from the starter commit the harness made, one sentence more follows it ([`block_with`], issue 1095): the engine took that
//! commit for the start of the repository and checked what its run changed against it, so the starter's own files never showed up, and it
//! left them in although the user's rules forbade them. A delivery compares with the head the repository had, and the sentence says so.
//!
//! The block is on unless the user switches it off: `run.delivery_note = false` in the client's `config.toml` becomes `deliveryNote: false`
//! in the stored request, and [`for_run`] then returns no delivery, so nothing is written before the prompt and the first words the engine
//! reads are the ones it read before the block existed. What the block says is not the user's to change: the run's target sets it
//! (`--s3-only`, or a repository), and the run cannot deliver in another way than the block says. Without the block a zip run held back a
//! file its prompt asked for, which is why it is on by default. How the engine works stays in the user's rules.
//!
//! A prompt that begins with a slash follows the block like any other prompt. The default engine resolves no slash command in a
//! prompt it gets over ACP, so such a prompt is text to it wherever it stands; an engine that reads a leading slash as a command has a
//! guard that keeps a task a task (`engine::config::prompt_guard`), and with the block first the prompt no longer begins with the slash.
//!
//! The summary of the session records the block as it was written (`DirectSummary.deliveryNote`), so the run's records say what the
//! engine was told. A session that ended before its first prompt was written (the engine failed in `initialize`, `session/new` or the
//! model pin) records none: its engine read nothing.
//!
//! The sentences say what the delivery really does, and each side has a test against the one list of paths
//! ([`harness_protocol::direct::REPOSITORY_REFUSES`]): the bundle validator (`crates/delivery/tests/b847_delivery_word.rs`), the default
//! rules (`crates/ham-core/tests/b847_default_rules.rs`) and this module. For a pull request the validator refuses every kind of change to
//! such a file, a removal and a change of type included, so the block says "adds, changes or removes"; the rule of the default rules, which
//! is the user's file, says "adds or changes".
//!
//! Issue 1319: a pull-request run is told where to keep a change it holds back: under `.ham/held-back/` in the work tree, never outside it,
//! so that the end commit takes it into the saved copy, the branch and the zip, and the delivery lists it. A patch the engine left in its
//! session's own temporary folder was gone with the session. The sentence stands in [`pushed_sentence`], after its first sentence, and
//! names the setting that lets a pull request take workflow files. A run whose stored request holds `deliveryWorkflowFiles: true`
//! ([`takes_workflow_files`]) reads [`block_for`]: its pull request refuses no file under `.github/workflows/`, and a root `buildspec.yml`
//! stays refused.

use crate::direct::dox::{Made, short};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{
    DIRECT_AGENT_ID, DirectDelivery, DirectDeliveryKind, HELD_BACK_FOLDER, REPOSITORY_REFUSES,
    check_delivery, delivery_to_say,
};

/// The first words of the block: the harness names itself as the writer.
pub const HEADING: &str = "How this run delivers (written by the harness):";

/// Issue 1537: said before a sentence names the workflow folder, which an engine took for the place where files go.
const WHERE: &str = "Files go where the request or project wants them.";

/// The block for `delivery`. `None` for an unknown delivery, and for a member the protocol's own check refuses: such a value is never
/// written into a prompt.
pub fn block(delivery: Option<&DirectDelivery>) -> Option<String> {
    block_for(delivery, false)
}

/// Issue 1319: whether the delivery of the run whose stored request is `request` takes files under `.github/workflows/`: the request's
/// `deliveryWorkflowFiles`, which control-api writes from the user's `run.delivery_workflow_files` or the stage's
/// `HAMH_DELIVERY_WORKFLOW_FILES`, and which the delivery plan reads for the bundle validator. A zip takes such files whatever it says.
pub fn takes_workflow_files(request: &StartDirectRunRequest) -> bool {
    request.delivery_workflow_files == Some(true)
}

/// [`block`] for a pull request that takes workflow files when `workflow_files` is set (issue 1319, [`takes_workflow_files`]): the block
/// says that a file under `.github/workflows/` is not refused and a root `buildspec.yml` is. A zip run reads its own block.
pub fn block_for(delivery: Option<&DirectDelivery>, workflow_files: bool) -> Option<String> {
    let d = delivery.filter(|d| check_delivery(d))?;
    let [workflows, buildspec] = REPOSITORY_REFUSES;
    match (d.kind, d.repo.as_deref()) {
        (DirectDeliveryKind::Zip, _) => Some(format!(
            "{HEADING} this run delivers only a zip. {WHERE} One under `{workflows}` or a root `{buildspec}` is not refused; name each you add \
             in your last message."
        )),
        (DirectDeliveryKind::PullRequest, Some(repo)) if workflow_files => Some(format!(
            "{HEADING} this run delivers a pull request to {repo}. {WHERE} One under `{workflows}` is not refused; name \
             each you add in your last message. It refuses a run that adds, changes or removes a root `{buildspec}`: the run ends blocked."
        )),
        (DirectDeliveryKind::PullRequest, Some(repo)) => Some(format!(
            "{HEADING} this run delivers a pull request to {repo}. Such a delivery refuses a run that adds, changes or removes a file \
             under `{workflows}` or a root `{buildspec}`: the run ends blocked and delivers nothing. Hold such a change back and name \
             the file in your last message."
        )),
        (DirectDeliveryKind::PullRequest, None) => None,
    }
}

/// What the engine of this run is told about the delivery, or `None` for nothing: the delivery of the stored request's target,
/// unless the request switched the block off (`deliveryNote: false`) or the invocation carries a member that differs from that target
/// ([`delivery_to_say`]).
pub fn for_run(
    invocation: Option<&DirectDelivery>,
    request: &StartDirectRunRequest,
) -> Option<DirectDelivery> {
    delivery_to_say(invocation, &request.target, request.delivery_note)
}

/// `prompt` with the block before it and one empty line between the two; `prompt` as it is when there is no block.
pub fn with_block(delivery: Option<&DirectDelivery>, prompt: &str) -> String {
    with_block_and(delivery, None, prompt)
}

/// Issue 1095: the sentence on the starter commit `made` that [`block_with`] puts after the block. It names the commit, the head the
/// repository had and the files the commit wrote, says that the delivery compares with that head and how to put the files back when the
/// request or the user's rules forbid them, and keeps the commit as the goal card's Base commit, as the delivery skill of the pack says.
/// `None` when a commit id is not twelve or more hexadecimal characters, or when a file is missing or holds a backquote or a control
/// character: nothing unchecked is written into a prompt.
pub fn starter_sentence(made: &Made) -> Option<String> {
    let hex = |s: &str| s.len() >= 12 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let plain = |f: &String| !f.is_empty() && !f.contains('`') && !f.chars().any(char::is_control);
    if !hex(&made.commit)
        || !hex(&made.origin)
        || made.files.is_empty()
        || !made.files.iter().all(plain)
    {
        return None;
    }
    let (commit, origin) = (short(&made.commit), short(&made.origin));
    let files = made
        .files
        .iter()
        .map(|f| format!("`{f}`"))
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "Before this prompt the harness committed the DOX starter `{commit}` ({files}) on the repository's head `{origin}`. The delivery \
         compares with `{origin}` (`git diff {origin}`): if the request or your rules forbid these files, take them out or reset them to \
         `{origin}` and commit. Your goal card's Base commit stays `{commit}`."
    ))
}

/// Issues 1120 and 1121: the run a delivery to a repository pushes for, and the run it follows when it is a follow-up (`ham continue`,
/// the stored request's `continueFrom`), for the sentence [`pushed_sentence`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pushed {
    /// This run's id: the delivery pushes the head to `harness/<run>`.
    pub run: String,
    /// The run this one follows, whose pull request the delivery continues.
    pub follows: Option<String>,
    /// Issue 1319: the run's pull request takes files under `.github/workflows/` ([`takes_workflow_files`] of the stored request): the block
    /// says so in its own words ([`block_for`]). It rides here because the run's `Pushed` reaches both places a session starts.
    pub workflow_files: bool,
}

/// A run id as a prompt may name it: 26 ASCII letters and digits.
fn run_id_ok(id: &str) -> bool {
    id.len() == 26 && id.bytes().all(|b| b.is_ascii_alphanumeric())
}

impl Pushed {
    /// `None` when `run` is not a run id; a `follows` that is not one is left out: nothing unchecked is written into a prompt.
    pub fn of(run: &str, follows: Option<&str>) -> Option<Pushed> {
        run_id_ok(run).then(|| Pushed {
            run: run.to_string(),
            follows: follows.filter(|f| run_id_ok(f)).map(str::to_string),
            workflow_files: false,
        })
    }

    /// This `Pushed` with the run's pull request taking workflow files when `on` is set (issue 1319, [`takes_workflow_files`]).
    pub fn with_workflow_files(self, on: bool) -> Pushed {
        Pushed {
            workflow_files: on,
            ..self
        }
    }
}

/// Issues 1120 and 1121: what the delivery to a repository does after the session. It commits what the tree still holds, pushes the head
/// to `harness/<run>` (`crates/delivery/src/checks.rs`, `harness_ref`) and opens the pull request; the checkout's own branch,
/// `harness/<run>/direct` (`crate::workspace`), exists only in the session. For a follow-up it says where the pull request points as the
/// delivery decides it (`crates/delivery/src/follow_up.rs`, `decide`): the destination of the earlier run's pull request once that one is
/// merged or its branch is gone, and also while that branch still points at the commit that run delivered (issue 1403), when the earlier
/// pull request, if open, is closed after the new one links to it; and none when that branch moved. The fallback of a destination that is
/// gone (the earlier run's branch, the earlier pull request left open) is too rare for the length of the note and is not named. The
/// delivery is the harness's step, no NOT DONE item of the engine's. `None` for a zip delivery: it pushes no branch.
pub fn pushed_sentence(delivery: &DirectDelivery, pushed: &Pushed) -> Option<String> {
    if delivery.kind != DirectDeliveryKind::PullRequest {
        return None;
    }
    let run = &pushed.run;
    let mut s = format!(
        "After the session, when the delivery accepts the run, the harness commits what the tree still holds, pushes the head to branch \
         `harness/{run}` and opens the pull request itself; `harness/{run}/{DIRECT_AGENT_ID}` is only this checkout's name, and that \
         delivery is the harness's step, no NOT DONE item."
    );
    // Issue 1319: where a change held back from the delivery is kept, so that the end commit takes it and nothing is lost with the session.
    s.push_str(&format!(
        " Only a change you hold back goes under `{HELD_BACK_FOLDER}` (own path or a patch), never outside the work tree, so the branch and \
         zip hold it; `run.delivery_workflow_files` or `HAMH_DELIVERY_WORKFLOW_FILES` lets a pull request take workflow files."
    ));
    if let Some(old) = &pushed.follows {
        s.push_str(&format!(
            " As a follow-up of run {old}, the pull request goes into the destination of run {old}'s pull request when that one is merged \
             or its branch is gone, and also while `harness/{old}` still points at the commit run {old} delivered, when that run's open \
             pull request is closed after the new one links to it; a moved branch opens none."
        ));
    }
    Some(s)
}

/// The block, with the sentence on the starter commit after it when `made` names one ([`starter_sentence`]), one line in all. `None` when
/// there is no block: a run that switched the block off reads nothing before its prompt, the sentence on the starter included.
pub fn block_with(delivery: Option<&DirectDelivery>, made: Option<&Made>) -> Option<String> {
    block_all(delivery, made, None)
}

/// [`block_with`], and after it the sentence on what the delivery does after the session when `pushed` names the run
/// ([`pushed_sentence`], issues 1120 and 1121), one line in all. `None` when there is no block.
pub fn block_all(
    delivery: Option<&DirectDelivery>,
    made: Option<&Made>,
    pushed: Option<&Pushed>,
) -> Option<String> {
    block_all_for(
        delivery,
        made,
        pushed,
        pushed.is_some_and(|p| p.workflow_files),
    )
}

/// [`block_all`] with the block of a pull request that takes workflow files when `workflow_files` is set ([`block_for`], issue 1319).
pub fn block_all_for(
    delivery: Option<&DirectDelivery>,
    made: Option<&Made>,
    pushed: Option<&Pushed>,
    workflow_files: bool,
) -> Option<String> {
    let mut parts = vec![block_for(delivery, workflow_files)?];
    parts.extend(made.and_then(starter_sentence));
    parts.extend(
        delivery
            .zip(pushed)
            .and_then(|(d, p)| pushed_sentence(d, p)),
    );
    Some(parts.join(" "))
}

/// `prompt` with [`block_with`] before it and one empty line between the two; `prompt` as it is when there is no block.
pub fn with_block_and(
    delivery: Option<&DirectDelivery>,
    made: Option<&Made>,
    prompt: &str,
) -> String {
    with_block_all(delivery, made, None, prompt)
}

/// `prompt` with [`block_all`] before it and one empty line between the two; `prompt` as it is when there is no block.
pub fn with_block_all(
    delivery: Option<&DirectDelivery>,
    made: Option<&Made>,
    pushed: Option<&Pushed>,
    prompt: &str,
) -> String {
    with_block_all_for(
        delivery,
        made,
        pushed,
        pushed.is_some_and(|p| p.workflow_files),
        prompt,
    )
}

/// [`with_block_all`] with [`block_all_for`] (issue 1319).
pub fn with_block_all_for(
    delivery: Option<&DirectDelivery>,
    made: Option<&Made>,
    pushed: Option<&Pushed>,
    workflow_files: bool,
    prompt: &str,
) -> String {
    match block_all_for(delivery, made, pushed, workflow_files) {
        Some(b) => format!("{b}\n\n{prompt}"),
        None => prompt.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use harness_protocol::common::ENGINE_DISPLAY_NAMES;
    use harness_protocol::direct::{BANNED_CLAIM_WORDS, DirectOutcome};

    const REPO: &str = "cc:hamh-e2e-python-calc";

    fn zip() -> String {
        block(Some(&DirectDelivery::zip())).unwrap_or_default()
    }

    fn pull_request() -> String {
        block(Some(&DirectDelivery::pull_request(REPO))).unwrap_or_default()
    }

    #[test]
    fn b847_a_zip_only_run_is_told_that_a_zip_takes_the_two_paths_and_to_name_each_file() {
        let b = zip();
        assert!(b.starts_with(HEADING), "{b}");
        assert!(b.contains("this run delivers only a zip"), "{b}");
        for path in REPOSITORY_REFUSES {
            assert!(b.contains(&format!("`{path}`")), "{path} in: {b}");
        }
        assert!(b.contains("is not refused;"), "{b}");
        assert!(b.contains("name each you add in your last message"), "{b}");
        assert!(
            !b.contains("pull request") && !b.contains("blocked"),
            "a zip run reads nothing about the other kind: {b}"
        );
    }

    #[test]
    fn b847_a_pull_request_run_is_told_the_repository_what_the_delivery_refuses_and_to_hold_the_change_back()
     {
        let b = pull_request();
        assert!(b.starts_with(HEADING), "{b}");
        assert!(
            b.contains(&format!("this run delivers a pull request to {REPO}.")),
            "{b}"
        );
        for path in REPOSITORY_REFUSES {
            assert!(b.contains(&format!("`{path}`")), "{path} in: {b}");
        }
        // The validator refuses every kind of change to such a file (A, M, D, T: `crates/delivery/tests/b847_delivery_word.rs`), so the
        // block names a removal too.
        assert!(
            b.contains("refuses a run that adds, changes or removes a file under"),
            "{b}"
        );
        assert!(
            b.contains("the run ends blocked and delivers nothing"),
            "{b}"
        );
        assert!(
            b.contains("Hold such a change back and name the file in your last message"),
            "{b}"
        );
        assert!(!b.contains("only a zip"), "{b}");
    }

    #[test]
    fn b847_an_unknown_delivery_adds_nothing() {
        assert_eq!(block(None), None);
        assert_eq!(with_block(None, "the task"), "the task");
    }

    #[test]
    fn b847_a_member_the_protocol_check_refuses_is_never_written_into_a_prompt() {
        let no_repo = DirectDelivery {
            kind: DirectDeliveryKind::PullRequest,
            repo: None,
        };
        let two_lines = DirectDelivery::pull_request("cc:demo\nand a second line");
        let zip_with_repo = DirectDelivery {
            kind: DirectDeliveryKind::Zip,
            repo: Some(REPO.to_string()),
        };
        for bad in [no_repo, two_lines, zip_with_repo] {
            assert_eq!(block(Some(&bad)), None, "{bad:?}");
            assert_eq!(with_block(Some(&bad), "the task"), "the task", "{bad:?}");
        }
    }

    #[test]
    fn b847_the_block_comes_first_and_the_prompt_follows_byte_for_byte() {
        let task = "Add a workflow file.\n\n  Keep it small.\n";
        for d in [DirectDelivery::zip(), DirectDelivery::pull_request(REPO)] {
            let b = block(Some(&d)).unwrap_or_default();
            assert_eq!(with_block(Some(&d), task), format!("{b}\n\n{task}"));
        }
    }

    /// One short block: a single paragraph on one line, so it cannot be taken for a part of the task below it.
    #[test]
    fn b847_the_block_is_one_short_paragraph() {
        for b in [zip(), pull_request()] {
            assert!(!b.contains('\n'), "{b}");
            assert!(
                b.chars().count() <= 400,
                "{} characters: {b}",
                b.chars().count()
            );
        }
    }

    /// Root invariant 1: the block is a fact about the run. It holds no outcome label, no word that claims the harness checked the work,
    /// and it names no engine.
    #[test]
    fn b847_the_block_is_no_outcome_label_and_claims_nothing_about_the_work() {
        for b in [zip(), pull_request()] {
            let lower = b.to_lowercase();
            for word in BANNED_CLAIM_WORDS {
                assert!(!lower.contains(word), "{word} in: {b}");
            }
            for outcome in DirectOutcome::ALL {
                // The sentence of every engine the harness names: the block names no engine and holds no engine's sentence.
                for (_, shown) in ENGINE_DISPLAY_NAMES {
                    let sentence = outcome.label_text_named(shown);
                    assert!(!b.contains(&sentence), "{outcome:?} of {shown} in: {b}");
                }
                assert!(!b.contains(outcome.as_str()), "{outcome:?} in: {b}");
            }
            for word in ["reported done", "complete"] {
                assert!(!lower.contains(word), "{word} in: {b}");
            }
        }
    }

    // Issue 1095: the sentence on the DOX starter commit.

    fn made(files: &[&str]) -> Made {
        Made {
            commit: "3333333333333333333333333333333333333333".to_string(),
            origin: "2222222222222222222222222222222222222222".to_string(),
            files: files.iter().map(|f| (*f).to_string()).collect(),
        }
    }

    #[test]
    fn i1095_the_block_names_the_starter_commit_the_head_and_the_files_after_its_own_sentences() {
        let m = made(&["AGENTS.md", "THIRD-PARTY-NOTICES.md"]);
        for d in [DirectDelivery::zip(), DirectDelivery::pull_request(REPO)] {
            let alone = block(Some(&d)).unwrap_or_default();
            let b = block_with(Some(&d), Some(&m)).unwrap_or_default();
            assert!(b.starts_with(&format!("{alone} ")), "{b}");
            assert!(!b.contains('\n'), "one line: {b}");
            for want in [
                "the harness committed the DOX starter `333333333333`",
                "(`AGENTS.md`, `THIRD-PARTY-NOTICES.md`) on the repository's head `222222222222`",
                "The delivery compares with `222222222222` (`git diff 222222222222`)",
                "take them out or reset them to `222222222222` and commit",
                "Base commit stays `333333333333`",
            ] {
                assert!(b.contains(want), "{want} in: {b}");
            }
            assert_eq!(
                with_block_and(Some(&d), Some(&m), "task"),
                format!("{b}\n\ntask")
            );
        }
    }

    #[test]
    fn i1095_without_a_starter_commit_the_block_is_alone_and_without_a_block_nothing_is_said() {
        let m = made(&["AGENTS.md"]);
        for d in [DirectDelivery::zip(), DirectDelivery::pull_request(REPO)] {
            assert_eq!(block_with(Some(&d), None), block(Some(&d)));
            assert_eq!(
                with_block_and(Some(&d), None, "task"),
                with_block(Some(&d), "task")
            );
        }
        assert_eq!(
            block_with(None, Some(&m)),
            None,
            "a run that switched the block off reads nothing"
        );
        assert_eq!(with_block_and(None, Some(&m), "task"), "task");
    }

    #[test]
    fn i1095_an_unchecked_commit_id_or_file_name_adds_nothing() {
        let d = DirectDelivery::zip();
        let alone = block(Some(&d));
        let mut short_id = made(&["AGENTS.md"]);
        short_id.commit = "33333".into();
        let mut not_hex = made(&["AGENTS.md"]);
        not_hex.origin = "zzzzzzzzzzzzzzzzzzzz".into();
        for m in [
            short_id,
            not_hex,
            made(&[]),
            made(&["a`b"]),
            made(&["a\nb"]),
            made(&[""]),
        ] {
            assert_eq!(block_with(Some(&d), Some(&m)), alone, "{m:?}");
        }
    }

    #[test]
    fn i1095_the_longest_block_with_the_starter_sentence_is_one_line_the_summary_keeps() {
        // The longest repository the protocol check takes, of either kind of name, with both starter files.
        let longest = ["cc:", "gl:g/"]
            .iter()
            .flat_map(|p| {
                (1..=harness_protocol::direct::MAX_DELIVERY_REPO_BYTES)
                    .map(move |n| format!("{p}{}", "r".repeat(n.saturating_sub(p.len()))))
            })
            .filter(|r| check_delivery(&DirectDelivery::pull_request(r)))
            .max_by_key(String::len)
            .unwrap_or_default();
        assert!(
            !longest.is_empty(),
            "the protocol check takes some repository"
        );
        let b = block_with(
            Some(&DirectDelivery::pull_request(&longest)),
            Some(&made(&["AGENTS.md", "THIRD-PARTY-NOTICES.md"])),
        )
        .unwrap_or_default();
        println!(
            "I1095 TRIGGER PRESENT: the longest repository has {} bytes and the block {} characters",
            longest.len(),
            b.chars().count()
        );
        assert!(
            harness_protocol::direct::delivery_note_ok(&b),
            "{} characters: {b}",
            b.chars().count()
        );
    }

    #[test]
    fn i1095_the_starter_sentence_is_no_outcome_label_and_claims_nothing_about_the_work() {
        let s =
            starter_sentence(&made(&["AGENTS.md", "THIRD-PARTY-NOTICES.md"])).unwrap_or_default();
        assert!(!s.is_empty());
        let lower = s.to_lowercase();
        for word in BANNED_CLAIM_WORDS {
            assert!(!lower.contains(word), "{word} in: {s}");
        }
        for (_, shown) in ENGINE_DISPLAY_NAMES {
            assert!(!s.contains(shown), "{shown} in: {s}");
        }
        for word in ["reported done", "complete"] {
            assert!(!lower.contains(word), "{word} in: {s}");
        }
    }
    // ---- issues 1120 and 1121: what the delivery does after the session ------------------------------------------------------------

    const RUN: &str = "01K6A0000000000000000000S7";
    const EARLIER: &str = "01K6A0000000000000000000R1";

    fn first_run() -> Pushed {
        Pushed::of(RUN, None).unwrap()
    }

    fn follow_up() -> Pushed {
        Pushed::of(RUN, Some(EARLIER)).unwrap()
    }

    #[test]
    fn i1121_a_repository_run_is_told_the_branch_the_delivery_pushes_and_that_its_checkout_branch_is_the_sessions()
     {
        let s =
            pushed_sentence(&DirectDelivery::pull_request(REPO), &first_run()).unwrap_or_default();
        println!(
            "I1121 TRIGGER PRESENT: the checkout's branch is harness/<run>/direct and the delivery pushes harness/<run>: {s}"
        );
        assert!(
            s.contains(&format!("pushes the head to branch `harness/{RUN}`")),
            "{s}"
        );
        assert!(
            s.contains(&format!(
                "`harness/{RUN}/direct` is only this checkout's name"
            )),
            "{s}"
        );
        assert!(s.contains("opens the pull request itself"), "{s}");
        assert!(s.contains("commits what the tree still holds"), "{s}");
        assert!(
            !s.contains(EARLIER) && !s.contains("follow-up"),
            "a first run reads nothing of a follow-up: {s}"
        );
    }

    #[test]
    fn i1120_the_delivery_of_the_harness_is_no_not_done_item() {
        let s =
            pushed_sentence(&DirectDelivery::pull_request(REPO), &first_run()).unwrap_or_default();
        assert!(
            s.contains("that delivery is the harness's step, no NOT DONE item"),
            "{s}"
        );
    }

    #[test]
    fn i1120_a_follow_up_is_told_where_its_pull_request_points_in_each_case_the_delivery_decides() {
        let s =
            pushed_sentence(&DirectDelivery::pull_request(REPO), &follow_up()).unwrap_or_default();
        println!("I1120 TRIGGER PRESENT: a follow-up of run {EARLIER} on a repository: {s}");
        assert!(
            s.contains(&format!("As a follow-up of run {EARLIER},")),
            "{s}"
        );
        // The three cases of the delivery's decision (crates/delivery/src/follow_up.rs, `decide`).
        assert!(
            s.contains(&format!("into the destination of run {EARLIER}'s pull request when that one is merged or its branch is gone")),
            "merged work and a gone branch: {s}"
        );
        assert!(
            s.contains(&format!(
                "and also while `harness/{EARLIER}` still points at the commit run {EARLIER} delivered"
            )),
            "the earlier branch that still holds the delivered commit: {s}"
        );
        assert!(
            s.contains("a moved branch opens none"),
            "a moved branch: {s}"
        );
        assert!(s.starts_with(
            &pushed_sentence(&DirectDelivery::pull_request(REPO), &first_run()).unwrap_or_default()
        ));
    }

    #[test]
    fn d1403fix_a_follow_up_is_told_its_pull_request_replaces_the_earlier_one() {
        // Review of issue 1403, finding 3: the pull request goes into the destination of the earlier run's pull request while the earlier
        // branch holds the delivered commit too, and the earlier pull request is then closed after the link (the bound of the note,
        // `delivery_note_ok`, leaves no room to name the rare fallback of a destination that is gone).
        let s =
            pushed_sentence(&DirectDelivery::pull_request(REPO), &follow_up()).unwrap_or_default();
        println!("D1403FIX TRIGGER PRESENT: a follow-up of run {EARLIER}: {s}");
        assert!(!s.contains("while that branch still points"), "{s}");
        assert!(
            s.contains(&format!(
                "and also while `harness/{EARLIER}` still points at the commit run {EARLIER} delivered, when that run's open pull request is closed after the new one links to it;"
            )),
            "{s}"
        );
    }

    #[test]
    fn i1120_a_zip_run_reads_nothing_of_a_push() {
        assert_eq!(pushed_sentence(&DirectDelivery::zip(), &follow_up()), None);
        let z = DirectDelivery::zip();
        assert_eq!(
            block_all(Some(&z), None, Some(&follow_up())),
            block(Some(&z))
        );
    }

    #[test]
    fn i1120_the_sentence_comes_after_the_block_and_the_starter_sentence_and_nothing_is_said_without_a_block()
     {
        let d = DirectDelivery::pull_request(REPO);
        let m = made(&["AGENTS.md"]);
        let all = block_all(Some(&d), Some(&m), Some(&follow_up())).unwrap_or_default();
        let expected = format!(
            "{} {}",
            block_with(Some(&d), Some(&m)).unwrap_or_default(),
            pushed_sentence(&d, &follow_up()).unwrap_or_default()
        );
        assert_eq!(all, expected);
        assert_eq!(block_all(Some(&d), None, None), block(Some(&d)));
        assert_eq!(block_all(None, Some(&m), Some(&follow_up())), None);
        assert_eq!(
            with_block_all(Some(&d), None, Some(&first_run()), "task"),
            format!(
                "{}\n\ntask",
                block_all(Some(&d), None, Some(&first_run())).unwrap_or_default()
            )
        );
    }

    #[test]
    fn i1120_an_unchecked_run_id_adds_nothing() {
        assert_eq!(Pushed::of("not-a-run", None), None);
        assert_eq!(Pushed::of("01K6A0000000000000000000S", None), None);
        assert_eq!(Pushed::of("01K6A000000000000000000`S7", None), None);
        // A follow-up member that is not a run id is left out; the run's own sentence stays.
        assert_eq!(Pushed::of(RUN, Some("bad id")), Some(first_run()));
    }

    #[test]
    fn i1120_the_longest_note_with_the_sentence_is_one_line_the_summary_keeps() {
        // The longest repository the protocol check takes, of either kind of name, with both starter files and a follow-up.
        let longest = ["cc:", "gl:g/"]
            .iter()
            .flat_map(|p| {
                (1..=harness_protocol::direct::MAX_DELIVERY_REPO_BYTES)
                    .map(move |n| format!("{p}{}", "r".repeat(n.saturating_sub(p.len()))))
            })
            .filter(|r| check_delivery(&DirectDelivery::pull_request(r)))
            .max_by_key(String::len)
            .unwrap_or_default();
        let b = block_all(
            Some(&DirectDelivery::pull_request(&longest)),
            Some(&made(&["AGENTS.md", "THIRD-PARTY-NOTICES.md"])),
            Some(&follow_up()),
        )
        .unwrap_or_default();
        println!(
            "I1120 TRIGGER PRESENT: the longest repository has {} bytes and the note {} characters",
            longest.len(),
            b.chars().count()
        );
        assert!(!b.contains('\n'), "{b}");
        assert!(
            harness_protocol::direct::delivery_note_ok(&b),
            "{} characters: {b}",
            b.chars().count()
        );
    }

    #[test]
    fn i1120_the_sentence_is_no_outcome_label_and_claims_nothing_about_the_work() {
        let s =
            pushed_sentence(&DirectDelivery::pull_request(REPO), &follow_up()).unwrap_or_default();
        let lower = s.to_lowercase();
        for word in BANNED_CLAIM_WORDS {
            assert!(!lower.contains(word), "{word} in: {s}");
        }
        for outcome in DirectOutcome::ALL {
            for (_, shown) in ENGINE_DISPLAY_NAMES {
                let sentence = outcome.label_text_named(shown);
                assert!(!s.contains(&sentence), "{outcome:?} of {shown} in: {s}");
            }
            assert!(!s.contains(outcome.as_str()), "{outcome:?} in: {s}");
        }
        for (_, shown) in ENGINE_DISPLAY_NAMES {
            assert!(!s.contains(shown), "{shown} in: {s}");
        }
        for word in ["reported done", "complete"] {
            assert!(!lower.contains(word), "{word} in: {s}");
        }
    }
}
