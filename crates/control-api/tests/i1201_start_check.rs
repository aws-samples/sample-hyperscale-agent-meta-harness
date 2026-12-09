//! Issue 1201: `POST /v1/direct/runs/check` answers what a start with the same body would be told about its repository, before anything is
//! sent for real. It runs the checks of a start that need no write, then the repository checks of the start, and gives every reason that
//! applies in the start's order: the stage's repository-name rule, then the allowlist entry (also after a rule reason), and for `--new-repo`
//! the form of the name, with what `--repo` of the same name would get (`asRepo`). It writes nothing: no idempotency claim, no run, no goal,
//! no event, no object, no execution, no hold, no search item and no allowlist entry. A real start asks again and refuses with the first
//! reason, also after a check that said admissible, and a start for `--new-repo` with a name outside the two forms is refused before any write.
//!
//! The stand-in behind `Store`, `Blobs` and `Execution` is the one the other chat-client routes use; the handlers are the real ones.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use control_api::repo_names::RepoNames;
use serde_json::{Value, json};

const RULE: &str = "refused: cc:my-app is outside the hamh-e2e- prefix; the stage owner can allow it with ./setup.sh --update --repo-name 'my-app,hamh-e2e-*'";
const OFF_LIST: &str = "refused: cc:my-app is not on the allowlist of this stage; an operator allows it with `ham-admin repos allow cc:my-app`";
const FORK_OFF_LIST: &str = "refused: cc:hamh-e2e-cline-fork is not on the allowlist of this stage; an operator allows it with `ham-admin repos allow cc:hamh-e2e-cline-fork`";

fn body(target: Value) -> Value {
    json!({
        "prompt": "Build the backlog item",
        "target": target,
        "model": SONNET,
        "rules": []
    })
}

fn repo(name: &str) -> Value {
    json!({"mode": "repo", "repo": name})
}

fn new_repo(name: &str) -> Value {
    json!({"mode": "new-repo", "repo": name})
}

fn bad_new_repo_sentence(name: &str) -> String {
    harness_protocol::target::new_repo_refusal(name).unwrap()
}

async fn send(
    w: &World,
    names: &RepoNames,
    r: control_api::handler::V1Request,
) -> (u16, Value, Vec<String>) {
    let mut d = deps(w);
    d.repo_names = names.clone();
    let (out, logs) = control_api::handler::handle_logged(r, &d).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
        logs,
    )
}

/// The check, with no Idempotency-Key.
async fn check(w: &World, names: &RepoNames, b: &Value) -> (u16, Value, Vec<String>) {
    send(
        w,
        names,
        request(ME, "POST", "/v1/direct/runs/check", &[], &b.to_string()),
    )
    .await
}

async fn start(w: &World, names: &RepoNames, key: &str, b: &Value) -> (u16, Value, Vec<String>) {
    let mut r = request(ME, "POST", "/v1/direct/runs", &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    send(w, names, r).await
}

fn reasons(v: &Value) -> &Vec<Value> {
    v["reasons"]
        .as_array()
        .unwrap_or_else(|| panic!("no reasons in {v}"))
}

/// The messages of the reasons of an answer, in order.
fn messages(v: &Value) -> Vec<String> {
    reasons(v)
        .iter()
        .map(|r| r["message"].as_str().unwrap().to_string())
        .collect()
}

/// The rule words of the reasons of an answer, in order.
fn rules(v: &Value) -> Vec<String> {
    reasons(v)
        .iter()
        .map(|r| r["rule"].as_str().unwrap().to_string())
        .collect()
}

/// Nothing was written: no claim, no run, no goal, no event, no object, no execution, no hold, no search item and the allowlist as it was.
fn wrote_nothing(w: &World, allow_before: usize) {
    assert!(w.idem.lock().unwrap().is_empty(), "no idempotency claim");
    assert_eq!(w.count("claim_idempotency"), 0, "no idempotency claim");
    assert!(w.runs.lock().unwrap().is_empty(), "no run record");
    assert!(w.goals.lock().unwrap().is_empty(), "no goal record");
    assert!(w.events.lock().unwrap().is_empty(), "no event");
    assert_eq!(w.count("blob_put"), 0, "no object");
    assert_eq!(w.count("presign_put"), 0, "no upload URL");
    assert!(w.started.lock().unwrap().is_empty(), "no execution");
    assert!(w.held.lock().unwrap().is_empty(), "no hold");
    assert!(w.index.lock().unwrap().is_empty(), "no search item");
    assert_eq!(w.count("put_run_index"), 0, "no search item");
    assert_eq!(w.count("create_run"), 0, "no run written");
    assert_eq!(
        w.allow.lock().unwrap().len(),
        allow_before,
        "no allowlist entry"
    );
}

#[tokio::test]
async fn i1201_a_check_of_a_name_outside_the_rule_and_off_the_allowlist_names_both_and_writes_nothing()
 {
    // E1621 then E1625: the rule's sentence first, then the allowlist's, in one answer, where a start tells only the first.
    let w = World::new();
    let names = RepoNames::default();
    let b = body(repo("cc:my-app"));
    let (status, v, logs) = check(&w, &names, &b).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["admissible"], false, "{v}");
    assert_eq!(v["target"], repo("cc:my-app"), "{v}");
    assert_eq!(
        messages(&v),
        vec![RULE.to_string(), OFF_LIST.to_string()],
        "{v}"
    );
    assert_eq!(rules(&v), vec!["repo-names", "allowlist"], "{v}");
    assert!(v.get("asRepo").is_none(), "asRepo only for --new-repo: {v}");
    wrote_nothing(&w, 0);
    // The check's log line is its own, never the line of a refused start.
    assert!(
        logs.iter()
            .any(|l| l.starts_with("start check for cc:my-app:")),
        "{logs:?}"
    );
    assert!(
        !logs.iter().any(|l| l.contains("start refused for")),
        "{logs:?}"
    );
    // The start with the same body is told the first reason alone.
    let (status, s, _) = start(&w, &names, "k-1", &b).await;
    assert_eq!(status, 422, "{s}");
    assert_eq!(s["code"], "repo-not-allowed", "{s}");
    assert_eq!(s["message"], RULE, "{s}");
}

#[tokio::test]
async fn i1201_check_and_start_agree_on_every_combination_of_rule_entry_and_target() {
    let rules_of_stage = [
        RepoNames::default(),
        RepoNames::parse("hamh-e2e-*,my-app").unwrap(),
    ];
    let names_of_targets = [
        "cc:my-app",
        "cc:hamh-e2e-new-20261205",
        "cc:hamh-e2e-cline-fork",
    ];
    let mut targets: Vec<(String, Value)> = Vec::new();
    for n in names_of_targets {
        targets.push((format!("--repo {n}"), repo(n)));
        targets.push((format!("--new-repo {n}"), new_repo(n)));
    }
    targets.push(("--s3-only".into(), json!({"mode": "s3-only"})));
    let (mut admitted, mut refused) = (0, 0);
    for names in &rules_of_stage {
        for with_entry in [false, true] {
            for (label, target) in &targets {
                let case = format!("rule {:?}, entry {with_entry}, {label}", names.entries());
                let w = World::new();
                if with_entry && let Some(n) = target["repo"].as_str() {
                    w.allow(n);
                }
                let allow_before = w.allow.lock().unwrap().len();
                let b = body(target.clone());
                let (status, v, _) = check(&w, names, &b).await;
                assert_eq!(status, 200, "{case}: {v}");
                wrote_nothing(&w, allow_before);
                let reads_before = w.count("repo_allow");
                let (s_status, s, _) = start(&w, names, "k-1", &b).await;
                let admissible = v["admissible"].as_bool().unwrap();
                assert_eq!(
                    admissible,
                    s_status == 201,
                    "{case}: check {v} and start {s_status} {s}"
                );
                assert_eq!(admissible, messages(&v).is_empty(), "{case}: {v}");
                if admissible {
                    admitted += 1;
                } else {
                    refused += 1;
                    assert_eq!(s_status, 422, "{case}: {s}");
                    assert_eq!(s["code"], "repo-not-allowed", "{case}: {s}");
                    assert_eq!(s["message"], messages(&v)[0], "{case}: {s} vs {v}");
                }
                let bad_new_repo = target["mode"] == "new-repo"
                    && harness_protocol::target::new_repo_refusal(
                        target["repo"].as_str().unwrap().trim_start_matches("cc:"),
                    )
                    .is_some();
                if bad_new_repo {
                    assert_eq!(rules(&v)[0], "new-repo-name", "{case}: {v}");
                    assert_eq!(s_status, 422, "{case}: {s}");
                    assert_eq!(
                        w.count("repo_allow"),
                        reads_before,
                        "{case}: a bad --new-repo start reads no allowlist: {:?}",
                        w.calls.lock().unwrap()
                    );
                    assert!(w.runs.lock().unwrap().is_empty(), "{case}: no run");
                    assert!(w.idem.lock().unwrap().is_empty(), "{case}: no claim");
                }
            }
        }
    }
    assert!(admitted > 0 && refused > 0, "both kinds of answer");
}

#[tokio::test]
async fn i1201_a_start_after_an_admissible_check_is_refused_when_the_entry_was_removed_in_between()
{
    let w = World::new();
    let names = RepoNames::default();
    w.allow("cc:hamh-e2e-hamh");
    let b = body(repo("cc:hamh-e2e-hamh"));
    let (status, v, _) = check(&w, &names, &b).await;
    assert_eq!((status, v["admissible"].clone()), (200, json!(true)), "{v}");
    assert!(messages(&v).is_empty(), "{v}");
    // An operator removes the entry after the check.
    w.allow.lock().unwrap().clear();
    let (status, s, logs) = start(&w, &names, "k-1", &b).await;
    assert_eq!(status, 422, "{s}");
    assert_eq!(s["code"], "repo-not-allowed", "{s}");
    assert_eq!(
        s["message"],
        "refused: cc:hamh-e2e-hamh is not on the allowlist of this stage; an operator allows it with `ham-admin repos allow cc:hamh-e2e-hamh`",
        "{s}"
    );
    // The refusal of the start is kept as its own log line, apart from the check's.
    assert!(
        logs.iter()
            .any(|l| l.starts_with("start refused for cc:hamh-e2e-hamh:")),
        "{logs:?}"
    );
    assert!(w.runs.lock().unwrap().is_empty(), "no run");
    assert!(w.started.lock().unwrap().is_empty(), "no execution");
}

#[tokio::test]
async fn i1201_a_new_repo_name_outside_the_forms_gets_its_form_and_what_repo_would_get() {
    // E1623: the default rule covers cc:hamh-e2e-cline-fork, so --repo of it would be told the allowlist (E1645).
    let w = World::new();
    let names = RepoNames::default();
    let (status, v, _) = check(&w, &names, &body(new_repo("cc:hamh-e2e-cline-fork"))).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(v["admissible"], false, "{v}");
    assert_eq!(rules(&v), vec!["new-repo-name"], "{v}");
    assert_eq!(
        messages(&v),
        vec![bad_new_repo_sentence("hamh-e2e-cline-fork")],
        "{v}"
    );
    let as_repo = &v["asRepo"];
    assert_eq!(as_repo["admissible"], false, "{v}");
    assert_eq!(rules(as_repo), vec!["allowlist"], "{v}");
    assert_eq!(messages(as_repo), vec![FORK_OFF_LIST.to_string()], "{v}");
    // cc:my-app under the default rule: the three refusals of the issue in one answer.
    let (_, v, _) = check(&w, &names, &body(new_repo("cc:my-app"))).await;
    assert_eq!(messages(&v), vec![bad_new_repo_sentence("my-app")], "{v}");
    assert_eq!(
        messages(&v["asRepo"]),
        vec![RULE.to_string(), OFF_LIST.to_string()],
        "{v}"
    );
    // A name in the forms is admissible and carries no asRepo.
    let (_, v, _) = check(&w, &names, &body(new_repo("cc:hamh-e2e-new-20261205"))).await;
    assert_eq!(v["admissible"], true, "{v}");
    assert!(v.get("asRepo").is_none(), "{v}");
    wrote_nothing(&w, 0);
}

#[tokio::test]
async fn i1201_an_entry_that_names_another_target_is_its_own_reason() {
    let w = World::new();
    let item = harness_protocol::store::RepoAllowItem {
        target: "cc:hamh-e2e-other".parse().unwrap(),
        added_by: ME.into(),
        added_at: "2026-12-05T19:37:43Z".into(),
    };
    w.allow
        .lock()
        .unwrap()
        .insert("cc:hamh-e2e-hamh".into(), item);
    let names = RepoNames::default();
    let b = body(repo("cc:hamh-e2e-hamh"));
    let (_, v, _) = check(&w, &names, &b).await;
    assert_eq!(rules(&v), vec!["allowlist-target"], "{v}");
    let (status, s, _) = start(&w, &names, "k-1", &b).await;
    assert_eq!(status, 422, "{s}");
    assert_eq!(s["message"], messages(&v)[0], "{s}");
}

#[tokio::test]
async fn i1201_a_github_or_gitlab_target_gets_one_scheme_reason() {
    let w = World::new();
    let names = RepoNames::default();
    for t in ["gh:octo/app", "gl:group/app"] {
        let (status, v, _) = check(&w, &names, &body(repo(t))).await;
        assert_eq!(status, 200, "{t}: {v}");
        assert_eq!(v["admissible"], false, "{t}: {v}");
        assert_eq!(rules(&v), vec!["scheme"], "{t}: {v}");
    }
    wrote_nothing(&w, 0);
}

#[tokio::test]
async fn i1201_the_check_keeps_the_starts_400_and_takes_only_post() {
    let w = World::new();
    let names = RepoNames::default();
    // A body that is no start request is the start's 400.
    let (status, v, _) = check(&w, &names, &json!({"prompt": "x"})).await;
    assert_eq!(status, 400, "{v}");
    assert_eq!(v["code"], "bad-request", "{v}");
    let (status, v, _) = send(
        &w,
        &names,
        request(ME, "GET", "/v1/direct/runs/check", &[], ""),
    )
    .await;
    assert_eq!(status, 405, "{v}");
    wrote_nothing(&w, 0);
}

#[tokio::test]
async fn i1201_a_start_for_a_new_repo_name_outside_the_forms_is_refused_before_any_write() {
    // Before issue 1201 the start created the run and the repo-gateway refused the name only when it staged the run (E1623).
    let w = World::new();
    let names = RepoNames::default();
    let (status, s, logs) = start(&w, &names, "k-1", &body(new_repo("cc:my-app"))).await;
    assert_eq!(status, 422, "{s}");
    assert_eq!(s["code"], "repo-not-allowed", "{s}");
    assert_eq!(s["message"], bad_new_repo_sentence("my-app"), "{s}");
    assert!(
        logs.iter()
            .any(|l| l.starts_with("start refused for cc:my-app:")),
        "{logs:?}"
    );
    assert_eq!(w.count("repo_allow"), 0, "no allowlist read");
    wrote_nothing(&w, 0);
}
