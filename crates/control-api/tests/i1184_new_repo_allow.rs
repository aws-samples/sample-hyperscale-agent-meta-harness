//! Issue 1184: a start for a `cc:` repository that only the `--new-repo` name forms cover (`hamh-e2e-new-<yyyymmdd>`, `hamh-e2e-ntier-<kind>-<yyyymmdd>`) is
//! refused without an allowlist entry with "an operator allows it with `ham-admin repos allow cc:<name>`", also on a stage whose repository-name rule
//! lists only `my-app`. The command that sentence names has to work: `POST /v1/admin/repos` covers the name the way the start and the repo-gateway do,
//! writes the entry, and the same start then makes the run. A name that is not one of the two forms stays refused by the rule's own sentence.
//!
//! The stand-in behind `Store`, `Blobs` and `Execution` is the one the other chat-client routes use; the handlers are the real ones.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use control_api::repo_names::RepoNames;
use serde_json::{Value, json};

/// The rule of a stage that names only its own repository.
fn rule() -> RepoNames {
    RepoNames::parse("my-app").unwrap()
}

/// A `--repo` start for `name`, under the idempotency key `key`.
async fn start(w: &World, key: &str, name: &str) -> (u16, Value) {
    let b = json!({
        "prompt": "Build the backlog item",
        "target": {"mode": "repo", "repo": name},
        "model": SONNET,
        "rules": []
    });
    let mut r = request(ME, "POST", "/v1/direct/runs", &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    let mut d = deps(w);
    d.repo_names = rule();
    let out = control_api::handler::handle(r, &d).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

/// `ham-admin repos allow <target>` as the operator `ME`.
async fn allow(w: &World, target: &str) -> (u16, Value) {
    let b = json!({"action": "allow", "target": target});
    let r = request(ME, "POST", "/v1/admin/repos", &[], &b.to_string());
    let mut d = deps(w);
    d.operators = vec![ME.to_string()];
    d.repo_names = rule();
    let out = control_api::handler::handle(r, &d).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

/// The refusal names a command; that command works; the same start then makes the run.
async fn the_named_command_works(name: &str) {
    let w = World::new();
    let (status, v) = start(&w, "k-1", name).await;
    assert_eq!(status, 422, "{v}");
    assert_eq!(v["code"], "repo-not-allowed", "{v}");
    let command = format!("ham-admin repos allow {name}");
    assert_eq!(
        v["message"],
        format!(
            "refused: {name} is not on the allowlist of this stage; an operator allows it with `{command}`"
        ),
        "{v}"
    );
    assert!(w.runs.lock().unwrap().is_empty(), "no run before the allow");

    let target = command.rsplit(' ').next().unwrap();
    let (status, v) = allow(&w, target).await;
    assert_eq!(status, 200, "the command the refusal names: {v}");
    assert_eq!(v["action"], "allow", "{v}");
    assert_eq!(v["target"], name, "{v}");
    let entry = w.allow.lock().unwrap().get(name).cloned();
    let entry = entry.expect("the allow wrote the entry");
    assert_eq!(entry.target.to_string(), name);
    assert_eq!(entry.added_by, ME);

    let (status, v) = start(&w, "k-1", name).await;
    assert_eq!(status, 201, "the same start after the allow: {v}");
    assert_eq!(w.runs.lock().unwrap().len(), 1, "one run");
}

#[tokio::test]
async fn i1184_a_new_repo_name_refused_by_the_start_is_allowed_by_the_command_it_names() {
    the_named_command_works("cc:hamh-e2e-new-20261205").await;
}

#[tokio::test]
async fn i1184_an_ntier_name_refused_by_the_start_is_allowed_by_the_command_it_names() {
    the_named_command_works("cc:hamh-e2e-ntier-web-20261205").await;
}

#[tokio::test]
async fn i1184_a_name_that_is_no_new_repo_form_stays_refused_by_the_rule_and_writes_no_entry() {
    let w = World::new();
    for target in ["cc:hamh-e2e-new-20261332", "cc:hamh-e2e-foo"] {
        let (status, v) = allow(&w, target).await;
        assert_eq!(status, 422, "{target}: {v}");
        assert_eq!(v["code"], "refused", "{target}: {v}");
        let name = target.trim_start_matches("cc:");
        assert_eq!(
            v["message"],
            format!(
                "refused: {target} is outside the repository names this stage allows (my-app); the stage owner can allow it \
                 with ./setup.sh --update --repo-name '{name},my-app'"
            ),
            "{target}"
        );
        assert_eq!(v["message"], rule().refusal(name), "{target}");
    }
    assert!(w.allow.lock().unwrap().is_empty(), "no entry written");
    assert_eq!(w.count("repo_allow_put"), 0, "no write asked");
}
