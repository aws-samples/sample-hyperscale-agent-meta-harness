//! The follow-up of a repository run. The chat's second Enter starts a new run on the target the finished run used, so the new
//! run opens a pull request in the same repository: the confirmation says so before the start, `Job::StartRepoFollowUp` carries the repository,
//! and the start is the ordinary `POST /v1/direct/runs` with that target, `continueFrom` (the run and the delivered commit the person was
//! shown) and the key of the follow-up. A finished `--s3-only` run keeps the follow-up it had: a zip and no pull request.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chatfx;

use chatfx::*;
use ham::api::Api;
use ham::http::{ControlPlane, Response, TransportError};
use ham::tui::ext::{Done, Job, perform_with_env};
use ham::tui::{App, Effect, Msg};
use ham_core::followup::start_key;
use harness_protocol::api::v1::RunDetail;
use harness_protocol::target::RepoTarget;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const NEW: &str = "01M5A2R7K3C9XJ4D8E6FNEWRUN";
const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";

fn flat(s: &str) -> String {
    s.chars()
        .map(|c| {
            if ('\u{2500}'..='\u{257f}').contains(&c) {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn calc() -> RepoTarget {
    "cc:calc".parse().unwrap()
}

/// A finished run on screen whose summary names `target`.
fn finished_on(target: Value) -> App {
    let mut app = ready(finished_events());
    let detail: RunDetail = serde_json::from_value(json!({
        "summary": {"runId": RUN, "status": "complete", "phase": "green", "target": target,
                    "createdAt": "2026-10-16T08:00:00Z", "ownerPrincipalArn": "arn:aws:sts::1:assumed-role/A/b"},
        "objective": "add percent_change", "tokensUsed": 0, "costUsd": 0.0
    }))
    .unwrap();
    app.update(Msg::Detail(Ok(Box::new(detail))));
    app
}

fn repo_target() -> Value {
    json!({"mode": "repo", "repo": "cc:calc"})
}

/// The jobs that start a follow-up: (run, text, repository when it is a repository follow-up).
fn starts(effects: &[Effect]) -> Vec<(String, String, Option<RepoTarget>)> {
    jobs(effects)
        .into_iter()
        .filter_map(|j| match j {
            Job::StartFollowUp { run_id, text, .. } => Some((run_id.clone(), text.clone(), None)),
            Job::StartRepoFollowUp {
                run_id, text, repo, ..
            } => Some((run_id.clone(), text.clone(), Some(repo.clone()))),
            _ => None,
        })
        .collect()
}

fn found_none() -> Msg {
    Msg::Ext(Done::FollowUpFound {
        run_id: RUN.into(),
        result: Ok(None),
    })
}

/// Types the follow-up, presses the second Enter, answers "no follow-up is going" and returns the effects of the start.
fn second_enter(app: &mut App, clock: &mut Clock) -> (String, Vec<Effect>) {
    send(app, clock, "now add the docs");
    let draft = app.chat_text().unwrap();
    let looking = enter(app, clock, 400);
    assert!(
        jobs(&looking)
            .iter()
            .any(|j| matches!(j, Job::FindFollowUp { .. })),
        "{looking:?}"
    );
    (draft, app.update(found_none()))
}

#[test]
fn the_confirmation_of_a_repository_run_says_the_new_run_opens_a_pull_request_in_the_same_repository()
 {
    let mut app = finished_on(repo_target());
    let mut clock = Clock::new();
    send(&mut app, &mut clock, "now add the docs");
    let text = flat(&screen(&app, 160, 50));
    for want in [
        "new billable run",
        RUN,
        "it targeted cc:calc",
        "Target: cc:calc",
        "pull request",
        &format!("harness/{RUN}"),
        "merged or deleted",
        "moved",
        "exactly the text in the box",
    ] {
        assert!(text.contains(want), "{want}\n{text}");
    }
    assert!(!text.contains("Target: s3-only"), "{text}");
    assert!(!text.contains("with no pull request"), "{text}");
}

#[test]
fn the_second_enter_of_a_repository_run_starts_a_follow_up_on_its_repository() {
    let mut app = finished_on(repo_target());
    let mut clock = Clock::new();
    let (draft, start) = second_enter(&mut app, &mut clock);
    assert_eq!(
        starts(&start),
        vec![(RUN.to_string(), draft, Some(calc()))],
        "{start:?}"
    );
}

#[test]
fn a_run_made_with_new_repo_is_followed_on_the_repository_it_made() {
    let mut app = finished_on(json!({"mode": "new-repo", "repo": "cc:calc"}));
    let mut clock = Clock::new();
    send(&mut app, &mut clock, "now add the docs");
    let text = flat(&screen(&app, 160, 50));
    assert!(
        text.contains("Target: cc:calc") && text.contains("pull request"),
        "{text}"
    );
    let looking = enter(&mut app, &mut clock, 400);
    assert!(!jobs(&looking).is_empty());
    let start = app.update(found_none());
    assert_eq!(starts(&start).len(), 1);
    assert_eq!(starts(&start)[0].2, Some(calc()), "{start:?}");
}

#[test]
fn an_s3_only_run_keeps_the_follow_up_it_had() {
    let mut app = finished_on(json!({"mode": "s3-only"}));
    let mut clock = Clock::new();
    send(&mut app, &mut clock, "now add the docs");
    let text = flat(&screen(&app, 160, 50));
    assert!(
        text.contains("Target: s3-only") && text.contains("with no pull request"),
        "{text}"
    );
    let (draft, start) = {
        let draft = app.chat_text().unwrap();
        enter(&mut app, &mut clock, 400);
        (draft, app.update(found_none()))
    };
    assert_eq!(
        starts(&start),
        vec![(RUN.to_string(), draft, None)],
        "{start:?}"
    );
}

// ---- the start itself --------------------------------------------------------------------------------------------------------

type Call = (String, String, Vec<(String, String)>, Value);

#[derive(Default)]
struct Scripted {
    calls: Mutex<Vec<Call>>,
}

impl ControlPlane for Scripted {
    async fn call(
        &self,
        method: &str,
        path: &str,
        headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.calls.lock().unwrap().push((
            method.to_string(),
            path.to_string(),
            headers.to_vec(),
            serde_json::from_slice(&body).unwrap_or(Value::Null),
        ));
        Ok(Response {
            status: 202,
            headers: BTreeMap::new(),
            body: serde_json::to_vec(&json!({"runId": NEW, "status": "active"})).unwrap(),
        })
    }
    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        Err(TransportError::Refused("not used".into()))
    }
}

fn env_with_rules(label: &str) -> impl Fn(&str) -> Option<String> {
    let root = loop {
        let candidate = std::env::temp_dir().join(format!(
            "ham-followup-repo-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        match std::fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("{}: {e}", candidate.display()),
        }
    };
    let rules = root.join("config/ham/rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("10-tdd.md"), "Write the test first.\n").unwrap();
    let config = root.join("config");
    move |k: &str| match k {
        "XDG_CONFIG_HOME" => Some(config.display().to_string()),
        "HOME" => Some(root.display().to_string()),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_start_posts_the_repository_as_the_target_with_the_commit_the_person_was_shown() {
    let plane = Arc::new(Scripted::default());
    let api = Api::new(plane.clone());
    let env = env_with_rules("post");
    let done = perform_with_env(
        &api,
        Job::StartRepoFollowUp {
            run_id: RUN.into(),
            text: "now add the docs".into(),
            head: Some(HEAD.into()),
            repo: calc(),
            engine: None,
            model: None,
            stage_models: Default::default(),
            start_inputs: None,
        },
        &env,
    )
    .await;
    match done {
        Done::FollowUpStarted { run_id, result } => {
            assert_eq!(run_id, RUN);
            assert_eq!(result, Ok(NEW.to_string()));
        }
        other => panic!("{other:?}"),
    }
    let calls = plane.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let (method, path, headers, body) = &calls[0];
    assert_eq!(
        (method.as_str(), path.as_str()),
        ("POST", "/v1/direct/runs?duringUpdate=wait")
    );
    assert_eq!(
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("Idempotency-Key"))
            .map(|(_, v)| v.as_str()),
        Some(start_key(RUN, HEAD, "now add the docs").as_str())
    );
    assert_eq!(body["target"], json!({"mode": "repo", "repo": "cc:calc"}));
    assert_eq!(body["continueFrom"], json!({"runId": RUN, "headSha": HEAD}));
    assert!(
        body.get("baseRef").is_none_or(Value::is_null),
        "the base is the delivered commit, not a branch: {body}"
    );
    assert_eq!(body["prompt"], "now add the docs");
    assert!(
        body["rules"].as_array().is_some_and(|r| !r.is_empty()),
        "{body}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_head_the_start_leaves_it_to_control_api() {
    let plane = Arc::new(Scripted::default());
    let api = Api::new(plane.clone());
    let env = env_with_rules("nohead");
    perform_with_env(
        &api,
        Job::StartRepoFollowUp {
            run_id: RUN.into(),
            text: "t".into(),
            head: None,
            repo: calc(),
            engine: None,
            model: None,
            stage_models: Default::default(),
            start_inputs: None,
        },
        &env,
    )
    .await;
    let calls = plane.calls.lock().unwrap().clone();
    assert_eq!(calls[0].3["continueFrom"], json!({"runId": RUN}));
    assert_eq!(calls[0].3["target"]["mode"], "repo");
}

// M1 of the check of issue 1065: a follow-up from the terminal app takes the stage's default model that the app read when it started, as the New run
// form does. The job carries it, the start reads no list for it and sends one request, and a follow-up on another engine keeps that engine's own default.
const STAGE_MODEL: &str = "us.anthropic.claude-opus-5-5";

#[test]
fn i1065_m1_the_follow_up_job_carries_the_stage_default_the_session_read() {
    for target in [repo_target(), json!({"mode": "s3-only"})] {
        let mut app = finished_on(target);
        app.set_stage_model(Some(STAGE_MODEL.into()));
        let mut clock = Clock::new();
        let (_, start) = second_enter(&mut app, &mut clock);
        let carried: Vec<Option<String>> = jobs(&start)
            .into_iter()
            .filter_map(|j| match j {
                Job::StartFollowUp { stage_models, .. }
                | Job::StartRepoFollowUp { stage_models, .. } => stage_models
                    .for_engine(harness_protocol::common::Engine::DEFAULT)
                    .map(|id| Some(id.to_string())),
                _ => None,
            })
            .collect();
        assert_eq!(carried, vec![Some(STAGE_MODEL.to_string())], "{start:?}");
    }
}

// Point 10: the job carries the stage's default model of every engine the session read, so a follow-up on OpenCode can take OpenCode's.
#[test]
fn b1062_the_follow_up_job_carries_the_stage_defaults_of_every_engine() {
    let opencode = ham_core::models::builtin_catalog()
        .for_engine(harness_protocol::common::Engine::OPENCODE)
        .unwrap()
        .models()
        .iter()
        .find(|m| m.selectable() && !m.default)
        .unwrap()
        .id
        .clone();
    let mut models = ham_core::models::StageModels::of_default_engine(Some(STAGE_MODEL));
    models.set(harness_protocol::common::Engine::OPENCODE, Some(&opencode));
    for target in [repo_target(), json!({"mode": "s3-only"})] {
        let mut app = finished_on(target);
        app.set_stage_models(models.clone());
        let mut clock = Clock::new();
        let (_, start) = second_enter(&mut app, &mut clock);
        let carried: Vec<ham_core::models::StageModels> = jobs(&start)
            .into_iter()
            .filter_map(|j| match j {
                Job::StartFollowUp { stage_models, .. }
                | Job::StartRepoFollowUp { stage_models, .. } => Some(stage_models.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(carried, vec![models.clone()], "{start:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1065_m1_a_follow_up_runs_the_stage_default_it_carries_in_one_request() {
    let sonnet = ham_core::models::builtin()
        .default_model()
        .unwrap()
        .id
        .clone();
    for (repo, engine, want) in [
        (true, None, STAGE_MODEL.to_string()),
        (false, None, STAGE_MODEL.to_string()),
        (false, Some("opencode".to_string()), sonnet.clone()),
    ] {
        let plane = Arc::new(Scripted::default());
        let api = Api::new(plane.clone());
        let env = env_with_rules("i1065-m1");
        let job = if repo {
            Job::StartRepoFollowUp {
                run_id: RUN.into(),
                text: "now add the docs".into(),
                head: Some(HEAD.into()),
                repo: calc(),
                engine: engine.clone(),
                model: None,
                stage_models: ham_core::models::StageModels::of_default_engine(Some(STAGE_MODEL)),
                start_inputs: None,
            }
        } else {
            Job::StartFollowUp {
                run_id: RUN.into(),
                text: "now add the docs".into(),
                head: Some(HEAD.into()),
                engine: engine.clone(),
                model: None,
                stage_models: ham_core::models::StageModels::of_default_engine(Some(STAGE_MODEL)),
                start_inputs: None,
            }
        };
        match perform_with_env(&api, job, &env).await {
            Done::FollowUpStarted { result, .. } => assert_eq!(result, Ok(NEW.to_string())),
            other => panic!("{other:?}"),
        }
        let calls = plane.calls.lock().unwrap().clone();
        assert_eq!(
            calls.len(),
            1,
            "one request and no read of the list: {calls:?}"
        );
        let (_, path, _, body) = &calls[0];
        assert_eq!(path, "/v1/direct/runs?duringUpdate=wait");
        assert_eq!(
            body["model"],
            want.as_str(),
            "repo={repo} engine={engine:?}"
        );
    }
}

// Issue 1271 (review): with several backends the New run form lays the list of the backend its Backend box picks, and that must not change what
// a follow-up carries: the stage's default models the app read when it started.
#[test]
fn i1271_tui_form_models_a_pick_in_the_form_leaves_the_follow_ups_stage_defaults_alone() {
    use ham_core::backends::{BackendInfo, BackendView, Health};
    let info = |alias: &str| BackendInfo {
        alias: alias.into(),
        health: Health::Up,
        version: Some("5.62".into()),
        stale: false,
        customer_content: false,
        profile: Some(alias.into()),
    };
    let read_at_start = ham_core::models::StageModels::of_default_engine(Some(STAGE_MODEL));
    for target in [repo_target(), json!({"mode": "s3-only"})] {
        let mut app = finished_on(target);
        app.set_backends(
            ham::tui::OwnerLookup(Arc::new(|_| Some("work".to_string()))),
            Some("spare".into()),
        );
        app.update(Msg::Backends(Some(BackendView {
            backends: vec![info("work"), info("spare")],
        })));
        app.set_stage_models(read_at_start.clone());
        // The form's read of `spare` arrives: its default model is another one.
        app.update(Msg::StageModels {
            backend: "spare".into(),
            result: Ok(control_api::direct_models::stage_list(Some(
                "us.openai.gpt-6.2-sol",
            ))),
        });
        let mut clock = Clock::new();
        let (_, start) = second_enter(&mut app, &mut clock);
        let carried: Vec<ham_core::models::StageModels> = jobs(&start)
            .into_iter()
            .filter_map(|j| match j {
                Job::StartFollowUp { stage_models, .. }
                | Job::StartRepoFollowUp { stage_models, .. } => Some(stage_models.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(carried, vec![read_at_start.clone()], "{start:?}");
    }
}
