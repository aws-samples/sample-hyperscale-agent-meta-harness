//! Issue 431 (protocol 1.90.0): the research manifest did not carry each file's normalised hash, so the delivery validator unpacked every
//! stored repository again to compute it. `ManifestFile` gains the optional `normSha256`, the SHA-256 of the file's normalised bytes
//! (`research_copy::normalised_sha256_hex`), left out when absent. The item's index hash (`ItemManifest::sha256`) leaves the member out:
//! a manifest without it hashes as in 1.89.0, and a worker of 1.89.0, which reads a manifest and writes it again without the member,
//! computes the same index hash as the route that wrote it.

#![allow(clippy::unwrap_used)]

use harness_protocol::research::{ItemManifest, ManifestFile};
use serde_json::{Value, json};

const RUN: &str = "01M4XAB0CDEFGHJKMNPQRSTVWX";
const SHA_A: &str = "0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f0f";
const SHA_B: &str = "1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e1e";
const SHA_C: &str = "2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d2d";

/// A manifest of 1.89.0: no member of 1.90.0.
fn old_json() -> Value {
    json!({
        "schema": "hamh-research-item/1", "itemId": "i-0002", "kind": "repo", "run": RUN, "agent": "direct",
        "provider": "github-archive", "requestId": "req-10",
        "origin": "https://github.com/sindresorhus/is-plain-obj",
        "commit": "666df7c10035f7e26f27ec214fe5ae3173435f34", "ref": "main",
        "retrievedAt": "2026-10-16T14:30:02Z",
        "licence": {"spdx": "MIT", "source": "file:license", "evidenceSha256": SHA_A},
        "body": {"key": format!("runs/{RUN}/agents/direct/research/items/i-0002/body.tar.gz"), "sha256": SHA_B, "bytes": 2101},
        "files": [{"path": "index.js", "sha256": SHA_A, "bytes": 312}, {"path": "license", "sha256": SHA_B, "bytes": 1109}],
        "truncated": false
    })
}

fn new_json() -> Value {
    let mut v = old_json();
    v["files"][0]["normSha256"] = json!(SHA_C);
    v["files"][1]["normSha256"] = json!(SHA_A);
    v
}

#[test]
fn i431_a_manifest_of_1_89_0_reads_writes_back_and_hashes_as_before() {
    let m: ItemManifest = serde_json::from_value(old_json()).unwrap();
    assert!(m.files.iter().all(|f| f.norm_sha256.is_none()));
    assert_eq!(serde_json::to_value(&m).unwrap(), old_json());
    // The index hash of a manifest without the member is the SHA-256 of its canonical bytes, as in 1.89.0.
    let canonical = m.canonical_bytes();
    let hex: String = <sha2::Sha256 as sha2::Digest>::digest(&canonical)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(m.sha256(), hex);
    assert!(m.validate().is_ok());
}

#[test]
fn i431_a_new_manifest_carries_the_member_and_keeps_the_index_hash_of_the_manifest_without_it() {
    let m: ItemManifest =
        serde_json::from_value(new_json()).expect("TRIGGER: a manifest file takes normSha256");
    assert_eq!(m.files[0].norm_sha256.as_deref(), Some(SHA_C));
    assert_eq!(serde_json::to_value(&m).unwrap(), new_json());
    // The stored bytes hold the member.
    let text = String::from_utf8(m.canonical_bytes()).unwrap();
    assert!(
        text.contains(&format!("\"normSha256\":\"{SHA_C}\"")),
        "{text}"
    );
    // A worker of 1.89.0 reads the manifest without the member: its index hash is the route's.
    let old: ItemManifest = serde_json::from_value(old_json()).unwrap();
    assert_eq!(m.sha256(), old.sha256());
    assert!(m.validate().is_ok());
}

#[test]
fn i431_a_norm_hash_that_is_not_64_lower_case_hex_breaks_the_manifest() {
    let mut m: ItemManifest = serde_json::from_value(new_json()).unwrap();
    m.files[1] = ManifestFile {
        norm_sha256: Some("ABC".into()),
        ..m.files[1].clone()
    };
    let e = m.validate().unwrap_err();
    assert!(e.message.contains("normSha256"), "{}", e.message);
}

#[test]
fn i431_the_contract_files_name_the_member() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let file = &docs["runtime.schema.json"]["$defs"]["ManifestFile"];
    let member = &file["properties"]["normSha256"];
    assert_eq!(member["type"], json!(["string", "null"]), "{file}");
    let text = member["description"].as_str().unwrap_or_default();
    assert!(
        text.contains("1.90.0") && text.contains("normalised bytes") && text.contains("index hash"),
        "{text}"
    );
    assert!(
        !file["required"]
            .as_array()
            .unwrap()
            .contains(&json!("normSha256"))
    );
}
