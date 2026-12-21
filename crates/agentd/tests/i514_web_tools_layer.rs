//! Issue 514: the web tools inside the tool layer: the result cap keeps their first lines whole, a repeat `repo_download` reaches the same job
//! through the real research loopback (its router with a fake route), the tools are listed only when the run has a research URL and only when
//! `AGENTD_TOOLS_DISABLE` leaves them, each call is counted under its bare name, and an engine's cancel ends the call and frees its slot.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::research_support;
#[allow(unused_imports)]
use crate::tools_support;
#[allow(unused_imports)]
use crate::web_tools_support;

use agentd::direct::context::ContextDir;
use agentd::direct::research::api;
use agentd::direct::research::client::Client;
use agentd::direct::research::extract::remove_tree;
use agentd::direct::research::place::Placer;
use agentd::direct::research::settings::Settings as ResearchSettings;
use agentd::direct::tools::backends;
use agentd::direct::tools::backends::web::{Loopback, UNTRUSTED_LINE};
use agentd::direct::tools::result::MIN_RESULT_CHARS;
use agentd::direct::tools::server::Limits;
use agentd::direct::tools::settings::Settings;
use agentd::logging::MemoryLog;
use common::scratch;
use harness_protocol::research::route as paths;
use harness_protocol::research::{JobResponse, JobState};
use research_support::{FakeRoute, FakeStore, RUN};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tools_support::{notification, request, rpc, rpc_with, text_of, until};
use web_tools_support::{Answer, Stand, ToolRig, web_backends};

async fn call(rig: &ToolRig, id: u64, tool: &str, args: Value) -> Value {
    rpc(
        rig.addr,
        &request(
            json!(id),
            "tools/call",
            json!({"name": tool, "arguments": args}),
        ),
    )
    .await
    .json()
}

async fn listed(rig: &ToolRig) -> Vec<String> {
    let r = rpc(rig.addr, &request(json!(0), "tools/list", json!({})))
        .await
        .json();
    r["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn i514_at_the_smallest_cap_the_first_lines_stay_whole_with_multibyte_text() {
    let stand = Stand::start().await;
    let rig = ToolRig::start(web_backends(stand.loopback()), MIN_RESULT_CHARS).await;
    let big = "é漢字🙂\"\\".repeat(400);
    let mut pending = json!({"jobId": "j-0123456789abcdef", "state": "pending", "note": big});
    stand.push("/v1/repo", Answer::json(202, &pending));
    let a = call(
        &rig,
        1,
        "repo_download",
        json!({"url": "https://github.com/acme/widgets"}),
    )
    .await;
    let text = text_of(&a);
    assert!(
        text.starts_with(&format!(
            "{UNTRUSTED_LINE}\npending: call job_wait with jobId j-0123456789abcdef\n"
        )),
        "{text}"
    );
    assert!(text.contains("[shortened: showing"), "{text}");
    assert!(
        serde_json::to_string(&a["result"])
            .unwrap()
            .encode_utf16()
            .count()
            <= MIN_RESULT_CHARS
    );
    pending["state"] = json!("succeeded");
    stand.push(
        "/v1/search",
        Answer::json(200, &json!({"results": [{"title": big}]})),
    );
    let text = text_of(&call(&rig, 2, "web_search", json!({"query": "q"})).await);
    assert!(text.starts_with(&format!("{UNTRUSTED_LINE}\n")), "{text}");
    assert!(text.contains("[shortened: showing"), "{text}");
    assert_eq!(rig.shared.stats().truncated, 2);
    rig.stop().await;
}

fn job(state: JobState, id: &str) -> JobResponse {
    JobResponse {
        job_id: id.into(),
        state,
        item: None,
        error: None,
        poll_after_ms: None,
        usage: None,
    }
}

/// The real loopback (its router, its derived key) with a fake route that hands out the job of a key: a repeat with the same arguments gets
/// the same job.
#[tokio::test(flavor = "multi_thread")]
async fn i514_a_repeat_repo_download_with_the_same_arguments_answers_the_same_job() {
    let data = scratch("i514-api");
    let work = scratch("i514-api-work");
    let ctx = ContextDir::create(&data).unwrap();
    let route = Arc::new(FakeRoute::default());
    let settings = ResearchSettings {
        min_free_bytes: 0,
        wait: Duration::ZERO,
        ..ResearchSettings::default()
    };
    let placer = Arc::new(Placer::open(&ctx, RUN, settings.clone()).unwrap());
    let shared = api::Shared::new(
        Client::new(route.clone(), &settings),
        Arc::new(FakeStore::default()),
        placer,
        settings,
        work.clone(),
        MemoryLog::new(),
    );
    let server = api::start(common::reachable_tokio_listener(), shared);
    let loopback = Loopback::parse(&format!("http://{}", server.addr())).unwrap();
    for _ in 0..3 {
        route.push_ok(paths::REPO, &job(JobState::Queued, "j-same"));
    }
    let rig = ToolRig::start(web_backends(loopback), 7_500).await;
    let args = json!({"url": "https://github.com/acme/widgets", "ref": "v1.2", "paths": ["src"]});
    let first = text_of(&call(&rig, 1, "repo_download", args.clone()).await);
    let again = text_of(&call(&rig, 2, "repo_download", args).await);
    let other = text_of(
        &call(
            &rig,
            3,
            "repo_download",
            json!({"url": "https://github.com/acme/widgets"}),
        )
        .await,
    );
    for text in [&first, &again] {
        assert!(
            text.contains("pending: call job_wait with jobId j-same"),
            "{text}"
        );
    }
    let keys: Vec<String> = route
        .calls_to(paths::REPO)
        .iter()
        .map(|c| c["idempotencyKey"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(keys.len(), 3);
    assert_eq!(
        keys[0], keys[1],
        "the same arguments, the same key: one job"
    );
    assert_ne!(keys[0], keys[2], "{other}");
    rig.stop().await;
    server.stop().await;
    remove_tree(&data);
    remove_tree(&work);
}

fn names(list: &[Box<dyn agentd::direct::tools::backend::ToolBackend>]) -> Vec<&'static str> {
    list.iter().map(|b| b.name().as_str()).collect()
}

fn env_with(url: Option<&str>) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert("HOME".to_string(), "/home/agent".to_string());
    if let Some(u) = url {
        env.insert("HAMH_RESEARCH_URL".to_string(), u.to_string());
    }
    env
}

fn disabling(list: &str) -> Settings {
    let list = list.to_string();
    Settings::from_lookup(&move |k| (k == "AGENTD_TOOLS_DISABLE").then(|| list.clone()))
}

/// The tools of a run: with research on (the research module set `HAMH_RESEARCH_URL`), the five; with research off, `code_search` alone; and
/// `AGENTD_TOOLS_DISABLE` takes out the tools it names.
#[test]
fn i514_the_web_tools_follow_the_research_switch_and_the_disable_list() {
    let on = env_with(Some("http://127.0.0.1:3129"));
    assert_eq!(
        names(&backends::for_run(&Settings::default(), &on)),
        [
            "code_search",
            "web_search",
            "web_fetch",
            "repo_download",
            "job_wait"
        ]
    );
    // Research off (by the stage or by the user's `research.enabled = false`): the module sets no URL, and only code_search is left.
    assert_eq!(
        names(&backends::for_run(&Settings::default(), &env_with(None))),
        ["code_search"]
    );
    // A URL that is no loopback address is no research URL.
    for bad in [
        "",
        "http://10.1.2.3:3129",
        "https://127.0.0.1:3129",
        "not a url",
    ] {
        assert_eq!(
            names(&backends::for_run(
                &Settings::default(),
                &env_with(Some(bad))
            )),
            ["code_search"],
            "{bad:?}"
        );
    }
    assert_eq!(
        names(&backends::for_run(&disabling("web_fetch, JOB_WAIT"), &on)),
        ["code_search", "web_search", "repo_download"]
    );
    assert_eq!(
        names(&backends::for_run(
            &disabling("web_search,web_fetch,repo_download,job_wait"),
            &on
        )),
        ["code_search"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i514_tools_list_holds_only_the_tools_the_run_has() {
    let stand = Stand::start().await;
    let url = stand.url();
    let rig = ToolRig::start(
        backends::for_run(&Settings::default(), &env_with(Some(&url))),
        7_500,
    )
    .await;
    assert_eq!(
        listed(&rig).await,
        [
            "code_search",
            "web_search",
            "web_fetch",
            "repo_download",
            "job_wait"
        ]
    );
    rig.stop().await;
    let rig = ToolRig::start(
        backends::for_run(&Settings::default(), &env_with(None)),
        7_500,
    )
    .await;
    assert_eq!(listed(&rig).await, ["code_search"]);
    // A web tool the run does not have is an unknown tool, a protocol fault counted nowhere.
    let a = call(&rig, 1, "web_search", json!({"query": "q"})).await;
    assert_eq!(a["error"]["code"], -32602, "{a}");
    assert!(rig.shared.stats().calls.is_empty());
    rig.stop().await;
    let rig = ToolRig::start(
        backends::for_run(&disabling("web_fetch"), &env_with(Some(&url))),
        7_500,
    )
    .await;
    assert_eq!(
        listed(&rig).await,
        ["code_search", "web_search", "repo_download", "job_wait"]
    );
    rig.stop().await;
    assert!(
        stand.seen().is_empty(),
        "listing calls nothing: {:?}",
        stand.seen()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i514_each_call_counts_under_its_bare_name() {
    let stand = Stand::start().await;
    let rig = ToolRig::start(web_backends(stand.loopback()), 7_500).await;
    stand.push("/v1/search", Answer::json(200, &json!({"results": []})));
    stand.push("/v1/search", Answer::json(200, &json!({"results": []})));
    stand.push("/v1/fetch", Answer::json(200, &json!({"items": []})));
    stand.push(
        "/v1/repo",
        Answer::json(202, &json!({"jobId": "j-1", "state": "pending"})),
    );
    stand.push(
        "/v1/wait",
        Answer::json(200, &json!({"jobId": "j-1", "state": "succeeded"})),
    );
    call(&rig, 1, "web_search", json!({"query": "a"})).await;
    call(&rig, 2, "web_search", json!({"query": "b"})).await;
    call(&rig, 3, "web_fetch", json!({"urls": ["https://e.org/"]})).await;
    call(
        &rig,
        4,
        "repo_download",
        json!({"url": "https://github.com/a/b"}),
    )
    .await;
    call(&rig, 5, "job_wait", json!({"jobId": "j-1"})).await;
    // A refused input is counted under the tool too, and calls nothing.
    call(&rig, 6, "job_wait", json!({"jobId": "not a token"})).await;
    let s = rig.shared.stats();
    let want: BTreeMap<String, u64> = [
        ("web_search", 2),
        ("web_fetch", 1),
        ("repo_download", 1),
        ("job_wait", 2),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    assert_eq!(s.calls, want);
    assert_eq!((s.failed, s.refused), (0, 1));
    assert_eq!(stand.seen().len(), 5);
    // The log names the tool, the word, the time and the size: never a query or a URL.
    let log = rig.log.lines().join("\n");
    assert!(log.contains("call tool=web_search result=ok"), "{log}");
    for secret in ["https://e.org", "github.com/a/b", "not a token"] {
        assert!(!log.contains(secret), "{secret}: {log}");
    }
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn i514_an_engine_cancel_ends_the_call_drops_the_request_and_frees_its_slot() {
    let stand = Stand::start().await;
    stand.hold();
    let rig = ToolRig::with_limits(web_backends(stand.loopback()), 7_500, Limits::default()).await;
    let addr = rig.addr;
    let arrived = stand.arrived();
    let slow = tokio::spawn(async move {
        rpc_with(
            addr,
            &[("User-Agent", "ua-a")],
            &request(
                json!(7),
                "tools/call",
                json!({"name": "repo_download", "arguments": {"url": "https://github.com/a/b"}}),
            ),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(10), arrived)
        .await
        .unwrap();
    let t = std::time::Instant::now();
    let r = rpc_with(
        addr,
        &[("User-Agent", "ua-a")],
        &notification("notifications/cancelled", json!({"requestId": 7})),
    )
    .await;
    assert_eq!(r.status, 202);
    let answer = slow.await.unwrap().json();
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    assert_eq!(answer["error"]["code"], -32800, "{answer}");
    // The request to the loopback was dropped with the call.
    assert!(
        until(Duration::from_secs(3), || stand.dropped() == 1)
            .await
            .is_some(),
        "the request was not dropped"
    );
    let s = rig.shared.stats();
    assert_eq!((s.calls["repo_download"], s.cancelled, s.failed), (1, 1, 0));
    // The slot is free: eight more calls run at once (the server's limit), none is busy.
    let mut held = Vec::new();
    for i in 0..8u64 {
        let msg = request(
            json!(100 + i),
            "tools/call",
            json!({"name": "web_search", "arguments": {"query": "q"}}),
        );
        held.push(tokio::spawn(async move { rpc(addr, &msg).await }));
    }
    assert!(
        until(Duration::from_secs(5), || stand.seen().len() == 9)
            .await
            .is_some(),
        "{}",
        stand.seen().len()
    );
    stand.release();
    for h in held {
        let a = h.await.unwrap().json();
        assert!(!text_of(&a).starts_with("error: busy"), "{a}");
    }
    rig.stop().await;
}

/// A backend that heeds its token answers in the same poll as the cancel (the web tools do: their request is dropped and the cancel text is
/// ready at once). The call was cancelled all the same: the request gets the cancel code, the call counts as cancelled and not as failed, and
/// the answer the backend had ready reaches nobody.
#[tokio::test(flavor = "multi_thread")]
async fn i514_a_call_whose_backend_answers_the_cancel_at_once_is_a_cancelled_call() {
    for round in 0..20u64 {
        let rig = tools_support::Rig::start().await;
        let addr = rig.addr;
        let id = 900 + round;
        let call = tokio::spawn(async move {
            rpc_with(
                addr,
                &[("User-Agent", "ua-h")],
                &tools_support::search(json!(id), "heed"),
            )
            .await
        });
        assert!(
            until(Duration::from_secs(10), || rig
                .echo
                .entered
                .load(std::sync::atomic::Ordering::SeqCst)
                == 1)
            .await
            .is_some()
        );
        let r = rpc_with(
            addr,
            &[("User-Agent", "ua-h")],
            &notification("notifications/cancelled", json!({"requestId": id})),
        )
        .await;
        assert_eq!(r.status, 202);
        let answer = call.await.unwrap().json();
        assert_eq!(answer["error"]["code"], -32800, "round {round}: {answer}");
        let s = rig.shared.stats();
        assert_eq!(
            (s.cancelled, s.failed, s.refused),
            (1, 0, 0),
            "round {round}"
        );
        rig.stop().await;
    }
}
