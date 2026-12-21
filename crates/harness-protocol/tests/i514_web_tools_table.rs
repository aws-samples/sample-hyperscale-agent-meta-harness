//! Issue 514 (protocol 1.91.0): the four web tools of the harness's own tool server, `web_search`, `web_fetch`, `repo_download` and `job_wait`,
//! join the table after `code_search`. Each is an adapter over the research module's loopback API, so its input takes the members of the research
//! request it is sent as, with the bounds of that request (`harness_protocol::research`), and nothing the loopback would refuse or the engine
//! should not choose (`depth`, `idempotencyKey`, `timeoutS`). Each description says that what the tool returns is third-party text, read as data.
#![allow(clippy::unwrap_used)]

use harness_protocol::research::{
    MAX_FETCH_URLS, MAX_INCLUDE_DOMAINS, MAX_JOB_ID_CHARS, MAX_REF_CHARS, MAX_REPO_PATHS,
    MAX_SEARCH_RESULTS, ResearchLimits,
};
use harness_protocol::tools::{
    DESCRIPTION_MAX, SERVER_NAME, TOOLS, ToolName, ToolSpec, contract_schema, is_tool_word,
};
use serde_json::{Value, json};

const WEB_TOOLS: [&str; 4] = ["web_search", "web_fetch", "repo_download", "job_wait"];
const ENGINE_WORDS: [&str; 5] = ["cline", "opencode", "pi", "kiro", "codex"];

fn spec(name: &str) -> &'static ToolSpec {
    TOOLS
        .iter()
        .find(|t| t.name.as_str() == name)
        .unwrap_or_else(|| panic!("{name} is not in the table"))
}

fn schema(name: &str) -> Value {
    (spec(name).input_schema)()
}

fn names(schema: &Value) -> Vec<String> {
    schema["properties"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect()
}

#[test]
fn i514_the_table_lists_five_tools_in_order() {
    let in_table: Vec<&str> = TOOLS.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(
        in_table,
        [
            "code_search",
            "web_search",
            "web_fetch",
            "repo_download",
            "job_wait"
        ]
    );
    let all: Vec<&str> = ToolName::ALL.iter().map(|n| n.as_str()).collect();
    assert_eq!(all, in_table, "ToolName::ALL and TOOLS agree");
    for name in WEB_TOOLS {
        let tool = ToolName::from_word(name).unwrap_or_else(|| panic!("{name}"));
        assert_eq!(tool.as_str(), name);
        assert!(is_tool_word(name), "{name}");
        assert!(format!("{SERVER_NAME}__{name}").len() < 64, "{name}");
    }
    for not_a_tool in [
        "ham__web_fetch",
        "ham_web_fetch",
        "Web_Search",
        "web-search",
        "web_fetchx",
        "job_wait ",
    ] {
        assert_eq!(ToolName::from_word(not_a_tool), None, "{not_a_tool:?}");
    }
}

#[test]
fn i514_every_web_tool_description_is_short_holds_no_engine_word_and_marks_its_result_untrusted() {
    for name in WEB_TOOLS {
        let d = spec(name).description;
        let n = d.chars().count();
        assert!((1..=DESCRIPTION_MAX).contains(&n), "{name}: {n} characters");
        let lower = d.to_ascii_lowercase();
        for word in lower.split(|c: char| !c.is_ascii_alphanumeric()) {
            assert!(!ENGINE_WORDS.contains(&word), "{name} names {word}");
        }
        assert!(
            lower.contains("third-party text") && lower.contains("as data"),
            "{name}: the description says the result is third-party text read as data: {d}"
        );
    }
}

/// Every input schema of a web tool is a strict object whose members and bounds are those of the research request the adapter sends.
#[test]
fn i514_each_web_input_schema_is_strict_with_the_bounds_of_its_research_request() {
    let query_chars = u64::from(ResearchLimits::default().query_chars);
    for name in WEB_TOOLS {
        let s = schema(name);
        assert_eq!(s["type"], "object", "{name}");
        assert_eq!(s["additionalProperties"], json!(false), "{name}");
        assert!(
            s.get("$schema").is_none() && s.get("title").is_none(),
            "{name}"
        );
        for left_out in ["depth", "idempotencyKey", "timeoutS"] {
            assert!(
                s["properties"].get(left_out).is_none(),
                "{name} has {left_out}"
            );
        }
        for (member, prop) in s["properties"].as_object().unwrap() {
            assert!(prop["type"].is_string(), "{name}.{member}: one type word");
            assert!(
                prop["description"].as_str().is_some_and(|d| !d.is_empty()),
                "{name}.{member} needs a description"
            );
        }
    }
    let s = schema("web_search");
    assert_eq!(
        names(&s),
        ["includeDomains", "maxResults", "query", "timeRange"]
    );
    assert_eq!(s["required"], json!(["query"]));
    let p = &s["properties"];
    assert_eq!(
        (&p["query"]["minLength"], &p["query"]["maxLength"]),
        (&json!(1), &json!(query_chars))
    );
    assert_eq!(
        (
            &p["maxResults"]["minimum"],
            &p["maxResults"]["maximum"],
            &p["maxResults"]["default"]
        ),
        (&json!(1), &json!(MAX_SEARCH_RESULTS), &json!(5))
    );
    assert_eq!(p["includeDomains"]["maxItems"], json!(MAX_INCLUDE_DOMAINS));
    assert_eq!(
        p["timeRange"]["enum"],
        json!(["day", "week", "month", "year"])
    );

    let s = schema("web_fetch");
    assert_eq!(names(&s), ["query", "urls"]);
    assert_eq!(s["required"], json!(["urls"]));
    let p = &s["properties"];
    assert_eq!(
        (&p["urls"]["minItems"], &p["urls"]["maxItems"]),
        (&json!(1), &json!(MAX_FETCH_URLS))
    );
    assert_eq!(p["query"]["maxLength"], json!(query_chars));

    let s = schema("repo_download");
    assert_eq!(names(&s), ["paths", "ref", "url"]);
    assert_eq!(s["required"], json!(["url"]));
    let p = &s["properties"];
    assert_eq!(p["paths"]["maxItems"], json!(MAX_REPO_PATHS));
    assert_eq!(
        (&p["ref"]["minLength"], &p["ref"]["maxLength"]),
        (&json!(1), &json!(MAX_REF_CHARS))
    );

    let s = schema("job_wait");
    assert_eq!(names(&s), ["jobId"]);
    assert_eq!(s["required"], json!(["jobId"]));
    let p = &s["properties"];
    assert_eq!(
        (&p["jobId"]["minLength"], &p["jobId"]["maxLength"]),
        (&json!(1), &json!(MAX_JOB_ID_CHARS))
    );
}

#[test]
fn i514_the_contract_document_holds_a_descriptor_for_each_web_tool() {
    let doc = contract_schema();
    for (name, key) in [
        ("web_search", "webSearchDescriptor"),
        ("web_fetch", "webFetchDescriptor"),
        ("repo_download", "repoDownloadDescriptor"),
        ("job_wait", "jobWaitDescriptor"),
    ] {
        let d = &doc["$defs"][key];
        assert_eq!(d["properties"]["name"]["const"], name, "{key}");
        assert_eq!(
            d["properties"]["description"]["const"],
            spec(name).description
        );
        assert_eq!(d["properties"]["inputSchema"], schema(name));
    }
    let one_of = doc["properties"]["tools"]["items"]["oneOf"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(one_of, 5);
}
