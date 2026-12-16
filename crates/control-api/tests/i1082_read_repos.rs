//! `POST /v1/direct/runs` with the `readRepos` member (issue 1082, protocol 1.71.0): the repositories a run reads besides its own. The one
//! check (`check_read_repos`) that `ham`, the repo-gateway and the worker also call refuses a list it cannot take with a 400
//! `invalid-read-repos` that names the item and the rule, before anything is written. A good list is stored as sent (the start checks
//! each repository against the stage's rule and allowlist as it checks the target, issue 1357, and the repo-gateway checks it again when it
//! stages it), and a request without the member is stored without it.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{ME, SONNET, World, deps, request};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::ReadRepo;
use harness_protocol::store::s3;
use serde_json::{Value, json};

fn body(reads: Option<Value>) -> Value {
    let mut b = json!({
        "prompt": "Add percent_change(a, b) with tests",
        "target": {"mode": "s3-only"},
        "model": SONNET,
        "rules": []
    });
    if let Some(r) = reads {
        b["readRepos"] = r;
    }
    b
}

async fn start(w: &World, key: &str, b: &Value) -> (u16, Value) {
    let mut r = request(ME, "POST", "/v1/direct/runs", &[], &b.to_string());
    r.headers.insert("idempotency-key".into(), key.into());
    let out = control_api::handler::handle(r, &deps(w)).await;
    (
        out.status,
        serde_json::from_str(&out.body).unwrap_or(Value::Null),
    )
}

fn untouched(w: &World) {
    assert!(w.runs.lock().unwrap().is_empty(), "no run was created");
    assert!(w.idem.lock().unwrap().is_empty(), "no claim was written");
    assert!(w.started.lock().unwrap().is_empty(), "no execution started");
    assert_eq!(w.count("blob_put"), 0, "no blob was written");
}

fn stored(w: &World, run_id: &str) -> StartDirectRunRequest {
    let g = w.objects.lock().unwrap();
    serde_json::from_slice(&g[&s3::request_key(run_id)]).unwrap()
}

#[tokio::test]
async fn i1082_a_list_the_check_refuses_is_refused_and_nothing_is_written() {
    for (i, (reads, words)) in [
        (
            json!([{"repo": "gh:octo/repo"}]),
            "--read takes a CodeCommit repository (cc:<name>); gh:octo/repo is not one",
        ),
        (
            json!([{"repo": "cc:hamh-e2e-a"}, {"repo": "cc:hamh-e2e-a", "ref": "dev"}]),
            "--read names cc:hamh-e2e-a twice; a run reads each repository once",
        ),
        (
            json!([{"repo": "cc:hamh-e2e-a", "ref": "a..b"}]),
            "--read cc:hamh-e2e-a@a..b: \"a..b\" is not a branch name",
        ),
        (
            json!([{"repo": "cc:.hidden"}]),
            "--read cc:.hidden: a repository name here may not start with a dot",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let w = World::new();
        let (status, v) = start(&w, &format!("k-{i}"), &body(Some(reads))).await;
        assert_eq!(status, 400, "{v}");
        assert_eq!(v["code"], "invalid-read-repos", "{v}");
        assert_eq!(v["message"].as_str().unwrap(), words, "{v}");
        untouched(&w);
    }
}

#[tokio::test]
async fn i1082_a_good_list_is_stored_as_sent_and_a_request_without_it_is_stored_without_it() {
    let reads =
        json!([{"repo": "cc:hamh-e2e-product"}, {"repo": "cc:hamh-e2e-notes", "ref": "main"}]);
    let w = World::new();
    w.allow("cc:hamh-e2e-product");
    w.allow("cc:hamh-e2e-notes");
    let (status, v) = start(&w, "k-good", &body(Some(reads.clone()))).await;
    assert_eq!(status, 201, "{v}");
    let run_id = v["runId"].as_str().unwrap();
    let want: Vec<ReadRepo> = serde_json::from_value(reads).unwrap();
    assert_eq!(stored(&w, run_id).read_repos, want);

    let w = World::new();
    let (status, v) = start(&w, "k-none", &body(None)).await;
    assert_eq!(status, 201, "{v}");
    let run_id = v["runId"].as_str().unwrap();
    assert!(stored(&w, run_id).read_repos.is_empty());
    let text = {
        let g = w.objects.lock().unwrap();
        String::from_utf8_lossy(&g[&s3::request_key(run_id)]).to_string()
    };
    assert!(!text.contains("readRepos"), "{text}");
}
