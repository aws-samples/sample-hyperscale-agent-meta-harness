//! Issue 1432 (protocol 1.91.0): a zero-byte attachment is valid, and agentd places it as an empty file. A review loop attaches the diff since
//! the previous review, which is empty when a round changed nothing outside `.ham/`. The file is a regular file of 0 bytes, mode 0444, under
//! `context/attachments/<name>`; its `INDEX.json` row has `"bytes": 0` and its `INDEX.md` row says that the file holds no byte; the
//! `attachments` event counts it as one item and adds 0 bytes. A set with no empty file writes both indexes byte for byte as before.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::attachments::{AttachmentsHook, place};
use agentd::direct::context::ContextDir;
use agentd::direct::hooks::{DirectHook, Hooks};
use direct_support::{Direct, Opts, RUN, sha};
use harness_protocol::direct::{Attachment, DirectOutcome, Upload, s3 as keys};
use harness_protocol::runtime::{InvocationResponse, TurnOutcome};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const NOTES: &str = "Fix the two findings of the review.\n";
const EMPTY: &str = "change-since-previous-review.diff";
const NOW: &str = "2026-12-18T05:00:00Z";
const EMPTY_WORDS: &str = "; empty: the file holds no byte";

fn items() -> Vec<Attachment> {
    vec![
        Attachment::new("review-notes.md", NOTES),
        Attachment::new(EMPTY, ""),
    ]
}

fn with_members(d: &mut Direct, members: Value) {
    let mut v: Value = serde_json::from_slice(&d.request_json).unwrap();
    for (k, val) in members.as_object().unwrap() {
        v[k] = val.clone();
    }
    let bytes = serde_json::to_vec(&v).unwrap();
    d.aws.put(&keys::request_key(RUN), bytes.clone());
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

fn mode(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

fn context(tag: &str) -> ContextDir {
    let root = common::scratch(&format!("i1432-{tag}"));
    ContextDir::create(&root).unwrap()
}

fn read_index(dir: &Path) -> (Value, String) {
    let json: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("INDEX.json")).unwrap()).unwrap();
    (json, std::fs::read_to_string(dir.join("INDEX.md")).unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn i1432_a_run_places_an_empty_file_beside_another_and_counts_it() {
    let mut d = Direct::start(Opts::default()).await;
    with_members(&mut d, json!({"attachments": items()}));
    let resp = run(&d).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?}\n{}",
        d.engine_trace()
    );
    assert_eq!(d.summary().outcome, DirectOutcome::ReportedDone);
    let dir = d.agent_data().join("context/attachments");
    let empty = dir.join(EMPTY);
    let meta = std::fs::symlink_metadata(&empty).unwrap();
    assert!(meta.file_type().is_file(), "a regular file");
    assert_eq!(meta.len(), 0);
    assert_eq!(mode(&empty), 0o444);
    assert_eq!(
        std::fs::read_to_string(dir.join("review-notes.md")).unwrap(),
        NOTES
    );
    let (index, md) = read_index(&dir);
    let rows = index["items"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["name"], EMPTY);
    assert_eq!(rows[1]["bytes"], 0);
    assert_eq!(rows[1]["sha256"], sha(b""));
    let row = md.lines().find(|l| l.contains(EMPTY)).unwrap();
    assert!(row.ends_with(&format!("{EMPTY_WORDS} |")), "{row}");
    let notes = md.lines().find(|l| l.contains("review-notes.md")).unwrap();
    assert!(!notes.contains("empty"), "{notes}");
    let ev: Vec<Value> = d
        .aws
        .progress("attachments")
        .into_iter()
        .map(|(_, v)| v)
        .collect();
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0]["count"], 2);
    assert_eq!(ev[0]["bytes"], NOTES.len());
    assert_eq!(ev[0]["names"], json!(["review-notes.md", EMPTY]));
}

#[test]
fn i1432_an_empty_text_item_and_an_empty_base64_item_are_placed_as_empty_files() {
    let ctx = context("place");
    let set = vec![
        Attachment::new(EMPTY, ""),
        Attachment::binary("empty.bin", &[]),
    ];
    let placed = place::place(&ctx, RUN, &set, NOW).unwrap();
    let dir = ctx.path().join("attachments");
    for (i, name) in [EMPTY, "empty.bin"].iter().enumerate() {
        assert_eq!(placed.items[i].bytes, 0, "{name}");
        assert_eq!(placed.items[i].sha256, sha(b""), "{name}");
        assert_eq!(std::fs::read(dir.join(name)).unwrap(), Vec::<u8>::new());
        assert_eq!(mode(&dir.join(name)), 0o444);
    }
    let (_, md) = read_index(&dir);
    // An empty file is text: it takes the empty words and not the words of a file that is not text.
    for name in [EMPTY, "empty.bin"] {
        let row = md.lines().find(|l| l.contains(name)).unwrap();
        assert!(row.ends_with(&format!("{EMPTY_WORDS} |")), "{row}");
        assert!(!row.contains("not text"), "{row}");
    }
}

#[test]
fn i1432_an_empty_upload_is_placed_as_an_empty_file() {
    let ctx = context("upload");
    let from = common::scratch("i1432-upload-file").join("empty.tgz");
    std::fs::write(&from, b"").unwrap();
    let up = Upload {
        name: "empty.tgz".into(),
        size: 0,
        sha256: sha(b""),
    };
    let placed = place::place_all(&ctx, RUN, &[], &[(up, from)], NOW, &[]).unwrap();
    assert_eq!(placed.items[0].bytes, 0);
    let dir = ctx.path().join("attachments");
    assert_eq!(std::fs::metadata(dir.join("empty.tgz")).unwrap().len(), 0);
    assert_eq!(mode(&dir.join("empty.tgz")), 0o444);
    let (index, md) = read_index(&dir);
    assert_eq!(index["items"][0]["bytes"], 0);
    assert_eq!(index["items"][0]["uploaded"], true);
    let row = md.lines().find(|l| l.contains("empty.tgz")).unwrap();
    assert!(row.ends_with(&format!("{EMPTY_WORDS} |")), "{row}");
}

/// `INDEX.md` of a set with no empty file, as agentd wrote it before issue 1432 (the base's code, with `NOW`).
fn golden_md() -> String {
    format!(
        "| Origin | Date read | sha256 | Licence | Why it matters |\n| --- | --- | --- | --- | --- |\n\
         | attached by you: review-notes.md | 2026-12-18 | {} | the user's own file | stored copy at attachments/review-notes.md |\n\
         | attached by you: data.bin | 2026-12-18 | {} | the user's own file | stored copy at attachments/data.bin; not text: use the file by its path, do not read it as text |\n",
        sha(NOTES.as_bytes()),
        sha(&[0, 1, 2])
    )
}

/// `INDEX.json` of the same set, as agentd wrote it before issue 1432: the members in the order the writer inserts them, serialised by the
/// serde_json of this build (whose key order depends on the features the build unifies, so a literal string would hold for one build only).
fn golden_json(dir: &Path) -> String {
    let row = |name: &str, hash: String, bytes: usize, binary: bool| {
        let mut r = json!({"name": name, "sha256": hash, "bytes": bytes, "path": dir.join(name).display().to_string(), "rel": format!("attachments/{name}")});
        if binary {
            r["binary"] = json!(true);
        }
        r
    };
    let doc = json!({"schema": "hamh-attachments-index/1", "run": RUN, "items": [
        row("review-notes.md", sha(NOTES.as_bytes()), NOTES.len(), false),
        row("data.bin", sha(&[0, 1, 2]), 3, true),
    ]});
    format!("{}\n", serde_json::to_string(&doc).unwrap())
}

#[test]
fn i1432_a_set_with_no_empty_file_writes_both_indexes_as_before() {
    let ctx = context("golden");
    let set = vec![
        Attachment::new("review-notes.md", NOTES),
        Attachment::binary("data.bin", &[0, 1, 2]),
    ];
    place::place(&ctx, RUN, &set, NOW).unwrap();
    let dir: PathBuf = ctx.path().join("attachments");
    assert_eq!(
        std::fs::read_to_string(dir.join("INDEX.json")).unwrap(),
        golden_json(&dir)
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("INDEX.md")).unwrap(),
        golden_md()
    );
}
