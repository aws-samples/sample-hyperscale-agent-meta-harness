//!
//! * A flattened validation judges and scans the export alone: the full check of the original commits, whose result the export
//!   discarded, is not made (finding 11), and a failure of the export's own scan is an error that publishes nothing (finding 16).
//! * The findings of a refused flattened export name the run's own head, which the repair session's repository holds, not the export
//!   commit or the scratch commit of a zip, which it never holds (finding 15).
//! * The export record names the base the export was judged from also for a zip, whose bundle has one root commit (finding 14), and
//!   no blob of the original commits leaves with the export (finding 16).
//! * A run whose judged range held a merge commit is told that the export keeps none of the merge's ancestry (finding 15).
//! * repo-gateway `push-pr` and the packager download the verified bundle once each (finding 11).
//! * The zip of a flattened export says so in EVIDENCE.md and whether `repo.bundle` holds the named base; the sentence on a workflow file
//!   and the section on a delivered copy read correctly without that base (finding 14); a zip of a root-commit export is built (16).
//!
//! The texts that trip the scan are built at run time: no key-shaped literal is committed.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::error::DeliveryError;
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager};
use delivery::validator::{
    DeliveryTarget, Finding, Gitleaks, Limits, SecretScanner, ValidateRequest, Validator,
};
use harness_protocol::direct::{DirectEvidence, DirectOutcome, HeadSource};
use harness_protocol::store::s3;
use harness_protocol::store::s3::verified_bundle_key;
use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// An AWS access key id pattern built at run time: a real credential shape.
fn planted_key() -> String {
    format!("{}{}", "AKIA", "Q3VZ7WJ2XK5M4NPL")
}

/// A random-looking value next to a key-like word: a false positive of `generic-api-key`.
fn false_positive_text() -> String {
    format!(
        "# Goal\n\nimage_key = \"{}{}\"\n",
        "Zq8vR3nT6wLp", "2XyK9mBc"
    )
}

/// The pinned gitleaks with every range it is asked to scan recorded. With `pass_only` set, a scan of a range that does not end at that
/// commit fails as a killed scanner does.
#[derive(Clone)]
struct Recording {
    inner: Gitleaks,
    ranges: Arc<Mutex<Vec<String>>>,
    pass_only: Option<String>,
}

impl SecretScanner for Recording {
    async fn scan(&self, repo: &Path, range: &str) -> Result<Vec<Finding>, DeliveryError> {
        self.ranges.lock().unwrap().push(range.to_string());
        if let Some(head) = &self.pass_only
            && !range.ends_with(head.as_str())
        {
            return Err(DeliveryError::unavailable("gitleaks: signal: killed"));
        }
        self.inner.scan(repo, range).await
    }
}

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    work: PathBuf,
    base: String,
    v: Validator<MemBlobs, Recording>,
}

fn validator(root: &Path, pass_only: Option<String>) -> Validator<MemBlobs, Recording> {
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    Validator {
        blobs: MemBlobs::default(),
        scanner: Recording {
            inner: Gitleaks {
                bin: common_gitleaks_bin(),
                home: home.clone(),
            },
            ranges: Arc::default(),
            pass_only,
        },
        git: Git::new("git", &home),
        bucket: BUCKET.into(),
        work_root: root.join("scratch"),
        secret_repair_history: Default::default(),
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
    let v = validator(&root, None);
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
        self.publish_head()
    }
    /// The work repository's HEAD as the verified bundle FinalGates stages.
    fn publish_head(&self) -> String {
        let f = self.root.join("verified.bundle");
        let head = verified_bundle(&self.work, RUN, &f);
        self.v
            .blobs
            .insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
        head
    }
    fn req(&self, head: &str, target: DeliveryTarget) -> ValidateRequest {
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
            flatten: true,
            workflow_files: false,
        }
    }
    /// Stages the run's own verified bundle again (`staged`, as FinalGates stages it): a validation that passed replaced it with the
    /// export.
    fn restage(&self, staged: &[u8]) {
        self.v
            .blobs
            .insert(&verified_bundle_key(RUN), staged.to_vec());
    }
    fn ranges(&self) -> Vec<String> {
        std::mem::take(&mut *self.v.scanner.ranges.lock().unwrap())
    }
    /// The verified bundle the validator left in the bucket, fetched into a fresh bare repository.
    fn stored(&self, name: &str) -> PathBuf {
        bare_of(
            &self.root,
            name,
            &self.v.blobs.get(&verified_bundle_key(RUN)).unwrap(),
        )
    }
    /// A run whose earlier commit held a false positive that its last commit rewrote: the original history stays refused. Returns the
    /// flagged commit and the head.
    fn repaired(&self) -> (String, String) {
        let card = commit(
            &self.work,
            &[("docs/lifecycle/GOAL.md", Some(&false_positive_text()))],
            "card",
        );
        let head = self.turn(&[("docs/lifecycle/GOAL.md", Some("# Goal\n"))]);
        (card, head)
    }
}

/// `bundle` fetched into the fresh bare repository `<root>/<name>`.
fn bare_of(root: &Path, name: &str, bundle: &[u8]) -> PathBuf {
    let f = root.join(format!("{name}.bundle"));
    std::fs::write(&f, bundle).unwrap();
    let dir = root.join(name);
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

#[tokio::test]
async fn i1223_a_flattened_validation_scans_the_export_alone_and_not_the_original_commits() {
    let w = world();
    let (_, head) = w.repaired();
    let staged = w.v.blobs.get(&verified_bundle_key(RUN)).unwrap();
    let out =
        w.v.validate(&w.req(&head, DeliveryTarget::PullRequest))
            .await
            .unwrap();
    assert!(out.pass, "{:?}", out.violations);
    let flat = out.export.as_ref().unwrap().head_sha.clone();
    assert_eq!(
        w.ranges(),
        [format!("{}..{flat}", w.base)],
        "one scan, of the export's own commit; the original range is not scanned"
    );
    w.restage(&staged);
    // A zip on a base: one scan, of the scratch commit of the final tree on the base, never of the run's own commits.
    let out =
        w.v.validate(&w.req(&head, DeliveryTarget::Zip))
            .await
            .unwrap();
    assert!(out.pass, "{:?}", out.violations);
    let ranges = w.ranges();
    assert_eq!(ranges.len(), 1, "{ranges:?}");
    assert!(
        ranges[0].starts_with(&format!("{}..", w.base)),
        "{ranges:?}"
    );
    assert!(!ranges[0].ends_with(&head), "{ranges:?}");
}

/// Finding 16: the export's own scan fails (the scan of the original range is not made, so the first scan is the export's). The
/// validation is an error, which the machine retries, and nothing is published: neither the export nor its record.
#[tokio::test]
async fn i1223_a_failure_of_the_flattened_exports_own_scan_is_an_error_and_publishes_nothing() {
    let w = world();
    let (_, head) = w.repaired();
    let before = w.v.blobs.get(&verified_bundle_key(RUN)).unwrap();
    for target in [DeliveryTarget::PullRequest, DeliveryTarget::Zip] {
        let v = validator(&w.root, Some(head.clone()));
        v.blobs.insert(&verified_bundle_key(RUN), before.clone());
        let got = v.validate(&w.req(&head, target)).await;
        assert!(
            matches!(got, Err(DeliveryError::Unavailable(_))),
            "{target:?}: {got:?}"
        );
        let ranges = v.scanner.ranges.lock().unwrap().clone();
        assert_eq!(
            ranges.len(),
            1,
            "{target:?}: the export's scan is the only one: {ranges:?}"
        );
        assert!(!ranges[0].ends_with(&head), "{target:?}: {ranges:?}");
        assert_eq!(
            v.blobs.get(&verified_bundle_key(RUN)).unwrap(),
            before,
            "{target:?}"
        );
        assert!(
            v.blobs.get(&delivery::export::export_key(RUN)).is_none(),
            "{target:?}: no delivery record"
        );
    }
}

/// Finding 15: a refused flattened export names the place by the run's own head. The export commit (a pull request) and the scratch
/// commit (a zip) exist only in the validator's scratch repository; the repair session's repository is restored from the head.
#[tokio::test]
async fn i1223_a_refused_flattened_export_names_the_runs_own_head_in_its_findings() {
    let w = world();
    let key = planted_key();
    let head = w.turn(&[("src/other.py", Some(&format!("ID = '{key}'\n")))]);
    for target in [DeliveryTarget::PullRequest, DeliveryTarget::Zip] {
        let out = w.v.validate(&w.req(&head, target)).await.unwrap();
        assert!(!out.pass, "{target:?}");
        assert!(out.export.is_none(), "{target:?}");
        let commits: Vec<_> = out
            .secret_findings
            .iter()
            .map(|f| f.commit.as_str())
            .collect();
        assert_eq!(
            commits,
            [head.as_str()],
            "{target:?}: {:?}",
            out.secret_findings
        );
        assert!(
            git_ok(
                &w.work,
                &["cat-file", "-e", &format!("{head}:src/other.py")]
            ),
            "the run's repository holds the named place"
        );
        let secret: Vec<_> = out
            .violations
            .iter()
            .filter(|v| v.rule == delivery::validator::Rule::Secret)
            .collect();
        assert_eq!(secret.len(), 1, "{target:?}: {:?}", out.violations);
        assert!(
            secret[0]
                .detail
                .contains(&format!("in commit {}", &head[..12])),
            "{target:?}: {}",
            secret[0].detail
        );
        assert!(!serde_json::to_string(&out).unwrap().contains(&key));
    }
}

/// Findings 14 and 16: the export record names the base each export was judged from (`judgedBaseSha`), also for a zip, whose bundle
/// holds one root commit and whose `baseSha` stays empty. Neither export holds a commit or a blob of the original history.
#[tokio::test]
async fn i1223_the_export_record_names_the_judged_base_and_no_blob_of_the_original_commits_leaves()
{
    let w = world();
    let (card, head) = w.repaired();
    let flagged = git(
        &w.work,
        &["rev-parse", &format!("{card}:docs/lifecycle/GOAL.md")],
    );
    let staged = w.v.blobs.get(&verified_bundle_key(RUN)).unwrap();
    for (target, name) in [
        (DeliveryTarget::PullRequest, "pr"),
        (DeliveryTarget::Zip, "zip"),
    ] {
        w.restage(&staged);
        let out = w.v.validate(&w.req(&head, target)).await.unwrap();
        assert!(out.pass, "{target:?}: {:?}", out.violations);
        let wire = serde_json::to_value(&out).unwrap();
        let export = &wire["export"];
        assert_eq!(
            export["judgedBaseSha"],
            w.base.as_str(),
            "{target:?}: {wire}"
        );
        match target {
            DeliveryTarget::PullRequest => assert_eq!(export["baseSha"], w.base.as_str()),
            DeliveryTarget::Zip => assert!(export["baseSha"].is_null(), "{wire}"),
        }
        let stored: serde_json::Value =
            serde_json::from_slice(&w.v.blobs.get(&delivery::export::export_key(RUN)).unwrap())
                .unwrap();
        assert_eq!(&stored, export, "{target:?}: the stored delivery record");
        let repo = w.stored(name);
        for object in [card.as_str(), head.as_str(), flagged.as_str()] {
            assert!(
                !git_ok(&repo, &["cat-file", "-e", object]),
                "{target:?}: {object} of the original history does not leave"
            );
        }
    }
}

/// Finding 15: the warning of the design record for a run whose history keeps an upstream merge. The export is one commit of the final
/// tree, so the ancestry of the merge does not leave with it: the record counts the merge commits and the export's message says so.
#[tokio::test]
async fn i1223_a_flattened_export_of_a_run_that_merged_a_branch_warns_that_the_merge_ancestry_is_left_out()
 {
    let w = world();
    git(&w.work, &["checkout", "-q", "-b", "upstream"]);
    commit(
        &w.work,
        &[("src/up.py", Some("UP = 1\n"))],
        "upstream change",
    );
    git(&w.work, &["checkout", "-q", "main"]);
    commit(
        &w.work,
        &[("docs/lifecycle/GOAL.md", Some(&false_positive_text()))],
        "card",
    );
    git(
        &w.work,
        &["merge", "-q", "--no-ff", "-m", "merge upstream", "upstream"],
    );
    let head = w.turn(&[("docs/lifecycle/GOAL.md", Some("# Goal\n"))]);
    let out =
        w.v.validate(&w.req(&head, DeliveryTarget::PullRequest))
            .await
            .unwrap();
    assert!(out.pass, "{:?}", out.violations);
    let wire = serde_json::to_value(&out).unwrap();
    assert_eq!(wire["export"]["merges"], 1, "{wire}");
    let flat = wire["export"]["headSha"].as_str().unwrap().to_string();
    let message = git(&w.stored("merged"), &["log", "-1", "--format=%B", &flat]);
    assert!(message.contains("1 merge commit"), "{message}");
    assert!(message.contains("ancestry"), "{message}");
    // A run without a merge says nothing of merges.
    let w = world();
    let (_, head) = w.repaired();
    let out =
        w.v.validate(&w.req(&head, DeliveryTarget::PullRequest))
            .await
            .unwrap();
    let wire = serde_json::to_value(&out).unwrap();
    assert!(wire["export"].get("merges").is_none(), "{wire}");
    let flat = wire["export"]["headSha"].as_str().unwrap().to_string();
    let message = git(&w.stored("plain"), &["log", "-1", "--format=%B", &flat]);
    assert!(!message.contains("merge"), "{message}");
}

fn evidence(source: HeadSource) -> DirectEvidence {
    DirectEvidence {
        refused_storage_writes: 0,
        message_before_review: None,
        copies: None,
        backend_version: None,
        outcome: DirectOutcome::ReportedDone,
        label: "Cline reported done".into(),
        detail: None,
        stop_reason: Some("end_turn".into()),
        cline_message: Some("Removed the flagged line.".into()),
        model_id: "us.anthropic.claude-sonnet-5-5".into(),
        engine_version: None,
        rules: vec![],
        usage: None,
        wall_s: None,
        head_source: source,
        final_model_id: None,
        model_switches: 0,
        test_report: None,
        review: None,
        flow: None,
        engine: None,
        delivery_note: None,
        placed_attachments: Vec::new(),
    }
}

/// A packager whose bucket holds the verified bundle the validator published.
fn packager(w: &World, name: &str) -> Packager<MemBlobs, FakeArtifacts> {
    let p = Packager {
        blobs: MemBlobs::default(),
        artifacts: FakeArtifacts::default(),
        git: Git::new("git", w.root.join("home")),
        bucket: BUCKET.into(),
        work_root: w.root.join(name),
        gitleaks_bin: common_gitleaks_bin(),
    };
    p.blobs.insert(
        &verified_bundle_key(RUN),
        w.v.blobs.get(&verified_bundle_key(RUN)).unwrap(),
    );
    p
}

/// The package request of the plan: the run's own head, the staged base, and for a zip the judged base.
fn package_req(
    w: &World,
    head: &str,
    target: DeliveryTarget,
    source: HeadSource,
) -> PackageRequest {
    PackageRequest {
        with_report: false,
        run_id: RUN.into(),
        repo: FIXTURE.into(),
        base_sha: Some(w.base.clone()),
        judged_base_sha: matches!(target, DeliveryTarget::Zip).then(|| w.base.clone()),
        head_sha: head.into(),
        objective: "Add pct(a, b)".into(),
        target,
        pr_url: None,
        direct: evidence(source),
        workflow_files: false,
    }
}

/// The entries of the zip the packager stored for `flat`, by their path under the top folder.
fn zip_entries(p: &Packager<MemBlobs, FakeArtifacts>, flat: &str) -> BTreeMap<String, Vec<u8>> {
    let zip = p
        .blobs
        .get(&s3::deliverable_key(RUN, FIXTURE, &flat[..7]))
        .expect("the zip is stored");
    let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    let mut out = BTreeMap::new();
    for i in 0..a.len() {
        let mut f = a.by_index(i).unwrap();
        let name = f.name().unwrap().to_string();
        let rel = name
            .split_once('/')
            .map_or(name.clone(), |(_, r)| r.to_string());
        let mut body = Vec::new();
        f.read_to_end(&mut body).unwrap();
        out.insert(rel, body);
    }
    out
}

fn reads_of_the_bundle(blobs: &MemBlobs) -> usize {
    let key = verified_bundle_key(RUN);
    blobs
        .reads
        .lock()
        .unwrap()
        .iter()
        .filter(|k| **k == key)
        .count()
}

/// Finding 11: repo-gateway `push-pr` and the packager read the verified bundle once each: the read that finds the export is the
/// bundle they deliver.
#[tokio::test]
async fn i1223_push_pr_and_the_packager_each_download_the_verified_bundle_once() {
    use delivery::gateway::{Gateway, PushPrRequest};
    let w = world();
    let remotes = w.root.join("codecommit");
    std::fs::create_dir_all(&remotes).unwrap();
    publish(&w.work, &remotes, FIXTURE);
    let (_, head) = w.repaired();
    let out =
        w.v.validate(&w.req(&head, DeliveryTarget::PullRequest))
            .await
            .unwrap();
    assert!(out.pass, "{:?}", out.violations);
    let flat = out.export.as_ref().unwrap().head_sha.clone();
    let gw = Gateway {
        codecommit: FakeCodeCommit::new(&remotes),
        allowlist: FakeAllowlist::with(&[&format!("cc:{FIXTURE}")]),
        blobs: MemBlobs::default(),
        remotes: LocalRemotes::new(&remotes),
        git: Git::new("git", w.root.join("home")),
        stage: "live".into(),
        owner: "team-a".into(),
        bucket: BUCKET.into(),
        work_root: w.root.join("gw"),
        gitleaks_bin: common_gitleaks_bin(),
        clock: || 1_790_337_600,
        repo_names: Default::default(),
        throttle: Default::default(),
    };
    gw.blobs.insert(
        &verified_bundle_key(RUN),
        w.v.blobs.get(&verified_bundle_key(RUN)).unwrap(),
    );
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
    assert_eq!(pr.head_sha, flat);
    assert_eq!(
        reads_of_the_bundle(&gw.blobs),
        1,
        "push-pr: {:?}",
        gw.blobs.reads.lock().unwrap()
    );
    let p = packager(&w, "pk");
    p.package(&package_req(
        &w,
        &head,
        DeliveryTarget::PullRequest,
        HeadSource::Final,
    ))
    .await
    .unwrap();
    let zip = zip_entries(&p, &flat);
    assert!(zip.contains_key("repo.bundle"));
    // Issue 762: the description quotes the report of the zip, made from the export's parent.
    let risk: serde_json::Value = serde_json::from_slice(&zip["evidence/risk.json"]).unwrap();
    assert_eq!(risk["base"]["sha"], w.base.as_str(), "{risk}");
    assert_eq!(
        gw.codecommit.prs.lock().unwrap()[0].0.description,
        format!(
            "d\n\nRisk report (advisory): {}, total {}. `RISK.md` in the zip holds the rest.",
            risk["disposition"].as_str().unwrap(),
            risk["total"]
        )
    );
    assert_eq!(
        reads_of_the_bundle(&p.blobs),
        1,
        "packager: {:?}",
        p.blobs.reads.lock().unwrap()
    );
}

/// Findings 14 and 16: the zip of a root-commit export (a zip-only run on a base). It is built; its EVIDENCE.md says that the history
/// was flattened and that `repo.bundle` does not hold the base it names; the sentence on the workflow file the run added stays although
/// the base is not in the bundle; and its `repo.bundle` holds the one export commit, without a commit or blob of the original history.
#[tokio::test]
async fn i1223_the_zip_of_a_root_commit_export_says_it_was_flattened_and_that_repo_bundle_lacks_the_base()
 {
    let w = world();
    commit(
        &w.work,
        &[(".github/workflows/ci.yml", Some("on: push\njobs: {}\n"))],
        "ci",
    );
    let (card, head) = w.repaired();
    let flagged = git(
        &w.work,
        &["rev-parse", &format!("{card}:docs/lifecycle/GOAL.md")],
    );
    let out =
        w.v.validate(&w.req(&head, DeliveryTarget::Zip))
            .await
            .unwrap();
    assert!(out.pass, "{:?}", out.violations);
    let flat = out.export.as_ref().unwrap().head_sha.clone();
    let p = packager(&w, "pk-zip");
    p.package(&package_req(
        &w,
        &head,
        DeliveryTarget::Zip,
        HeadSource::Final,
    ))
    .await
    .unwrap();
    let entries = zip_entries(&p, &flat);
    let md = String::from_utf8(entries["EVIDENCE.md"].clone()).unwrap();
    assert!(md.contains("## Flattened history"), "{md}");
    assert!(md.contains(&format!("final tree of `{head}`")), "{md}");
    assert!(md.contains("one root commit"), "{md}");
    assert!(
        md.contains(&format!("Base `{}` is not in `repo.bundle`", w.base)),
        "{md}"
    );
    assert!(
        md.contains("The zip holds a workflow file (.github/workflows/ci.yml)"),
        "the sentence on the workflow file stays without the base: {md}"
    );
    let repo = bare_of(&w.root, "zip-bundle", &entries["repo.bundle"]);
    assert_eq!(git(&repo, &["rev-list", "--all"]), flat, "one commit");
    for object in [
        card.as_str(),
        head.as_str(),
        flagged.as_str(),
        w.base.as_str(),
    ] {
        assert!(!git_ok(&repo, &["cat-file", "-e", object]), "{object}");
    }
}

/// Review of issue 1223 (should-fix 1): a zip-only follow-up of a run that ended blocked for secret findings is judged from the base
/// the earlier run started from (`judged_base`), while its staged base (`baseSha`) is its own start, the earlier run's head. The zip of
/// its root-commit export names the judged base as the commit the export was judged from, never the staged one.
#[tokio::test]
async fn i1223_the_zip_of_a_follow_up_export_names_the_judged_base_not_the_staged_one() {
    let w = world();
    let staged = commit(
        &w.work,
        &[("src/earlier.py", Some("X = 1\n"))],
        "the earlier run's head",
    );
    let (_, head) = w.repaired();
    let out =
        w.v.validate(&w.req(&head, DeliveryTarget::Zip))
            .await
            .unwrap();
    assert!(out.pass, "{:?}", out.violations);
    let flat = out.export.as_ref().unwrap().head_sha.clone();
    let p = packager(&w, "pk-follow-up");
    let mut req = package_req(&w, &head, DeliveryTarget::Zip, HeadSource::Final);
    req.base_sha = Some(staged.clone());
    req.judged_base_sha = Some(w.base.clone());
    p.package(&req).await.unwrap();
    let md = String::from_utf8(zip_entries(&p, &flat)["EVIDENCE.md"].clone()).unwrap();
    assert!(md.contains("## Flattened history"), "{md}");
    assert!(
        md.contains(&format!(
            "The export was judged from `{}`, which is not in `repo.bundle`.",
            w.base
        )),
        "the judged base is named as the one the export was judged from: {md}"
    );
    assert!(
        md.contains(&format!(
            "Base `{staged}` names the commit the run started from, which was not the base of that judgement, and is not in `repo.bundle`."
        )),
        "the Base row is named as where the run started: {md}"
    );
    assert!(
        !md.contains(&format!(
            "Base `{staged}` is not in `repo.bundle`: it names the commit the export was judged from"
        )),
        "the staged base is not named as the judged one: {md}"
    );
}

/// Review of issue 1223 (should-fix 1): an export judged from the empty tree (a chain of follow-ups whose base could not be read, or a
/// run without a base) says so in EVIDENCE.md and names no commit as the one the export was judged from, although the run has a Base.
#[tokio::test]
async fn i1223_the_zip_of_an_export_judged_from_the_empty_tree_says_so() {
    let w = world();
    let (_, head) = w.repaired();
    let mut v = w.req(&head, DeliveryTarget::Zip);
    v.base_sha = None;
    let out = w.v.validate(&v).await.unwrap();
    assert!(out.pass, "{:?}", out.violations);
    let flat = out.export.as_ref().unwrap().head_sha.clone();
    let p = packager(&w, "pk-empty-tree");
    let mut req = package_req(&w, &head, DeliveryTarget::Zip, HeadSource::Final);
    req.judged_base_sha = None;
    p.package(&req).await.unwrap();
    let md = String::from_utf8(zip_entries(&p, &flat)["EVIDENCE.md"].clone()).unwrap();
    assert!(md.contains("## Flattened history"), "{md}");
    assert!(
        md.contains("judged from the empty tree"),
        "the section says the export was judged from the empty tree: {md}"
    );
    assert!(
        !md.contains("the commit the export was judged from"),
        "no base is named as the judged one: {md}"
    );
    assert!(!md.contains("The export was judged from `"), "{md}");
    assert!(
        md.contains(&format!(
            "Base `{}` names the commit the run started from, which was not the base of that judgement, and is not in `repo.bundle`.",
            w.base
        )),
        "the Base row is named as where the run started: {md}"
    );
}

/// Finding 14: a pull-request export delivered from a saved copy of the work tree. The export is one commit of the harness on the base;
/// the engine's commits are not in the bundle, so the section on the copy neither calls the export the engine's last commit nor says
/// that the engine made no commit: the comparison is unknown. EVIDENCE.md says that `repo.bundle` holds the base.
#[tokio::test]
async fn i1223_the_copy_section_of_a_flattened_export_makes_no_claim_about_the_engines_commits() {
    let w = world();
    commit(
        &w.work,
        &[("docs/lifecycle/GOAL.md", Some(&false_positive_text()))],
        "card",
    );
    commit(
        &w.work,
        &[("docs/lifecycle/GOAL.md", Some("# Goal\n\nhalf"))],
        "harness: snapshot 3",
    );
    let head = w.publish_head();
    let out =
        w.v.validate(&w.req(&head, DeliveryTarget::PullRequest))
            .await
            .unwrap();
    assert!(out.pass, "{:?}", out.violations);
    let flat = out.export.as_ref().unwrap().head_sha.clone();
    let p = packager(&w, "pk-copy");
    let packaged = p
        .package_all(&package_req(
            &w,
            &head,
            DeliveryTarget::PullRequest,
            HeadSource::Snapshot,
        ))
        .await
        .unwrap();
    let copy = packaged.copy_differs.expect("a copy is described");
    assert_eq!(copy.state, "unknown", "{copy:?}");
    let md = String::from_utf8(zip_entries(&p, &flat)["EVIDENCE.md"].clone()).unwrap();
    assert!(!md.contains("made no commit"), "{md}");
    assert!(!md.contains("It equals"), "{md}");
    assert!(md.contains("## Flattened history"), "{md}");
    assert!(
        md.contains(&format!(
            "whose only parent is Base `{}`, which `repo.bundle` holds",
            w.base
        )),
        "{md}"
    );
}
