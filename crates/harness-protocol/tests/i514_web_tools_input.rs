//! Issue 514: the parsers of the four web tools take a model's arguments the way `CodeSearchInput::from_arguments` does: an unknown
//! member is refused and named, a member's snake_case spelling is that member, `null` is a member left out, and every bound the input schema
//! states is accepted at its edge and refused one step beyond it. No refusal repeats a value.
#![allow(clippy::unwrap_used)]

use harness_protocol::tools::{
    JobWaitInput, RepoDownloadInput, TOOLS, ToolInputError, WebFetchInput, WebSearchInput,
};
use serde_json::{Map, Value, json};

type Parse = fn(&Value) -> Result<(), ToolInputError>;

fn web_search(v: &Value) -> Result<(), ToolInputError> {
    WebSearchInput::from_arguments(v).map(|_| ())
}
fn web_fetch(v: &Value) -> Result<(), ToolInputError> {
    WebFetchInput::from_arguments(v).map(|_| ())
}
fn repo_download(v: &Value) -> Result<(), ToolInputError> {
    RepoDownloadInput::from_arguments(v).map(|_| ())
}
fn job_wait(v: &Value) -> Result<(), ToolInputError> {
    JobWaitInput::from_arguments(v).map(|_| ())
}

/// Each tool with its parser and the smallest valid arguments.
fn tools() -> Vec<(&'static str, Parse, Value)> {
    vec![
        ("web_search", web_search as Parse, json!({"query": "rust"})),
        (
            "web_fetch",
            web_fetch,
            json!({"urls": ["https://example.org/a"]}),
        ),
        (
            "repo_download",
            repo_download,
            json!({"url": "https://github.com/acme/widgets"}),
        ),
        ("job_wait", job_wait, json!({"jobId": "j-0123456789abcdef"})),
    ]
}

fn with(base: &Value, member: &str, v: Value) -> Value {
    let mut m: Map<String, Value> = base.as_object().unwrap().clone();
    m.insert(member.to_string(), v);
    Value::Object(m)
}

#[test]
fn i514_each_web_input_refuses_an_unknown_member_and_names_it_without_its_value() {
    for (name, parse, base) in tools() {
        assert!(parse(&base).is_ok(), "{name}");
        let e = parse(&with(&base, "depth", json!("advanced")))
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("unknown member depth") && e.contains("allowed:"),
            "{name}: {e}"
        );
        assert!(!e.contains("advanced"), "{name}: {e}");
        let e = parse(&with(&base, "idempotencyKey", json!("k-1")))
            .unwrap_err()
            .to_string();
        assert!(e.contains("unknown member idempotencyKey"), "{name}: {e}");
        assert!(parse(&json!([1])).is_err(), "{name}: not an object");
        assert!(parse(&json!({})).is_err(), "{name}: the required member");
    }
}

#[test]
fn i514_each_web_input_takes_its_snake_case_spelling_and_refuses_both_at_once() {
    let snake = WebSearchInput::from_arguments(&json!({"query": "q", "max_results": 3, "include_domains": ["docs.rs"], "time_range": "week"})).unwrap();
    let camel = WebSearchInput::from_arguments(
        &json!({"query": "q", "maxResults": 3, "includeDomains": ["docs.rs"], "timeRange": "week"}),
    )
    .unwrap();
    assert_eq!(snake, camel);
    let e =
        WebSearchInput::from_arguments(&json!({"query": "q", "maxResults": 3, "max_results": 3}))
            .unwrap_err()
            .to_string();
    assert!(
        e.contains("maxResults and max_results are one member"),
        "{e}"
    );
    let snake = JobWaitInput::from_arguments(&json!({"job_id": "j-1"})).unwrap();
    assert_eq!(
        snake,
        JobWaitInput::from_arguments(&json!({"jobId": "j-1"})).unwrap()
    );
    // `null` is a member left out.
    let left_out =
        WebFetchInput::from_arguments(&json!({"urls": ["https://e.org/"], "query": null})).unwrap();
    assert_eq!(
        left_out,
        WebFetchInput::from_arguments(&json!({"urls": ["https://e.org/"]})).unwrap()
    );
}

/// What no schema bound states and the research request still refuses: a host name in `includeDomains`, a `..` in a `ref` or a path, a
/// token of a job id. The adapter never sends what the loopback would refuse.
#[test]
fn i514_each_web_input_refuses_what_its_research_request_refuses() {
    let bad = [
        json!({"query": "   "}),
        json!({"query": "q", "includeDomains": ["not a host"]}),
    ];
    for v in bad {
        assert!(web_search(&v).is_err(), "{v}");
    }
    assert!(web_fetch(&json!({"urls": [""]})).is_err());
    assert!(
        web_fetch(&json!({"urls": ["https://e.org/".to_string() + &"a".repeat(2048)]})).is_err()
    );
    for v in [
        json!({"url": "https://github.com/a/b", "ref": "../main"}),
        json!({"url": "https://github.com/a/b", "ref": "-x"}),
        json!({"url": "https://github.com/a/b", "paths": ["/etc"]}),
        json!({"url": "https://github.com/a/b", "paths": ["a/../b"]}),
        json!({"url": ""}),
    ] {
        assert!(repo_download(&v).is_err(), "{v}");
    }
    assert!(repo_download(&json!({"url": "https://github.com/a/b", "ref": "v1.2/x_y-z", "paths": ["src", "docs/a.md"]})).is_ok());
    for v in [json!({"jobId": "j 1"}), json!({"jobId": "j/1"})] {
        assert!(job_wait(&v).is_err(), "{v}");
    }
}

/// Every numeric, length, list and word bound of each schema, at its edge and one step beyond it, through the parser.
#[test]
fn i514_the_schema_bounds_are_the_bounds_each_web_parser_enforces() {
    let mut checked = 0;
    for (name, parse, base) in tools() {
        let spec = TOOLS.iter().find(|t| t.name.as_str() == name).unwrap();
        let schema = (spec.input_schema)();
        for (member, prop) in schema["properties"].as_object().unwrap() {
            if let (Some(lo), Some(hi)) = (prop["minimum"].as_i64(), prop["maximum"].as_i64()) {
                assert!(
                    parse(&with(&base, member, json!(lo))).is_ok(),
                    "{name}.{member}={lo}"
                );
                assert!(
                    parse(&with(&base, member, json!(hi))).is_ok(),
                    "{name}.{member}={hi}"
                );
                assert!(
                    parse(&with(&base, member, json!(lo - 1))).is_err(),
                    "{name}.{member}"
                );
                assert!(
                    parse(&with(&base, member, json!(hi + 1))).is_err(),
                    "{name}.{member}"
                );
                checked += 1;
            }
            if let Some(hi) = prop["maxLength"].as_u64() {
                let lo = prop["minLength"].as_u64().unwrap_or(0);
                // Letters pass every member's own rule (a token, a ref, text), so only the length decides; a query counts characters.
                let unit = if member == "query" { "é" } else { "a" };
                let fill = |n: u64| unit.repeat(n as usize);
                assert!(
                    parse(&with(&base, member, json!(fill(hi)))).is_ok(),
                    "{name}.{member} at {hi}"
                );
                assert!(
                    parse(&with(&base, member, json!(fill(hi + 1)))).is_err(),
                    "{name}.{member} past {hi}"
                );
                if lo > 0 {
                    assert!(
                        parse(&with(&base, member, json!(fill(lo - 1)))).is_err(),
                        "{name}.{member} below {lo}"
                    );
                }
                checked += 1;
            }
            if let Some(hi) = prop["maxItems"].as_u64() {
                let lo = prop["minItems"].as_u64().unwrap_or(0);
                let item = |i: u64| match member.as_str() {
                    "urls" => format!("https://example.org/{i}"),
                    "includeDomains" => format!("d{i}.example.org"),
                    _ => format!("p{i}"),
                };
                let items = |n: u64| (0..n).map(item).collect::<Vec<_>>();
                assert!(
                    parse(&with(&base, member, json!(items(hi)))).is_ok(),
                    "{name}.{member} with {hi}"
                );
                assert!(
                    parse(&with(&base, member, json!(items(hi + 1)))).is_err(),
                    "{name}.{member} with {}",
                    hi + 1
                );
                if lo > 0 {
                    assert!(
                        parse(&with(&base, member, json!(items(lo - 1)))).is_err(),
                        "{name}.{member} with {}",
                        lo - 1
                    );
                }
                checked += 1;
            }
            if let Some(words) = prop["enum"].as_array() {
                for w in words {
                    assert!(
                        parse(&with(&base, member, w.clone())).is_ok(),
                        "{name}.{member}={w}"
                    );
                }
                assert!(
                    parse(&with(&base, member, json!("decade"))).is_err(),
                    "{name}.{member}"
                );
                checked += 1;
            }
        }
    }
    // web_search: query, maxResults, includeDomains, timeRange; web_fetch: urls, query; repo_download: ref, paths; job_wait: jobId.
    assert_eq!(checked, 9);
}

/// A word outside `timeRange`'s list is refused naming the member and its words, as every other wrong member is, and never repeats the value.
#[test]
fn i514_a_time_range_outside_its_words_names_the_member_and_the_words() {
    let e = WebSearchInput::from_arguments(&json!({"query": "q", "timeRange": "decade-9"}))
        .unwrap_err()
        .to_string();
    assert_eq!(e, "timeRange: must be one of day, week, month, year");
    let e = WebSearchInput::from_arguments(&json!({"query": "q", "time_range": 7}))
        .unwrap_err()
        .to_string();
    assert_eq!(e, "time_range: must be one of day, week, month, year");
}
