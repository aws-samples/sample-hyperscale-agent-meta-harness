//! Issue 1259: the end of a session commits what the work tree still holds (`harness: turn <n>`, agentd `workspace.rs`, `git add -A`), so
//! a file the engine left untracked and an edit it never committed reach the delivered head after the engine's last commit. The delivery
//! names what that commit took in:
//!
//! * EVIDENCE.md has a section `## What the end commit took in` after "What the harness did": how many new, changed and removed files,
//!   at most 20 paths and then how many more, and that a file a project keeps untracked on purpose belongs in `.gitignore`. It is written
//!   only when the zip's record says the end of the session made a commit (`summary.git.committedByHarness`) and names the delivered head
//!   (`summary.git.headSha`), and the delivered head is such a commit. Anything else leaves the file as the release before wrote it.
//! * The pull request description carries the same lines when the delivered head is a commit of the end of a session.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::checks::PR_DESCRIPTION_MAX_CHARS;
use delivery::end_commit::EndCommit;
use delivery::gateway::{Gateway, PushPrRequest};
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager};
use delivery::validator::DeliveryTarget;
use harness_protocol::direct::{
    DirectCopyFailure, DirectEvidence, DirectOutcome, DirectSnapshots, HeadSource,
    banned_claim_word,
};
use harness_protocol::store::s3;
use harness_protocol::store::s3::verified_bundle_key;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

const REPO: &str = "calc";
const HEADING: &str = "## What the end commit took in";
const GITIGNORE: &str = "A file a project keeps untracked on purpose belongs in `.gitignore`: the end commit stages the work tree with `git add -A`, which leaves ignored files out.";

const CALC: &str = "def add(a, b):\n    return a + b\n";
const CALC_PCT: &str =
    "def add(a, b):\n    return a + b\n\ndef pct(a, b):\n    return (b - a) / a * 100\n";
const CALC_LATE: &str =
    "def add(a, b):\n    return a + b\n\ndef pct(a, b):\n    return round((b - a) / a * 100, 2)\n";

/// The paragraph that opens the section, for the engine named `engine` and the commit `below` the end commit.
fn opening(engine: &str, below: &str, counts: &str) -> String {
    format!(
        "When {engine} stopped, the work tree held changes that {engine} had not committed. The harness committed them into the delivered head on top of `{}`: {counts}. These changes came after {engine}'s last commit:",
        &below[..7]
    )
}

fn evidence() -> DirectEvidence {
    DirectEvidence {
        refused_storage_writes: 0,
        message_before_review: None,
        copies: None,
        backend_version: None,
        outcome: DirectOutcome::ReportedDone,
        label: "Cline reported done".into(),
        detail: None,
        stop_reason: Some("end_turn".into()),
        cline_message: Some("Added pct(a, b) and committed it.".into()),
        model_id: "us.anthropic.claude-sonnet-5-5".into(),
        engine_version: Some("3.0.71".into()),
        rules: vec![],
        usage: None,
        wall_s: Some(190),
        head_source: HeadSource::Final,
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

/// What the end of a session leaves in the tree on top of the engine's last commit.
#[derive(Clone, Copy)]
enum Late {
    /// One new untracked file and one edit of a tracked file.
    Two,
    /// 25 new files, one edit and one removed file: more than the list holds.
    Many,
}

fn late_files(late: Late) -> Vec<(String, Option<String>)> {
    match late {
        Late::Two => vec![
            ("reports/score.txt".into(), Some("score 0.91\n".into())),
            ("src/calc.py".into(), Some(CALC_LATE.into())),
        ],
        Late::Many => {
            let mut v: Vec<(String, Option<String>)> = (0..25)
                .map(|i| {
                    (
                        format!("reports/r{i:02}.txt"),
                        Some(format!("report {i}\n")),
                    )
                })
                .collect();
            v.push(("src/calc.py".into(), Some(CALC_LATE.into())));
            v.push(("src/old.py".into(), None));
            v
        }
    }
}

/// A work repository: the person's base commit, the engine's commit, and (with `late`) the end commit `harness: turn 1` that took in
/// what the engine left. Returns (work, base, the engine's last commit, head).
fn history(root: &Path, late: Option<Late>) -> (PathBuf, String, String, String) {
    history_of(root, late.map(late_files))
}

/// [`history`] with the files of the end commit given as they are.
fn history_of(
    root: &Path,
    late: Option<Vec<(String, Option<String>)>>,
) -> (PathBuf, String, String, String) {
    let (work, shas) = work_repo(
        root,
        "work",
        &[&[
            ("src/calc.py", CALC),
            ("src/old.py", "def old():\n    return 0\n"),
            ("README.md", "# calc\n"),
        ]],
    );
    let engine = commit(&work, &[("src/calc.py", Some(CALC_PCT))], "Add pct(a, b)");
    let head = match late {
        Some(files) => {
            let refs: Vec<(&str, Option<&str>)> = files
                .iter()
                .map(|(p, b)| (p.as_str(), b.as_deref()))
                .collect();
            commit(&work, &refs, "harness: turn 1")
        }
        None => engine.clone(),
    };
    (work, shas[0].clone(), engine, head)
}

// ---- the packager ---------------------------------------------------------------------------------------------------------------------

struct World {
    _tmp: tempfile::TempDir,
    base: String,
    engine: String,
    head: String,
    p: Packager<MemBlobs, FakeArtifacts>,
}

fn world(late: Option<Late>) -> World {
    world_made(|root| history(root, late))
}

/// [`world`] for the history `make` writes under the root: (work, base, the commit below the end commit, head).
fn world_made(make: impl FnOnce(&Path) -> (PathBuf, String, String, String)) -> World {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (work, base, engine, head) = make(&root);
    let f = root.join("verified.bundle");
    verified_bundle(&work, RUN, &f);
    let p = Packager {
        blobs: MemBlobs::default(),
        artifacts: FakeArtifacts::default(),
        git: Git::new("git", &home),
        bucket: BUCKET.into(),
        work_root: root.join("scratch"),
        gitleaks_bin: common_gitleaks_bin(),
    };
    p.blobs
        .insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
    World {
        _tmp: tmp,
        base,
        engine,
        head,
        p,
    }
}

fn req(w: &World, d: DirectEvidence) -> PackageRequest {
    PackageRequest {
        with_report: false,
        run_id: RUN.into(),
        repo: REPO.into(),
        base_sha: Some(w.base.clone()),
        judged_base_sha: None,
        head_sha: w.head.clone(),
        objective: "Add pct(a, b)".into(),
        target: DeliveryTarget::PullRequest,
        workflow_files: false,
        pr_url: None,
        direct: d,
    }
}

/// `evidence/direct.json` as `plan-delivery` writes it, with `summary` as given.
fn record(summary: serde_json::Value) -> Vec<u8> {
    serde_json::to_vec_pretty(&serde_json::json!({
        "schemaVersion": 1, "runId": RUN, "outcome": "reported_done", "label": "Cline reported done", "detail": null,
        "headSource": "final", "plannedAt": "2026-12-09T19:00:00Z", "plannedAtMs": 1_796_842_800_000u64, "failure": null,
        "summary": summary,
        "slice": 1
    }))
    .unwrap()
}

/// The session's summary: whether its end made a commit, and the head it names.
fn summary(w: &World, committed: bool, head: &str) -> serde_json::Value {
    serde_json::json!({
        "clineMessage": "Added pct(a, b) and committed it.",
        "git": {"baseSha": w.base, "headSha": head, "committedByHarness": committed, "filesChanged": 2}
    })
}

/// The record of a session whose end made the delivered head.
fn end_record(w: &World) -> Option<Vec<u8>> {
    Some(record(summary(w, true, &w.head)))
}

fn read_md(zip: Vec<u8>) -> String {
    let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    for i in 0..a.len() {
        let mut f = a.by_index(i).unwrap();
        if f.name().unwrap().ends_with("/EVIDENCE.md") {
            let mut s = String::new();
            f.read_to_string(&mut s).unwrap();
            return s;
        }
    }
    panic!("the zip has no EVIDENCE.md");
}

/// EVIDENCE.md of the source zip and of the evidence zip the packager stored, with `stored` as the plan's record.
async fn both_md(w: &World, stored: Option<Vec<u8>>) -> (String, String) {
    both_md_of(w, evidence(), stored).await
}

/// [`both_md`] for the evidence `d`.
async fn both_md_of(w: &World, d: DirectEvidence, stored: Option<Vec<u8>>) -> (String, String) {
    if let Some(bytes) = stored {
        w.p.blobs
            .insert(&format!("runs/{RUN}/evidence/direct.json"), bytes);
    }
    w.p.package(&req(w, d)).await.unwrap();
    let sha7 = &w.head[..7];
    let zip =
        w.p.blobs
            .get(&s3::deliverable_key(RUN, REPO, sha7))
            .expect("the zip is stored");
    let ev =
        w.p.blobs
            .get(&s3::evidence_archive_key(RUN, REPO, sha7))
            .expect("the evidence zip is stored");
    (read_md(zip), read_md(ev))
}

/// The section of `md`: from its heading to the next heading or the end.
fn section(md: &str) -> &str {
    let start = md
        .find(&format!("\n{HEADING}\n"))
        .unwrap_or_else(|| panic!("no section {HEADING}: {md}"));
    let rest = &md[start + 1..];
    let end = rest[HEADING.len()..]
        .find("\n## ")
        .map_or(rest.len(), |i| i + HEADING.len() + 1);
    &rest[..end]
}

fn listed(s: &str) -> Vec<&str> {
    s.lines().filter(|l| l.starts_with("- ")).collect()
}

#[tokio::test]
async fn i1259_evidence_names_the_new_and_the_changed_file_the_end_commit_took_in() {
    let w = world(Some(Late::Two));
    let (src, ev) = both_md(&w, end_record(&w)).await;
    for md in [&src, &ev] {
        let s = section(md);
        assert!(
            s.contains(&opening(
                "Cline",
                &w.engine,
                "1 new file and 1 changed file"
            )),
            "{s}"
        );
        assert_eq!(
            listed(s),
            ["- reports/score.txt (new)", "- src/calc.py (changed)"],
            "{s}"
        );
        assert!(s.contains(GITIGNORE), "{s}");
        // After "What the harness did", whose sentence of issue 1112 stays as it was, and before the list of what the zip holds.
        let did = md.find("## What the harness did").unwrap();
        let at = md.find(HEADING).unwrap();
        let contents = md.find("## Contents").unwrap();
        assert!(did < at && at < contents, "{md}");
        assert!(
            md.contains("committed what Cline left in the tree, "),
            "{md}"
        );
    }
}

#[tokio::test]
async fn i1259_evidence_counts_every_file_and_names_the_rest_as_a_number() {
    let w = world(Some(Late::Many));
    let (src, _) = both_md(&w, end_record(&w)).await;
    let s = section(&src);
    assert!(
        s.contains(&opening(
            "Cline",
            &w.engine,
            "25 new files, 1 changed file and 1 removed file"
        )),
        "{s}"
    );
    let mut want: Vec<String> = (0..20)
        .map(|i| format!("- reports/r{i:02}.txt (new)"))
        .collect();
    want.push("- and 7 more".into());
    assert_eq!(listed(s), want, "{s}");
}

/// The paragraph on the copies a session could not save (issue 1129) belongs to "What the harness did": the section on the end commit
/// comes after it, and holds only its own lines.
#[tokio::test]
async fn i1259_the_section_follows_the_paragraph_on_copies_that_could_not_be_saved() {
    let w = world(Some(Late::Two));
    let mut d = evidence();
    d.copies = Some(DirectSnapshots {
        count: 3,
        last_at: Some("2026-12-09T18:59:00Z".into()),
        failures: 1,
        first_failed_at: Some("2026-12-09T18:40:00Z".into()),
        last_failed_at: Some("2026-12-09T18:40:00Z".into()),
        last_failure: Some(DirectCopyFailure::NoSpace),
    });
    let (src, _) = both_md_of(&w, d, end_record(&w)).await;
    let copies = src
        .find("In this session, 1 copy of the work could not be saved")
        .unwrap_or_else(|| panic!("{src}"));
    let did = src.find("## What the harness did").unwrap();
    let at = src
        .find(HEADING)
        .unwrap_or_else(|| panic!("no section {HEADING}: {src}"));
    assert!(did < copies && copies < at, "{src}");
    let s = section(&src);
    assert!(s.ends_with(&format!("{GITIGNORE}\n\n")), "{s}");
}

type Summary = fn(&World) -> serde_json::Value;

/// Without an end commit the record names, EVIDENCE.md is the file the release before wrote, byte for byte: each golden file is the
/// packager's output at the base of issue 1259 (`UPDATE_GOLDEN=1` rewrites them, which only a run at that base may do). The last part
/// holds the same world with a record that names the end commit, which gets the section.
#[tokio::test]
async fn i1259_without_an_end_commit_the_record_names_evidence_is_the_file_of_the_release_before() {
    let cases: [(&str, Option<Late>, Option<Summary>); 5] = [
        // The end of the session made no commit: the engine's commit is the head.
        (
            "i1259-no-end-commit.txt",
            None,
            Some(|w| summary(w, false, &w.head)),
        ),
        // The record says the end made no commit, whatever the head is.
        (
            "i1259-record-says-none.txt",
            Some(Late::Two),
            Some(|w| summary(w, false, &w.head)),
        ),
        // A record without a summary (after a lost session).
        (
            "i1259-no-summary.txt",
            Some(Late::Two),
            Some(|_| serde_json::Value::Null),
        ),
        // The record names another head than the delivered one.
        (
            "i1259-other-head.txt",
            Some(Late::Two),
            Some(|w| summary(w, true, &w.engine)),
        ),
        // No record the packager can read.
        ("i1259-no-record.txt", Some(Late::Two), None),
    ];
    for (file, late, sum) in cases {
        let w = world(late);
        let (src, _) = both_md(&w, sum.map(|s| record(s(&w)))).await;
        let path = format!("{}/tests/fixtures/{file}", env!("CARGO_MANIFEST_DIR"));
        if std::env::var_os("UPDATE_GOLDEN").is_some() {
            std::fs::write(&path, &src).unwrap();
        }
        assert_eq!(
            src,
            std::fs::read_to_string(&path).unwrap(),
            "{file}: EVIDENCE.md changed (UPDATE_GOLDEN=1 rewrites the file, which is the text of the release before issue 1259)"
        );
    }
    let w = world(Some(Late::Two));
    let (src, _) = both_md(&w, end_record(&w)).await;
    assert!(
        src.contains(HEADING),
        "the record names the end commit: {src}"
    );
}

#[tokio::test]
async fn i1259_no_new_text_holds_a_banned_claim_word() {
    for late in [Late::Two, Late::Many] {
        let w = world(Some(late));
        let (src, ev) = both_md(&w, end_record(&w)).await;
        for md in [&src, &ev] {
            let s = section(md);
            assert!(banned_claim_word(s).is_none(), "{s}");
            assert!(banned_claim_word(md).is_none(), "{md}");
        }
        let (_, pr) = pr_text(Some(late), "Cline reported done.").await;
        let s = section(&pr);
        assert!(banned_claim_word(s).is_none(), "{s}");
    }
}

// ---- the pull request text ------------------------------------------------------------------------------------------------------------

struct GwWorld {
    _tmp: tempfile::TempDir,
    engine: String,
    head: String,
    gw: Gateway<FakeCodeCommit, FakeAllowlist, MemBlobs, LocalRemotes>,
}

/// CodeCommit holds the person's base on main; the verified bundle holds the run's history.
fn gw_world(late: Option<Late>) -> GwWorld {
    gw_world_of(late.map(late_files))
}

/// [`gw_world`] with the files of the end commit given as they are.
fn gw_world_of(late: Option<Vec<(String, Option<String>)>>) -> GwWorld {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let remotes_dir = root.join("codecommit");
    let scratch = root.join("scratch");
    let home = root.join("home");
    for d in [&remotes_dir, &scratch, &home] {
        std::fs::create_dir_all(d).unwrap();
    }
    let (work, base, engine, head) = history_of(&root, late);
    let bare = publish(&work, &remotes_dir, FIXTURE);
    git(&bare, &["update-ref", "refs/heads/main", &base]);
    let f = root.join("verified.bundle");
    verified_bundle(&work, RUN, &f);
    let gw = Gateway {
        codecommit: FakeCodeCommit::new(&remotes_dir),
        allowlist: FakeAllowlist::with(&[&format!("cc:{FIXTURE}")]),
        blobs: MemBlobs::default(),
        remotes: LocalRemotes::new(&remotes_dir),
        git: Git::new("git", &home),
        stage: "live".into(),
        owner: "team-a".into(),
        bucket: BUCKET.into(),
        work_root: scratch,
        gitleaks_bin: common_gitleaks_bin(),
        clock: || 1_796_842_800,
        repo_names: Default::default(),
        throttle: Default::default(),
    };
    gw.blobs
        .insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
    GwWorld {
        _tmp: tmp,
        engine,
        head,
        gw,
    }
}

fn push_req(head: &str, description: &str) -> PushPrRequest {
    PushPrRequest {
        run_id: RUN.into(),
        target: format!("cc:{FIXTURE}").parse().unwrap(),
        head_sha: head.into(),
        title: "Add pct(a, b)".into(),
        description: description.into(),
        comments: vec![],
        source_ref: None,
        follow_up: None,
        aim_base: None,
        workflow_files: false,
        workflow_base: None,
        risk_base: None,
    }
}

/// The engine's last commit and the description of the pull request `push-pr` opened for a run with `late` on top of that commit.
async fn pr_text(late: Option<Late>, description: &str) -> (String, String) {
    let w = gw_world(late);
    w.gw.push_pr(&push_req(&w.head, description)).await.unwrap();
    let prs = w.gw.codecommit.prs.lock().unwrap().clone();
    assert_eq!(prs.len(), 1);
    (w.engine.clone(), prs[0].0.description.clone())
}

#[tokio::test]
async fn i1259_the_pull_request_text_names_the_new_and_the_changed_file() {
    let given = "Cline reported done\nRun x.\n\nThe harness checked nothing.";
    let (engine, d) = pr_text(Some(Late::Two), given).await;
    assert!(d.starts_with(&format!("{given}\n\n{HEADING}\n\n")), "{d}");
    let s = section(&d);
    assert!(
        s.contains(&opening(
            "the engine",
            &engine,
            "1 new file and 1 changed file"
        )),
        "{s}"
    );
    assert_eq!(
        listed(s),
        ["- reports/score.txt (new)", "- src/calc.py (changed)"],
        "{s}"
    );
    assert!(s.contains(GITIGNORE), "{s}");
}

#[tokio::test]
async fn i1259_the_pull_request_text_counts_every_file_and_names_the_rest_as_a_number() {
    let (engine, d) = pr_text(Some(Late::Many), "Cline reported done.").await;
    let s = section(&d);
    assert!(
        s.contains(&opening(
            "the engine",
            &engine,
            "25 new files, 1 changed file and 1 removed file"
        )),
        "{s}"
    );
    let names = listed(s);
    assert_eq!(names.len(), 21, "{s}");
    assert_eq!(names[0], "- reports/r00.txt (new)", "{s}");
    assert_eq!(names[20], "- and 7 more", "{s}");
}

/// A description the section would make longer than CodeCommit allows opens the pull request with the request's own text.
#[tokio::test]
async fn i1259_a_section_that_would_pass_the_description_limit_is_left_out() {
    let given = "x".repeat(PR_DESCRIPTION_MAX_CHARS - 100);
    let (_, d) = pr_text(Some(Late::Two), &given).await;
    assert_eq!(d, given);
}

#[tokio::test]
async fn i1259_a_head_the_engine_committed_leaves_the_pull_request_text_as_it_was() {
    let given = "Cline reported done.\n\nThe harness checked nothing.";
    let (_, d) = pr_text(None, given).await;
    assert_eq!(d, given);
    // The same history with an end commit on top gets the section.
    let (_, d) = pr_text(Some(Late::Two), given).await;
    assert!(d.contains(HEADING), "{d}");
}

// ---- the paths of a read that finds nothing, of a run whose engine made no commit, and of a read or a scan that fails -----------------
// The coverage build counts a line only when a test runs it in this process: these tests call the reader, the packager and `push-pr` here.

/// The text that opens the section when the engine made no commit, for `engine` and the commit `below` the end commit.
fn no_commit_opening(engine: &str, below: &str, counts: &str) -> String {
    format!(
        "{engine} made no commit in this run. When it stopped, the harness committed what the work tree held into the delivered head on top of `{}`, the commit the run started from: {counts}:",
        &below[..7]
    )
}

/// A git for [`EndCommit::read`], with a home of its own under `root`.
fn reader_git(root: &Path) -> Git {
    let home = root.join("reader-home");
    std::fs::create_dir(&home).unwrap();
    Git::new("git", &home)
}

/// A git that fails every call that holds the argument `word` and runs git for every other call.
fn git_without(root: &Path, word: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = root.join("git-without-word");
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do\n  case \"$a\" in\n    {word}) echo \"fatal: this git cannot read that\" >&2; exit 128 ;;\n  esac\ndone\nexec git \"$@\"\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

/// The description of the one pull request `push-pr` opened in `w`.
fn opened(w: &GwWorld) -> String {
    let prs = w.gw.codecommit.prs.lock().unwrap().clone();
    assert_eq!(prs.len(), 1);
    prs[0].0.description.clone()
}

#[tokio::test]
async fn i1259_cov_below_a_start_subject_the_engine_made_no_commit() {
    let tmp = tmp();
    let (work, _) = work_repo(tmp.path(), "work", &[&[("README.md", "# calc\n")]]);
    let starter = commit(
        &work,
        &[("AGENTS.md", Some("# calc\n"))],
        "harness: DOX starter",
    );
    let head = commit(&work, &[("src/calc.py", Some(CALC))], "harness: turn 1");
    let end = EndCommit::read(&reader_git(tmp.path()), &work, &head, &[])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (end.below.as_str(), end.engine_commit),
        (starter.as_str(), false)
    );
    let lines = end.lines("the engine");
    assert_eq!(
        lines[0],
        no_commit_opening("The engine", &starter, "1 new file")
    );
    assert_eq!(lines[2], "- src/calc.py (new)");
    assert_eq!(lines.last().unwrap(), GITIGNORE);
}

#[tokio::test]
async fn i1259_cov_below_a_start_commit_the_engine_made_no_commit() {
    let tmp = tmp();
    let (work, shas) = work_repo(tmp.path(), "work", &[&[("README.md", "# calc\n")]]);
    let head = commit(&work, &[("src/calc.py", Some(CALC))], "harness: turn 1");
    let git = reader_git(tmp.path());
    // Without a start the commit below is the engine's.
    let end = EndCommit::read(&git, &work, &head, &[])
        .await
        .unwrap()
        .unwrap();
    assert!(end.engine_commit, "{end:?}");
    // The run started from it.
    let end = EndCommit::read(&git, &work, &head, &[&shas[0]])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (end.below.as_str(), end.engine_commit),
        (shas[0].as_str(), false)
    );
    assert_eq!(
        end.section("Cline"),
        format!(
            "{HEADING}\n\n{}\n\n- src/calc.py (new)\n\n{GITIGNORE}",
            no_commit_opening("Cline", &shas[0], "1 new file")
        )
    );
}

#[tokio::test]
async fn i1259_cov_below_an_ancestor_of_a_start_the_engine_made_no_commit() {
    let tmp = tmp();
    let (work, shas) = work_repo(tmp.path(), "work", &[&[("README.md", "# calc\n")]]);
    // The head a follow-up continues: a later commit on another branch, which holds the commit below the end commit.
    git(&work, &["checkout", "-q", "-b", "earlier-run"]);
    let later = commit(&work, &[("notes.md", Some("notes\n"))], "Add notes");
    git(&work, &["checkout", "-q", "main"]);
    let head = commit(&work, &[("src/calc.py", Some(CALC))], "harness: turn 1");
    let git = reader_git(tmp.path());
    let end = EndCommit::read(&git, &work, &head, &[&later])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (end.below.as_str(), end.engine_commit),
        (shas[0].as_str(), false)
    );
    // A start the repository does not hold changes nothing.
    let missing = "0".repeat(40);
    let end = EndCommit::read(&git, &work, &head, &[&missing])
        .await
        .unwrap()
        .unwrap();
    assert!(end.engine_commit, "{end:?}");
}

#[tokio::test]
async fn i1259_cov_only_copies_below_the_end_commit_is_no_end_commit() {
    let tmp = tmp();
    let work = tmp.path().join("work");
    std::fs::create_dir(&work).unwrap();
    git(&work, &["init", "-q", "-b", "main"]);
    commit(&work, &[("src/calc.py", Some(CALC))], "harness: snapshot 1");
    commit(
        &work,
        &[("src/calc.py", Some(CALC_PCT))],
        "harness: read back 2",
    );
    let head = commit(
        &work,
        &[("reports/score.txt", Some("score 0.91\n"))],
        "harness: turn 3",
    );
    let end = EndCommit::read(&reader_git(tmp.path()), &work, &head, &[]).await;
    assert_eq!(end.unwrap(), None);
}

#[tokio::test]
async fn i1259_cov_an_end_commit_that_changed_no_file_is_no_end_commit() {
    let tmp = tmp();
    let (work, _) = work_repo(tmp.path(), "work", &[&[("src/calc.py", CALC)]]);
    commit(&work, &[("src/calc.py", Some(CALC_PCT))], "Add pct(a, b)");
    let head = commit(&work, &[], "harness: turn 1");
    let end = EndCommit::read(&reader_git(tmp.path()), &work, &head, &[]).await;
    assert_eq!(end.unwrap(), None);
}

/// The fields are public, so a caller can build a value that no read returns: no change, and an empty name for the engine. Its lines
/// name no count and no file, and the sentence starts with the empty name; nothing panics. This runs the `None` arm of the counts
/// (`end_commit.rs` `counts`), which [`EndCommit::read`] never reaches because it returns `None` for an empty change list.
#[test]
fn i1259_cov_lines_of_a_value_with_no_change_and_no_engine_name() {
    let end = EndCommit {
        below: "0123456789abcdef0123456789abcdef01234567".into(),
        engine_commit: false,
        changes: vec![],
    };
    assert_eq!(
        end.lines(""),
        [
            " made no commit in this run. When it stopped, the harness committed what the work tree held into the delivered head on top of `0123456`, the commit the run started from: :".to_string(),
            String::new(),
            String::new(),
            GITIGNORE.to_string(),
        ]
    );
    let end = EndCommit {
        engine_commit: true,
        ..end
    };
    let lines = end.lines("Cline");
    assert!(
        lines[0].contains("on top of `0123456`: . These changes came after Cline's last commit:"),
        "{lines:?}"
    );
}

#[tokio::test]
async fn i1259_cov_a_read_that_fails_leaves_the_section_out_of_evidence() {
    let good = world(Some(Late::Two));
    let (good_src, _) = both_md(&good, end_record(&good)).await;
    let s = section(&good_src).to_string();
    let mut w = world(Some(Late::Two));
    let root = w._tmp.path().to_path_buf();
    w.p.git = Git::new(git_without(&root, "--first-parent"), root.join("home"));
    let (src, ev) = both_md(&w, end_record(&w)).await;
    assert_eq!(w.head, good.head);
    for md in [&src, &ev] {
        assert!(!md.contains(HEADING), "{md}");
    }
    // But for the section, EVIDENCE.md is the file a read that works writes.
    assert_eq!(src, good_src.replacen(&s, "", 1));
}

#[tokio::test]
async fn i1259_cov_a_read_that_fails_opens_the_pull_request_with_the_request_s_text() {
    let given = "Cline reported done.\n\nThe harness checked nothing.";
    let mut w = gw_world(Some(Late::Two));
    let root = w._tmp.path().to_path_buf();
    w.gw.git = Git::new(git_without(&root, "--first-parent"), root.join("home"));
    w.gw.push_pr(&push_req(&w.head, given)).await.unwrap();
    assert_eq!(opened(&w), given);
}

/// An AWS access key id pattern built at run time: a real credential shape the delivery's gitleaks rules flag.
fn planted_key() -> String {
    format!("{}{}", "AKIA", "Q3VZ7WJ2XK5M4NPL")
}

#[tokio::test]
async fn i1259_cov_a_section_the_scan_flags_is_left_out_whole() {
    let given = "Cline reported done.\n\nThe harness checked nothing.";
    let w = gw_world_of(Some(vec![
        (
            format!("notes/{}.txt", planted_key()),
            Some("score 0.91\n".into()),
        ),
        ("src/calc.py".into(), Some(CALC_LATE.into())),
    ]));
    w.gw.push_pr(&push_req(&w.head, given)).await.unwrap();
    let d = opened(&w);
    assert_eq!(d, given);
    assert!(!d.contains(&planted_key()) && !d.contains("src/calc.py"));
}

/// A gitleaks that runs the pinned one for its first call (the scan of the request's own description) and, for every later call, a
/// path that does not exist.
fn gitleaks_once(root: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = root.join("gitleaks-once");
    let ran = root.join("gitleaks-ran");
    let gone = root.join("no-such-gitleaks");
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\nif [ -e '{}' ]; then exec '{}' \"$@\"; fi\n: > '{}'\nexec '{}' \"$@\"\n",
            ran.display(),
            gone.display(),
            ran.display(),
            common_gitleaks_bin().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

#[tokio::test]
async fn i1259_cov_a_section_the_scan_cannot_scan_is_left_out() {
    let given = "Cline reported done.\n\nThe harness checked nothing.";
    let mut w = gw_world(Some(Late::Two));
    let root = w._tmp.path().to_path_buf();
    w.gw.gitleaks_bin = gitleaks_once(&root);
    w.gw.push_pr(&push_req(&w.head, given)).await.unwrap();
    assert!(
        root.join("gitleaks-ran").exists(),
        "the description was scanned"
    );
    assert_eq!(opened(&w), given);
    // The same run with a scan that runs gets the section.
    let (_, d) = pr_text(Some(Late::Two), given).await;
    assert!(d.contains(HEADING), "{d}");
}
