//! Issue 1319: what the worker tells the engine of a pull-request run about the changes the delivery refuses. A run that held a workflow
//! file back kept it in its session's own temporary folder, outside the work tree: the delivered branch, the zip and the saved copy held
//! none of it, and nobody could read it after the session. The words now say where a held-back change is kept (`.ham/held-back/`, inside
//! the work tree, which the end commit, the saved copy, the branch and the zip take), and they name the setting that lets the pull request
//! take workflow files (`run.delivery_workflow_files`, or the stage's `HAMH_DELIVERY_WORKFLOW_FILES`). A run whose stored request holds
//! `deliveryWorkflowFiles: true` reads that a file under `.github/workflows/` is not refused and that the root `buildspec.yml` stays
//! refused. A zip run reads its words as before.
#![allow(clippy::unwrap_used)]

use agentd::direct::delivery_word::{
    Pushed, block, block_all, block_all_for, block_for, for_run, takes_workflow_files,
};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{
    DirectDelivery, MAX_DELIVERY_REPO_BYTES, REPOSITORY_REFUSES, check_delivery, delivery_note_ok,
};
use serde_json::json;

const REPO: &str = "cc:hamh-e2e-hamh";
const RUN: &str = "01K6A0000000000000000000S7";
const EARLIER: &str = "01K6A0000000000000000000R1";

fn stored_in(repo: &str, extra: serde_json::Value) -> StartDirectRunRequest {
    let mut v = json!({"prompt": "Add a pinned CodeQL workflow.", "target": {"mode": "repo", "repo": repo}, "model": "global.anthropic.claude-sonnet-5-5"});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v).unwrap()
}

fn stored(extra: serde_json::Value) -> StartDirectRunRequest {
    stored_in(REPO, extra)
}

/// What the engine of the run whose stored request is `r` reads first: the block and the sentences after it, as the worker writes them
/// (`direct/mod.rs`: `for_run`, then `block_all_for` with the run's `Pushed` and `takes_workflow_files`).
fn words(r: &StartDirectRunRequest) -> String {
    block_all_for(
        for_run(None, r).as_ref(),
        None,
        Pushed::of(RUN, None).as_ref(),
        takes_workflow_files(r),
    )
    .unwrap()
}

#[test]
fn i1319_the_pull_request_words_say_to_keep_a_held_back_change_under_ham_held_back_and_name_the_setting()
 {
    let b = words(&stored(json!({})));
    println!("I1319 TRIGGER PRESENT: the words of a pull-request run: {b}");
    assert!(
        b.contains("`.ham/held-back/`"),
        "the words say where a held-back change is kept: {b}"
    );
    assert!(
        b.contains("never outside the work tree"),
        "the words say not to keep it outside the work tree: {b}"
    );
    assert!(
        b.contains("`run.delivery_workflow_files`"),
        "the words name the client setting: {b}"
    );
    assert!(
        b.contains("`HAMH_DELIVERY_WORKFLOW_FILES`"),
        "the words name the stage setting: {b}"
    );
    // The words of the release before stay: the refusal and the paths.
    for path in REPOSITORY_REFUSES {
        assert!(b.contains(&format!("`{path}`")), "{path} in: {b}");
    }
    assert!(
        b.contains("the run ends blocked and delivers nothing"),
        "{b}"
    );
    assert!(!b.contains('\n'), "one line: {b}");
    assert!(
        delivery_note_ok(&b),
        "{} characters: {b}",
        b.chars().count()
    );
}

#[test]
fn i1319_a_run_with_workflow_files_on_reads_that_the_pull_request_takes_them_and_not_the_buildspec()
{
    let b = words(&stored(json!({"deliveryWorkflowFiles": true})));
    assert!(
        b.contains(
            "One under `.github/workflows/` is not refused; name each you add in your last message."
        ),
        "{b}"
    );
    assert!(
        b.contains("refuses a run that adds, changes or removes a root `buildspec.yml`"),
        "the build specification stays refused: {b}"
    );
    assert!(b.contains("`.ham/held-back/`"), "{b}");
    assert!(
        !b.contains(
            "refuses a run that adds, changes or removes a file under `.github/workflows/`"
        ),
        "{b}"
    );
    assert!(delivery_note_ok(&b), "{b}");
    // The block alone stays one short paragraph.
    let on = stored(json!({"deliveryWorkflowFiles": true}));
    let alone = block_for(for_run(None, &on).as_ref(), takes_workflow_files(&on)).unwrap();
    assert!(alone.chars().count() <= 400, "{alone}");
}

#[test]
fn i1319_a_zip_run_reads_the_words_it_read_before() {
    let z = block_all(
        Some(&DirectDelivery::zip()),
        None,
        Pushed::of(RUN, None).as_ref(),
    )
    .unwrap();
    assert_eq!(z, block(Some(&DirectDelivery::zip())).unwrap());
    assert!(!z.contains("held-back"), "{z}");
    assert!(!z.contains("delivery_workflow_files"), "{z}");
}

/// The longest repository the protocol check takes, of either kind of name, for a follow-up: with the new sentence the note stays one
/// line the summary keeps, with the setting off and on.
#[test]
fn i1319_the_longest_note_with_the_held_back_sentence_is_one_line_the_summary_keeps() {
    let longest = ["cc:", "gl:g/"]
        .iter()
        .flat_map(|p| {
            (1..=MAX_DELIVERY_REPO_BYTES)
                .map(move |n| format!("{p}{}", "r".repeat(n.saturating_sub(p.len()))))
        })
        .filter(|r| check_delivery(&DirectDelivery::pull_request(r)))
        .max_by_key(String::len)
        .unwrap();
    let starter = agentd::direct::dox::Made {
        commit: "3333333333333333333333333333333333333333".to_string(),
        origin: "2222222222222222222222222222222222222222".to_string(),
        files: vec!["AGENTS.md".into(), "THIRD-PARTY-NOTICES.md".into()],
    };
    for extra in [json!({}), json!({"deliveryWorkflowFiles": true})] {
        let r = stored_in(&longest, extra.clone());
        let b = block_all_for(
            for_run(None, &r).as_ref(),
            Some(&starter),
            Pushed::of(RUN, Some(EARLIER)).as_ref(),
            takes_workflow_files(&r),
        )
        .unwrap();
        println!(
            "I1319 the longest note ({extra}) has {} characters",
            b.chars().count()
        );
        assert!(b.contains("`.ham/held-back/`"), "{b}");
        assert!(!b.contains('\n'), "{b}");
        assert!(delivery_note_ok(&b), "{} characters", b.chars().count());
    }
}

/// Issue 1537: "A zip takes files under `.github/workflows/`" was read as the place where files go: a run asked for `m.txt` wrote
/// `.github/workflows/m.txt`. The words say first where files go, and no sentence says that a delivery takes files somewhere.
#[test]
fn i1537_the_words_say_first_that_files_go_where_the_request_wants_them() {
    let zip = block(Some(&DirectDelivery::zip())).unwrap();
    let pull = words(&stored(json!({"deliveryWorkflowFiles": true})));
    for (b, first) in [
        (&zip, "this run delivers only a zip. "),
        (
            &pull,
            "this run delivers a pull request to cc:hamh-e2e-hamh. ",
        ),
    ] {
        let rest = b.split_once(first).unwrap().1;
        assert!(
            rest.starts_with("Files go where the request or project wants them. "),
            "{b}"
        );
        assert!(!b.contains("takes files"), "{b}");
        // "None under X or a root Y is held back" also reads as "a root Y is held back": the words say what is not refused.
        assert!(!b.contains("None under"), "{b}");
    }
    assert!(
        zip.ends_with(
            "One under `.github/workflows/` or a root `buildspec.yml` is not refused; name each you add in your last message."
        ),
        "{zip}"
    );
    assert!(
        zip.chars().count() < 244,
        "shorter than the 244 of before: {} characters",
        zip.chars().count()
    );
    // The folder of a change held back is for such a change alone.
    let held = words(&stored(json!({})));
    assert!(
        held.contains("Only a change you hold back goes under `.ham/held-back/`"),
        "{held}"
    );
}
