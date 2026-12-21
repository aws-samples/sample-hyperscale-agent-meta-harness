//! Issue 514: the four web tools of the tool server as adapters over the research loopback, driven through the real tool server against a stand-in
//! loopback on 127.0.0.1 (`web_tools_support`). Each tool sends the body `ham-research` sends for the same arguments (the command itself runs
//! against the same stand-in and the two bodies are compared); a success starts with the untrusted line; a pending job names `job_wait` before the
//! JSON; every failure starts with `error: <word>` and carries no notice before it. No network host is reached.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::tools_support;
#[allow(unused_imports)]
use crate::web_tools_support;

use agentd::direct::tools::backends::web::{Loopback, UNTRUSTED_LINE};
use common::repo_root;
use serde_json::{Value, json};
use tools_support::{request, rpc, text_of};
use web_tools_support::{Answer, Stand, ToolRig, web_backends};

const PENDING: &str = "pending: call job_wait with jobId";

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

/// What the command sends for `args`, against a stand-in of its own; the answer it gets does not matter here.
async fn cli_body(args: &[&str], path: &str) -> Value {
    let stand = Stand::start().await;
    let _ = tokio::process::Command::new("python3")
        .arg(repo_root().join("images/worker-python/ham-research"))
        .args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HAMH_RESEARCH_URL", stand.url())
        .env("HAMH_RESEARCH_WAIT_S", "1")
        .output()
        .await
        .unwrap();
    let bodies = stand.bodies(path);
    assert_eq!(bodies.len(), 1, "{args:?}: {:?}", stand.seen());
    bodies[0].clone()
}

fn search_answer() -> Value {
    json!({"id": "s-0001", "provider": "fixture", "requestId": "req-1", "untrusted": true,
           "results": [{"title": "Plain objects", "url": "https://example.org/a", "snippet": "A plain object"}]})
}

fn job(state: &str) -> Value {
    json!({"jobId": "j-0123456789abcdef", "state": state})
}

#[test]
fn i514_the_research_url_is_a_loopback_address_or_nothing() {
    assert!(Loopback::parse("http://127.0.0.1:3129").is_some());
    assert!(Loopback::parse("http://127.0.0.1:3129/").is_some());
    assert!(Loopback::parse("http://[::1]:3129").is_some());
    for not_one in [
        "",
        "http://127.0.0.1",
        "http://127.0.0.1:0",
        "https://127.0.0.1:3129",
        "http://10.0.0.1:3129",
        "http://example.org:3129",
        "http://localhost:3129",
    ] {
        assert!(Loopback::parse(not_one).is_none(), "{not_one:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i514_each_tool_sends_the_body_the_command_sends() {
    let stand = Stand::start().await;
    let rig = ToolRig::start(web_backends(stand.loopback()), 7_500).await;
    let cases: Vec<(&str, Value, &str, Vec<&str>)> = vec![
        (
            "web_search",
            json!({"query": "plain objects"}),
            "/v1/search",
            vec!["search", "plain objects"],
        ),
        (
            "web_search",
            json!({"query": "q", "max_results": 3, "includeDomains": ["docs.rs", "a.org"], "timeRange": "week"}),
            "/v1/search",
            vec![
                "search",
                "q",
                "--max",
                "3",
                "--domains",
                "docs.rs,a.org",
                "--since",
                "week",
            ],
        ),
        (
            "web_fetch",
            json!({"urls": ["https://example.org/a"]}),
            "/v1/fetch",
            vec!["fetch", "https://example.org/a"],
        ),
        (
            "web_fetch",
            json!({"urls": ["https://example.org/a", "https://example.org/b"], "query": "the rule"}),
            "/v1/fetch",
            vec![
                "fetch",
                "https://example.org/a",
                "https://example.org/b",
                "--query",
                "the rule",
            ],
        ),
        (
            "repo_download",
            json!({"url": "https://github.com/acme/widgets"}),
            "/v1/repo",
            vec!["repo", "https://github.com/acme/widgets"],
        ),
        (
            "repo_download",
            json!({"url": "https://github.com/acme/widgets", "ref": "v1.2", "paths": ["src", "docs"]}),
            "/v1/repo",
            vec![
                "repo",
                "https://github.com/acme/widgets",
                "--ref",
                "v1.2",
                "--path",
                "src",
                "--path",
                "docs",
            ],
        ),
        (
            "job_wait",
            json!({"job_id": "j-0123456789abcdef"}),
            "/v1/wait",
            vec!["wait", "j-0123456789abcdef"],
        ),
    ];
    for (i, (tool, args, path, cli)) in cases.into_iter().enumerate() {
        stand.push(path, Answer::raw(599, "{}"));
        let _ = call(&rig, i as u64, tool, args.clone()).await;
        let sent = stand.bodies(path).pop().unwrap();
        let theirs = cli_body(&cli, path).await;
        assert_eq!(sent, theirs, "{tool} {args}");
        assert!(sent.get("idempotencyKey").is_none(), "{tool}: {sent}");
    }
    // Every request was a POST of JSON to the loopback; nothing else was asked.
    assert!(
        stand.seen().iter().all(|(m, _, _)| m == "POST"),
        "{:?}",
        stand.seen()
    );
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn i514_a_success_starts_with_the_untrusted_line_then_the_loopbacks_json() {
    let stand = Stand::start().await;
    let rig = ToolRig::start(web_backends(stand.loopback()), 7_500).await;
    stand.push("/v1/search", Answer::json(200, &search_answer()));
    let a = call(&rig, 1, "web_search", json!({"query": "q"})).await;
    assert_eq!(a["result"]["isError"], false, "{a}");
    let text = text_of(&a);
    let (first, rest) = text.split_once('\n').unwrap();
    assert_eq!(first, UNTRUSTED_LINE);
    assert_eq!(
        serde_json::from_str::<Value>(rest).unwrap(),
        search_answer()
    );
    assert!(!rest.contains('\n'), "compact JSON: {rest}");
    // A fetch keeps each item's path and rel, and the items the loopback could not place.
    let fetched = json!({"items": [{"id": "i-0001", "path": "/ctx/research/pages/a.txt", "rel": "research/pages/a.txt"}],
        "failed": [], "unplaced": [{"id": "i-0002", "origin": "https://example.org/b", "code": "integrity", "message": "the stored copy did not match", "exit": 7}],
        "requestId": "req-2"});
    stand.push("/v1/fetch", Answer::json(200, &fetched));
    let a = call(
        &rig,
        2,
        "web_fetch",
        json!({"urls": ["https://example.org/a", "https://example.org/b"]}),
    )
    .await;
    let text = text_of(&a);
    let (first, rest) = text.split_once('\n').unwrap();
    assert_eq!(first, UNTRUSTED_LINE);
    let v: Value = serde_json::from_str(rest).unwrap();
    assert_eq!(v["items"][0]["path"], "/ctx/research/pages/a.txt");
    assert_eq!(v["items"][0]["rel"], "research/pages/a.txt");
    assert_eq!(v["unplaced"][0]["code"], "integrity");
    // A job that succeeded at once.
    let mut done = job("succeeded");
    done["item"] = json!({"id": "i-0003", "path": "/ctx/research/repos/acme__widgets"});
    stand.push("/v1/repo", Answer::json(200, &done));
    let a = call(
        &rig,
        3,
        "repo_download",
        json!({"url": "https://github.com/acme/widgets"}),
    )
    .await;
    let text = text_of(&a);
    assert!(text.starts_with(&format!("{UNTRUSTED_LINE}\n{{")), "{text}");
    assert!(!text.contains(PENDING), "{text}");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn i514_a_pending_job_names_job_wait_before_the_json() {
    let stand = Stand::start().await;
    let rig = ToolRig::start(web_backends(stand.loopback()), 7_500).await;
    let mut pending = job("pending");
    pending["pollAfterMs"] = json!(1000);
    for path in ["/v1/repo", "/v1/wait"] {
        stand.push(path, Answer::json(202, &pending));
    }
    let from_repo = text_of(
        &call(
            &rig,
            1,
            "repo_download",
            json!({"url": "https://github.com/acme/widgets"}),
        )
        .await,
    );
    let from_wait =
        text_of(&call(&rig, 2, "job_wait", json!({"jobId": "j-0123456789abcdef"})).await);
    for text in [from_repo, from_wait] {
        let lines: Vec<&str> = text.splitn(3, '\n').collect();
        assert_eq!(lines[0], UNTRUSTED_LINE, "{text}");
        assert_eq!(
            lines[1], "pending: call job_wait with jobId j-0123456789abcdef",
            "{text}"
        );
        assert_eq!(serde_json::from_str::<Value>(lines[2]).unwrap(), pending);
    }
    rig.stop().await;
}

/// The text of a failed call: `isError`, the text starts with `error: <word>:`, and the untrusted line is nowhere before it.
fn failure(a: &Value) -> String {
    assert_eq!(a["result"]["isError"], true, "{a}");
    let text = text_of(a);
    assert!(text.starts_with("error: "), "{text}");
    assert!(!text.contains(UNTRUSTED_LINE), "{text}");
    text
}

#[tokio::test(flavor = "multi_thread")]
async fn i514_every_loopback_error_maps_to_its_word_with_the_error_first() {
    let stand = Stand::start().await;
    let rig = ToolRig::start(web_backends(stand.loopback()), 7_500).await;
    let cases = [
        (400, "usage", 2, "usage"),
        (403, "refused_unseen_url", 3, "refused"),
        (429, "limit_searches", 4, "refused"),
        (502, "upstream_error", 5, "unavailable"),
        (502, "integrity", 7, "unavailable"),
    ];
    for (i, (status, code, exit, word)) in cases.into_iter().enumerate() {
        let body = json!({"error": {"code": code, "message": "the route said no", "exit": exit}});
        stand.push("/v1/search", Answer::json(status, &body));
        let text = failure(&call(&rig, i as u64, "web_search", json!({"query": "q"})).await);
        assert_eq!(
            text,
            format!("error: {word}: {code}: the route said no"),
            "exit {exit}"
        );
    }
    // A job that ended failed (HTTP 200) is a failure, by its error's exit code.
    let mut failed = job("failed");
    failed["error"] = json!({"code": "not_found", "message": "no such repository", "exit": 5});
    stand.push("/v1/repo", Answer::json(200, &failed));
    let text = failure(
        &call(
            &rig,
            10,
            "repo_download",
            json!({"url": "https://github.com/acme/nope"}),
        )
        .await,
    );
    assert_eq!(text, "error: unavailable: not_found: no such repository");
    failed["error"] = json!({"code": "refused_host", "message": "only GitHub", "exit": 3});
    stand.push("/v1/wait", Answer::json(200, &failed));
    let text = failure(&call(&rig, 11, "job_wait", json!({"jobId": "j-1"})).await);
    assert_eq!(text, "error: refused: refused_host: only GitHub");
    // An answer that is not JSON, and an error without its parts, are unavailable.
    stand.push("/v1/fetch", Answer::raw(200, "<html>proxy</html>"));
    let text = failure(&call(&rig, 12, "web_fetch", json!({"urls": ["https://e.org/"]})).await);
    assert!(text.starts_with("error: unavailable"), "{text}");
    assert!(
        !text.contains("proxy"),
        "no answer text is repeated: {text}"
    );
    stand.push("/v1/fetch", Answer::json(500, &json!({"nothing": 1})));
    let text = failure(&call(&rig, 13, "web_fetch", json!({"urls": ["https://e.org/"]})).await);
    assert!(text.starts_with("error: unavailable"), "{text}");
    // A success status with a body that is not the answer's shape: a job without a state.
    stand.push("/v1/wait", Answer::json(200, &json!({"jobId": "j-1"})));
    let text = failure(&call(&rig, 14, "job_wait", json!({"jobId": "j-1"})).await);
    assert!(text.starts_with("error: unavailable"), "{text}");
    // Each failed call is counted as failed or refused, never as a success.
    let s = rig.shared.stats();
    assert_eq!(s.failed + s.refused, 10, "{s:?}");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn i514_a_loopback_that_is_not_there_is_unavailable() {
    // A port this process may connect to that nothing listens on, held for the whole test so no other process takes it.
    let held = common::reachable_unlistened_port();
    let gone = held.local_addr().unwrap();
    let loopback = Loopback::parse(&format!("http://{gone}")).unwrap();
    let rig = ToolRig::start(web_backends(loopback), 7_500).await;
    for (i, (tool, args)) in [
        ("web_search", json!({"query": "q"})),
        ("web_fetch", json!({"urls": ["https://e.org/"]})),
        ("repo_download", json!({"url": "https://github.com/a/b"})),
        ("job_wait", json!({"jobId": "j-1"})),
    ]
    .into_iter()
    .enumerate()
    {
        let text = failure(&call(&rig, i as u64, tool, args).await);
        assert!(text.starts_with("error: unavailable: "), "{tool}: {text}");
        assert!(
            !text.contains(&gone.port().to_string()),
            "{tool}: no address in the text: {text}"
        );
    }
    rig.stop().await;
    drop(held);
}
