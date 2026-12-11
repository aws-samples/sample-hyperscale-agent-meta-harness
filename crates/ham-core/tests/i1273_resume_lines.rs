//! Issue 1273, point 3: the lines and objects of `ham resume --dry-run` name the backend of their run when the client holds several
//! backends. The builders take the backend as an optional input: `None` (one backend) gives the bytes of before, `Known(alias)` puts
//! ` on <alias>` after the run id and `backend` in the JSON, and `Unknown` (a run the client cannot place) says so and gives `backend: null`.
#![allow(clippy::unwrap_used)]

use ham_core::resume::{self, BackendOf, DeliveryRead, Skipped};
use ham_core::state::ZipLink;
use serde_json::json;

const A: &str = "01M5A2R7K3C9XJ4D8E6FQ0WT1A";
const PR: &str = "https://git-codecommit.us-west-2.amazonaws.com/v2/repos/calc/pull-requests/7";

fn read(pr: bool, zip_too: bool) -> DeliveryRead {
    DeliveryRead::Read {
        pr_url: pr.then(|| PR.to_string()),
        zip: zip_too.then(|| ZipLink {
            artifact_id: "zip-1".into(),
            sha256: "0".repeat(64),
            size_bytes: 42,
        }),
    }
}

fn reads() -> Vec<DeliveryRead> {
    vec![
        read(true, true),
        read(true, false),
        read(false, true),
        read(false, false),
        DeliveryRead::Unread("HTTP 503: try again".into()),
    ]
}

fn skipped() -> Skipped {
    Skipped {
        run_id: A.into(),
        why: "nothing was delivered to continue from".into(),
    }
}

#[test]
fn i1273_without_a_backend_the_dry_run_builders_give_the_bytes_of_before() {
    for r in reads() {
        assert_eq!(
            resume::dry_run_lines_on(A, &r, None),
            resume::dry_run_lines(A, &r)
        );
        assert_eq!(
            resume::dry_run_json_on(A, &r, None),
            resume::dry_run_json(A, &r)
        );
    }
    assert_eq!(
        resume::skipped_line(&skipped(), None),
        format!("run {A}: skipped: nothing was delivered to continue from")
    );
    assert_eq!(
        resume::skipped_json(&skipped(), None),
        json!({"runId": A, "result": "skipped", "reason": "nothing was delivered to continue from"})
    );
}

#[test]
fn i1273_with_a_backend_every_dry_run_line_names_it_after_the_run_id() {
    let on = Some(BackendOf::Known("work"));
    for r in reads() {
        let before = resume::dry_run_lines(A, &r);
        let now = resume::dry_run_lines_on(A, &r, on);
        assert_eq!(now.len(), before.len(), "{now:?}");
        for (b, n) in before.iter().zip(&now) {
            let tail = b.strip_prefix(&format!("run {A}")).unwrap();
            assert_eq!(*n, format!("run {A} on work{tail}"), "{now:?}");
        }
    }
    assert_eq!(
        resume::dry_run_lines_on(A, &read(false, false), on),
        vec![format!(
            "run {A} on work: would start a follow-up run, a new run billed like any run"
        )]
    );
    assert_eq!(
        resume::skipped_line(&skipped(), on),
        format!("run {A} on work: skipped: nothing was delivered to continue from")
    );
}

#[test]
fn i1273_with_a_backend_every_dry_run_object_has_a_backend_member() {
    let on = Some(BackendOf::Known("spare"));
    for r in reads() {
        let mut want = resume::dry_run_json(A, &r);
        want["backend"] = json!("spare");
        assert_eq!(resume::dry_run_json_on(A, &r, on), want);
    }
    assert_eq!(
        resume::skipped_json(&skipped(), on),
        json!({"runId": A, "result": "skipped", "reason": "nothing was delivered to continue from", "backend": "spare"})
    );
}

#[test]
fn i1273_a_run_the_client_cannot_place_names_no_backend_and_says_so() {
    let on = Some(BackendOf::Unknown);
    assert_eq!(
        resume::dry_run_lines_on(A, &read(false, false), on),
        vec![format!(
            "run {A} (its backend is not known): would start a follow-up run, a new run billed like any run"
        )]
    );
    assert_eq!(
        resume::skipped_line(&skipped(), on),
        format!(
            "run {A} (its backend is not known): skipped: nothing was delivered to continue from"
        )
    );
    let v = resume::dry_run_json_on(A, &read(false, false), on);
    assert_eq!(
        v,
        json!({"runId": A, "result": "would-resume", "mode": "follow_up", "backend": null})
    );
    assert_eq!(resume::skipped_json(&skipped(), on)["backend"], json!(null));
}

#[test]
fn i1273_an_alias_is_made_safe_for_the_terminal() {
    let lines = resume::dry_run_lines_on(A, &read(false, false), Some(BackendOf::Known("wo\nrk")));
    assert_eq!(lines.len(), 1);
    assert!(!lines[0].contains('\n'), "{lines:?}");
    let line = resume::skipped_line(&skipped(), Some(BackendOf::Known("wo\u{1b}[2Jrk")));
    assert!(!line.contains('\u{1b}'), "{line}");
}
