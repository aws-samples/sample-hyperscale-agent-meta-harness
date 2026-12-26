//! Issue 1432 (protocol 1.91.0): a zero-byte attachment is valid. A review loop attaches the diff since the previous review, and when a fix round
//! changed nothing outside `.ham/` that file is empty; the start must go ahead. [`check_attachments`] and [`check_uploads`] accept an item of no
//! byte (a text item, a base64 item and an upload of size 0); every other rule refuses as before and in the same order. No member changes, so a
//! request with non-empty items is byte for byte one of 1.89.0. A worker image of 1.90.0 or older refuses an empty item, so the image rows name
//! `attachments.empty` and `uploads.empty` for those rows, and run-session waits for a worker that reads it.

#![allow(clippy::unwrap_used)]

use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{
    Attachment, AttachmentEncoding, AttachmentError, AttachmentProblem, Upload, check_attachments,
    check_uploads,
};
use harness_protocol::image_rows::{ROWS, row_of, this_build, unread_request};
use serde_json::{Value, json};

/// The SHA-256 of no bytes.
const EMPTY_SHA: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

fn problem(items: &[Attachment]) -> Option<AttachmentProblem> {
    check_attachments(items).err().map(|e| e.problem)
}

fn upload(name: &str, size: u64, sha256: &str) -> Upload {
    Upload {
        name: name.to_string(),
        size,
        sha256: sha256.to_string(),
    }
}

#[test]
fn i1432_an_empty_text_item_is_valid_with_the_hash_of_no_bytes() {
    let empty = Attachment::new("change-since-previous-review.diff", "");
    assert_eq!(empty.size, 0);
    assert_eq!(empty.content, "");
    assert_eq!(empty.sha256, EMPTY_SHA);
    assert_eq!(empty.encoding, None);
    assert_eq!(check_attachments(std::slice::from_ref(&empty)), Ok(()));
    // Beside items with content, in any place of the list.
    let notes = Attachment::new("notes.md", "the review asks for one change\n");
    assert_eq!(check_attachments(&[notes.clone(), empty.clone()]), Ok(()));
    assert_eq!(check_attachments(&[empty, notes]), Ok(()));
}

#[test]
fn i1432_an_empty_base64_item_is_valid() {
    let empty = Attachment::binary("data.parquet", &[]);
    assert_eq!(empty.content, "");
    assert_eq!(empty.size, 0);
    assert_eq!(empty.sha256, EMPTY_SHA);
    assert_eq!(empty.encoding, Some(AttachmentEncoding::Base64));
    assert_eq!(check_attachments(&[empty]), Ok(()));
    // `from_bytes` of no byte is a text item, and it is valid too.
    let read = Attachment::from_bytes("empty.diff", Vec::new());
    assert!(!read.is_binary());
    assert_eq!(check_attachments(&[read]), Ok(()));
}

#[test]
fn i1432_an_upload_of_size_0_is_valid() {
    assert_eq!(check_uploads(&[upload("a.tgz", 0, EMPTY_SHA)], &[]), Ok(()));
    let attached = [Attachment::new("notes.md", "text")];
    assert_eq!(
        check_uploads(&[upload("a.tgz", 0, EMPTY_SHA)], &attached),
        Ok(())
    );
}

#[test]
fn i1432_every_other_rule_still_refuses_an_empty_item() {
    // A size of 1 on empty content is the size rule.
    let mut size = Attachment::new("e.txt", "");
    size.size = 1;
    assert_eq!(problem(&[size]), Some(AttachmentProblem::SizeMismatch));
    // A hash that is not the hash of no bytes is the hash rule.
    let mut sha = Attachment::new("e.txt", "");
    sha.sha256 = "ab".repeat(32);
    assert_eq!(problem(&[sha]), Some(AttachmentProblem::ShaMismatch));
    // Two empty items of one name (compared without case) are the duplicate rule.
    let twice = [Attachment::new("E.txt", ""), Attachment::new("e.TXT", "")];
    assert_eq!(problem(&twice), Some(AttachmentProblem::DuplicateName));
    // The name rules come first.
    assert_eq!(
        problem(&[Attachment::new(".env", "")]),
        Some(AttachmentProblem::BadName)
    );
    assert_eq!(
        problem(&[Attachment::new("index.md", "")]),
        Some(AttachmentProblem::ReservedName)
    );
    // A base64 item whose content is no base64 is the base64 rule, before the size.
    let mut bad = Attachment::binary("data.bin", &[]);
    bad.content = "=".to_string();
    assert_eq!(problem(&[bad]), Some(AttachmentProblem::BadBase64));
    // The rules of an upload of size 0: a bad name, a reserved name, a hash that is no hash, a name used twice.
    let up = |items: &[Upload], attached: &[Attachment]| {
        check_uploads(items, attached).err().map(|e| e.problem)
    };
    assert_eq!(
        up(&[upload(".env", 0, EMPTY_SHA)], &[]),
        Some(AttachmentProblem::BadName)
    );
    assert_eq!(
        up(&[upload("INDEX.json", 0, EMPTY_SHA)], &[]),
        Some(AttachmentProblem::ReservedName)
    );
    assert_eq!(
        up(&[upload("a.tgz", 0, "not-a-hash")], &[]),
        Some(AttachmentProblem::BadSha256)
    );
    assert_eq!(
        up(
            &[upload("a.tgz", 0, EMPTY_SHA)],
            &[Attachment::new("A.TGZ", "")]
        ),
        Some(AttachmentProblem::DuplicateName)
    );
}

#[test]
fn i1432_the_empty_problem_keeps_its_code_and_words_for_an_older_stage() {
    // No check of this protocol returns it; they are the words a stage before this protocol answers an empty file with, and ham reads them.
    assert_eq!(AttachmentProblem::Empty.code(), "empty");
    assert_eq!(AttachmentProblem::Empty.to_string(), "is empty");
    assert_eq!(
        AttachmentError::new(Some("change.diff"), AttachmentProblem::Empty).to_string(),
        "attachment \"change.diff\" is empty"
    );
}

/// A start of 1.89.0 with non-empty items, as a client of that protocol writes it.
const AS_1_89_0: &str = concat!(
    "{\"prompt\":\"Review the change.\",\"target\":{\"mode\":\"s3-only\"},\"model\":\"us.anthropic.claude-sonnet-5-5\",\"rules\":[],",
    "\"attachments\":[{\"name\":\"notes.md\",\"sha256\":\"0b4ac0b4b2fb4c7f6b7a0a3be7bd2b1d1a72f5c1a1b4d0a3a2b4c5d6e7f80912\",\"size\":5,\"content\":\"notes\"},",
    "{\"name\":\"data.bin\",\"sha256\":\"0b4ac0b4b2fb4c7f6b7a0a3be7bd2b1d1a72f5c1a1b4d0a3a2b4c5d6e7f80913\",\"size\":3,\"content\":\"AAEC\",\"encoding\":\"base64\"}],",
    "\"uploads\":[{\"name\":\"big.tgz\",\"size\":7,\"sha256\":\"0b4ac0b4b2fb4c7f6b7a0a3be7bd2b1d1a72f5c1a1b4d0a3a2b4c5d6e7f80914\"}]}"
);

#[test]
fn i1432_a_request_with_non_empty_items_is_byte_for_byte_one_of_1_89_0() {
    let req: StartDirectRunRequest = serde_json::from_str(AS_1_89_0).unwrap();
    assert_eq!(serde_json::to_string(&req).unwrap(), AS_1_89_0);
    // An empty item travels as any item: size 0, content "".
    let mut with_empty = req.clone();
    with_empty.attachments.push(Attachment::new("e.diff", ""));
    let text = serde_json::to_string(&with_empty).unwrap();
    assert!(
        text.contains(&format!(
            "{{\"name\":\"e.diff\",\"sha256\":\"{EMPTY_SHA}\",\"size\":0,\"content\":\"\"}}"
        )),
        "{text}"
    );
    let back: StartDirectRunRequest = serde_json::from_str(&text).unwrap();
    assert_eq!(back, with_empty);
}

fn stored(attachments: Value, uploads: Value) -> Value {
    let mut v = json!({"prompt": "Review the change.", "target": {"mode": "s3-only"}, "model": "us.anthropic.claude-sonnet-5-5", "rules": []});
    if attachments != json!([]) {
        v["attachments"] = attachments;
    }
    if uploads != json!([]) {
        v["uploads"] = uploads;
    }
    // The stored request is the wire form of the type.
    let req: StartDirectRunRequest = serde_json::from_value(v).unwrap();
    serde_json::to_value(req).unwrap()
}

fn empty_item() -> Value {
    serde_json::to_value(Attachment::new("change.diff", "")).unwrap()
}

fn full_item() -> Value {
    serde_json::to_value(Attachment::new("notes.md", "notes")).unwrap()
}

fn empty_upload() -> Value {
    json!([{"name": "big.tgz", "size": 0, "sha256": EMPTY_SHA}])
}

#[test]
fn i1432_an_older_row_does_not_read_an_empty_attachment_or_upload() {
    let with_empty = stored(json!([full_item(), empty_item()]), json!([]));
    let with_empty_upload = stored(json!([]), empty_upload());
    for p in ["1.90.0", "1.89.0", "1.76.0"] {
        let row = row_of(p).unwrap();
        assert_eq!(
            unread_request(&with_empty, row),
            ["attachments.empty"],
            "row {p}"
        );
        assert_eq!(
            unread_request(&with_empty_upload, row),
            ["uploads.empty"],
            "row {p}"
        );
    }
    let both = stored(json!([empty_item()]), empty_upload());
    assert_eq!(
        unread_request(&both, row_of("1.90.0").unwrap()),
        ["attachments.empty", "uploads.empty"]
    );
}

#[test]
fn i1432_the_row_of_1_91_0_and_the_one_of_this_build_read_an_empty_item() {
    // 1.92.0 (issue 1490) and 1.93.0 (issue 1375) followed 1.91.0; the image of this build is the newest and reads the item too.
    assert_eq!(this_build().protocol, "1.93.0");
    let both = stored(json!([empty_item()]), empty_upload());
    for row in [row_of("1.91.0").unwrap(), this_build()] {
        assert_eq!(unread_request(&both, row), Vec::<String>::new());
    }
}

#[test]
fn i1432_a_request_without_an_empty_item_gives_the_same_answer_for_every_row() {
    let plain = stored(
        json!([full_item()]),
        json!([{"name": "big.tgz", "size": 7, "sha256": EMPTY_SHA}]),
    );
    for row in ROWS {
        assert_eq!(
            unread_request(&plain, row),
            Vec::<String>::new(),
            "row {}",
            row.protocol
        );
    }
}
