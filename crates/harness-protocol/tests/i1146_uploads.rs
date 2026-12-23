//! Issue 1146 (protocol 1.74.0): a file of the user's own that is larger than one request reaches the run as an upload.
//!
//! Two things changed on the wire. The start request takes the member `uploads`, a list of `{"name", "size", "sha256"}`: files `ham` puts in the
//! run's own input before the run starts. Empty (the default) is left out, so a request without it is byte for byte the request of 1.71.0. The
//! start answer takes the member `upload`: the one file the stage still waits for, with a presigned PUT; absent once every file is there.
//! [`check_uploads`] is the one check of `ham`, control-api and agentd.

#![allow(clippy::unwrap_used)]

use harness_protocol::PROTOCOL_VERSION;
use harness_protocol::api::v1::{StartDirectRunRequest, StartRunResponse};
use harness_protocol::direct::{
    Attachment, AttachmentProblem, MAX_UPLOAD_BYTES, Upload, UploadTarget, check_uploads,
};
use harness_protocol::goal::GoalStatus;
use harness_protocol::store::s3;
use serde_json::{Value, json};

const AS_1_71_0: &str = "{\"prompt\":\"Return every word in upper case.\",\"target\":{\"mode\":\"s3-only\"},\"model\":\"us.anthropic.claude-sonnet-5-5\",\"rules\":[]}";
const SHA: &str = "a3f1c0ffee00000000000000000000000000000000000000000000000000beef";
const RUN: &str = "01K6A0000000000000000000S7";

fn start(extra: Value) -> Result<StartDirectRunRequest, serde_json::Error> {
    let mut v = json!({
        "prompt": "Return every word in upper case.",
        "target": {"mode": "s3-only"},
        "model": "us.anthropic.claude-sonnet-5-5",
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    serde_json::from_value(v)
}

fn up(name: &str, size: u64) -> Upload {
    Upload {
        name: name.to_string(),
        size,
        sha256: SHA.to_string(),
    }
}

fn docs() -> std::collections::BTreeMap<&'static str, Value> {
    harness_protocol::export::all_schemas()
        .into_iter()
        .collect()
}

#[test]
fn i1146_the_protocol_is_1_92_0_in_both_openapi_documents() {
    assert_eq!(PROTOCOL_VERSION, "1.92.0");
    let docs = docs();
    assert_eq!(docs["openapi-v1.json"]["info"]["version"], "1.92.0");
    assert_eq!(docs["openapi-internal.json"]["info"]["version"], "1.92.0");
}

#[test]
fn i1146_a_request_without_the_member_is_the_request_of_1_71_0() {
    let default = start(json!({})).unwrap();
    assert!(default.uploads.is_empty());
    assert_eq!(serde_json::to_string(&default).unwrap(), AS_1_71_0);
}

#[test]
fn i1146_the_member_goes_in_and_comes_out_as_the_last_member_of_the_request() {
    let r = start(json!({"uploads": [{"name": "launch.tgz", "size": 496020572, "sha256": SHA}]}))
        .unwrap();
    assert_eq!(r.uploads, vec![up("launch.tgz", 496_020_572)]);
    let text = serde_json::to_string(&r).unwrap();
    assert_eq!(
        text,
        format!(
            "{},\"uploads\":[{{\"name\":\"launch.tgz\",\"size\":496020572,\"sha256\":\"{SHA}\"}}]}}",
            &AS_1_71_0[..AS_1_71_0.len() - 1]
        )
    );
    let again: StartDirectRunRequest = serde_json::from_str(&text).unwrap();
    assert_eq!(again, r);
}

#[test]
fn i1146_an_item_with_a_member_it_does_not_know_is_refused() {
    let e = start(json!({"uploads": [{"name": "a.tgz", "size": 1, "sha256": SHA, "path": "/x"}]}));
    assert!(e.is_err());
}

#[test]
fn i1146_the_answer_without_a_waiting_file_is_the_answer_of_1_71_0() {
    let r = StartRunResponse {
        run_id: RUN.into(),
        status: GoalStatus::Active,
        upload: None,
        waits_for_update: false,
    };
    assert_eq!(
        serde_json::to_string(&r).unwrap(),
        format!("{{\"runId\":\"{RUN}\",\"status\":\"active\"}}")
    );
}

#[test]
fn i1146_the_answer_names_the_one_file_the_stage_waits_for() {
    let text = format!(
        "{{\"runId\":\"{RUN}\",\"status\":\"active\",\"upload\":{{\"name\":\"launch.tgz\",\"url\":\"https://bucket.example/k\",\"headers\":{{\"content-length\":\"7\",\"if-none-match\":\"*\"}},\"expiresAt\":\"2026-12-04T22:15:00Z\"}}}}"
    );
    let r: StartRunResponse = serde_json::from_str(&text).unwrap();
    let target: &UploadTarget = r.upload.as_ref().unwrap();
    assert_eq!(target.name, "launch.tgz");
    assert_eq!(
        target.headers.get("if-none-match").map(String::as_str),
        Some("*")
    );
    assert_eq!(serde_json::to_string(&r).unwrap(), text);
}

#[test]
fn i1146_the_bound_of_one_file_is_s3s_single_put_limit() {
    assert_eq!(MAX_UPLOAD_BYTES, 5 * 1024 * 1024 * 1024);
}

#[test]
fn i1146_files_with_plain_names_sizes_and_hashes_pass_the_check() {
    let attached = vec![Attachment::new("notes.md", "a note")];
    assert_eq!(
        check_uploads(
            &[
                up("launch.tgz", 496_020_572),
                up("data.bin", MAX_UPLOAD_BYTES)
            ],
            &attached
        ),
        Ok(())
    );
    assert_eq!(check_uploads(&[], &[]), Ok(()));
}

#[test]
fn i1146_each_rule_names_the_file_and_the_rule() {
    let problem =
        |items: &[Upload], attached: &[Attachment]| check_uploads(items, attached).unwrap_err();
    assert_eq!(
        problem(&[up(".env", 1)], &[]).problem,
        AttachmentProblem::BadName
    );
    assert_eq!(
        problem(&[up("INDEX.md", 1)], &[]).problem,
        AttachmentProblem::ReservedName
    );
    // Issue 1432 (protocol 1.91.0): an upload of size 0 is valid.
    assert_eq!(check_uploads(&[up("a.tgz", 0)], &[]), Ok(()));
    let large = problem(&[up("a.tgz", MAX_UPLOAD_BYTES + 1)], &[]);
    assert_eq!(
        large.problem,
        AttachmentProblem::UploadTooLarge {
            bytes: MAX_UPLOAD_BYTES + 1,
            max: MAX_UPLOAD_BYTES
        }
    );
    assert!(large.to_string().contains("5368709121 bytes"), "{large}");
    assert!(large.to_string().contains("5 GiB"), "{large}");
    assert_eq!(large.name.as_deref(), Some("a.tgz"));
    let twice = problem(&[up("A.tgz", 1), up("a.TGZ", 1)], &[]);
    assert_eq!(twice.problem, AttachmentProblem::DuplicateName);
    let beside = problem(&[up("Notes.md", 1)], &[Attachment::new("notes.md", "x")]);
    assert_eq!(beside.problem, AttachmentProblem::DuplicateName);
    for bad in [
        "",
        "A3F1",
        &SHA.to_uppercase(),
        &format!("{SHA}0"),
        &SHA.replace('a', "g"),
    ] {
        let mut item = up("a.tgz", 1);
        item.sha256 = bad.to_string();
        assert_eq!(
            problem(&[item], &[]).problem,
            AttachmentProblem::BadSha256,
            "{bad:?}"
        );
    }
}

#[test]
fn i1146_the_s3_header_carries_the_hash_in_base64() {
    // The SHA-256 of the empty string, whose base64 form is well known.
    let item = Upload {
        name: "a".into(),
        size: 1,
        sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into(),
    };
    assert_eq!(
        item.sha256_base64().as_deref(),
        Some("47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=")
    );
    assert_eq!(up("a", 1).sha256_base64().map(|s| s.len()), Some(44));
}

#[test]
fn i1146_each_file_has_its_own_key_under_the_runs_input_prefix() {
    assert_eq!(
        s3::upload_key(RUN, "launch.tgz"),
        "runs/01K6A0000000000000000000S7/input/upload/launch.tgz"
    );
    assert_eq!(
        s3::upload_prefix(RUN),
        "runs/01K6A0000000000000000000S7/input/upload/"
    );
    assert!(s3::upload_key(RUN, "launch.tgz").starts_with(&s3::input_prefix(RUN)));
}

#[test]
fn i1146_the_schemas_name_both_members() {
    let docs = docs();
    let text = docs["openapi-v1.json"].to_string();
    assert!(
        text.contains("\"uploads\""),
        "openapi-v1.json has no uploads"
    );
    assert!(
        text.contains("\"expiresAt\""),
        "openapi-v1.json has no upload target"
    );
}

#[test]
fn i1146_the_two_new_problems_have_stable_codes() {
    assert_eq!(
        AttachmentProblem::UploadTooLarge {
            bytes: MAX_UPLOAD_BYTES + 1,
            max: MAX_UPLOAD_BYTES
        }
        .code(),
        "upload_too_large"
    );
    assert_eq!(AttachmentProblem::BadSha256.code(), "bad_sha256");
}
