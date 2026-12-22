//! Issue 1395, part two: a CodeCommit throttle at planning never blocks a run. `stage` and `new-repo` (the run machine's StageRepo and
//! CreateRepo) answer the error type `Throttled` when CodeCommit still throttles once the call's own tries are spent: a `ThrottlingException`
//! or `TooManyRequestsException` of a CodeCommit API call, or HTTP 429 or a 5xx of the CodeCommit git endpoint on a fetch or an ls-remote.
//! The message names the call and the repository, so the run that waits can say what it waits for. A git remote call that the endpoint
//! throttles is tried again inside the call with full jitter, by `git_tries` (issue 1430) inside the bound of the operation. Every other error keeps its type: a refused name stays
//! `Refused`, an access denial stays `Unavailable`. The CodeCommit fake's repositories are bare repositories; the git endpoint's throttle is a
//! small script in front of git that answers the way the endpoint did in the issue. The pauses between git's tries (the one retry layer
//! `git_tries` of issue 1430) pass through a pause the test drives by hand (`Git::with`): they are counted and take no time, and the
//! clock moves by hand, so no test reads the wall clock. No network.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::codecommit_reads::PauseFuture;
use delivery::error::DeliveryError;
use delivery::gateway::{
    CodeCommit, Created, FolderListing, Gateway, GatewayRequest, NewComment, NewPullRequest,
    NewRepoRequest, PullRequestInfo, RepoMeta, StageRequest, StageTarget,
};
use delivery::git::Git;
use delivery::git_tries::GitTries;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const AT: u64 = 1_790_337_600; // 2026-09-25T12:00:00Z
const THROTTLE: &str =
    "CodeCommit GetRepository: service error: ThrottlingException: Rate exceeded";

/// The CodeCommit fake, except that the calls named in `throttled` answer as CodeCommit's adapter words a throttle.
struct Throttling {
    inner: FakeCodeCommit,
    throttled: Vec<&'static str>,
    /// The text GetRepository fails with when it is named in `throttled`.
    get_repository_text: String,
}

impl Throttling {
    fn fail(&self, op: &str, text: &str) -> Result<(), DeliveryError> {
        if self.throttled.contains(&op) {
            return Err(DeliveryError::unavailable(text));
        }
        Ok(())
    }
}

impl CodeCommit for Throttling {
    async fn get_repository(&self, name: &str) -> Result<Option<RepoMeta>, DeliveryError> {
        self.fail("GetRepository", &self.get_repository_text)?;
        self.inner.get_repository(name).await
    }
    async fn create_repository(
        &self,
        name: &str,
        description: &str,
        tags: &[(String, String)],
    ) -> Result<Created, DeliveryError> {
        self.fail(
            "CreateRepository",
            "CodeCommit CreateRepository: service error: TooManyRequestsException: Too many requests",
        )?;
        self.inner.create_repository(name, description, tags).await
    }
    async fn create_branch(
        &self,
        repository: &str,
        branch: &str,
        commit_id: &str,
    ) -> Result<Created, DeliveryError> {
        self.inner
            .create_branch(repository, branch, commit_id)
            .await
    }
    async fn update_default_branch(
        &self,
        repository: &str,
        branch: &str,
    ) -> Result<(), DeliveryError> {
        self.inner.update_default_branch(repository, branch).await
    }
    async fn create_pull_request(
        &self,
        pr: &NewPullRequest,
    ) -> Result<PullRequestInfo, DeliveryError> {
        self.inner.create_pull_request(pr).await
    }
    async fn get_pull_request(
        &self,
        pull_request_id: &str,
    ) -> Result<PullRequestInfo, DeliveryError> {
        self.inner.get_pull_request(pull_request_id).await
    }
    async fn create_approval_rule(
        &self,
        pull_request_id: &str,
        name: &str,
        content: &str,
    ) -> Result<Created, DeliveryError> {
        self.inner
            .create_approval_rule(pull_request_id, name, content)
            .await
    }
    async fn post_comment(&self, c: &NewComment) -> Result<(), DeliveryError> {
        self.inner.post_comment(c).await
    }
    async fn close_pull_request(&self, pull_request_id: &str) -> Result<(), DeliveryError> {
        self.inner.close_pull_request(pull_request_id).await
    }
    async fn get_folder(
        &self,
        repository: &str,
        commit: &str,
        path: &str,
    ) -> Result<FolderListing, DeliveryError> {
        self.inner.get_folder(repository, commit, path).await
    }
}

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    gw: Gateway<Throttling, FakeAllowlist, MemBlobs, LocalRemotes>,
    /// Every pause git's tries (`git_tries`, issue 1430) asked for; none of them passed on the wall clock.
    pauses: Arc<Mutex<Vec<Duration>>>,
}

/// The gateway over the fake, with `FIXTURE` published, its calls in `throttled` throttled and the git `git` makes under the scratch root.
fn world(throttled: Vec<&'static str>, git: Option<&dyn Fn(&Path) -> PathBuf>) -> World {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let remotes_dir = root.join("codecommit");
    let work = root.join("work");
    let home = root.join("home");
    for d in [&remotes_dir, &work, &home] {
        std::fs::create_dir_all(d).unwrap();
    }
    let (target, _) = work_repo(&root, "target-work", &[&[("app.py", "print('app')\n")]]);
    publish(&target, &remotes_dir, FIXTURE);
    let bin = git.map_or_else(|| PathBuf::from("git"), |make| make(&root));
    let (git, pauses) = hand_driven_git(bin, &home);
    let gw = Gateway {
        codecommit: Throttling {
            inner: FakeCodeCommit::new(&remotes_dir),
            throttled,
            get_repository_text: THROTTLE.into(),
        },
        allowlist: FakeAllowlist::with(&[&format!("cc:{FIXTURE}"), "cc:hamh-e2e-new-20261216"]),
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

/// A try of a call the endpoint keeps busy takes this long on the hand-moved clock of [`hand_driven_git`]: under
/// [`GitTries::STANDARD`] (no try whose pause would end 600 s after the start) a call busy on every try is tried
/// [`BUSY_TRIES`] times, as `i1430_no_try_starts_past_the_bound_and_the_last_text_is_answered` counts.
const TRY_TAKES: Duration = Duration::from_secs(100);
/// The tries `git_tries` (issue 1430) makes of a call busy on every try, under [`TRY_TAKES`].
const BUSY_TRIES: u32 = 6;

/// A git over `bin` with the one retry layer of issue 1430 (`Git::with`: [`GitTries::STANDARD`]): each read of its clock moves it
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
        GitTries::STANDARD,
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

fn stage_of(target: &str) -> GatewayRequest {
    GatewayRequest::Stage(StageRequest {
        required_base_sha: None,
        run_id: RUN.into(),
        target: StageTarget::Repo(target.parse().unwrap()),
        base_ref: None,
        from_run: None,
        container_signals: None,
        read_repos: Vec::new(),
        fetch_branches: Vec::new(),
        fetch_branch_count: None,
        fetch_branches_sha256: None,
    })
}

fn stage() -> GatewayRequest {
    stage_of(&format!("cc:{FIXTURE}"))
}

/// A git in front of the real one whose first `fails` fetches end as the CodeCommit git endpoint ends a throttled fetch: `line`, then
/// git's own last line, exit 128. Every later fetch, and every other command, is git. It counts its fetches in `<root>/fetches`.
fn throttling_git(root: &Path, fails: u32, line: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = root.join("git-throttled");
    let count = root.join("fetches");
    let count = count.display();
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = fetch ]; then\n    n=0\n    [ -f '{count}' ] && read n < '{count}'\n    n=$((n + 1))\n    echo \"$n\" > '{count}'\n    if [ \"$n\" -le {fails} ]; then\n      echo \"{line}\" >&2\n      echo \"fatal: the remote end hung up unexpectedly\" >&2\n      exit 128\n    fi\n    break\n  fi\ndone\nexec git \"$@\"\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

fn fetches(root: &Path) -> u32 {
    std::fs::read_to_string(root.join("fetches"))
        .map(|s| s.trim().parse().unwrap())
        .unwrap_or(0)
}

const GIT_429: &str = "error: RPC failed; HTTP 429 curl 22 The requested URL returned error: 429";
const GIT_503: &str = "error: RPC failed; HTTP 503 curl 22 The requested URL returned error: 503";

fn error_of(r: Result<serde_json::Value, DeliveryError>) -> DeliveryError {
    match r {
        Err(e) => e,
        Ok(v) => panic!("the call answered {v}"),
    }
}

#[tokio::test]
async fn i1395b_a_get_repository_throttled_through_its_tries_answers_throttled_naming_the_call_and_the_repository()
 {
    let w = world(vec!["GetRepository"], None);
    let e = error_of(w.gw.handle(stage()).await);
    assert_eq!(e.error_type(), "Throttled", "{e}");
    let text = e.to_string();
    assert!(
        text.contains(&format!("CodeCommit GetRepository of {FIXTURE}")),
        "{text}"
    );
    assert!(text.contains("ThrottlingException"), "{text}");
    // Nothing was staged.
    assert!(w.gw.blobs.keys().is_empty(), "{:?}", w.gw.blobs.keys());
}

#[tokio::test]
async fn i1395b_a_git_fetch_answered_429_twice_then_served_stages_the_run() {
    let w = world(
        vec![],
        Some(&|root: &Path| throttling_git(root, 2, GIT_429)),
    );
    let out = w.gw.handle(stage()).await.unwrap();
    assert_eq!(
        fetches(&w.root),
        3,
        "two throttled fetches, then the one that served"
    );
    // The tries inside the call paused once before each try again, each under its ceiling of 1 s and 2 s (`GitTries::STANDARD`).
    let p = w.pauses.lock().unwrap().clone();
    assert_eq!(p.len(), 2, "{p:?}");
    assert!(
        p[0] <= GitTries::STANDARD.ceiling(1) && p[1] <= GitTries::STANDARD.ceiling(2),
        "{p:?}"
    );
    assert!(
        out["baseSha"].as_str().is_some_and(|s| s.len() == 40),
        "{out}"
    );
    assert!(
        w.gw.blobs
            .keys()
            .iter()
            .any(|k| k.ends_with("input/repo.bundle")),
        "{:?}",
        w.gw.blobs.keys()
    );
}

#[tokio::test]
async fn i1395b_a_git_fetch_throttled_through_its_tries_answers_throttled_naming_the_fetch() {
    for line in [GIT_429, GIT_503] {
        let w = world(vec![], Some(&|root: &Path| throttling_git(root, 100, line)));
        let e = error_of(w.gw.handle(stage()).await);
        assert_eq!(e.error_type(), "Throttled", "{line}: {e}");
        let text = e.to_string();
        assert!(
            text.contains(&format!("CodeCommit git fetch of {FIXTURE}")),
            "{text}"
        );
        assert!(
            fetches(&w.root) > 1,
            "{line}: the fetch was tried again inside the call"
        );
        // Issue 1430: git_tries tried it until the bound of the operation, under the clock of the test.
        assert_eq!(fetches(&w.root), BUSY_TRIES, "{line}");
        assert!(w.gw.blobs.keys().is_empty(), "{:?}", w.gw.blobs.keys());
    }
}

#[tokio::test]
async fn i1395b_a_create_repository_throttled_answers_throttled_at_new_repo() {
    let w = world(vec!["CreateRepository"], None);
    let e = error_of(
        w.gw.handle(GatewayRequest::NewRepo(NewRepoRequest {
            run_id: RUN.into(),
            target: "cc:hamh-e2e-new-20261216".parse().unwrap(),
        }))
        .await,
    );
    assert_eq!(e.error_type(), "Throttled", "{e}");
    assert!(
        e.to_string()
            .contains("CodeCommit CreateRepository of hamh-e2e-new-20261216"),
        "{e}"
    );
}

#[tokio::test]
async fn i1395b_a_throttle_answers_throttled_while_a_refused_name_and_an_access_denial_keep_their_types()
 {
    let w = world(vec!["GetRepository"], None);
    assert_eq!(
        error_of(w.gw.handle(stage()).await).error_type(),
        "Throttled"
    );
    // A name outside the stage's rule is refused before any call, as before.
    let e = error_of(w.gw.handle(stage_of("cc:python-calc")).await);
    assert_eq!(e.error_type(), "Refused", "{e}");
    // An access denial is no throttle: it stays `Unavailable`, which the run machine retries a few times and then blocks on.
    let mut w = world(vec!["GetRepository"], None);
    w.gw.codecommit.get_repository_text =
        "CodeCommit GetRepository: service error: AccessDeniedException: not authorized".into();
    let e = error_of(w.gw.handle(stage()).await);
    assert_eq!(e.error_type(), "Unavailable", "{e}");
    // A repository that does not exist is refused, as before.
    let w = world(vec![], None);
    let e = error_of(w.gw.handle(stage_of("cc:hamh-e2e-missing")).await);
    assert_eq!(e.error_type(), "Refused", "{e}");
}

#[tokio::test]
async fn i1395b_push_pr_keeps_a_throttle_unavailable_so_the_run_machine_retries_it() {
    // Only planning answers `Throttled`; the delivery's own throttle stays `Unavailable`, which PushPullRequest retries.
    let w = world(vec!["GetRepository"], None);
    let req: GatewayRequest = serde_json::from_value(serde_json::json!({
        "operation": "push-pr", "runId": RUN, "target": format!("cc:{FIXTURE}"), "headSha": "a".repeat(40),
        "title": "ham: t", "description": "d",
    }))
    .unwrap();
    let e = error_of(w.gw.handle(req).await);
    assert_eq!(e.error_type(), "Unavailable", "{e}");
}
