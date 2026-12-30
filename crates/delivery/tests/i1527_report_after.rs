//! Issue 1527: a run is delivered before its clean-checkout test report. The packager makes the second pair of zips under its own keys and ids and
//! leaves the first pair as it is; the first zip says that the report was not there yet and gives no result; the gateway posts the report as one
//! comment. Both scan the report's text before it leaves.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

use crate::common::*;
use delivery::error::DeliveryError;
use delivery::gateway::{Gateway, GatewayRequest};
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager};
use harness_protocol::direct::{TestReport, TestReportStatus, report_not_ready_reason};
use harness_protocol::store::{ArtifactItem, ArtifactKind, s3};
use serde_json::{Value, json};
use std::io::{Cursor, Read};
use std::path::PathBuf;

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
    let (work, shas) = work_repo(&root, "work", &[&[("src/calc.py", "a = 1\n")]]);
    publish(&work, &remotes, FIXTURE);
    commit(&work, &[("src/calc.py", Some("a = 2\n"))], "agent turn");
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

type Gw = Gateway<FakeCodeCommit, FakeAllowlist, MemBlobs, LocalRemotes>;

impl World {
    fn packager(&self) -> Packager<MemBlobs, FakeArtifacts> {
        let p = Packager {
            blobs: MemBlobs::default(),
            artifacts: FakeArtifacts::default(),
            git: Git::new("git", self.root.join("home")),
            bucket: BUCKET.into(),
            work_root: self.root.join("pk"),
            gitleaks_bin: common_gitleaks_bin(),
        };
        let key = s3::verified_bundle_key(RUN);
        p.blobs.insert(&key, self.bundle.clone());
        p
    }

    fn gateway(&self) -> Gw {
        let gw = Gateway {
            codecommit: FakeCodeCommit::new(&self.remotes),
            allowlist: FakeAllowlist::with(&[&format!("cc:{FIXTURE}")]),
            blobs: MemBlobs::default(),
            remotes: LocalRemotes::new(&self.remotes),
            git: Git::new("git", self.root.join("home")),
            stage: "live".into(),
            owner: "team-a".into(),
            bucket: BUCKET.into(),
            work_root: self.root.join("gw"),
            gitleaks_bin: common_gitleaks_bin(),
            clock: || 1_790_337_600,
            repo_names: Default::default(),
            throttle: Default::default(),
        };
        let key = s3::verified_bundle_key(RUN);
        gw.blobs.insert(&key, self.bundle.clone());
        gw
    }

    /// Stores `report` as the run's checked copy and packages the head with it.
    async fn package(
        &self,
        p: &Packager<MemBlobs, FakeArtifacts>,
        report: &TestReport,
        with_report: bool,
    ) {
        let key = harness_protocol::direct::s3::evidence_test_report_key(RUN);
        p.blobs.insert(&key, serde_json::to_vec(report).unwrap());
        let mut request = json!({
            "runId": RUN, "repo": FIXTURE, "baseSha": self.base, "headSha": self.head, "objective": "o",
            "direct": {"outcome": "reported_done", "label": "Cline reported done", "modelId": "m", "rules": [], "headSource": "final",
                       "testReport": report.summary()},
        });
        if with_report {
            request["withReport"] = json!(true);
        }
        let request: PackageRequest = serde_json::from_value(request).unwrap();
        p.package(&request).await.unwrap();
    }

    /// The report as it was not there yet.
    fn not_ready(&self) -> TestReport {
        let why = report_not_ready_reason(RUN);
        TestReport::without_steps(RUN, &self.head, TestReportStatus::NotRun, Some(why))
    }

    /// A report of one command that passed, whose output holds `output`.
    fn made(&self, output: &str) -> TestReport {
        serde_json::from_value(json!({
            "schemaVersion": 1, "runId": RUN, "headSha": self.head, "status": "ran", "durationMs": 900,
            "steps": [{"role": "test", "source": "test_command_file", "command": "python3 -m pytest -q", "exitCode": 0, "timedOut": false,
                       "durationMs": 900, "counts": {"passed": 12, "failed": 0, "skipped": 0}, "countsFrom": "pytest",
                       "outputTail": output, "outputTruncated": false}]
        }))
        .unwrap()
    }

    /// Opens the run's pull request; its id and the pushed head.
    async fn opened(&self, gw: &Gw) -> (String, String) {
        let push = json!({"operation": "push-pr", "runId": RUN, "target": format!("cc:{FIXTURE}"), "headSha": self.head,
                          "title": "Deliver", "description": "d", "comments": []});
        let out = handle(gw, push).await.unwrap();
        let of = |k: &str| out[k].as_str().unwrap().to_string();
        (of("pullRequestId"), of("headSha"))
    }
}

async fn handle(gw: &Gw, request: Value) -> Result<Value, DeliveryError> {
    let request: GatewayRequest = serde_json::from_value(request)
        .map_err(|e| DeliveryError::invalid(format!("the request: {e}")))?;
    gw.handle(request).await
}

fn post_report(id: &str, head: &str, comment: &str) -> Value {
    json!({"operation": "post-report", "runId": RUN, "target": format!("cc:{FIXTURE}"), "pullRequestId": id, "headSha": head,
           "comment": comment})
}

fn entry(zip: &[u8], path: &str) -> String {
    let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    for i in 0..a.len() {
        let mut f = a.by_index(i).unwrap();
        let name = f.name().unwrap().to_string();
        if name.split_once('/').is_some_and(|(_, r)| r == path) {
            let mut text = String::new();
            f.read_to_string(&mut text).unwrap();
            return text;
        }
    }
    panic!("no {path} in the zip");
}

/// The newest artifact of `kind` as `ham pull` chooses it: the greatest id.
fn newest(items: &[ArtifactItem], kind: ArtifactKind) -> ArtifactItem {
    let of_kind = items.iter().filter(|a| a.kind == kind);
    of_kind
        .max_by_key(|a| a.artifact_id.clone())
        .unwrap()
        .clone()
}

/// A credential shape, built at run time: no key-shaped literal is committed.
fn planted_key() -> String {
    format!("{}{}", "AKIA", "Q3VZ7WJ2XK5M4NPL")
}

#[tokio::test]
async fn i1527_the_second_package_leaves_the_first_pair_as_it_is_and_is_the_newest_of_both_kinds() {
    let w = world();
    let p = w.packager();
    w.package(&p, &w.not_ready(), false).await;
    let first = p.artifacts.items.lock().unwrap().clone();
    let bodies = |items: &[ArtifactItem]| -> Vec<Vec<u8>> {
        let key = |i: &ArtifactItem| i.s3_uri.split_once("/runs/").unwrap().1.to_string();
        let body = |i: &ArtifactItem| p.blobs.get(&format!("runs/{}", key(i))).unwrap();
        items.iter().map(body).collect()
    };
    let before = bodies(&first);
    // The state asks again after a lost answer: the same two files again.
    for _ in 0..2 {
        w.package(&p, &w.made("12 passed"), true).await;
    }
    let all = p.artifacts.items.lock().unwrap().clone();
    assert_eq!(all.len(), 4, "{all:?}");
    assert_eq!(all[..2], first[..]);
    assert_eq!(bodies(&first), before);
    let name = format!("{FIXTURE}-{RUN}-{}", &w.head[..7]);
    for (kind, id, file) in [
        (
            ArtifactKind::Zip,
            "zip-report-",
            format!("{name}-with-report.zip"),
        ),
        (
            ArtifactKind::Evidence,
            "evidence-report-",
            format!("{name}-with-report-evidence.zip"),
        ),
    ] {
        let a = newest(&all, kind);
        assert!(a.artifact_id.starts_with(id), "{}", a.artifact_id);
        assert!(a.s3_uri.ends_with(&format!("/{file}")), "{}", a.s3_uri);
    }
}

#[tokio::test]
async fn i1527_the_first_zip_gives_no_result_and_the_second_one_does() {
    let w = world();
    let p = w.packager();
    w.package(&p, &w.not_ready(), false).await;
    w.package(&p, &w.made("12 passed"), true).await;
    let zip = |suffix: &str| {
        let key = format!(
            "runs/{RUN}/deliverable/{FIXTURE}-{RUN}-{}{suffix}",
            &w.head[..7]
        );
        p.blobs.get(&key).unwrap()
    };
    let md = entry(&zip(".zip"), "EVIDENCE.md");
    assert!(
        md.contains("The clean-checkout test report is not in this zip: "),
        "{md}"
    );
    assert!(
        md.contains("The clean-checkout test report had not been added when this zip was made."),
        "{md}"
    );
    // Both would be read as a word about the tests, and a report that runs meanwhile makes both untrue.
    assert!(
        !md.contains("It ran no test") && !md.contains("no command ran"),
        "{md}"
    );
    assert!(!md.contains("repository tests pass"), "{md}");
    let risk: Value = serde_json::from_str(&entry(&zip(".zip"), "evidence/risk.json")).unwrap();
    assert_eq!(
        risk["verification"]["testReportRead"],
        json!(false),
        "{risk}"
    );

    let md = entry(&zip("-with-report.zip"), "EVIDENCE.md");
    assert!(
        md.contains("repository tests pass in a clean checkout: 12 of 12."),
        "{md}"
    );
    let md = entry(&zip("-with-report-evidence.zip"), "EVIDENCE.md");
    assert!(
        md.contains("-with-report.zip`"),
        "it names the zip beside it: {md}"
    );
}

#[tokio::test]
async fn i1527_a_secret_in_a_tests_output_leaves_neither_with_the_second_zip_nor_with_the_comment()
{
    let w = world();
    let p = w.packager();
    let leak = format!("KEY_ID = '{}'", planted_key());
    w.package(&p, &w.made(&leak), true).await;
    let zip = newest(&p.artifacts.items.lock().unwrap(), ArtifactKind::Zip);
    let body = p
        .blobs
        .get(zip.s3_uri.split_once(&format!("{BUCKET}/")).unwrap().1)
        .unwrap();
    let report = entry(&body, "evidence/test-report.json");
    assert!(!report.contains(&planted_key()), "{report}");

    let gw = w.gateway();
    let (id, head) = w.opened(&gw).await;
    let said = handle(&gw, post_report(&id, &head, &leak)).await.unwrap();
    assert_eq!(said["posted"], json!(true));
    let comments = gw.codecommit.comments.lock().unwrap().clone();
    let last = &comments.last().unwrap().content;
    assert!(
        !last.contains(&planted_key()) && last.contains("aws-access-token"),
        "{last}"
    );
}

#[tokio::test]
async fn i1527_the_report_is_one_comment_however_often_it_is_asked_for() {
    let w = world();
    let gw = w.gateway();
    let (id, head) = w.opened(&gw).await;
    let posted = |gw: &Gw| -> Vec<String> {
        let c = gw.codecommit.comments.lock().unwrap();
        let token = format!("hamh-pr-{RUN}-report");
        let of_report = c.iter().filter(|c| c.client_request_token == token);
        of_report.map(|c| c.content.clone()).collect()
    };
    let ask = post_report(&id, &head, "Clean-checkout test report: s");
    for _ in 0..2 {
        handle(&gw, ask.clone()).await.unwrap();
    }
    // The answer was lost and the destination moved before the state asked again: the token was used, so the comment is there.
    let other = commit(&w.root.join("work"), &[("x", Some("x"))], "more");
    git(
        &w.root.join("work"),
        &[
            "push",
            "-q",
            w.remotes.join(format!("{FIXTURE}.git")).to_str().unwrap(),
            &format!("{other}:refs/heads/other"),
        ],
    );
    gw.codecommit
        .edit_pull_request(&id, |pr| pr.destination_commit = other.clone());
    assert_eq!(handle(&gw, ask).await.unwrap()["posted"], json!(true));
    assert_eq!(posted(&gw), ["Clean-checkout test report: s"]);
}

/// CodeCommit reports a merged pull request with the source commit as its destination, and refuses a comment on a pair of equal commits.
fn merge(gw: &Gw, id: &str) {
    gw.codecommit
        .edit_pull_request(id, |pr| pr.destination_commit = pr.source_commit.clone());
}

fn contents(gw: &Gw) -> Vec<String> {
    let c = gw.codecommit.comments.lock().unwrap();
    c.iter().map(|c| c.content.clone()).collect()
}

#[tokio::test]
async fn i1527_a_merged_pull_request_gets_the_comment_against_the_merge_base() {
    let w = world();
    let gw = w.gateway();
    let (id, head) = w.opened(&gw).await;
    merge(&gw, &id);
    handle(&gw, post_report(&id, &head, "r")).await.unwrap();
    let c = gw.codecommit.comments.lock().unwrap();
    let last = c.last().unwrap();
    assert_eq!(
        (last.content.as_str(), &last.before_commit_id),
        ("r", &w.base)
    );
}

#[tokio::test]
async fn i1527_a_merge_between_two_tries_leaves_one_comment() {
    let w = world();
    let gw = w.gateway();
    let (id, head) = w.opened(&gw).await;
    let before = contents(&gw);
    // The destination has moved on from the merge base, so the two tries name different commits.
    let work = w.root.join("work");
    let other = commit(&work, &[("x", Some("x"))], "more");
    let remote = w.remotes.join(format!("{FIXTURE}.git"));
    let to = format!("{other}:refs/heads/other");
    git(&work, &["push", "-q", remote.to_str().unwrap(), &to]);
    gw.codecommit
        .edit_pull_request(&id, |pr| pr.destination_commit = other.clone());
    // The first try posts and its answer is lost; the pull request is merged; the state asks again.
    let ask = post_report(&id, &head, "r");
    handle(&gw, ask.clone()).await.unwrap();
    merge(&gw, &id);
    assert_eq!(handle(&gw, ask).await.unwrap()["posted"], json!(true));
    assert_eq!(contents(&gw)[before.len()..], ["r"]);
}

#[tokio::test]
async fn i1527_a_comment_on_a_branch_that_moved_names_the_commit_and_only_the_runs_pull_request_gets_one()
 {
    let w = world();
    let gw = w.gateway();
    let (id, head) = w.opened(&gw).await;
    // The person pushed to the branch while the report ran.
    let work = w.root.join("work");
    let more = commit(&work, &[("y", Some("y"))], "by hand");
    let remote = w.remotes.join(format!("{FIXTURE}.git"));
    git(
        &work,
        &[
            "push",
            "-q",
            remote.to_str().unwrap(),
            &format!("{more}:refs/heads/tmp"),
        ],
    );
    gw.codecommit
        .push_branch(FIXTURE, &format!("harness/{RUN}"), &more);
    handle(&gw, post_report(&id, &head, "r")).await.unwrap();
    let last = gw
        .codecommit
        .comments
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .content
        .clone();
    assert!(
        last.contains(&format!("The report is of commit {head}")),
        "{last}"
    );

    gw.codecommit
        .edit_pull_request(&id, |pr| pr.source_ref = "refs/heads/other".into());
    let e = handle(&gw, post_report(&id, &head, "r")).await.unwrap_err();
    assert!(
        matches!(&e, DeliveryError::Refused(m) if m.contains("is not the run's")),
        "{e:?}"
    );
}
