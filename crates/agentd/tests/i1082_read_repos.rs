//! Issue 1082: the repositories a run reads besides its own. The repo-gateway staged each one as `runs/<run>/input/read/<name>.bundle`;
//! agentd reads it with the run's own credentials, checks it out read-only in `<agent data>/context/read-repos/<name>/` (outside the work
//! tree, without `.git`, a link as a small file that holds its target) and lists it in the attachments index, so the engine finds it where it
//! finds the user's files. A copy that cannot be read or checked out stops the run before the first model call.

#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::attachments::{AttachmentsHook, place, repos};
use agentd::direct::context::ContextDir;
use agentd::direct::hooks::{DirectHook, Hooks};
use direct_support::{Direct, Opts, PROMPT, RUN, sha};
use harness_protocol::direct::{DirectOutcome, ReadRepo};
use harness_protocol::runtime::{InvocationResponse, TurnOutcome};
use harness_protocol::store::s3;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

const NAME: &str = "hamh-e2e-notes";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// A repository with `main` (CONTRACTS.md, docker/Dockerfile, a link, an attributes file) and `release` at its first commit, bundled the way
/// the repo-gateway bundles a copy: `HEAD` on the branch, and the branch. Returns the bundle's bytes and the two commits.
fn bundle(root: &Path, branch: &str) -> (Vec<u8>, String, String) {
    let work = root.join(format!("src-{branch}"));
    std::fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-q"]);
    std::fs::write(work.join("CONTRACTS.md"), "first\n").unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "one"]);
    let first = git(&work, &["rev-parse", "HEAD"]);
    std::fs::write(work.join("CONTRACTS.md"), "second\n").unwrap();
    std::fs::create_dir_all(work.join("docker")).unwrap();
    std::fs::write(work.join("docker/Dockerfile"), "FROM scratch\n").unwrap();
    std::os::unix::fs::symlink("../outside/file.txt", work.join("link.txt")).unwrap();
    std::fs::write(
        work.join(".gitattributes"),
        "*.bin filter=lfs diff=lfs merge=lfs -text\n",
    )
    .unwrap();
    std::fs::write(
        work.join("data.bin"),
        "version https://git-lfs.github.com/spec/v1\n",
    )
    .unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "two"]);
    let second = git(&work, &["rev-parse", "HEAD"]);
    git(&work, &["branch", "release", &first]);
    git(&work, &["checkout", "-q", branch]);
    let out = root.join(format!("{branch}.bundle"));
    git(
        &work,
        &[
            "bundle",
            "create",
            "-q",
            out.to_str().unwrap(),
            "HEAD",
            branch,
        ],
    );
    (std::fs::read(&out).unwrap(), first, second)
}

fn read(branch: Option<&str>) -> ReadRepo {
    ReadRepo {
        repo: format!("cc:{NAME}").parse().unwrap(),
        branch: branch.map(str::to_string),
    }
}

fn mode(p: &Path) -> u32 {
    std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777
}

/// The scratch folder of one test, under TMPDIR, removed when the test ends. A copy's folders are read-only (0555), which the TempDir's
/// removal cannot clear, so the guard first gives every folder its owner's write bit back.
struct Scratch(tempfile::TempDir);

impl Drop for Scratch {
    fn drop(&mut self) {
        writable(self.0.path());
    }
}

/// Gives `dir` and every folder under it the mode 0755; links are not followed.
fn writable(dir: &Path) {
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755));
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            writable(&e.path());
        }
    }
}

impl Scratch {
    fn new(tag: &str) -> Self {
        Scratch(
            tempfile::Builder::new()
                .prefix(&format!("i1082-{tag}-"))
                .tempdir()
                .unwrap(),
        )
    }

    fn path(&self) -> &Path {
        self.0.path()
    }
}

/// The agent data directory of a unit test, with the bundle where agentd's setup puts it.
fn agent_data_with(tag: &str, branch: &str) -> (Scratch, PathBuf, ContextDir, String, String) {
    let s = Scratch::new(tag);
    let root = s.path().to_path_buf();
    let agent_data = root.join("agent");
    std::fs::create_dir_all(&agent_data).unwrap();
    let (bytes, first, second) = bundle(&root, branch);
    let at = repos::bundle_path(&agent_data, NAME);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(&at, bytes).unwrap();
    let context = ContextDir::create(&agent_data).unwrap();
    (s, agent_data, context, first, second)
}

#[test]
fn i1082_a_copy_is_the_branch_s_tree_read_only_without_git_and_a_link_is_a_plain_file() {
    let (_s, agent_data, context, _, second) = agent_data_with("tree", "main");
    let copies = repos::place(&context, &agent_data, &[read(None)]).unwrap();
    assert_eq!(copies.len(), 1);
    let c = &copies[0];
    assert_eq!(c.repo, format!("cc:{NAME}"));
    assert_eq!(c.git_ref, "refs/heads/main");
    assert_eq!(c.commit, second);
    assert_eq!(c.path, context.path().join(repos::DIR).join(NAME));
    let dest = &c.path;
    assert_eq!(
        std::fs::read_to_string(dest.join("CONTRACTS.md")).unwrap(),
        "second\n"
    );
    assert_eq!(
        std::fs::read_to_string(dest.join("docker/Dockerfile")).unwrap(),
        "FROM scratch\n"
    );
    assert!(
        !dest.join(".git").exists(),
        "the copy holds no git directory"
    );
    // The link is a small file that holds its target: nothing points outside the folder.
    let link = std::fs::symlink_metadata(dest.join("link.txt")).unwrap();
    assert!(link.file_type().is_file(), "{link:?}");
    assert_eq!(
        std::fs::read_to_string(dest.join("link.txt")).unwrap(),
        "../outside/file.txt"
    );
    // No filter ran: the file is the text the repository holds.
    assert_eq!(
        std::fs::read_to_string(dest.join("data.bin")).unwrap(),
        "version https://git-lfs.github.com/spec/v1\n"
    );
    assert_eq!(mode(&dest.join("CONTRACTS.md")), 0o444);
    assert_eq!(mode(&dest.join("docker")), 0o555);
    assert_eq!(mode(dest), 0o555);
    assert_eq!(mode(&context.path().join(repos::DIR)), 0o755);
    assert_eq!(c.files, 5);
}

#[test]
fn i1082_a_tests_scratch_folder_is_removed_with_the_read_only_copy_in_it() {
    let (s, agent_data, context, _, _) = agent_data_with("gone", "main");
    repos::place(&context, &agent_data, &[read(None)]).unwrap();
    assert_eq!(mode(&context.path().join(repos::DIR).join(NAME)), 0o555);
    let root = s.path().to_path_buf();
    drop(s);
    assert!(!root.exists(), "{} is left behind", root.display());
}

#[test]
fn i1082_a_named_branch_is_checked_out_at_its_own_commit() {
    let (_s, agent_data, context, first, _) = agent_data_with("branch", "release");
    let copies = repos::place(&context, &agent_data, &[read(Some("release"))]).unwrap();
    assert_eq!(copies[0].git_ref, "refs/heads/release");
    assert_eq!(copies[0].commit, first);
    assert_eq!(
        std::fs::read_to_string(copies[0].path.join("CONTRACTS.md")).unwrap(),
        "first\n"
    );
    assert!(!copies[0].path.join("docker").exists());
}

#[test]
fn i1082_a_branch_the_copy_does_not_hold_or_a_missing_copy_stops_with_the_repository_named() {
    let (_s, agent_data, context, _, _) = agent_data_with("nobranch", "main");
    let e = repos::place(&context, &agent_data, &[read(Some("release"))]).unwrap_err();
    assert!(
        e.contains(&format!("cc:{NAME}")) && e.contains("refs/heads/release"),
        "{e}"
    );
    assert!(
        !context.path().join(repos::DIR).exists(),
        "a failed placement leaves nothing"
    );
    std::fs::remove_file(repos::bundle_path(&agent_data, NAME)).unwrap();
    let e = repos::place(&context, &agent_data, &[read(None)]).unwrap_err();
    assert!(e.contains(&format!("cc:{NAME}")), "{e}");
}

#[test]
fn i1082_placing_twice_replaces_agentd_s_own_copy_and_never_touches_a_folder_it_did_not_make() {
    let (_s, agent_data, context, _, second) = agent_data_with("twice", "main");
    repos::place(&context, &agent_data, &[read(None)]).unwrap();
    let again = repos::place(&context, &agent_data, &[read(None)]).unwrap();
    assert_eq!(again[0].commit, second);
    let (_s, agent_data, context, _, _) = agent_data_with("foreign", "main");
    let foreign = context.path().join(repos::DIR);
    std::fs::create_dir_all(&foreign).unwrap();
    std::fs::write(foreign.join("keep.txt"), "mine\n").unwrap();
    let e = repos::place(&context, &agent_data, &[read(None)]).unwrap_err();
    assert!(e.contains("agentd did not make it"), "{e}");
    assert_eq!(
        std::fs::read_to_string(foreign.join("keep.txt")).unwrap(),
        "mine\n"
    );
}

#[test]
fn i1082_the_index_lists_each_copy_and_is_unchanged_without_one() {
    let (_s, agent_data, context, _, second) = agent_data_with("index", "main");
    let copies = repos::place(&context, &agent_data, &[read(None)]).unwrap();
    let placed =
        place::place_with_repos(&context, RUN, &[], "2026-12-03T00:00:00Z", &copies).unwrap();
    let index: Value =
        serde_json::from_str(&std::fs::read_to_string(placed.dir.join("INDEX.json")).unwrap())
            .unwrap();
    assert_eq!(index["items"], json!([]));
    assert_eq!(index["repos"][0]["repo"], format!("cc:{NAME}"));
    assert_eq!(index["repos"][0]["ref"], "refs/heads/main");
    assert_eq!(index["repos"][0]["commit"], second);
    assert_eq!(
        index["repos"][0]["path"],
        copies[0].path.display().to_string()
    );
    let md = std::fs::read_to_string(placed.dir.join("INDEX.md")).unwrap();
    let row = md
        .lines()
        .find(|l| l.contains(&format!("cc:{NAME}")))
        .unwrap();
    assert!(
        row.contains(&second) && row.contains(&copies[0].path.display().to_string()),
        "{row}"
    );
    assert!(md.contains("read-only"), "{md}");
    // Without copies the index is the one it was.
    let (_s2, _, other, _, _) = agent_data_with("index-none", "main");
    let a = place::place(&other, RUN, &[], "2026-12-03T00:00:00Z").unwrap();
    let a_md = std::fs::read_to_string(a.dir.join("INDEX.md")).unwrap();
    let a_json = std::fs::read_to_string(a.dir.join("INDEX.json")).unwrap();
    let (_s3, _, third, _, _) = agent_data_with("index-empty", "main");
    let b = place::place_with_repos(&third, RUN, &[], "2026-12-03T00:00:00Z", &[]).unwrap();
    assert_eq!(
        std::fs::read_to_string(b.dir.join("INDEX.md")).unwrap(),
        a_md
    );
    assert_eq!(
        std::fs::read_to_string(b.dir.join("INDEX.json")).unwrap(),
        a_json
    );
    assert!(!a_json.contains("repos"));
}

// ---- the whole agent, in process against the fake AWS and the fake ACP engine ----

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

#[tokio::test(flavor = "multi_thread")]
async fn i1082_a_run_reads_its_copy_beside_the_work_tree_and_is_told_where() {
    let mut d = Direct::start(Opts::default()).await;
    let s = Scratch::new("run");
    let (bytes, _, second) = bundle(s.path(), "main");
    d.aws.put(&s3::read_bundle_key(RUN, NAME), bytes);
    with_members(
        &mut d,
        json!({"readRepos": [{"repo": format!("cc:{NAME}")}]}),
    );
    let resp = run(&d).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?}\n{}",
        d.engine_trace()
    );
    assert_eq!(d.summary().outcome, DirectOutcome::ReportedDone);
    let copy = d.agent_data().join("context").join(repos::DIR).join(NAME);
    assert_eq!(
        std::fs::read_to_string(copy.join("CONTRACTS.md")).unwrap(),
        "second\n"
    );
    assert!(!copy.starts_with(d.worktree()));
    assert!(!d.worktree().join("CONTRACTS.md").exists());
    let dir = d.agent_data().join("context/attachments");
    assert_eq!(
        env_of(&d, "HAMH_ATTACHMENTS_DIR").unwrap(),
        dir.display().to_string()
    );
    let md = std::fs::read_to_string(dir.join("INDEX.md")).unwrap();
    assert!(md.contains(&second), "{md}");
    let ev: Vec<Value> = d
        .aws
        .progress("read-repos")
        .into_iter()
        .map(|(_, v)| v)
        .collect();
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0]["count"], 1);
    assert_eq!(ev[0]["repos"][0]["repo"], format!("cc:{NAME}"));
    assert_eq!(ev[0]["repos"][0]["commit"], second);
    // No attachments: no event of their kind.
    assert!(d.aws.progress("attachments").is_empty());
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
    println!(
        "READ-REPOS TRIGGER PRESENT: one copy placed beside the work tree, listed in the index, HAMH_ATTACHMENTS_DIR set"
    );
}

/// A repository with one file on main, bundled the repo-gateway's way (`HEAD` and the full ref of main). Returns the bytes and the commit.
fn one_file_bundle(root: &Path, tag: &str, file: &str, text: &str) -> (Vec<u8>, String) {
    let src = root.join(format!("src-{tag}"));
    std::fs::create_dir_all(&src).unwrap();
    git(&src, &["init", "-q"]);
    std::fs::write(src.join(file), text).unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let head = git(&src, &["rev-parse", "HEAD"]);
    let out = root.join(format!("{tag}.bundle"));
    git(
        &src,
        &[
            "bundle",
            "create",
            "-q",
            out.to_str().unwrap(),
            "HEAD",
            "refs/heads/main",
        ],
    );
    (std::fs::read(&out).unwrap(), head)
}

#[tokio::test(flavor = "multi_thread")]
async fn i1082_a_run_that_reads_two_repositories_gets_both_copies() {
    let mut d = Direct::start(Opts::default()).await;
    let s = Scratch::new("two");
    let (product, product_commit) =
        one_file_bundle(s.path(), "product", "Dockerfile", "FROM scratch\n");
    let (notes, _, notes_commit) = bundle(s.path(), "main");
    d.aws
        .put(&s3::read_bundle_key(RUN, "hamh-e2e-product"), product);
    d.aws.put(&s3::read_bundle_key(RUN, NAME), notes);
    with_members(
        &mut d,
        json!({"readRepos": [{"repo": "cc:hamh-e2e-product"}, {"repo": format!("cc:{NAME}"), "ref": "main"}]}),
    );
    let resp = run(&d).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?}\n{}",
        d.engine_trace()
    );
    assert_eq!(d.summary().outcome, DirectOutcome::ReportedDone);
    let dir = d.agent_data().join("context").join(repos::DIR);
    assert_eq!(
        std::fs::read_to_string(dir.join("hamh-e2e-product/Dockerfile")).unwrap(),
        "FROM scratch\n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join(NAME).join("CONTRACTS.md")).unwrap(),
        "second\n"
    );
    let md = std::fs::read_to_string(d.agent_data().join("context/attachments/INDEX.md")).unwrap();
    assert!(
        md.contains(&product_commit) && md.contains(&notes_commit),
        "{md}"
    );
    let ev: Vec<Value> = d
        .aws
        .progress("read-repos")
        .into_iter()
        .map(|(_, v)| v)
        .collect();
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(ev[0]["count"], 2);
    assert_eq!(ev[0]["repos"][0]["repo"], "cc:hamh-e2e-product");
    assert_eq!(ev[0]["repos"][0]["commit"], product_commit);
    assert_eq!(ev[0]["repos"][1]["repo"], format!("cc:{NAME}"));
    assert_eq!(ev[0]["repos"][1]["commit"], notes_commit);
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1082_a_copy_the_bucket_does_not_hold_stops_the_run_before_any_model_call() {
    let mut d = Direct::start(Opts::default()).await;
    with_members(
        &mut d,
        json!({"readRepos": [{"repo": format!("cc:{NAME}")}]}),
    );
    let resp = run(&d).await;
    assert_ne!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedSetupFailed, "{s:?}");
    assert!(d.prompts_received().is_empty(), "no model call");
    let detail = s.detail.unwrap();
    assert!(detail.contains(&format!("cc:{NAME}")), "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1082_a_run_without_the_member_places_no_copy_and_says_nothing() {
    let d = Direct::start(Opts::default()).await;
    run(&d).await;
    assert!(!d.agent_data().join("context").join(repos::DIR).exists());
    assert!(!d.agent_data().join(repos::BUNDLES).exists());
    assert!(d.aws.progress("read-repos").is_empty());
    assert!(env_of(&d, "HAMH_ATTACHMENTS_DIR").is_none());
}
