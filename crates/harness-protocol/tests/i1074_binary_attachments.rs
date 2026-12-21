//! An attachment that is not text (protocol 1.69.0). A run's tests can need a file that is not text, for example a small data file that only a
//! host outside the run's network allowlist serves. The user downloads it and sends it with `--attach`. The item then carries `encoding:
//! "base64"`, `content` is the standard base64 of the file's bytes, and `size` and `sha256` describe those bytes. A text item has no such member,
//! so a request with text attachments only is byte for byte the request of protocol 1.68.0.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{
    Attachment, AttachmentEncoding, AttachmentProblem, check_attachments,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// The first bytes of a data file that is not text: a magic word, a NUL byte and bytes that are no UTF-8.
fn data_bytes() -> Vec<u8> {
    let mut b = b"PAR1".to_vec();
    b.extend([0x00, 0xff]);
    b
}

fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn problem(items: &[Attachment]) -> Option<AttachmentProblem> {
    check_attachments(items).err().map(|e| e.problem)
}

#[test]
fn i1074_the_protocol_is_1_91_0() {
    assert_eq!(PROTOCOL_VERSION, "1.91.0");
}

#[test]
fn i1074_a_text_item_has_no_encoding_member_on_the_wire() {
    let item = Attachment::new("notes.md", "hello");
    let v = serde_json::to_value(&item).unwrap();
    assert_eq!(
        v,
        json!({"name": "notes.md", "sha256": hex(b"hello"), "size": 5, "content": "hello"})
    );
    assert_eq!(item.encoding, None);
    assert!(!item.is_binary());
    assert_eq!(item.bytes().unwrap(), b"hello".to_vec());
}

#[test]
fn i1074_a_binary_item_carries_base64_and_describes_the_bytes() {
    let bytes = data_bytes();
    let item = Attachment::binary("data.parquet", &bytes);
    assert_eq!(item.encoding, Some(AttachmentEncoding::Base64));
    assert!(item.is_binary());
    assert_eq!(item.content, "UEFSMQD/");
    assert_eq!(item.size, 6);
    assert_eq!(item.sha256, hex(&bytes));
    let v = serde_json::to_value(&item).unwrap();
    assert_eq!(v["encoding"], "base64");
    let back: Attachment = serde_json::from_value(v).unwrap();
    assert_eq!(back, item);
    assert_eq!(item.bytes().unwrap(), bytes);
    assert_eq!(check_attachments(std::slice::from_ref(&item)), Ok(()));
}

#[test]
fn i1074_from_bytes_keeps_text_as_text_and_sends_the_rest_as_base64() {
    let text = Attachment::from_bytes("notes.md", b"plain text\n".to_vec());
    assert_eq!(text, Attachment::new("notes.md", "plain text\n"));
    let nul = Attachment::from_bytes("nul.txt", b"a\0b".to_vec());
    assert_eq!(
        nul.encoding,
        Some(AttachmentEncoding::Base64),
        "UTF-8 with a NUL byte"
    );
    assert_eq!(nul.bytes().unwrap(), b"a\0b".to_vec());
    let data = Attachment::from_bytes("data.parquet", data_bytes());
    assert_eq!(data, Attachment::binary("data.parquet", &data_bytes()));
}

#[test]
fn i1074_a_binary_item_that_does_not_decode_is_refused_as_bad_base64() {
    for content in [
        "not base64!",
        "UEFSMQD",
        "UEFSMQD/=",
        " UEFSMQD/",
        "UEFSMQD_",
    ] {
        let mut item = Attachment::binary("data.parquet", &data_bytes());
        item.content = content.to_string();
        assert_eq!(
            problem(&[item]),
            Some(AttachmentProblem::BadBase64),
            "{content:?}"
        );
    }
    assert_eq!(AttachmentProblem::BadBase64.code(), "bad_base64");
    let words = AttachmentProblem::BadBase64.to_string();
    assert!(words.contains("base64"), "{words}");
}

#[test]
fn i1074_size_and_hash_of_a_binary_item_are_those_of_the_decoded_bytes() {
    let mut size = Attachment::binary("data.parquet", &data_bytes());
    size.size = size.content.len() as u64;
    assert_eq!(problem(&[size]), Some(AttachmentProblem::SizeMismatch));
    let mut sha = Attachment::binary("data.parquet", &data_bytes());
    sha.sha256 = hex(sha.content.as_bytes());
    assert_eq!(problem(&[sha]), Some(AttachmentProblem::ShaMismatch));
}

#[test]
fn i1074_an_empty_binary_item_passes_and_a_text_item_keeps_the_nul_rule() {
    // Issue 1432 (protocol 1.91.0): a zero-byte attachment is valid, a base64 item of no byte too.
    let empty = Attachment::binary("data.parquet", &[]);
    assert_eq!(problem(&[empty]), None);
    let mut nul = Attachment::new("notes.md", "ab");
    nul.content = "a\0".to_string();
    assert_eq!(problem(&[nul]), Some(AttachmentProblem::Nul));
}

#[test]
fn i1074_the_names_rules_hold_for_a_binary_item() {
    let a = Attachment::binary("Data.parquet", &data_bytes());
    let b = Attachment::new("data.PARQUET", "text");
    assert_eq!(problem(&[a, b]), Some(AttachmentProblem::DuplicateName));
    let index = Attachment::binary("index.json", &data_bytes());
    assert_eq!(problem(&[index]), Some(AttachmentProblem::ReservedName));
}

fn request(attachment: Value) -> Result<StartDirectRunRequest, serde_json::Error> {
    serde_json::from_value(json!({
        "prompt": "add a function", "target": {"mode": "s3-only"}, "model": "us.openai.gpt-6.1-sol", "rules": [],
        "attachments": [attachment]
    }))
}

#[test]
fn i1074_the_request_takes_base64_and_refuses_another_encoding() {
    let good = serde_json::to_value(Attachment::binary("data.parquet", &data_bytes())).unwrap();
    let r = request(good.clone()).unwrap();
    assert_eq!(r.attachments[0].encoding, Some(AttachmentEncoding::Base64));
    for bad in [json!("hex"), json!("BASE64"), json!(null), json!(1)] {
        let mut v = good.clone();
        v["encoding"] = bad.clone();
        if bad.is_null() {
            // null is no encoding: the parser reads the item as text, and the validator then refuses it (its hash is of the bytes).
            let r = request(v).unwrap();
            assert_eq!(r.attachments[0].encoding, None);
            assert!(check_attachments(&r.attachments).is_err());
        } else {
            assert!(request(v).is_err(), "{bad}");
        }
    }
}

#[test]
fn i1074_the_contract_file_describes_the_member() {
    let docs: std::collections::BTreeMap<&str, Value> = harness_protocol::export::all_schemas()
        .into_iter()
        .collect();
    let v1 = &docs["openapi-v1.json"];
    let text = v1.to_string();
    assert!(
        text.contains("\"base64\""),
        "the encoding's one value is in the contract"
    );
    let att = &v1["components"]["schemas"]["Attachment"]["properties"];
    assert!(att.get("encoding").is_some(), "{att}");
    assert_eq!(v1["info"]["version"], "1.91.0");
    assert_eq!(docs["openapi-internal.json"]["info"]["version"], "1.91.0");
}
