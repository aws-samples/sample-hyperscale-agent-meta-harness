//! A `--fetch-branch` branch and a `--read` repository whose git fetch the CodeCommit git endpoint throttles answer `Throttled` naming
//! the fetch and the repository, and write no bundle for it; a git's remote tries are what the `Tries` of `Git::with` (the one retry
//! layer `git_tries` of issue 1430) allow; and a git's debug text names its program, home and tries but no pause. The git endpoint's
//! throttle is a small script in front of git; its pauses pass through a pause the test drives by hand, on a clock the test moves. No
//! network.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::codecommit_reads::PauseFuture;
use delivery::error::DeliveryError;
use delivery::gateway::{Gateway, GatewayRequest, StageTarget};
use delivery::git::{Git, Remote};
use delivery::git_tries::{GIT_TRIES, Tries};
use harness_protocol::direct::ReadRepo;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aws_smithy_http_client::test_util::{ReplayEvent, StaticReplayClient};
use aws_smithy_types::body::SdkBody;
use delivery::aws::CodeCommitApi;
use delivery::gateway::CodeCommit;

const AT: u64 = 1_790_337_600; // 2026-09-25T12:00:00Z
const NOTES: &str = "hamh-e2e-notes";
const GIT_429: &str = "error: RPC failed; HTTP 429 curl 22 The requested URL returned error: 429";

/// A git in front of the real one whose fetches with an argument that holds `marker` end as the CodeCommit git endpoint ends a throttled
/// fetch (git's 429 line, exit 128); it counts them in `<root>/throttled`. Every other call is git.
fn throttling_git(root: &Path, marker: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = root.join("git-throttled");
    let count = root.join("throttled");
    let count = count.display();
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\nfetch=0\nhit=0\nfor a in \"$@\"; do\n  [ \"$a\" = fetch ] && fetch=1\n  case \"$a\" in *{marker}*) hit=1 ;; esac\ndone\nif [ \"$fetch\" = 1 ] && [ \"$hit\" = 1 ]; then\n  n=0\n  [ -f '{count}' ] && read n < '{count}'\n  echo \"$((n + 1))\" > '{count}'\n  echo '{GIT_429}' >&2\n  echo 'fatal: the remote end hung up unexpectedly' >&2\n  exit 128\nfi\nexec git \"$@\"\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

fn throttled_fetches(root: &Path) -> u32 {
    std::fs::read_to_string(root.join("throttled"))
        .map(|s| s.trim().parse().unwrap())
        .unwrap_or(0)
}

/// A try of a call the endpoint keeps busy takes this long on the hand-moved clock of [`hand_driven_git`]: under
/// [`GIT_TRIES`] (no try whose pause would end 600 s after the start) a call busy on every try is tried
/// [`BUSY_TRIES`] times, as `i1430_no_try_starts_past_the_bound_and_the_last_text_is_answered` counts.
const TRY_TAKES: Duration = Duration::from_secs(100);
/// The tries `git_tries` (issue 1430) makes of a call busy on every try, under [`TRY_TAKES`].
const BUSY_TRIES: u32 = 6;

/// A git over `bin` with the one retry layer of issue 1430 (`Git::with`: [`GIT_TRIES`]): each read of its clock moves it
/// on by [`TRY_TAKES`], each pause is recorded in the returned list and moves the clock by its length, and no pause takes time.
fn hand_driven_git(
    bin: impl Into<PathBuf>,
    home: impl Into<PathBuf>,
) -> (Git, Arc<Mutex<Vec<Duration>>>) {
    let start = Instant::now();
    let now = Arc::new(Mutex::new(Duration::ZERO));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (c, p, log) = (now.clone(), now, seen.clone());
    let git = Git::with(
        bin,
        home,
        GIT_TRIES,
        move || {
            let mut now = c.lock().unwrap();
            let at = start + *now;
            *now += TRY_TAKES;
            at
        },
        move |d: Duration| -> PauseFuture {
            log.lock().unwrap().push(d);
            *p.lock().unwrap() += d;
            Box::pin(async {})
        },
        |_line: &str| {},
    );
    (git, seen)
}

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    gw: Gateway<FakeCodeCommit, FakeAllowlist, MemBlobs, LocalRemotes>,
    pauses: Arc<Mutex<Vec<Duration>>>,
}

/// The gateway over the fake: the run's repository `FIXTURE` (main, and a branch `feature` with a commit of its own) and the repository
/// `NOTES` to read, both allowlisted; git is the throttling git of `marker`, its pauses counted.
fn world(marker: &str) -> World {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let remotes_dir = root.join("codecommit");
    let work = root.join("work");
    let home = root.join("home");
    for d in [&remotes_dir, &work, &home] {
        std::fs::create_dir_all(d).unwrap();
    }
    let (target, _) = work_repo(&root, "target-work", &[&[("app.py", "print('app')\n")]]);
    git(&target, &["checkout", "-q", "-b", "feature"]);
    commit(
        &target,
        &[("login.py", Some("def login(): pass\n"))],
        "add login",
    );
    git(&target, &["checkout", "-q", "main"]);
    publish(&target, &remotes_dir, FIXTURE);
    let (notes, _) = work_repo(&root, "notes-work", &[&[("CONTRACTS.md", "first\n")]]);
    publish(&notes, &remotes_dir, NOTES);
    let (git, pauses) = hand_driven_git(throttling_git(&root, marker), &home);
    let gw = Gateway {
        codecommit: FakeCodeCommit::new(&remotes_dir),
        allowlist: FakeAllowlist::with(&[&format!("cc:{FIXTURE}"), &format!("cc:{NOTES}")]),
        blobs: MemBlobs::default(),
        remotes: LocalRemotes::new(&remotes_dir),
        git,
        stage: "live".into(),
        owner: "team-a".into(),
        bucket: BUCKET.into(),
        work_root: work,
        gitleaks_bin: common_gitleaks_bin(),
        clock: || AT,
        repo_names: Default::default(),
        throttle: Default::default(),
    };
    World {
        _tmp: tmp,
        root,
        gw,
        pauses,
    }
}

fn stage(fetch_branches: &[&str], read_repos: Vec<ReadRepo>) -> GatewayRequest {
    let GatewayRequest::Stage(mut r) = serde_json::from_value(serde_json::json!({
        "operation": "stage", "runId": RUN, "target": format!("cc:{FIXTURE}"), "fetchBranches": fetch_branches,
    }))
    .unwrap() else {
        panic!("a stage request")
    };
    r.target = StageTarget::Repo(format!("cc:{FIXTURE}").parse().unwrap());
    r.read_repos = read_repos;
    GatewayRequest::Stage(r)
}

fn throttled_text(r: Result<serde_json::Value, DeliveryError>) -> String {
    match r {
        Err(DeliveryError::Throttled(m)) => m,
        other => panic!("not Throttled: {other:?}"),
    }
}

// ---- gateway.rs: the fetch of a `--fetch-branch` branch and of a `--read` repository at planning -------------------------------------

#[tokio::test]
async fn d1395bfixfixfix_cov_a_throttled_fetch_of_a_fetch_branch_answers_throttled_naming_the_repository()
 {
    // The base fetch serves; the fetch of `feature` into `refs/hamh/fetch/0` is throttled on every try (stage_branches). Issue 1479: that
    // fetch takes its refspecs on standard input, so the git in front finds it by its `--stdin`, which no other fetch of the stage passes.
    let w = world("--stdin");
    let text = throttled_text(w.gw.handle(stage(&["feature"], vec![])).await);
    assert!(
        text.starts_with(&format!("CodeCommit git fetch of {FIXTURE}: ")),
        "{text}"
    );
    assert!(text.contains("returned error: 429"), "{text}");
    // The call's own tries were spent first, each pause through the hand-driven pause.
    assert_eq!(throttled_fetches(&w.root), BUSY_TRIES);
    assert_eq!(
        w.pauses.lock().unwrap().len(),
        usize::try_from(BUSY_TRIES - 1).unwrap()
    );
    // No bundle of the branch was written.
    assert!(
        !w.gw
            .blobs
            .keys()
            .iter()
            .any(|k| k.contains("/input/fetch/")),
        "{:?}",
        w.gw.blobs.keys()
    );
}

#[tokio::test]
async fn d1395bfixfixfix_cov_a_throttled_fetch_of_a_read_repository_answers_throttled_naming_it() {
    // The run's own repository stages; the fetch of the repository the run reads is throttled on every try (stage_read).
    let w = world(NOTES);
    let read = ReadRepo {
        repo: format!("cc:{NOTES}").parse().unwrap(),
        branch: None,
    };
    let text = throttled_text(w.gw.handle(stage(&[], vec![read])).await);
    assert!(
        text.starts_with(&format!("CodeCommit git fetch of {NOTES}: ")),
        "{text}"
    );
    assert!(
        !text.contains(FIXTURE),
        "the run's own repository is not named: {text}"
    );
    assert_eq!(throttled_fetches(&w.root), BUSY_TRIES);
    assert!(
        !w.gw.blobs.keys().iter().any(|k| k.contains("/input/read/")),
        "{:?}",
        w.gw.blobs.keys()
    );
}

// ---- git.rs: the remote tries a git is given, and its debug text ---------------------------------------------------------------------

#[tokio::test]
async fn d1395bfixfixfix_cov_with_remote_tries_sets_how_often_a_throttled_fetch_is_tried() {
    // The tries a git is given (`Git::with`, issue 1430) set how often a throttled fetch is tried: a bound that lets one pause of zero
    // start and no second one (each try takes 100 s on the clock the test moves, the bound is 150 s) gives two tries in all.
    let t = tmp();
    let root = t.path();
    let (work, _) = work_repo(root, "src", &[&[("a.txt", "a\n")]]);
    let into = root.join("into");
    std::fs::create_dir_all(root.join("home")).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let two = Tries {
        tries: u32::MAX,
        first_pause: Duration::ZERO,
        max_pause: Duration::ZERO,
        bound: Duration::from_secs(150),
    };
    let start = Instant::now();
    let now = Arc::new(Mutex::new(Duration::ZERO));
    let (c, p) = (now.clone(), now);
    let git = Git::with(
        throttling_git(root, "refs/heads/main"),
        root.join("home"),
        two,
        move || {
            let mut now = c.lock().unwrap();
            let at = start + *now;
            *now += TRY_TAKES;
            at
        },
        move |d: Duration| -> PauseFuture {
            log.lock().unwrap().push(d);
            *p.lock().unwrap() += d;
            Box::pin(async {})
        },
        |_line: &str| {},
    );
    git.init_bare(&into).await.unwrap();
    let e = git
        .fetch(
            &into,
            &Remote::local(&work),
            &["refs/heads/main:refs/heads/main"],
        )
        .await
        .unwrap_err();
    assert!(delivery::throttle::is_throttle(&e), "{e}");
    // Two tries in all (the standard bound gives six under this clock), one pause between them, of zero.
    assert_eq!(throttled_fetches(root), 2);
    assert_eq!(*seen.lock().unwrap(), vec![Duration::ZERO]);
}

#[test]
fn d1395bfixfixfix_cov_a_gits_debug_text_names_its_program_home_and_tries_and_no_pause() {
    let two = Tries {
        tries: u32::MAX,
        first_pause: Duration::ZERO,
        max_pause: Duration::ZERO,
        bound: Duration::from_secs(150),
    };
    let text = format!(
        "{:?}",
        Git::with(
            "/opt/git/bin/git",
            "/tmp/gw-home",
            two,
            Instant::now,
            |_d: Duration| -> PauseFuture { Box::pin(async {}) },
            |_line: &str| {},
        )
    );
    assert_eq!(
        text,
        format!(
            "Git {{ bin: \"/opt/git/bin/git\", home: \"/tmp/gw-home\", tries: Policy {{ tries: {two:?}, .. }} }}"
        )
    );
    // The pause, the clock and the log, closures, are left out (`..`); only the tries name their pauses.
    assert!(!text.contains(" pause:"), "{text}");
}

// ---- throttle.rs: the words of an answer whose code is no throttle, spaced apart -----------------------------------------------------

#[tokio::test]
async fn d1395bfixfixfix_cov_an_internal_failure_quoting_git_throttle_words_is_written_with_them_spaced_apart()
 {
    // CodeCommit answers 500 InternalFailure whose message quotes a git endpoint's 503 in both of git's forms: the adapter's text keeps
    // what was said with the words spaced apart, so the run reads no throttle the service's code did not name.
    let body = serde_json::json!({
        "__type": "InternalFailure",
        "message": "upstream: error: RPC failed; HTTP 503 curl 22 The requested URL returned error: 503",
    })
    .to_string();
    let r = StaticReplayClient::new(vec![ReplayEvent::new(
        http::Request::builder()
            .uri("https://example.invalid/")
            .body(SdkBody::empty())
            .unwrap(),
        http::Response::builder()
            .status(500)
            .header("content-type", "application/x-amz-json-1.1")
            .body(SdkBody::from(body))
            .unwrap(),
    )]);
    let cc = CodeCommitApi {
        client: aws_sdk_codecommit::Client::from_conf(
            aws_sdk_codecommit::Config::builder()
                .behavior_version_latest()
                .region(aws_sdk_codecommit::config::Region::new("us-west-2"))
                .credentials_provider(aws_sdk_codecommit::config::Credentials::for_tests())
                .retry_config(aws_sdk_codecommit::config::retry::RetryConfig::disabled())
                .http_client(r.clone())
                .build(),
        ),
    };
    let e = cc.get_repository("hamh-e2e-python-calc").await.unwrap_err();
    let DeliveryError::Unavailable(text) = &e else {
        panic!("not Unavailable: {e:?}")
    };
    assert!(text.starts_with("CodeCommit GetRepository: "), "{text}");
    assert!(
        text.contains(
            "RPC failed; HTTP status 503 curl 22 The requested URL returned error code 503"
        ),
        "{text}"
    );
    assert!(!delivery::throttle::is_throttle(&e), "{text}");
}
