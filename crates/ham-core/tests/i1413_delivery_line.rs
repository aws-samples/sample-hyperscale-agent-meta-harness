//! Issue 1413: the one line `ham watch` and `ham runs` show for a run whose repository delivery failed (`deliveryProblem`, protocol 1.90.0):
//! `Delivered as a zip; the pull request was not opened: <reason>.`, and for the step `pull-request` also `The branch <branch> was
//! pushed.` The reason is cleaned like every API string; a reason that ends with a period gets no second one. The `delivery.ready` event
//! fills `RunView.delivery_problem`, and the card of `ham watch` shows the line after the `PR` row. A run without the member shows nothing
//! new.

#![allow(clippy::unwrap_used)]

use ham_core::delivery_problem::line;
use ham_core::render::{FinalCard, final_card};
use ham_core::state::RunState;
use harness_protocol::delivery_problem::{DeliveryProblem, DeliveryStep};
use harness_protocol::envelope::{Authority, Envelope, EventType, Payload};
use serde_json::{Value, json};

const RUN: &str = "01K6A0000000000000000014Q3";

fn p(step: DeliveryStep, reason: &str, branch: Option<&str>) -> DeliveryProblem {
    DeliveryProblem {
        step,
        reason: reason.into(),
        pushed_branch: branch.map(str::to_string),
    }
}

#[test]
fn i1413_the_line_of_each_step() {
    let branch = format!("harness/{RUN}");
    assert_eq!(
        line(&p(
            DeliveryStep::PullRequest,
            "unavailable: CodeCommit CreatePullRequest: ThrottlingException",
            Some(&branch)
        )),
        format!(
            "Delivered as a zip; the pull request was not opened: unavailable: CodeCommit CreatePullRequest: ThrottlingException. The branch harness/{RUN} was pushed."
        )
    );
    assert_eq!(
        line(&p(
            DeliveryStep::Push,
            "unavailable: git push: HTTP 429",
            None
        )),
        "Delivered as a zip; the pull request was not opened: unavailable: git push: HTTP 429."
    );
    // A step a later server names reads with its reason only, even beside a branch.
    assert_eq!(
        line(&p(DeliveryStep::Other, "merge refused", Some(&branch))),
        "Delivered as a zip; the pull request was not opened: merge refused."
    );
}

#[test]
fn i1413_a_reason_that_ends_with_a_period_gets_no_second_one_and_escapes_are_removed() {
    assert_eq!(
        line(&p(
            DeliveryStep::Push,
            "refused: the repository is full.",
            None
        )),
        "Delivered as a zip; the pull request was not opened: refused: the repository is full."
    );
    let shown = line(&p(
        DeliveryStep::Push,
        "unavailable: \u{1b}[31mred\u{1b}[0m\nnext",
        None,
    ));
    assert!(
        !shown.contains('\u{1b}') && !shown.contains('\n'),
        "{shown:?}"
    );
    assert!(
        shown.starts_with("Delivered as a zip; the pull request was not opened: unavailable: "),
        "{shown}"
    );
    // A pull-request problem without a branch, or with a branch that holds an escape, names no branch it cannot show plainly.
    let none = line(&p(DeliveryStep::PullRequest, "x", None));
    assert_eq!(
        none,
        "Delivered as a zip; the pull request was not opened: x."
    );
    let odd = line(&p(
        DeliveryStep::PullRequest,
        "x",
        Some("harness/\u{1b}]0;t\u{7}"),
    ));
    assert!(!odd.contains('\u{1b}'), "{odd:?}");
}

fn ev(n: u8, t: EventType, v: Value) -> Envelope {
    Envelope {
        schema_version: 1,
        event_id: format!("01J9ZZZZZZ00000000000000{n:02}"),
        run_id: RUN.into(),
        task_id: None,
        agent_id: None,
        seq: u64::from(n),
        ts: "2026-12-16T13:35:00Z".into(),
        event_type: t,
        authority: Authority::Harness,
        payload: Payload::Inline { value: v },
    }
}

fn delivered(problem: Option<Value>) -> RunState {
    let mut s = RunState::new(RUN);
    s.apply(ev(1, EventType::RunCreated, json!({})));
    s.apply(ev(
        2,
        EventType::GoalStatus,
        json!({"status": "complete", "phase": "delivering"}),
    ));
    let mut ready = json!({"artifactId": "ART1", "sha256": "ab".repeat(32), "sizeBytes": 2048});
    if let Some(p) = problem {
        ready["deliveryProblem"] = p;
    }
    s.apply(ev(3, EventType::DeliveryReady, ready));
    s.apply(ev(
        4,
        EventType::RunCompleted,
        json!({"status": "complete", "outcome": "reported_done", "label": "Cline reported done"}),
    ));
    s
}

fn card() -> FinalCard {
    FinalCard {
        local_path: "/downloads/app.zip".into(),
        presigned_url: None,
        expires_at: None,
        usage: None,
        label_missing_after: None,
        tests: None,
        flow: None,
        session: None,
        outside_prompts: None,
        failed_output: Vec::new(),
        // Issue 1354: no check row on this card.
        check: None,
    }
}

#[test]
fn i1413_delivery_ready_fills_the_view_and_the_card_shows_the_line_after_the_pr_row() {
    let wire = json!({"step": "pull-request", "reason": "unavailable: CodeCommit CreatePullRequest: ThrottlingException", "pushedBranch": format!("harness/{RUN}")});
    let v = delivered(Some(wire)).view();
    let got = v.delivery_problem.clone().unwrap();
    assert_eq!(got.step, DeliveryStep::PullRequest);
    assert_eq!(
        got.pushed_branch.as_deref(),
        Some(format!("harness/{RUN}").as_str())
    );
    let text = final_card(&v, &card());
    let want = line(&got);
    let rows: Vec<&str> = text.lines().collect();
    let pr = rows.iter().position(|r| r.starts_with("PR ")).unwrap();
    assert_eq!(rows[pr + 1], format!("Delivery  {want}"), "{text}");
}

#[test]
fn i1413_a_run_without_the_member_shows_nothing_new() {
    let v = delivered(None).view();
    assert!(v.delivery_problem.is_none());
    let text = final_card(&v, &card());
    assert!(
        !text.contains("Delivery ") && !text.contains("not opened"),
        "{text}"
    );
    // A member the client cannot read is no problem it shows.
    let v = delivered(Some(json!({"step": 7}))).view();
    assert!(v.delivery_problem.is_none());
}

#[test]
fn i1413_the_view_holds_the_problem_cleaned_like_every_api_string() {
    // `ham watch --json` writes the view as it is (`view_json`: every string is text `RunState` already cleaned), so the fold cleans the
    // reason and the branch of the event before they reach it.
    let wire = json!({"step": "pull-request", "reason": "unavailable: \u{1b}]0;title\u{7}\u{1b}[31mred\nnext",
                      "pushedBranch": "harness/\u{1b}[2J01K6A0000000000000000014Q3"});
    let got = delivered(Some(wire)).view().delivery_problem.unwrap();
    for text in [got.reason.as_str(), got.pushed_branch.as_deref().unwrap()] {
        assert!(
            !text.contains('\u{1b}') && !text.contains('\u{7}') && !text.contains('\n'),
            "{text:?}"
        );
    }
    assert!(got.reason.starts_with("unavailable: "), "{:?}", got.reason);
    assert_eq!(got.step, DeliveryStep::PullRequest);
}

/// Issue 1544: only a reason that names the branch itself, as that of a full repository does, is left to the Detail row. Every other card is
/// the card it was.
#[test]
fn i1544_a_failed_push_keeps_its_row_beside_the_detail() {
    let shown = |step: &str, reason: &str| {
        let branch = format!("harness/{RUN}");
        let mut v = delivered(Some(
            json!({"step": step, "reason": reason, "pushedBranch": branch}),
        ))
        .view();
        v.result.as_mut().unwrap().detail = Some(format!("pull request not opened: {reason}"));
        final_card(&v, &card())
            .lines()
            .any(|l| l.starts_with("Delivery  "))
    };
    assert!(shown("push", "unavailable: git push: HTTP 429"));
    let full = format!("cc:x is full; harness/{RUN} holds the work");
    assert!(!shown("pull-request", &full));
}
