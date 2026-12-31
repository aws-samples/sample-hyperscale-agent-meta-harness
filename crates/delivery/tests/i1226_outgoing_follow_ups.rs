//! Issue 1226: the follow-ups of the scan of the text that leaves beside the code.
//!
//! - F2: push-pr and the packager answer what they left out (`leftOut`: the count of places and the fields they were in, never the
//!   value), so finalize can tell the user in `run.completed`.
//! - F3: a description that the harness sentence makes longer than CodeCommit allows is fitted to the limit, and the pull request opens.
//! - F4: a text that the scan still flags after the harness sentence is an error of its own kind, which the machine does not retry.
//! - F5: a generic-api-key false positive (a model id beside `apiModelId`) in the engine's message is left out and the code delivered.
//!
//! Every flagged value is built at run time: no key-shaped literal is committed.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::checks::{COMMENT_MAX_CHARS, PR_DESCRIPTION_MAX_CHARS};
use delivery::gateway::{Gateway, PushPrRequest};
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager};
use harness_protocol::store::s3;
use harness_protocol::store::s3::verified_bundle_key;
use serde_json::{Value, json};
use std::io::{Cursor, Read};
use std::path::PathBuf;

/// An AWS access key id pattern built at run time: a real credential shape.
fn planted_key() -> String {
    format!("{}{}", "AKIA", "Q3VZ7WJ2XK5M4NPL")
}

/// A Bedrock model id that the generic-api-key rule flags when it stands beside `apiModelId`. Built at run time.
fn model_id() -> String {
    ["us.anthropic", ".claude-opus", "-5-5"].concat()
}

/// The engine's message with the credential on its second line.
fn leaking_message() -> String {
    format!(
        "I removed the key from src/settings.py.\nIt was KEY_ID = '{}'.\nAll tests pass.",
        planted_key()
    )
}

/// The engine's message with the model id beside `apiModelId` on its second line: no credential, but the rule flags it.
fn model_message() -> String {
    format!(
        "I set the model of the engine config.\napiModelId: {}\nAll tests pass.",
        model_id()
    )
}

fn quoted(message: &str) -> String {
    message
        .lines()
        .map(|l| format!("> {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The description run-session writes: the label, the run line, the message quoted under its heading, the closing sentence.
fn description_with(message: &str) -> String {
    format!(
        "Cline reported done\nRun {RUN}. Model m.\n\nCline's last message:\n{}\n\nThe harness made no judgment of the work.",
        quoted(message)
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
    fn package(&self, message: &str) -> PackageRequest {
        serde_json::from_value(json!({
            "runId": RUN, "repo": FIXTURE, "baseSha": self.base, "headSha": self.head,
            "objective": "o", "direct": {
                "outcome": "reported_done", "label": "Cline reported done", "modelId": "m", "rules": [],
                "headSource": "final", "clineMessage": message,
            },
        }))
        .unwrap()
    }
    /// Every entry of the zip the packager stored, by its path below the top directory, as text.
    fn zip_texts(&self, p: &Packager<MemBlobs, FakeArtifacts>) -> Vec<(String, String)> {
        let key = s3::deliverable_key(RUN, FIXTURE, &self.head[..7]);
        let zip = p.blobs.get(&key).expect("the zip is stored");
        let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
        let mut out = Vec::new();
        for i in 0..a.len() {
            let mut f = a.by_index(i).unwrap();
            let name = f.name().unwrap().to_string();
            let rel = name
                .split_once('/')
                .map_or(name.clone(), |(_, r)| r.to_string());
            let mut bytes = Vec::new();
            f.read_to_end(&mut bytes).unwrap();
            out.push((rel, String::from_utf8_lossy(&bytes).into_owned()));
        }
        out
    }
}

/// The `leftOut` member of an answer: the count of places and the fields, as the answer serializes them.
fn left_out_of(answer: &Value) -> (u64, Vec<String>) {
    let l = &answer["leftOut"];
    let count = l["count"].as_u64().unwrap_or(0);
    let fields = l["fields"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|f| f.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    (count, fields)
}

/// F2: push-pr answers what it left out, by count and field, and never the value.
#[tokio::test]
async fn i1226_push_pr_answers_the_places_it_left_out() {
    let w = world();
    let gw = w.gateway();
    let comment = format!(
        "Cline's last message, whole:\n\n{}",
        quoted(&leaking_message())
    );
    let out = gw
        .push_pr(&w.push(&description_with(&leaking_message()), vec![comment]))
        .await
        .expect("a flagged engine text never refuses the delivery");
    let answer = serde_json::to_value(&out).unwrap();
    let (count, fields) = left_out_of(&answer);
    assert_eq!(
        count, 2,
        "one place in the description, one in the comment: {answer}"
    );
    assert_eq!(
        fields,
        vec!["pull request description", "pull request comment 1"],
        "{answer}"
    );
    assert!(!answer.to_string().contains(&planted_key()), "{answer}");
    // A clean pull request answers no member.
    let w = world();
    let out = w
        .gateway()
        .push_pr(&w.push(&description_with("All tests pass."), vec![]))
        .await
        .unwrap();
    let answer = serde_json::to_value(&out).unwrap();
    assert!(answer.get("leftOut").is_none(), "{answer}");
}

/// F2: the packager answers what it left out of the zips, beside the members of `delivery.ready`.
#[tokio::test]
async fn i1226_the_packager_answers_the_places_it_left_out() {
    let w = world();
    let p = w.packager();
    let packaged = p
        .package_all(&w.package(&leaking_message()))
        .await
        .expect("a flagged engine text never refuses the zip");
    let answer = serde_json::to_value(&packaged).unwrap();
    let (count, fields) = left_out_of(&answer);
    assert!(count >= 1, "{answer}");
    assert!(
        fields.iter().any(|f| f.starts_with("EVIDENCE.md")),
        "the field of EVIDENCE.md is named: {answer}"
    );
    assert!(!answer.to_string().contains(&planted_key()), "{answer}");
    assert!(
        answer.get("artifactId").is_some(),
        "the ready members stay: {answer}"
    );
    let w = world();
    let p = w.packager();
    let answer =
        serde_json::to_value(p.package_all(&w.package("All tests pass.")).await.unwrap()).unwrap();
    assert!(answer.get("leftOut").is_none(), "{answer}");
}

/// F3: a description near CodeCommit's limit that the harness sentence makes longer is fitted to the limit; the pull request opens and
/// the rest of the description is posted as the first comment.
#[tokio::test]
async fn i1226_a_cleaned_description_past_the_limit_is_fitted_and_the_pull_request_opens() {
    let w = world();
    let gw = w.gateway();
    let leak = format!("KEY_ID = '{}'", planted_key());
    let head = "Cline reported done\nRun x. Model m.\n\n";
    let tail = "\n\nThe harness made no judgment of the work.";
    let filler_line = "| step | passed | 12 |";
    let mut description = format!("{head}{leak}\n");
    while description.chars().count() + filler_line.len() + 1 + tail.len()
        <= PR_DESCRIPTION_MAX_CHARS - 5
    {
        description.push_str(filler_line);
        description.push('\n');
    }
    description.push_str(tail.trim_start_matches('\n'));
    assert!(description.chars().count() <= PR_DESCRIPTION_MAX_CHARS);
    let out = gw
        .push_pr(&w.push(&description, vec![]))
        .await
        .expect("the cleaned description is fitted to the limit, never refused");
    assert_eq!(out.head_sha, w.head);
    let prs = gw.codecommit.prs.lock().unwrap();
    assert_eq!(prs.len(), 1, "one pull request");
    let posted = &prs[0].0.description;
    assert!(
        posted.chars().count() <= PR_DESCRIPTION_MAX_CHARS,
        "{} characters",
        posted.chars().count()
    );
    assert!(!posted.contains(&planted_key()), "never the value");
    assert!(
        posted.contains("gitleaks rule aws-access-token"),
        "{posted:.400}"
    );
    let comments = gw.codecommit.comments.lock().unwrap();
    let all: String = comments.iter().map(|c| c.content.clone()).collect();
    assert!(
        all.contains("The harness made no judgment of the work."),
        "the rest of the description is posted as a comment"
    );
    assert!(
        comments
            .iter()
            .all(|c| c.content.chars().count() <= COMMENT_MAX_CHARS)
    );
    assert!(!all.contains(&planted_key()), "never the value");
}

/// A stand-in scanner that flags line 1 of every file it is given, the harness sentence too: the scan still flags the text after the
/// harness left it out. It prints a report in the shape of the pinned gitleaks and exits 0.
fn always_flagging(w: &World) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let tools = w.root.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let bin = tools.join("gitleaks-always");
    std::fs::write(
        &bin,
        "#!/bin/sh\nfor a in \"$@\"; do d=\"$a\"; done\nsep=''\nprintf '['\nfor f in \"$d\"/*; do\n  printf '%s{\"RuleID\":\"generic-api-key\",\"File\":\"%s\",\"StartLine\":1,\"EndLine\":1,\"Commit\":\"\"}' \"$sep\" \"$f\"\n  sep=','\ndone\nprintf ']'\n",
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

/// The error types the run machine retries after a delivery Lambda, from the real definition.
fn retried(state: &str) -> Vec<String> {
    let def: Value = serde_json::from_str(
        &std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../statemachines/direct.asl.json"
        ))
        .unwrap(),
    )
    .unwrap();
    def["States"][state]["Retry"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|r| r["ErrorEquals"].as_array().unwrap().clone())
        .filter_map(|e| e.as_str().map(str::to_string))
        .collect()
}

/// F4: a text that the scan still flags after the harness sentence can never pass, so it is an error the machine does not retry, for
/// push-pr and for the packager; nothing unscanned leaves.
#[tokio::test]
async fn i1226_still_flagged_after_the_sentence_is_an_error_that_is_not_retried() {
    let w = world();
    let mut gw = w.gateway();
    gw.gitleaks_bin = always_flagging(&w);
    let e = gw
        .push_pr(&w.push(&description_with("All tests pass."), vec![]))
        .await
        .expect_err("a text the sentence does not clear never leaves");
    assert!(
        gw.codecommit.prs.lock().unwrap().is_empty(),
        "no pull request"
    );
    assert_ne!(e.error_type(), "Unavailable", "{e}");
    for state in ["PushPullRequest", "Package"] {
        assert!(
            !retried(state).contains(&e.error_type().to_string()),
            "{state} retries {}: {e}",
            e.error_type()
        );
    }
    let mut p = w.packager();
    p.gitleaks_bin = always_flagging(&w);
    let e2 = p
        .package(&w.package("All tests pass."))
        .await
        .expect_err("a text the sentence does not clear never leaves");
    assert_eq!(e2.error_type(), e.error_type(), "{e2}");
    assert!(
        !p.blobs.keys().iter().any(|k| k.ends_with(".zip")),
        "no zip: {:?}",
        p.blobs.keys()
    );
}

/// F5: a generic-api-key false positive in the engine's message (a model id beside `apiModelId`) is left out of the pull request and the
/// zip, the answers name the place, and the code is delivered.
#[tokio::test]
async fn i1226_a_model_id_beside_api_model_id_is_left_out_and_the_code_delivered() {
    let w = world();
    let gw = w.gateway();
    let out = gw
        .push_pr(&w.push(&description_with(&model_message()), vec![]))
        .await
        .expect("a false positive never refuses the delivery");
    assert_eq!(out.head_sha, w.head);
    let bare = w.remotes.join(format!("{FIXTURE}.git"));
    assert!(
        refs(&bare).contains_key(&format!("refs/heads/harness/{RUN}")),
        "the code is pushed"
    );
    let description = gw.codecommit.prs.lock().unwrap()[0].0.description.clone();
    assert!(!description.contains(&model_id()), "{description}");
    assert!(
        description.contains("gitleaks rule generic-api-key"),
        "{description}"
    );
    assert!(
        description.contains("The harness made no judgment of the work."),
        "{description}"
    );
    let answer = serde_json::to_value(&out).unwrap();
    assert_eq!(left_out_of(&answer).0, 1, "{answer}");
    assert!(!answer.to_string().contains(&model_id()), "{answer}");

    let p = w.packager();
    let record = json!({
        "schemaVersion": 1, "runId": RUN,
        "summary": {"clineMessage": model_message(), "outcome": "reported_done"},
    });
    p.blobs.insert(
        &format!("runs/{RUN}/evidence/direct.json"),
        serde_json::to_vec_pretty(&record).unwrap(),
    );
    let packaged = p
        .package_all(&w.package(&model_message()))
        .await
        .expect("a false positive never refuses the zip");
    let texts = w.zip_texts(&p);
    assert!(
        texts.iter().any(|(n, _)| n.starts_with("src/")),
        "the code is zipped"
    );
    for (name, text) in &texts {
        assert!(!text.contains(&model_id()), "{name} holds the flagged text");
    }
    let parsed: Value = serde_json::from_str(
        &texts
            .iter()
            .find(|(n, _)| n == "evidence/direct.json")
            .unwrap()
            .1,
    )
    .expect("the record stays JSON");
    assert_eq!(parsed["summary"]["outcome"], "reported_done");
    let answer = serde_json::to_value(&packaged).unwrap();
    let (count, fields) = left_out_of(&answer);
    assert!(count >= 2, "{answer}");
    assert!(
        fields.iter().any(|f| f == "evidence/direct.json"),
        "{answer}"
    );
}
