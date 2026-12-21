//! Issue 514 review: the web tools carry the research API's own `<code>: <message>` sentence as the detail of a failure, the one exception to the
//! template rule of the tool server's failure contract. The contract texts (`result.rs`, `backend.rs`, the tools entry of the module's AGENTS.md)
//! point at the file that holds the exception, and the sentence arrives cleaned: one line of at most `DETAIL_MAX_CHARS` characters.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::tools_support;
#[allow(unused_imports)]
use crate::web_tools_support;

use agentd::direct::tools::result::DETAIL_MAX_CHARS;
use common::repo_root;
use serde_json::json;
use tools_support::{request, rpc, text_of};
use web_tools_support::{Answer, Stand, ToolRig, web_backends};

const TOOLS_DIR: &str = "crates/agentd/src/direct/tools";

#[test]
fn i514_the_failure_contract_texts_point_at_the_file_of_the_web_tools() {
    let root = repo_root();
    assert!(root.join(TOOLS_DIR).join("web.rs").is_file());
    let module_text = |file: &str| -> String {
        std::fs::read_to_string(root.join(TOOLS_DIR).join(file))
            .unwrap()
            .lines()
            .filter_map(|l| l.strip_prefix("//!"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    for file in ["result.rs", "backend.rs"] {
        assert!(
            module_text(file).contains("`web.rs`"),
            "{file}: its module text does not name the file of the web tools"
        );
    }
    let agents = std::fs::read_to_string(root.join("crates/agentd/src/direct/AGENTS.md")).unwrap();
    let entry = agents
        .lines()
        .find(|l| l.starts_with("- `tools/result.rs`:"))
        .expect("the tools entry of result.rs");
    assert!(entry.contains("`tools/web.rs`"), "{entry}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i514_a_research_sentence_arrives_as_one_line_of_at_most_the_detail_cap() {
    let stand = Stand::start().await;
    let rig = ToolRig::start(web_backends(stand.loopback()), 7_500).await;
    let message = format!("first line\nsecond\tline {}", "m".repeat(1_000));
    let body = json!({"error": {"code": "upstream_error", "message": message, "exit": 5}});
    stand.push("/v1/search", Answer::json(502, &body));
    let answer = rpc(
        rig.addr,
        &request(
            json!(1),
            "tools/call",
            json!({"name": "web_search", "arguments": {"query": "q"}}),
        ),
    )
    .await
    .json();
    assert_eq!(answer["result"]["isError"], true, "{answer}");
    let text = text_of(&answer);
    let detail = text
        .strip_prefix("error: unavailable: ")
        .unwrap_or_else(|| panic!("{text}"));
    assert!(
        detail.starts_with("upstream_error: first line second line m"),
        "{detail}"
    );
    assert!(!text.contains(['\n', '\t']), "{text}");
    assert_eq!(detail.chars().count(), DETAIL_MAX_CHARS, "{detail}");
    rig.stop().await;
}
