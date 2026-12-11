//! Issue 1271, point 4: `ham doctor` with several backends lists every backend's allowlist, each backend's entries under that backend's own
//! `allowlist` line, and `--json` names the backend of each entry. A backend whose allowlist cannot be read has its FAIL line and no entries;
//! the others keep theirs. A client with one backend prints and writes what it always did. The compiled `ham` against loopback stand-ins.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::stages;

use serde_json::Value;
use stages::doctor::{Spec, config, entries_under, ham, home, serve};

/// `ham doctor` and `ham doctor --json` of two backends, `default` and `spare`.
async fn two(label: &str, work: Spec, spare: Spec) -> (stages::doctor::Ran, stages::doctor::Ran) {
    let w = serve(work).await;
    let s = serve(spare).await;
    let h = home(
        label,
        &config(&[("default", &w, None), ("spare", &s, None)]),
    );
    (
        ham(&h, &["doctor"]).await,
        ham(&h, &["doctor", "--json"]).await,
    )
}

fn backends_of(json: &str) -> Vec<(String, String)> {
    let v: Value = serde_json::from_str(json.trim()).unwrap();
    v["allowlist"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["backend"].as_str().unwrap_or("<none>").to_string(),
                e["target"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_doctor_prints_each_backends_entries_under_its_own_allowlist_line() {
    let (plain, json) = two(
        "lists",
        Spec::healthy(
            "111111111111",
            &["cc:hamh-e2e-work-a", "cc:hamh-e2e-work-b"],
        ),
        Spec::healthy("222222222222", &["cc:hamh-e2e-spare-a"]),
    )
    .await;
    println!("{}", plain.out);
    assert_eq!(plain.code, 0, "{}{}", plain.out, plain.err);
    assert_eq!(
        entries_under(&plain.out, "PASS allowlist default: 2 entries"),
        ["cc:hamh-e2e-work-a", "cc:hamh-e2e-work-b"],
        "{}",
        plain.out
    );
    assert_eq!(
        entries_under(&plain.out, "PASS allowlist spare: 1 entries"),
        ["cc:hamh-e2e-spare-a"],
        "the second backend's entries are listed under its own line:\n{}",
        plain.out
    );
    assert_eq!(
        plain.out.matches("cc:hamh-e2e-").count(),
        3,
        "{}",
        plain.out
    );
    assert_eq!(json.code, 0, "{}{}", json.out, json.err);
    let pair = |b: &str, t: &str| (b.to_string(), t.to_string());
    assert_eq!(
        backends_of(&json.out),
        [
            pair("default", "cc:hamh-e2e-work-a"),
            pair("default", "cc:hamh-e2e-work-b"),
            pair("spare", "cc:hamh-e2e-spare-a"),
        ],
        "--json names the backend of each entry: {}",
        json.out
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_doctor_a_backend_whose_allowlist_cannot_be_read_leaves_the_others_entries() {
    let refused = Spec {
        repos: None,
        ..Spec::healthy("111111111111", &[])
    };
    let (plain, json) = two(
        "refused",
        refused,
        Spec::healthy(
            "222222222222",
            &["cc:hamh-e2e-spare-a", "cc:hamh-e2e-spare-b"],
        ),
    )
    .await;
    println!("{}", plain.out);
    assert_eq!(plain.code, 1, "{}{}", plain.out, plain.err);
    let fail = plain
        .out
        .lines()
        .find(|l| l.starts_with("FAIL allowlist default: "))
        .unwrap_or_else(|| panic!("{}", plain.out));
    assert!(fail.contains("HTTP 403"), "{fail}");
    assert!(
        entries_under(&plain.out, "FAIL allowlist default: ").is_empty(),
        "{}",
        plain.out
    );
    assert_eq!(
        entries_under(&plain.out, "PASS allowlist spare: 2 entries"),
        ["cc:hamh-e2e-spare-a", "cc:hamh-e2e-spare-b"],
        "{}",
        plain.out
    );
    let pair = |t: &str| ("spare".to_string(), t.to_string());
    assert_eq!(
        backends_of(&json.out),
        [pair("cc:hamh-e2e-spare-a"), pair("cc:hamh-e2e-spare-b")],
        "{}",
        json.out
    );
}

/// Guard, green on the base too: one backend prints its entries under its one allowlist line and `--json` writes them with no backend member.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1271_doctor_with_one_backend_prints_and_writes_what_it_did() {
    let only = serve(Spec::healthy(
        "111111111111",
        &["cc:hamh-e2e-one-a", "cc:hamh-e2e-one-b"],
    ))
    .await;
    let h = home("one", &config(&[("default", &only, None)]));
    let plain = ham(&h, &["doctor"]).await;
    assert_eq!(plain.code, 0, "{}{}", plain.out, plain.err);
    assert_eq!(
        entries_under(&plain.out, "PASS allowlist 2 entries"),
        ["cc:hamh-e2e-one-a", "cc:hamh-e2e-one-b"],
        "{}",
        plain.out
    );
    assert!(!plain.out.contains("default: "), "{}", plain.out);
    let json = ham(&h, &["doctor", "--json"]).await;
    let v: Value = serde_json::from_str(json.out.trim()).unwrap();
    let entries = v["allowlist"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "{}", json.out);
    for e in entries {
        let mut keys: Vec<&str> = e.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["addedAt", "addedBy", "target"], "{}", json.out);
    }
}
