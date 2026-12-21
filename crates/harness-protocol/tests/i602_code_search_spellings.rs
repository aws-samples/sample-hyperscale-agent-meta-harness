//! Issue 602: the spellings `code_search` takes, and what a refusal names.
//!
//! A model that writes a member of the tool in snake_case (`max_results` for `maxResults`) gets the same member, with the same checks. Two spellings
//! of one member in one call are refused and the text names both. Any other unknown member stays refused, and the text names it when its name is
//! 1 to 40 letters, digits and `_`, else it says "a member". No text holds a value. The published input schema does not change: no alias
//! appears in it, and its canonical text is byte-equal to the base's (`fixtures/i602-tools-list-base.json`, written from the base commit).
#![allow(clippy::unwrap_used)]

use harness_protocol::export::canonical;
use harness_protocol::tools::{CodeSearchInput, ToolInputError, tools_list_result};
use serde_json::{Map, Value, json};

/// A stand-in for a secret, built at run time so that no secret-shaped text is committed.
fn secret() -> String {
    ["sk", "live", &"Q7x".repeat(8)].join("-")
}

fn parse(v: Value) -> Result<CodeSearchInput, ToolInputError> {
    CodeSearchInput::from_arguments(&v)
}

fn refused(v: Value) -> String {
    let rendered = v.to_string();
    parse(v)
        .expect_err(&format!("should be refused: {rendered}"))
        .to_string()
}

fn object(pairs: &[(&str, Value)]) -> Value {
    let mut m = Map::new();
    for (k, v) in pairs {
        m.insert((*k).to_string(), v.clone());
    }
    Value::Object(m)
}

const ALLOWED: [&str; 11] = [
    "pattern",
    "fixed",
    "paths",
    "glob",
    "maxResults",
    "maxPerFile",
    "filesOnly",
    "count",
    "context",
    "includeHidden",
    "includeIgnored",
];

#[test]
fn i602_snake_case_spellings_are_taken_as_their_members() {
    let snake = parse(
        json!({"pattern": "fn main", "max_results": 7, "max_per_file": 2, "files_only": true}),
    )
    .unwrap();
    let camel =
        parse(json!({"pattern": "fn main", "maxResults": 7, "maxPerFile": 2, "filesOnly": true}))
            .unwrap();
    assert_eq!(snake, camel);
    assert_eq!(
        (
            snake.max_results(),
            snake.max_per_file(),
            snake.files_only()
        ),
        (7, 2, true)
    );
    let hidden =
        parse(json!({"pattern": "a", "include_hidden": true, "include_ignored": true})).unwrap();
    assert!(hidden.include_hidden() && hidden.include_ignored());
    // A snake_case spelling is written back under its camelCase name.
    assert_eq!(
        serde_json::to_value(&snake).unwrap(),
        json!({"pattern": "fn main", "maxResults": 7, "maxPerFile": 2, "filesOnly": true})
    );
}

#[test]
fn i602_a_snake_case_spelling_has_the_checks_of_its_member_and_is_named_as_sent() {
    for (member, bad) in [
        ("max_results", json!(0)),
        ("max_results", json!(201)),
        ("max_results", json!("20")),
        ("max_per_file", json!(51)),
        ("files_only", json!("yes")),
    ] {
        let text = refused(object(&[("pattern", json!("a")), (member, bad.clone())]));
        assert!(
            text.starts_with(&format!("{member}: ")),
            "{member} = {bad}: {text}"
        );
    }
    let text = refused(json!({"pattern": "a", "files_only": true, "count": true}));
    assert!(
        text.contains("filesOnly") && text.contains("count"),
        "{text}"
    );
}

#[test]
fn i602_both_spellings_of_one_member_are_refused_naming_both() {
    for (camel, snake) in [
        ("maxResults", "max_results"),
        ("maxPerFile", "max_per_file"),
        ("filesOnly", "files_only"),
        ("includeHidden", "include_hidden"),
        ("includeIgnored", "include_ignored"),
    ] {
        let value = if camel.starts_with("max") {
            json!(5)
        } else {
            json!(true)
        };
        let text = refused(object(&[
            ("pattern", json!("a")),
            (camel, value.clone()),
            (snake, value),
        ]));
        assert!(text.contains(camel) && text.contains(snake), "{text}");
        assert!(!text.contains("unknown member"), "{text}");
    }
}

#[test]
fn i602_an_unknown_member_is_named_and_the_allowed_members_are_listed() {
    for name in ["query", "regex", "path", "max_count", "Pattern", "x1"] {
        let text = refused(object(&[("pattern", json!("a")), (name, json!("q"))]));
        assert!(
            text.starts_with(&format!("unknown member {name} (allowed: ")),
            "{name}: {text}"
        );
        for allowed in ALLOWED {
            assert!(
                text.contains(allowed),
                "{name}: {allowed} is missing: {text}"
            );
        }
    }
    // With no pattern, the unknown member is what the model has to change.
    let text = refused(json!({"query": "fn main"}));
    assert!(text.starts_with("unknown member query "), "{text}");
    // Forty characters are named; forty-one are not, and neither is a name with another character.
    let forty = "a".repeat(40);
    assert!(refused(object(&[("pattern", json!("a")), (&forty, json!(1))])).contains(&forty));
    for odd in [
        "a".repeat(41),
        "max-results".to_string(),
        "max results".to_string(),
        "é".to_string(),
    ] {
        let text = refused(object(&[("pattern", json!("a")), (&odd, json!(1))]));
        assert!(!text.contains(&odd), "{odd}: {text}");
        assert!(
            text.starts_with("unknown member: a member whose name"),
            "{odd}: {text}"
        );
        assert!(text.contains("(allowed: pattern, "), "{odd}: {text}");
    }
}

#[test]
fn i602_no_refusal_holds_a_value() {
    let s = secret();
    let cases = [
        // A value under an unknown member, under a known member and under a snake_case spelling.
        object(&[("pattern", json!("a")), ("query", json!(s))]),
        object(&[("query", json!(s))]),
        object(&[("pattern", json!("a")), ("max_results", json!(s))]),
        object(&[("pattern", json!("a")), ("maxResults", json!(s))]),
        object(&[("pattern", json!("a")), ("paths", json!(s))]),
        // A member name that holds a value: not letters, digits and `_` only, or longer than 40 characters.
        object(&[("pattern", json!("a")), (&format!("token={s}"), json!(1))]),
        object(&[
            ("pattern", json!("a")),
            (&format!("Authorization: Bearer {s}"), json!(1)),
        ]),
        object(&[
            ("pattern", json!("a")),
            (&s.replace('-', "_").repeat(2), json!(1)),
        ]),
        object(&[("pattern", json!("a")), (&format!("{s}\n"), json!(1))]),
    ];
    for v in cases {
        let rendered = v.to_string();
        let text = refused(v);
        assert!(
            !text.contains(&s),
            "{rendered}: the message holds a value: {text}"
        );
        assert!(
            !text.contains("Q7xQ7x"),
            "{rendered}: the message holds part of a value: {text}"
        );
        assert!(!text.contains('\n'), "{text}");
        assert!(
            text.contains("(allowed: ") || text.contains("must be"),
            "{rendered}: {text}"
        );
    }
}

#[test]
fn i602_no_alias_is_shown_and_the_shown_members_are_the_allowed_ones() {
    // What holds for every valid tool list, also after the re-pin `tests/tools_table.rs` documents: no snake_case spelling a call may use is shown to
    // a model, and the members a model is shown are exactly the ones a refusal lists as allowed.
    let now = serde_json::to_string(&canonical(&tools_list_result())).unwrap();
    for alias in [
        "max_results",
        "max_per_file",
        "files_only",
        "include_hidden",
        "include_ignored",
    ] {
        assert!(!now.contains(alias), "{alias} is shown to a model: {now}");
    }
    let list = tools_list_result();
    let props = list["tools"][0]["inputSchema"]["properties"]
        .as_object()
        .unwrap();
    let mut shown: Vec<&str> = props.keys().map(String::as_str).collect();
    let mut allowed = ALLOWED.to_vec();
    shown.sort_unstable();
    allowed.sort_unstable();
    assert_eq!(shown, allowed);
    let text = refused(json!({"pattern": "a", "nope": 1}));
    assert!(
        text.ends_with(&format!("(allowed: {})", ALLOWED.join(", "))),
        "{text}"
    );
}

#[test]
fn i602_the_tools_list_canonical_text_is_the_bases() {
    // Written from `canonical(&tools_list_result())` of the base commit. A later
    // change of the tool text that re-pins `TOOLS_LIST_SHA256` in `tests/tools_table.rs` rewrites this fixture with it. Issue 514 did: the
    // fixture is the five-tool list of protocol 1.91.0, whose `code_search` entry is byte for byte the base's.
    let base = include_str!("fixtures/i602-tools-list-base.json");
    let now = serde_json::to_string(&canonical(&tools_list_result())).unwrap();
    assert_eq!(now, base);
    assert!(!now.contains("max_results") && !now.contains("files_only"));
}
