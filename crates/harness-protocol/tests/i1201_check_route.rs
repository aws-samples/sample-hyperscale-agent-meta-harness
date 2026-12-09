//! Issue 1201 (protocol 1.82.0): the route `POST /v1/direct/runs/check` (`checkDirectRun`) takes the body of a start and answers what the
//! stage would say about the start's repository: the target, whether it is admissible, the reasons in the start's order (`rule`, `message`)
//! and, for a `--new-repo` name refused for its form, what `--repo` of the same name would get (`asRepo`).
#![allow(clippy::unwrap_used)]

use harness_protocol::api::V1_ROUTES;
use harness_protocol::export::all_schemas;
use serde_json::Value;

fn openapi_v1() -> Value {
    all_schemas()
        .into_iter()
        .find(|(n, _)| *n == "openapi-v1.json")
        .unwrap()
        .1
}

/// The definition a `$ref` names.
fn resolve<'a>(doc: &'a Value, schema: &'a Value) -> &'a Value {
    match schema.get("$ref").and_then(Value::as_str) {
        Some(r) => {
            let name = r.rsplit('/').next().unwrap();
            &doc["components"]["schemas"][name]
        }
        None => schema,
    }
}

#[test]
fn i1201_the_check_route_is_in_the_table_with_its_operation_id() {
    let route = V1_ROUTES
        .iter()
        .find(|r| r.path == "/v1/direct/runs/check")
        .expect("the check route");
    assert_eq!(route.method, "POST");
    assert_eq!(route.operation_id, "checkDirectRun");
}

#[test]
fn i1201_the_check_takes_a_start_request_and_answers_target_admissible_reasons_and_as_repo() {
    let doc = openapi_v1();
    let op = &doc["paths"]["/v1/direct/runs/check"]["post"];
    assert_eq!(op["operationId"], "checkDirectRun", "{op}");
    let start = &doc["paths"]["/v1/direct/runs"]["post"];
    assert_eq!(
        op["requestBody"]["content"]["application/json"]["schema"],
        start["requestBody"]["content"]["application/json"]["schema"],
        "the body of a start"
    );
    let answer = resolve(
        &doc,
        &op["responses"]["200"]["content"]["application/json"]["schema"],
    );
    let props = answer["properties"].as_object().unwrap();
    for member in ["target", "admissible", "reasons", "asRepo"] {
        assert!(props.contains_key(member), "{member} in {answer}");
    }
    let required: Vec<&str> = answer["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(required.contains(&"admissible") && required.contains(&"reasons"));
    assert!(
        !required.contains(&"asRepo"),
        "asRepo is left out by default"
    );
    let text = doc.to_string();
    for rule in [
        "repo-names",
        "new-repo-name",
        "allowlist",
        "allowlist-target",
        "scheme",
    ] {
        assert!(
            text.contains(&format!("\"{rule}\"")),
            "the rule word {rule}"
        );
    }
}
