//! Issue 1393: a running session could not receive another branch of its own repository. `ham say <runId> <text> --fetch-branch <branch>`
//! sends the text as a message (`--next` unless `--now` is given) whose `fetchBranch` names the branch; the stage has the repo-gateway stage
//! it and stores the message with the staged branch, which `--json` shows. The binary runs against the local `/v1` API, which runs the real
//! control-api handler and the real message ledger.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use home::{ham, home, text};
use support::Fake;

/// A run of `cc:hamh-e2e-hamh` whose direct agent works and takes messages that bring in a branch.
async fn repo_run(fake: &Fake, label: &str) -> String {
    fake.mem.allow_repo("cc:hamh-e2e-hamh");
    let api = ham::api::Api::new(std::sync::Arc::new(
        ham::https::HttpsPlane::new(
            &fake.endpoint,
            ham::sigv4::Signer::new(support::REGION, support::creds()),
        )
        .unwrap(),
    ));
    let run = api
        .start_direct_run(
            &serde_json::from_value(serde_json::json!({
                "prompt": label, "target": {"mode": "repo", "repo": "cc:hamh-e2e-hamh"},
                "model": "global.anthropic.claude-sonnet-5-5"
            }))
            .unwrap(),
            &format!("k-{label}"),
        )
        .await
        .unwrap()
        .run_id;
    fake.mem.add_agent(&run, "direct", "root", "running");
    fake.mem.enable_message_branches(&run);
    run
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1393_say_fetch_branch_sends_the_branch_with_the_message_and_json_shows_it_staged() {
    let fake = Fake::start().await;
    let run = repo_run(&fake, "i1393-say").await;
    let h = home(&fake, "i1393-say");
    let o = ham(
        &h,
        &[
            "say",
            &run,
            "Merge origin/feature into the work.",
            "--fetch-branch",
            "feature",
            "--json",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let posts = fake.mem.posts(&format!("/v1/runs/{run}/messages"));
    assert_eq!(posts.len(), 1);
    let body: serde_json::Value = serde_json::from_slice(&posts[0].body).unwrap_or_default();
    if !body.is_null() {
        assert_eq!(body["fetchBranch"], "feature", "{body}");
        assert_eq!(body["mode"], "next", "{body}");
    }
    // Issue 1393: the posted body is parsed with no condition, so a body that cannot be read fails the test.
    let posted: serde_json::Value = serde_json::from_slice(&posts[0].body).unwrap();
    assert_eq!(posted["fetchBranch"], "feature", "{posted}");
    assert_eq!(posted["mode"], "next", "{posted}");
    let v: serde_json::Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    assert_eq!(v["fetchBranch"]["branch"], "feature", "{v}");
    assert_eq!(
        v["fetchBranch"]["key"],
        format!(
            "runs/{run}/input/fetch/m-{}.bundle",
            v["messageId"].as_str().unwrap()
        ),
        "{v}"
    );
}

#[test]
fn i1393_the_flag_parses_with_say_and_the_line_it_rebuilds_parses_the_same() {
    use ham_core::command::{Command, parse};
    let inv = parse(&["say", "R1", "go", "--fetch-branch", "feature"]).unwrap();
    match &inv.command {
        Command::Say {
            fetch_branch, next, ..
        } => {
            assert_eq!(fetch_branch.as_deref(), Some("feature"));
            assert!(*next, "a branch goes with a message: --next unless --now");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(parse(&inv.to_argv()).unwrap(), inv);
    assert!(parse(&["say", "R1", "go", "--fetch-branch"]).is_err());
    assert!(
        parse(&[
            "say",
            "R1",
            "go",
            "--fetch-branch",
            "a",
            "--fetch-branch",
            "b"
        ])
        .is_err()
    );
    assert!(parse(&["say", "R1", "go", "--fetch-branch", "a", "--request", "Q1"]).is_err());
}

/// `ham say --fetch-branch` holds the branch to the start's check of one branch before anything is sent, as the stage does: `HEAD` and a
/// branch inside the folder `HEAD` are refused in the start's words, and a branch name passes.
#[test]
fn i1393_ham_refuses_a_branch_head_before_it_sends_as_the_stage_does() {
    use ham_core::messages::{plain, with_fetch_branch};
    use harness_protocol::messages::MessageMode;
    let request = || plain("01M5A2R7K3C9XJ4D8E6F000001".into(), "go", MessageMode::Next);
    for head in ["HEAD", "HEAD/x"] {
        let e = with_fetch_branch(request(), head).expect_err(head);
        let start = harness_protocol::direct::check_fetch_branches(&[head.to_string()])
            .unwrap_err()
            .to_string();
        assert_eq!(e, start, "{head:?}");
    }
    let r = with_fetch_branch(request(), "feature/x").unwrap();
    assert_eq!(r.fetch_branch.as_deref(), Some("feature/x"));
}

/// Protocol 1.90.0 (issue 1393): the stage answers a message that brings in a branch at once and stages the branch
/// off the request path. `ham say` says the branch is being staged (and `--json` carries the pending `fetchStage`), so the user knows the
/// session gets it before the text; it does not say the branch is there yet.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn int_p190_566fix_say_fetch_branch_shows_the_pending_stage() {
    let fake = Fake::start().await;
    fake.mem.stage_branches_later();
    let run = repo_run(&fake, "i1393-say-pending").await;
    let h = home(&fake, "i1393-say-pending");
    let o = ham(
        &h,
        &[
            "say",
            &run,
            "Merge origin/feature.",
            "--fetch-branch",
            "feature",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let out = text(&o.stdout);
    assert!(
        out.contains("branch feature is being staged"),
        "the line names the pending stage: {out}"
    );
    let o = ham(
        &h,
        &[
            "say",
            &run,
            "Merge origin/feature again.",
            "--fetch-branch",
            "feature",
            "--json",
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let v: serde_json::Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    assert_eq!(v["fetchStage"]["state"], "pending", "{v}");
    assert_eq!(v["fetchStage"]["branch"], "feature", "{v}");
}

/// `ham say --fetch-branch` with a name the start's check refuses exits 1 in its words and posts no message.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn int_p190_566fix_say_refuses_a_name_that_is_no_branch_and_sends_nothing() {
    let fake = Fake::start().await;
    let run = repo_run(&fake, "i1393-say-bad-name").await;
    let h = home(&fake, "i1393-say-bad-name");
    let o = ham(&h, &["say", &run, "go", "--fetch-branch", "a..b"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stdout));
    let err = text(&o.stderr);
    assert!(
        err.contains("a..b") && err.contains("the message was not sent"),
        "{err}"
    );
    assert!(
        fake.mem
            .posts(&format!("/v1/runs/{run}/messages"))
            .is_empty()
    );
}

/// The TUI's send job (`Job::SendMessage`) posts a message that brings in a branch through the real API client and answers
/// `Done::Sent` with the pending stage the stage stored, so the screen can say the branch is being staged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn int_p190_566fix_the_tui_send_job_answers_the_pending_stage() {
    use ham::tui::ext::{Done, Job, perform_with_env};
    let fake = Fake::start().await;
    fake.mem.stage_branches_later();
    let run = repo_run(&fake, "i1393-tui-send").await;
    let api = ham::api::Api::new(std::sync::Arc::new(
        ham::https::HttpsPlane::new(
            &fake.endpoint,
            ham::sigv4::Signer::new(support::REGION, support::creds()),
        )
        .unwrap(),
    ));
    let request = ham_core::messages::with_fetch_branch(
        ham_core::messages::plain(
            "01M5A2R7K3C9XJ4D8E6F000077".into(),
            "Merge origin/feature.",
            harness_protocol::messages::MessageMode::Next,
        ),
        "feature",
    )
    .unwrap();
    let done = perform_with_env(
        &api,
        Job::SendMessage {
            run_id: run.clone(),
            request,
        },
        &|_: &str| None,
    )
    .await;
    match done {
        Done::Sent {
            run_id,
            message_id,
            result,
        } => {
            assert_eq!(run_id, run);
            assert_eq!(message_id, "01M5A2R7K3C9XJ4D8E6F000077");
            let answer = (*result).unwrap();
            let stage = answer
                .fetch_stage
                .expect("the stage is stored with the message");
            assert_eq!(stage.branch, "feature");
            assert_eq!(
                stage.state,
                harness_protocol::messages::FetchStageState::Pending
            );
        }
        other => panic!("{other:?}"),
    }
}
