//! Issue 470 (design record 0280, item 2): after the repair attempt the bundle validator builds the export itself from the final tree:
//! for a pull request one new commit whose only parent is the verified target base, for a zip a bundle with one root commit. It runs the
//! same checks, the secret scan with its rules and flags unchanged, on exactly that export and publishes only an export that passed.
//!
//! The texts that trip the scan are built at run time: no key-shaped literal is committed.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::git::Git;
use delivery::validator::{
    DeliveryTarget, Gitleaks, Limits, Rule, ValidateOutput, ValidateRequest, Validator,
};
use harness_protocol::store::s3::verified_bundle_key;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

fn gitleaks_bin() -> PathBuf {
    std::env::var_os("GITLEAKS_BIN").map_or_else(|| PathBuf::from("gitleaks"), PathBuf::from)
}

/// An AWS access key id pattern built at run time: a real credential shape.
fn planted_key() -> String {
    format!("{}{}", "AKIA", "Q3VZ7WJ2XK5M4NPL")
}

/// A random-looking value next to a key-like word, as natural text of a goal card holds it: a false positive of `generic-api-key`.
fn false_positive_value() -> String {
    format!("{}{}", "Zq8vR3nT6wLp", "2XyK9mBc")
}

fn false_positive_text() -> String {
    format!("# Goal\n\nimage_key = \"{}\"\n", false_positive_value())
}

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    work: PathBuf,
    base: String,
    v: Validator<MemBlobs, Gitleaks>,
}

fn validator(root: &std::path::Path, bin: PathBuf) -> Validator<MemBlobs, Gitleaks> {
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    Validator {
        blobs: MemBlobs::default(),
        scanner: Gitleaks {
            bin,
            home: home.clone(),
        },
        git: Git::new("git", &home),
        bucket: BUCKET.into(),
        work_root: root.join("scratch"),
        secret_repair_history: delivery::rewrite::RepairHistory::Flatten,
    }
}

fn world() -> World {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let (work, shas) = work_repo(
        &root,
        "work",
        &[&[("src/calc.py", "def add(a, b):\n    return a + b\n")]],
    );
    let v = validator(&root, gitleaks_bin());
    World {
        _tmp: tmp,
        root,
        work,
        base: shas[0].clone(),
        v,
    }
}

impl World {
    fn turn(&self, files: &[(&str, Option<&str>)]) -> String {
        commit(&self.work, files, "agent turn");
        let f = self.root.join("verified.bundle");
        let head = verified_bundle(&self.work, RUN, &f);
        self.v
            .blobs
            .insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
        head
    }
    /// The request as run-session sends it: with `flatten` the validator builds and judges the flattened export.
    fn req(&self, head: &str, target: DeliveryTarget, flatten: bool) -> ValidateRequest {
        ValidateRequest {
            run_id: RUN.into(),
            base_sha: Some(self.base.clone()),
            head_sha: head.into(),
            allowed_globs: vec!["**".into()],
            limits: Limits::default(),
            source_bundle_uri: None,
            source_bundle_version_id: None,
            source_bundle_sha256: None,
            engine_config: Default::default(),
            third_party: Default::default(),
            target,
            source_run_ids: Vec::new(),
            flatten,
            workflow_files: false,
        }
    }
    /// The verified bundle the validator left in the bucket, fetched into a fresh bare repository.
    fn stored(&self, name: &str) -> PathBuf {
        let f = self.root.join(format!("{name}.bundle"));
        std::fs::write(&f, self.v.blobs.get(&verified_bundle_key(RUN)).unwrap()).unwrap();
        let dir = self.root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "--bare"]);
        git(
            &dir,
            &[
                "fetch",
                "-q",
                f.to_str().unwrap(),
                "+refs/heads/*:refs/heads/*",
            ],
        );
        dir
    }
}

fn secret_count(out: &ValidateOutput) -> usize {
    out.violations
        .iter()
        .filter(|v| v.rule == Rule::Secret)
        .count()
}

fn assert_no_value(out: &ValidateOutput, value: &str) {
    let shown = serde_json::to_string(out).unwrap();
    assert!(!shown.contains(value), "no matched value: {shown}");
    assert!(!shown.contains("image_key ="), "no matched line: {shown}");
}

#[tokio::test]
async fn b458_a_false_positive_only_in_an_earlier_commit_leaves_as_one_commit_on_the_base_parent_record()
 {
    let w = world();
    commit(
        &w.work,
        &[("docs/lifecycle/GOAL.md", Some(&false_positive_text()))],
        "card",
    );
    // The repair attempt rewrote the sentence; the final tree no longer trips the rule.
    let head = w.turn(&[(
        "docs/lifecycle/GOAL.md",
        Some("# Goal\n\nThe image key is recorded in the pin file.\n"),
    )]);
    let plain =
        w.v.validate(&w.req(&head, DeliveryTarget::PullRequest, false))
            .await
            .unwrap();
    assert!(!plain.pass, "the original history stays blocked");
    assert_eq!(secret_count(&plain), 1, "{:?}", plain.violations);

    let out =
        w.v.validate(&w.req(&head, DeliveryTarget::PullRequest, true))
            .await
            .unwrap();
    assert!(out.pass, "{:?}", out.violations);
    assert_no_value(&out, &false_positive_value());
    let wire = serde_json::to_value(&out).unwrap();
    let export = &wire["export"];
    assert_eq!(export["kind"], "flattened", "{wire}");
    assert_eq!(export["baseSha"], w.base.as_str(), "{wire}");
    assert_eq!(export["sourceHeadSha"], head.as_str(), "{wire}");
    let flat = export["headSha"].as_str().unwrap().to_string();
    assert_ne!(flat, head);
    // The stored verified bundle is the export: its digest is the one named, the branch is at the new commit, whose only parent is the base.
    let bytes = w.v.blobs.get(&verified_bundle_key(RUN)).unwrap();
    let digest: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(export["bundleSha256"], digest.as_str(), "{wire}");
    // The same record is stored beside the bundle: the delivery record of the run.
    let stored: serde_json::Value =
        serde_json::from_slice(&w.v.blobs.get(&delivery::export::export_key(RUN)).unwrap())
            .unwrap();
    assert_eq!(&stored, export, "the stored delivery record");
    let repo = w.stored("export");
    let branch = format!("refs/heads/harness/{RUN}");
    assert_eq!(git(&repo, &["rev-parse", &branch]), flat);
    assert_eq!(
        git(&repo, &["rev-list", "--parents", "-n", "1", &flat]),
        format!("{flat} {}", w.base),
        "one commit whose only parent is the verified base"
    );
    assert_eq!(
        git(&repo, &["rev-parse", &format!("{flat}^{{tree}}")]),
        git(&w.work, &["rev-parse", &format!("{head}^{{tree}}")]),
        "the export holds the final tree"
    );
    assert!(
        !git_ok(&repo, &["cat-file", "-e", &head]),
        "the original commits do not leave"
    );
    let message = git(&repo, &["log", "-1", "--format=%B", &flat]);
    assert!(message.contains("flattened"), "{message}");
    assert!(message.contains(&head), "{message}");
    // The wire form of the request names the switch, and only when it is on.
    let on = serde_json::to_value(w.req(&head, DeliveryTarget::PullRequest, true)).unwrap();
    assert_eq!(on["flatten"], true);
    let off = serde_json::to_value(w.req(&head, DeliveryTarget::PullRequest, false)).unwrap();
    assert!(off.get("flatten").is_none(), "{off}");
}

#[tokio::test]
async fn b458_a_false_positive_in_a_harness_written_file_leaves_as_a_zip_with_one_root_commit() {
    let w = world();
    commit(
        &w.work,
        &[(".ham/lifecycle/notes.md", Some(&false_positive_text()))],
        "harness end-of-turn commit",
    );
    let head = w.turn(&[(".ham/lifecycle/notes.md", Some("# Notes\n\nnone\n"))]);
    let out =
        w.v.validate(&w.req(&head, DeliveryTarget::Zip, true))
            .await
            .unwrap();
    assert!(out.pass, "{:?}", out.violations);
    assert_no_value(&out, &false_positive_value());
    let wire = serde_json::to_value(&out).unwrap();
    let export = &wire["export"];
    assert_eq!(export["kind"], "flattened", "{wire}");
    assert!(export["baseSha"].is_null(), "a zip has no base: {wire}");
    let flat = export["headSha"].as_str().unwrap().to_string();
    let repo = w.stored("zip");
    assert_eq!(
        git(&repo, &["rev-list", "--all"]),
        flat,
        "one commit in the bundle"
    );
    assert_eq!(
        git(&repo, &["rev-list", "--parents", "-n", "1", &flat]),
        flat,
        "a root commit"
    );
}

#[tokio::test]
async fn b458_a_credential_built_at_run_time_stays_blocked_in_the_export_also_when_moved() {
    let w = world();
    let key = planted_key();
    commit(
        &w.work,
        &[("src/settings.py", Some(&format!("KEY_ID = '{key}'\n")))],
        "add",
    );
    // The "repair" moves the credential to another file instead of removing it.
    let head = w.turn(&[
        ("src/settings.py", None),
        ("src/other.py", Some(&format!("ID = '{key}'\n"))),
    ]);
    let before = w.v.blobs.get(&verified_bundle_key(RUN)).unwrap();
    for target in [DeliveryTarget::PullRequest, DeliveryTarget::Zip] {
        let plain = w.v.validate(&w.req(&head, target, false)).await.unwrap();
        assert!(!plain.pass, "{target:?}");
        let out = w.v.validate(&w.req(&head, target, true)).await.unwrap();
        assert!(
            !out.pass,
            "{target:?}: a credential in the final tree is never delivered"
        );
        let found: Vec<_> = out
            .secret_findings
            .iter()
            .map(|f| f.file.as_str())
            .collect();
        assert_eq!(found, ["src/other.py"], "{target:?}: {:?}", out.violations);
        let wire = serde_json::to_value(&out).unwrap();
        assert!(wire.get("export").is_none(), "nothing is exported: {wire}");
        assert!(!wire.to_string().contains(&key));
        assert_eq!(
            w.v.blobs.get(&verified_bundle_key(RUN)).unwrap(),
            before,
            "{target:?}: a refused export is not published"
        );
    }
}

#[tokio::test]
async fn b458_an_export_whose_scan_cannot_finish_is_an_error_and_publishes_nothing() {
    let w = world();
    commit(
        &w.work,
        &[("docs/GOAL.md", Some(&false_positive_text()))],
        "card",
    );
    let head = w.turn(&[("docs/GOAL.md", Some("# Goal\n"))]);
    let v = validator(&w.root, w.root.join("no-such-scanner"));
    let before = w.v.blobs.get(&verified_bundle_key(RUN)).unwrap();
    v.blobs.insert(&verified_bundle_key(RUN), before.clone());
    let got = v
        .validate(&w.req(&head, DeliveryTarget::PullRequest, true))
        .await;
    assert!(got.is_err(), "{got:?}");
    assert_eq!(v.blobs.get(&verified_bundle_key(RUN)).unwrap(), before);
}

/// The pull request and the zip of a flattened run: repo-gateway `push-pr` and the packager get the plan's head (the run's own head) and
/// deliver the export the validator published for it, as the stored delivery record names it.
#[tokio::test]
async fn b458_push_pr_and_the_packager_deliver_the_export_with_the_base_as_its_only_parent() {
    use delivery::gateway::{Gateway, PushPrRequest};
    use delivery::packager::{PackageRequest, Packager};
    let w = world();
    // The fixture repository CodeCommit holds: main at the base.
    let remotes = w.root.join("codecommit");
    std::fs::create_dir_all(&remotes).unwrap();
    publish(&w.work, &remotes, FIXTURE);
    commit(
        &w.work,
        &[("docs/lifecycle/GOAL.md", Some(&false_positive_text()))],
        "card",
    );
    let head = w.turn(&[("docs/lifecycle/GOAL.md", Some("# Goal\n"))]);
    let out =
        w.v.validate(&w.req(&head, DeliveryTarget::PullRequest, true))
            .await
            .unwrap();
    assert!(out.pass, "{:?}", out.violations);
    let flat = out.export.as_ref().unwrap().head_sha.clone();
    let home = w.root.join("home");
    let gw = Gateway {
        codecommit: FakeCodeCommit::new(&remotes),
        allowlist: FakeAllowlist::with(&[&format!("cc:{FIXTURE}")]),
        blobs: MemBlobs::default(),
        remotes: LocalRemotes::new(&remotes),
        git: Git::new("git", &home),
        stage: "live".into(),
        owner: "team-a".into(),
        bucket: BUCKET.into(),
        work_root: w.root.join("gw"),
        gitleaks_bin: common_gitleaks_bin(),
        clock: || 1_790_337_600,
        repo_names: Default::default(),
        throttle: Default::default(),
    };
    // The gateway's role reads the verified bundle and no record beside it (infra/lib/stacks/delivery.ts): the export is found from the
    // bundle alone.
    let bundle = w.v.blobs.get(&verified_bundle_key(RUN)).unwrap();
    gw.blobs.insert(&verified_bundle_key(RUN), bundle.clone());
    let pr = gw
        .push_pr(&PushPrRequest {
            run_id: RUN.into(),
            target: format!("cc:{FIXTURE}").parse().unwrap(),
            head_sha: head.clone(),
            title: "Deliver".into(),
            description: "d".into(),
            comments: vec![],
            source_ref: None,
            follow_up: None,
            aim_base: None,
            workflow_files: false,
            workflow_base: None,
            risk_base: None,
        })
        .await
        .unwrap();
    assert_eq!(pr.head_sha, flat, "the pull request is the export");
    let bare = remotes.join(format!("{FIXTURE}.git"));
    assert_eq!(
        refs(&bare).get(&format!("refs/heads/harness/{RUN}")),
        Some(&flat)
    );
    assert_eq!(
        git(&bare, &["rev-list", "--parents", "-n", "1", &flat]),
        format!("{flat} {}", w.base),
        "the pushed commit has the target base as its only parent"
    );
    assert!(
        !git_ok(&bare, &["cat-file", "-e", &head]),
        "the original commits never reach the repository"
    );
    // The packager zips the export too.
    let p = Packager {
        blobs: MemBlobs::default(),
        artifacts: FakeArtifacts::default(),
        git: Git::new("git", &home),
        bucket: BUCKET.into(),
        work_root: w.root.join("pk"),
        gitleaks_bin: common_gitleaks_bin(),
    };
    p.blobs.insert(&verified_bundle_key(RUN), bundle);
    let req: PackageRequest = serde_json::from_value(serde_json::json!({
        "runId": RUN, "repo": FIXTURE, "baseSha": w.base, "headSha": head,
        "objective": "o",
        "direct": {"outcome": "reported_done", "label": "Cline reported done", "modelId": "m", "rules": [], "headSource": "final"},
    }))
    .unwrap();
    p.package(&req).await.unwrap();
    let zip = delivery::packager::top_dir(FIXTURE, RUN, &flat);
    assert!(
        p.blobs
            .keys()
            .iter()
            .any(|k| k.ends_with(&format!("{zip}.zip"))),
        "the zip is named after the export: {:?}",
        p.blobs.keys()
    );
}

/// Review finding 3: a zip run on a base that already holds a flagged line (`ham continue <run> --s3-only` on a repository with such
/// files) is judged as a normal zip is: the scan reads only what the run changed, over `base..T`, T a scratch commit of the final tree on
/// the base. The zip leaves as the root commit of that tree.
#[tokio::test]
async fn b458_a_zip_export_on_a_base_with_a_flagged_line_is_scanned_over_what_the_run_changed() {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let key = planted_key();
    let (work, shas) = work_repo(
        &root,
        "work",
        &[&[
            ("src/calc.py", "def add(a, b):\n    return a + b\n"),
            ("docs/old.md", &format!("KEY_ID = '{key}'\n")),
        ]],
    );
    let v = validator(&root, gitleaks_bin());
    let w = World {
        _tmp: tmp,
        root,
        work,
        base: shas[0].clone(),
        v,
    };
    commit(
        &w.work,
        &[("docs/lifecycle/GOAL.md", Some(&false_positive_text()))],
        "card",
    );
    let head = w.turn(&[("docs/lifecycle/GOAL.md", Some("# Goal\n"))]);
    let out =
        w.v.validate(&w.req(&head, DeliveryTarget::Zip, true))
            .await
            .unwrap();
    assert!(
        out.pass,
        "a flagged line only in the base does not refuse the zip: {:?}",
        out.violations
    );
    assert!(!serde_json::to_string(&out).unwrap().contains(&key));
    let flat = out.export.as_ref().unwrap().head_sha.clone();
    let repo = w.stored("zip-on-base");
    assert_eq!(git(&repo, &["rev-list", "--all"]), flat, "one commit");
    assert_eq!(
        git(&repo, &["rev-list", "--parents", "-n", "1", &flat]),
        flat,
        "a root commit"
    );
    assert_eq!(
        git(&repo, &["rev-parse", &format!("{flat}^{{tree}}")]),
        git(&w.work, &["rev-parse", &format!("{head}^{{tree}}")]),
        "the final tree"
    );
    // A credential the run itself added to the final tree still refuses the zip export.
    let head2 = w.turn(&[("src/new.py", Some(&format!("ID = '{key}'\n")))]);
    let out =
        w.v.validate(&w.req(&head2, DeliveryTarget::Zip, true))
            .await
            .unwrap();
    assert!(!out.pass);
    let found: Vec<_> = out
        .secret_findings
        .iter()
        .map(|f| f.file.as_str())
        .collect();
    assert_eq!(found, ["src/new.py"], "{:?}", out.violations);
}
