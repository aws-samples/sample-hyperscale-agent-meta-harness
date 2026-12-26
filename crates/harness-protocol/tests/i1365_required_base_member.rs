//! Issue 1365 (protocol 1.89.0): a run may pin the commit it starts from. `ham ... --base <branch>@<commit>` splits the value with the one
//! function [`parse_base_pin`]: when the text after the last `@` is 40 hex characters it is the required commit (kept in lower case) and the
//! text before it is the branch; 7 to 39 hex characters are refused in one sentence that asks for the full commit; any other text is the
//! branch, `@` included, as before. The start request gains the optional `requiredBaseSha` (40 lowercase hex, [`required_base_sha_ok`]),
//! left out when absent, so a request without it is byte for byte one of 1.88.0. The Run item stores it and the run's summary names it.
//! A worker image of 1.88.0 does not read the member, so the image row of 1.89.0 reads it and the row of 1.88.0 does not.

#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::{RunSummary, StartDirectRunRequest};
use harness_protocol::direct::{BasePin, BasePinError, parse_base_pin, required_base_sha_ok};
use harness_protocol::image_rows::{row_of, this_build, unread_request};
use harness_protocol::store::RunItem;
use serde_json::{Value, json};

const SHA: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";

fn start(extra: Value) -> Result<StartDirectRunRequest, serde_json::Error> {
    let mut v = json!({"prompt": "Add percent_change(a, b) with tests", "target": {"mode": "repo", "repo": "cc:hamh-e2e-app"}, "model": "global.anthropic.claude-sonnet-5-5"});
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v)
}

fn pin(branch: &str, sha: Option<&str>) -> BasePin {
    BasePin {
        branch: branch.to_string(),
        required_sha: sha.map(str::to_string),
    }
}

#[test]
fn i1365_a_branch_and_a_full_commit_pin_the_start() {
    assert_eq!(
        parse_base_pin(&format!("main@{SHA}")),
        Ok(pin("main", Some(SHA)))
    );
    assert_eq!(
        parse_base_pin(&format!("release/5.72@{SHA}")),
        Ok(pin("release/5.72", Some(SHA)))
    );
}

#[test]
fn i1365_an_upper_case_commit_is_kept_in_lower_case() {
    assert_eq!(
        parse_base_pin(&format!("main@{}", SHA.to_uppercase())),
        Ok(pin("main", Some(SHA)))
    );
}

#[test]
fn i1365_the_last_at_sign_counts() {
    assert_eq!(
        parse_base_pin(&format!("a@b@{SHA}")),
        Ok(pin("a@b", Some(SHA)))
    );
}

#[test]
fn i1365_other_text_after_an_at_sign_is_part_of_the_branch() {
    for value in [
        "main",
        "feature@x",
        "team@abc",
        "main@",
        "refs/heads/main",
        &format!("main@{SHA}0"),
    ] {
        assert_eq!(parse_base_pin(value), Ok(pin(value, None)), "{value}");
    }
}

#[test]
fn i1365_a_short_commit_is_refused_in_one_sentence_that_asks_for_the_full_commit() {
    for n in [7usize, 12, 39] {
        let short = &SHA[..n];
        let e = parse_base_pin(&format!("main@{short}")).unwrap_err();
        assert_eq!(
            e,
            BasePinError::ShortCommit {
                branch: "main".into(),
                commit: short.into()
            }
        );
        let words = e.to_string();
        assert!(
            words.starts_with(&format!("--base main@{short}: ")),
            "{words}"
        );
        assert!(words.contains("the full 40-character commit"), "{words}");
        assert_eq!(words.matches(". ").count(), 0, "one sentence: {words}");
    }
}

#[test]
fn i1365_a_commit_with_no_branch_is_refused() {
    let e = parse_base_pin(&format!("@{SHA}")).unwrap_err();
    assert_eq!(e, BasePinError::NoBranch(SHA.to_string()));
    assert!(e.to_string().contains("names no branch"), "{e}");
}

#[test]
fn i1365_the_member_check_takes_40_lowercase_hex_only() {
    assert!(required_base_sha_ok(SHA));
    assert!(!required_base_sha_ok(&SHA.to_uppercase()));
    assert!(!required_base_sha_ok(&SHA[..39]));
    assert!(!required_base_sha_ok(&format!("{SHA}0")));
    assert!(!required_base_sha_ok(&"g".repeat(40)));
    assert!(!required_base_sha_ok(""));
}

#[test]
fn i1365_the_start_request_takes_required_base_sha_and_writes_it_back() {
    let r = start(json!({"baseRef": "main", "requiredBaseSha": SHA}))
        .expect("TRIGGER: the start request takes requiredBaseSha");
    assert_eq!(r.required_base_sha.as_deref(), Some(SHA));
    let back = serde_json::to_value(&r).unwrap();
    assert_eq!(back["requiredBaseSha"], json!(SHA), "{back}");
}

#[test]
fn i1365_a_request_without_the_member_is_byte_for_byte_the_request_before() {
    let plain = start(json!({"baseRef": "main"})).unwrap();
    let bytes = serde_json::to_string(&plain).unwrap();
    assert!(!bytes.contains("requiredBaseSha"), "{bytes}");
    let again: StartDirectRunRequest = serde_json::from_str(&bytes).unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), bytes);
}

#[test]
fn i1365_the_image_row_of_1_89_0_reads_the_member_and_the_row_of_1_88_0_does_not() {
    let stored =
        serde_json::to_value(start(json!({"baseRef": "main", "requiredBaseSha": SHA})).unwrap())
            .unwrap();
    // 1.90.0 (issues 1336, 1393, 1378, 439, 616, 431, 54, 1399, 1402, 1420, 1396, 1339, 1400, 1335, 603, 763, 773, 1350, 1354, 1430 and 1413), 1.91.0, 1.92.0 (issue 1490) and 1.93.0 (issue 1375) followed it; the image of this build is the newest and reads the member too, as the row of 1.89.0 does.
    assert_eq!(this_build().protocol, "1.93.0");
    assert!(
        unread_request(&stored, this_build()).is_empty(),
        "{:?}",
        unread_request(&stored, this_build())
    );
    assert!(unread_request(&stored, row_of("1.89.0").unwrap()).is_empty());
    let older = row_of("1.88.0").unwrap();
    assert!(
        unread_request(&stored, older)
            .iter()
            .any(|m| m.contains("requiredBaseSha")),
        "{:?}",
        unread_request(&stored, older)
    );
}

#[test]
fn i1365_the_run_item_and_the_summary_carry_the_required_commit() {
    let item: RunItem = serde_json::from_value(json!({
        "runId": "01K6A0000000000000000000S7", "ownerPrincipalArn": "arn:aws:sts::123456789012:assumed-role/Admin/me",
        "promptSha256": "ab".repeat(32), "target": {"mode": "repo", "repo": "cc:hamh-e2e-app"}, "baseRef": "main",
        "requiredBaseSha": SHA, "status": "active", "phase": "planning", "enginePolicyVersion": 0,
        "createdAt": "2026-12-14T10:00:00Z", "version": 1
    }))
    .unwrap();
    assert_eq!(item.required_base_sha.as_deref(), Some(SHA));
    let summary: RunSummary = serde_json::from_value(json!({
        "runId": "01K6A0000000000000000000S7", "status": "active", "phase": "planning",
        "target": {"mode": "repo", "repo": "cc:hamh-e2e-app"}, "createdAt": "2026-12-14T10:00:00Z",
        "ownerPrincipalArn": "arn:aws:sts::123456789012:assumed-role/Admin/me", "baseRef": "main", "requiredBaseSha": SHA
    }))
    .unwrap();
    assert_eq!(summary.required_base_sha.as_deref(), Some(SHA));
    let back = serde_json::to_value(&summary).unwrap();
    assert_eq!(back["requiredBaseSha"], json!(SHA));
    let mut plain = summary.clone();
    plain.required_base_sha = None;
    assert!(
        serde_json::to_value(&plain)
            .unwrap()
            .get("requiredBaseSha")
            .is_none()
    );
}

#[test]
fn i1365_the_contract_files_name_the_member() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    assert_eq!(docs["openapi-v1.json"]["info"]["version"], "1.93.0");
    let start = &docs["openapi-v1.json"]["components"]["schemas"]["StartDirectRunRequest"];
    let text = start["properties"]["requiredBaseSha"]["description"]
        .as_str()
        .unwrap_or_default();
    assert!(
        text.contains("1.89.0") && text.contains("issue 1365"),
        "{}",
        start["properties"]
    );
}
