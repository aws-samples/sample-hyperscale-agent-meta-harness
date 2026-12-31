//! Issue 470 review, finding 1, as the second review corrected it (N1): the engine's own text leaves the harness in the pull request
//! description and its comments (`push-pr`) and in the zip's evidence (the packager). Both scan that text with the pinned gitleaks and its
//! flags before anything leaves. A finding no longer refuses the delivery: the flagged text is left out, a harness sentence in its place
//! names the rule, the field and the line, never the value, and the code is delivered.
//!
//! The credential is built at run time: no key-shaped literal is committed.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::gateway::{Gateway, PushPrRequest};
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager};
use harness_protocol::store::s3;
use harness_protocol::store::s3::verified_bundle_key;
use std::io::{Cursor, Read};
use std::path::PathBuf;

/// An AWS access key id pattern built at run time: a real credential shape.
fn planted_key() -> String {
    format!("{}{}", "AKIA", "Q3VZ7WJ2XK5M4NPL")
}

/// A message whose second line holds the credential.
fn leaking_message() -> String {
    format!(
        "I removed the key from src/settings.py.\nIt was KEY_ID = '{}'.\n",
        planted_key()
    )
}

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    remotes: PathBuf,
    base: String,
    head: String,
    bundle: Vec<u8>,
}

fn world() -> World {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let remotes = root.join("codecommit");
    std::fs::create_dir_all(&remotes).unwrap();
    std::fs::create_dir_all(root.join("home")).unwrap();
    let (work, shas) = work_repo(
        &root,
        "work",
        &[&[("src/calc.py", "def add(a, b):\n    return a + b\n")]],
    );
    publish(&work, &remotes, FIXTURE);
    commit(
        &work,
        &[("src/calc.py", Some("def add(a, b):\n    return b + a\n"))],
        "agent turn",
    );
    let f = root.join("verified.bundle");
    let head = verified_bundle(&work, RUN, &f);
    World {
        _tmp: tmp,
        bundle: std::fs::read(&f).unwrap(),
        root,
        remotes,
        base: shas[0].clone(),
        head,
    }
}

impl World {
    fn gateway(&self) -> Gateway<FakeCodeCommit, FakeAllowlist, MemBlobs, LocalRemotes> {
        let home = self.root.join("home");
        let gw = Gateway {
            codecommit: FakeCodeCommit::new(&self.remotes),
            allowlist: FakeAllowlist::with(&[&format!("cc:{FIXTURE}")]),
            blobs: MemBlobs::default(),
            remotes: LocalRemotes::new(&self.remotes),
            git: Git::new("git", &home),
            stage: "live".into(),
            owner: "team-a".into(),
            bucket: BUCKET.into(),
            work_root: self.root.join("gw"),
            gitleaks_bin: common_gitleaks_bin(),
            clock: || 1_790_337_600,
            repo_names: Default::default(),
            throttle: Default::default(),
        };
        gw.blobs
            .insert(&verified_bundle_key(RUN), self.bundle.clone());
        gw
    }
    fn packager(&self) -> Packager<MemBlobs, FakeArtifacts> {
        let home = self.root.join("home");
        let p = Packager {
            blobs: MemBlobs::default(),
            artifacts: FakeArtifacts::default(),
            git: Git::new("git", &home),
            bucket: BUCKET.into(),
            work_root: self.root.join("pk"),
            gitleaks_bin: common_gitleaks_bin(),
        };
        p.blobs
            .insert(&verified_bundle_key(RUN), self.bundle.clone());
        p
    }
    fn push(&self, description: &str, comments: Vec<String>) -> PushPrRequest {
        PushPrRequest {
            run_id: RUN.into(),
            target: format!("cc:{FIXTURE}").parse().unwrap(),
            head_sha: self.head.clone(),
            title: "Deliver".into(),
            description: description.into(),
            comments,
            source_ref: None,
            follow_up: None,
            aim_base: None,
            workflow_files: false,
            workflow_base: None,
            risk_base: None,
        }
    }
    fn package(&self, message: &str, before: Option<&str>) -> PackageRequest {
        let mut direct = serde_json::json!({
            "outcome": "reported_done", "label": "Cline reported done", "modelId": "m", "rules": [], "headSource": "final",
            "clineMessage": message,
        });
        if let Some(b) = before {
            direct["messageBeforeReview"] = serde_json::json!(b);
        }
        serde_json::from_value(serde_json::json!({
            "runId": RUN, "repo": FIXTURE, "baseSha": self.base, "headSha": self.head,
            "objective": "o", "direct": direct,
        }))
        .unwrap()
    }
}

/// Every entry of the stored zip as text, by name.
fn zip_texts(w: &World, p: &Packager<MemBlobs, FakeArtifacts>) -> Vec<(String, String)> {
    let key = s3::deliverable_key(RUN, FIXTURE, &w.head[..7]);
    let zip = p.blobs.get(&key).expect("the zip is published");
    let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    (0..a.len())
        .map(|i| {
            let mut f = a.by_index(i).unwrap();
            let name = f.name().unwrap().to_string();
            let mut b = Vec::new();
            f.read_to_end(&mut b).unwrap();
            (name, String::from_utf8_lossy(&b).into_owned())
        })
        .collect()
}

fn assert_names(why: &str, field: &str, line: u64) {
    assert!(why.contains("aws-access-token"), "names the rule: {why}");
    assert!(why.contains(field), "names the field {field:?}: {why}");
    assert!(
        why.contains(&format!("line {line}")),
        "names the line: {why}"
    );
    assert!(!why.contains(&planted_key()), "never the value: {why}");
    assert!(!why.contains("KEY_ID"), "never the line: {why}");
}

#[tokio::test]
async fn b458_outgoing_a_flagged_pull_request_description_is_left_out_and_the_pull_request_opens() {
    let w = world();
    let gw = w.gateway();
    gw.push_pr(&w.push(&leaking_message(), vec![]))
        .await
        .expect("the code is delivered");
    let prs = gw.codecommit.prs.lock().unwrap();
    assert_eq!(prs.len(), 1, "one pull request");
    assert_names(&prs[0].0.description, "pull request description", 2);
    let bare = w.remotes.join(format!("{FIXTURE}.git"));
    assert!(
        refs(&bare).contains_key(&format!("refs/heads/harness/{RUN}")),
        "the head is pushed"
    );
}

#[tokio::test]
async fn b458_outgoing_a_flagged_pull_request_comment_is_left_out_naming_the_comment() {
    let w = world();
    let gw = w.gateway();
    let comments = vec![
        "## Cline's last message\n\nall good".to_string(),
        leaking_message(),
    ];
    gw.push_pr(&w.push("Cline reported done\n", comments))
        .await
        .expect("the code is delivered");
    let posted: Vec<String> = gw
        .codecommit
        .comments
        .lock()
        .unwrap()
        .iter()
        .map(|c| c.content.clone())
        .collect();
    assert_eq!(
        posted[0], "## Cline's last message\n\nall good",
        "a clean comment stays"
    );
    assert_names(&posted[1], "pull request comment 2", 2);
}

#[tokio::test]
async fn b458_outgoing_clean_pull_request_text_is_pushed_as_before() {
    let w = world();
    let gw = w.gateway();
    let out = gw
        .push_pr(&w.push("Cline reported done\n", vec!["a comment".into()]))
        .await
        .unwrap();
    assert_eq!(out.head_sha, w.head);
    let prs = gw.codecommit.prs.lock().unwrap();
    assert_eq!(prs[0].0.description, "Cline reported done\n", "untouched");
}

#[tokio::test]
async fn b458_outgoing_a_flagged_evidence_message_is_left_out_of_evidence_md_and_the_zip_is_published()
 {
    let w = world();
    for (message, before) in [
        (leaking_message(), None),
        ("done".to_string(), Some(leaking_message())),
    ] {
        let p = w.packager();
        p.package(&w.package(&message, before.as_deref()))
            .await
            .expect("the zip is published");
        let texts = zip_texts(&w, &p);
        let md = &texts
            .iter()
            .find(|(n, _)| n.ends_with("/EVIDENCE.md"))
            .unwrap()
            .1;
        assert!(md.contains("aws-access-token"), "names the rule: {md}");
        assert!(
            md.contains("in the EVIDENCE.md line "),
            "names the field and the line: {md}"
        );
        assert!(!md.contains("KEY_ID"), "never the line: {md}");
        assert!(
            texts.iter().all(|(_, t)| !t.contains(&planted_key())),
            "no entry holds the value"
        );
        assert!(!p.artifacts.items.lock().unwrap().is_empty(), "an artifact");
    }
}

/// The evidence record the zip copies (`evidence/direct.json`) holds the engine's message whole: it is scanned too, and the member that
/// holds the flagged text is replaced by the harness sentence.
#[tokio::test]
async fn b458_outgoing_a_flagged_message_in_the_evidence_record_is_left_out_of_the_zips_copy() {
    let w = world();
    let p = w.packager();
    let record = serde_json::json!({
        "schemaVersion": 1, "runId": RUN, "summary": {"clineMessage": leaking_message()},
    });
    p.blobs.insert(
        &format!("runs/{RUN}/evidence/direct.json"),
        serde_json::to_vec_pretty(&record).unwrap(),
    );
    p.package(&w.package("done", None))
        .await
        .expect("the zip is published");
    let texts = zip_texts(&w, &p);
    let copy = &texts
        .iter()
        .find(|(n, _)| n.ends_with("/evidence/direct.json"))
        .unwrap()
        .1;
    assert!(copy.contains("evidence/direct.json"), "{copy}");
    assert_names(copy, "evidence/direct.json", 5);
}
