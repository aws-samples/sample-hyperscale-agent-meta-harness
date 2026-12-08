//! Issue 1146: files of the user's own that did not fit in the start request. `ham` put each one at `runs/<run>/input/upload/<name>` before the
//! run started; agentd's setup measures that they fit on the root volume, reads each one with the run's own credentials, checks its size and
//! SHA-256, and places it read-only beside the other attachments (outside the work tree) with the rows of an attachment in the index. A file that
//! is missing, of another size or another SHA-256, or a set that does not fit, stops the run before the first model call with one sentence.

#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::attachments::{AttachmentsHook, uploads};
use agentd::direct::hooks::{DirectHook, Hooks};
use direct_support::{Direct, Opts, PROMPT, RUN, sha};
use harness_protocol::direct::DirectOutcome;
use harness_protocol::runtime::{InvocationResponse, TurnOutcome};
use harness_protocol::store::s3;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

const NAME: &str = "launch.tgz";

fn with_members(d: &mut Direct, members: Value) {
    let mut v: Value = serde_json::from_slice(&d.request_json).unwrap();
    for (k, val) in members.as_object().unwrap() {
        v[k] = val.clone();
    }
    let bytes = serde_json::to_vec(&v).unwrap();
    d.aws.put(
        &harness_protocol::direct::s3::request_key(RUN),
        bytes.clone(),
    );
    d.req.request.sha256 = sha(&bytes);
    d.request_json = bytes;
}

async fn run(d: &Direct) -> InvocationResponse {
    let hook: Arc<dyn DirectHook> = Arc::new(AttachmentsHook::new());
    let deps = Deps {
        hooks: Some(Hooks::new(vec![hook])),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await
}

fn env_of(d: &Direct, name: &str) -> Option<String> {
    d.engine_probe()
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{name}=")))
        .map(str::to_string)
}

/// Bytes that are no text, as an archive is.
fn archive() -> Vec<u8> {
    let mut b = Vec::new();
    for i in 0..20_000u32 {
        b.extend_from_slice(&i.to_le_bytes());
    }
    b
}

fn listed(name: &str, bytes: &[u8]) -> Value {
    json!({"name": name, "size": bytes.len(), "sha256": sha(bytes)})
}

async fn stopped(d: &Direct) -> String {
    let resp = run(d).await;
    assert_ne!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedSetupFailed, "{s:?}");
    assert!(d.prompts_received().is_empty(), "no model call");
    assert!(
        !d.agent_data()
            .join("context/attachments")
            .join(NAME)
            .exists(),
        "nothing was placed"
    );
    s.detail.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn i1146_an_uploaded_file_is_placed_read_only_with_the_attachments_and_listed_in_the_index() {
    let mut d = Direct::start(Opts::default()).await;
    let bytes = archive();
    d.aws.put(&s3::upload_key(RUN, NAME), bytes.clone());
    with_members(
        &mut d,
        json!({
            "attachments": [{"name": "notes.md", "size": 6, "sha256": sha(b"a note"), "content": "a note"}],
            "uploads": [listed(NAME, &bytes)],
        }),
    );
    let resp = run(&d).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?}\n{}",
        d.engine_trace()
    );
    assert_eq!(d.summary().outcome, DirectOutcome::ReportedDone);
    let dir = d.agent_data().join("context/attachments");
    let placed = dir.join(NAME);
    assert_eq!(std::fs::read(&placed).unwrap(), bytes);
    assert_eq!(
        std::fs::metadata(&placed).unwrap().permissions().mode() & 0o777,
        0o444
    );
    assert!(!placed.starts_with(d.worktree()));
    assert!(!d.worktree().join(NAME).exists());
    assert!(
        !uploads::path(&d.agent_data(), NAME).exists(),
        "the download was moved, not copied"
    );
    assert_eq!(
        env_of(&d, "HAMH_ATTACHMENTS_DIR").unwrap(),
        dir.display().to_string()
    );
    let index: Value =
        serde_json::from_slice(&std::fs::read(dir.join("INDEX.json")).unwrap()).unwrap();
    let rows = index["items"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{index}");
    let row = rows.iter().find(|r| r["name"] == NAME).unwrap();
    assert_eq!(row["sha256"], sha(&bytes));
    assert_eq!(row["bytes"], bytes.len());
    assert_eq!(row["uploaded"], true);
    assert!(
        rows.iter()
            .find(|r| r["name"] == "notes.md")
            .unwrap()
            .get("uploaded")
            .is_none()
    );
    let md = std::fs::read_to_string(dir.join("INDEX.md")).unwrap();
    assert!(md.contains(&sha(&bytes)), "{md}");
    assert!(
        md.contains("use it by its path, do not read it whole"),
        "{md}"
    );
    let ev = d.aws.progress("attachments");
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0].1["count"], 2);
    assert!(
        ev[0].1["names"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n == NAME),
        "{ev:?}"
    );
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
    println!(
        "UPLOADS TRIGGER PRESENT: one uploaded file read from the run's input, checked, placed read-only and listed in the index"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1146_a_file_of_another_sha256_stops_the_run_before_any_model_call() {
    let mut d = Direct::start(Opts::default()).await;
    let bytes = archive();
    let mut other = bytes.clone();
    other[0] ^= 1;
    d.aws.put(&s3::upload_key(RUN, NAME), other);
    with_members(&mut d, json!({"uploads": [listed(NAME, &bytes)]}));
    let detail = stopped(&d).await;
    assert!(
        detail.contains(NAME) && detail.contains("SHA-256"),
        "{detail}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1146_a_file_of_another_size_stops_the_run_with_both_sizes() {
    let mut d = Direct::start(Opts::default()).await;
    let bytes = archive();
    d.aws.put(
        &s3::upload_key(RUN, NAME),
        bytes[..bytes.len() - 1].to_vec(),
    );
    with_members(&mut d, json!({"uploads": [listed(NAME, &bytes)]}));
    let detail = stopped(&d).await;
    assert!(detail.contains(NAME), "{detail}");
    assert!(
        detail.contains(&(bytes.len() - 1).to_string())
            && detail.contains(&bytes.len().to_string()),
        "{detail}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1146_a_file_the_bucket_does_not_hold_stops_the_run_with_the_file_named() {
    let mut d = Direct::start(Opts::default()).await;
    with_members(&mut d, json!({"uploads": [listed(NAME, &archive())]}));
    let detail = stopped(&d).await;
    assert!(
        detail.contains(NAME) && detail.contains("cannot be read"),
        "{detail}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1146_files_that_do_not_fit_on_the_disk_stop_the_run_before_any_download() {
    let mut d = Direct::start(Opts {
        // The low-room mark at its ceiling (16 TiB): no disk keeps that much free beside the files.
        edit_cfg: Some(Box::new(|c: &mut agentd::config::Config| {
            c.direct.disk_low_mb = agentd::direct::disk::MAX_MB;
        })),
        ..Opts::default()
    })
    .await;
    let bytes = archive();
    d.aws.put(&s3::upload_key(RUN, NAME), bytes.clone());
    with_members(&mut d, json!({"uploads": [listed(NAME, &bytes)]}));
    let detail = stopped(&d).await;
    assert!(
        detail.contains("bytes free") && detail.contains(&bytes.len().to_string()),
        "{detail}"
    );
    assert!(
        d.aws.gets_of(&s3::upload_key(RUN, NAME)).is_empty(),
        "no download"
    );
    assert!(!uploads::path(&d.agent_data(), NAME).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn i1146_a_run_without_the_member_downloads_nothing_and_says_nothing() {
    let d = Direct::start(Opts::default()).await;
    run(&d).await;
    assert!(!d.agent_data().join(uploads::DIR).exists());
    assert!(d.aws.progress("attachments").is_empty());
    assert!(env_of(&d, "HAMH_ATTACHMENTS_DIR").is_none());
}

#[test]
fn i1146_the_room_rule_keeps_the_low_mark_free_beside_the_files() {
    const MIB: u64 = 1024 * 1024;
    assert_eq!(
        uploads::room_for(10 * MIB, 10 * MIB + 512 * MIB, 512),
        Ok(())
    );
    let short = uploads::room_for(10 * MIB + 1, 10 * MIB + 512 * MIB, 512).unwrap_err();
    assert!(
        short.contains("10485761 bytes")
            && short.contains("547356672 bytes free")
            && short.contains("512 MiB"),
        "{short}"
    );
    assert_eq!(uploads::room_for(5, 5, 0), Ok(()));
    assert!(uploads::room_for(u64::MAX, u64::MAX, agentd::direct::disk::MAX_MB).is_err());
}

/// A scratch folder of one test under the temp folder, removed with everything in it when the test ends.
struct Scratch(std::path::PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Scratch {
    let d = loop {
        let candidate = std::env::temp_dir().join(format!(
            "i1146-agentd-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        match std::fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("{}: {e}", candidate.display()),
        }
    };
    Scratch(d)
}

fn item(name: &str, bytes: &[u8]) -> harness_protocol::direct::Upload {
    harness_protocol::direct::Upload {
        name: name.into(),
        size: bytes.len() as u64,
        sha256: sha(bytes),
    }
}

#[test]
fn i1146_a_file_that_was_not_downloaded_or_is_no_regular_file_is_named() {
    let s = scratch("verify");
    let e = uploads::verify(&s.0.join(NAME), &item(NAME, b"x")).unwrap_err();
    assert!(e.contains(NAME) && e.contains("was not downloaded"), "{e}");
    std::fs::create_dir_all(s.0.join("folder")).unwrap();
    let e = uploads::verify(&s.0.join("folder"), &item(NAME, b"x")).unwrap_err();
    assert!(e.contains("is not a regular file"), "{e}");
}

#[test]
fn i1146_a_file_that_cannot_be_opened_is_named() {
    let s = scratch("open");
    let path = s.0.join(NAME);
    std::fs::write(&path, b"data").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    let readable = std::fs::File::open(&path).is_ok();
    let got = uploads::verify(&path, &item(NAME, b"data"));
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    // A user that reads every file (root) cannot see this refusal; the rule is the same.
    if !readable {
        let e = got.unwrap_err();
        assert!(e.contains(NAME) && e.contains("cannot be opened"), "{e}");
    }
}

#[test]
fn i1146_the_room_of_a_folder_that_is_not_there_cannot_be_read() {
    let s = scratch("room");
    let e = uploads::room(&s.0.join("missing"), &[item(NAME, b"x")], 0).unwrap_err();
    assert!(e.contains("cannot be read"), "{e}");
    assert_eq!(uploads::room(&s.0, &[item(NAME, b"x")], 0), Ok(()));
}

#[test]
fn i1146_placing_refuses_a_name_that_is_not_plain_and_a_name_that_is_taken() {
    let s = scratch("place");
    let file = s.0.join("download");
    std::fs::write(&file, b"data").unwrap();
    let data = s.0.join("agent");
    std::fs::create_dir_all(&data).unwrap();
    let context = agentd::direct::context::ContextDir::create(&data).unwrap();
    let bad = (item(".hidden", b"data"), file.clone());
    let e = agentd::direct::attachments::place::place_all(
        &context,
        RUN,
        &[],
        &[bad],
        "2026-12-04T00:00:00Z",
        &[],
    )
    .unwrap_err();
    assert!(e.contains("not a plain file name"), "{e}");
    // A name an attachment already has (the shared check refuses it before; the placement does not write over it either).
    let note = harness_protocol::direct::Attachment::new("notes.md", "a note");
    let taken = (item("notes.md", b"data"), file.clone());
    let e = agentd::direct::attachments::place::place_all(
        &context,
        RUN,
        &[note],
        &[taken],
        "2026-12-04T00:00:00Z",
        &[],
    )
    .unwrap_err();
    assert!(e.contains("is there already"), "{e}");
    assert!(
        !data.join("context/attachments").exists(),
        "a failed placement leaves nothing"
    );
}
