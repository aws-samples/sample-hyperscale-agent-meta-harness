//! Issue 1430: six fix rounds ended blocked in delivery because the CodeCommit git endpoint answered HTTP 429 (`git fetch: error: RPC
//! failed; HTTP 429 curl 22 The requested URL returned error: 429 | fatal: the remote end hung up ...`), and no git call was tried again.
//! A git call of repo-gateway that reaches a remote (fetch, ls-remote, push) is now tried again inside the call when git's error text
//! shows HTTP 429 or a 5xx answer of the endpoint, with full-jitter pauses under doubling ceilings and one time bound shared by the
//! operation. Real git runs through a stand-in program this file writes under TMPDIR: for the remote calls it is told to fail it writes
//! the text a test gives to stderr and exits 128, and otherwise it runs the real git. The remotes are local bare repositories. No
//! network and no real wait: the clock moves by hand and the pauses are recorded.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::checks::harness_ref;
use delivery::codecommit_reads::PauseFuture;
use delivery::credential::GitCredential;
use delivery::error::DeliveryError;
use delivery::gateway::{Gateway, GatewayRequest, StageTarget};
use delivery::git::{Git, Remote};
use delivery::git_tries::{GitTries, codecommit_repository, endpoint_busy, within_operation};
use harness_protocol::target::RunTarget;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A made-up run id.
const RUN_ID: &str = "01MA1430GXT4RYQ5Z6W7V8B9CD";
/// The `statusReason` of the six runs of the issue, as the run records show it (cut by the run record).
const STATUS_REASON: &str = "blocked: unavailable: git fetch: error: RPC failed; HTTP 429 curl 22 The requested URL returned error: 429 | fatal: the remote end hung up u";
/// What git wrote to stderr for those runs.
const BUSY_429: &str = "error: RPC failed; HTTP 429 curl 22 The requested URL returned error: 429\nfatal: the remote end hung up unexpectedly\n";
const BUSY_503: &str = "error: RPC failed; HTTP 503 curl 22 The requested URL returned error: 503\nfatal: the remote end hung up unexpectedly\n";
const DENIED_401: &str = "fatal: unable to access 'https://example.invalid/v1/repos/x/': The requested URL returned error: 401\n";
const DENIED_403: &str = "fatal: unable to access 'https://example.invalid/v1/repos/x/': The requested URL returned error: 403\n";
const NOT_FOUND: &str = "fatal: repository 'https://example.invalid/v1/repos/x/' not found\n";
const MAIN: &str = "+refs/heads/main:refs/heads/main";

// ---- the clock, the pauses and the log of a test ------------------------------------------

/// A clock the test moves by hand: a read answers the next scripted instant while one is left (and moves the clock there), else the
/// clock as it stands, then moves it on by `step` (the time a try takes). Each pause moves it on by its length; the pauses are recorded
/// and take no time.
struct Time {
    start: Instant,
    now: Mutex<Duration>,
    step: Duration,
    script: Mutex<Vec<Duration>>,
    pauses: Mutex<Vec<Duration>>,
    lines: Mutex<Vec<String>>,
}

impl Time {
    fn new(step: Duration) -> Arc<Time> {
        Self::scripted(step, &[])
    }
    fn scripted(step: Duration, script: &[u64]) -> Arc<Time> {
        Arc::new(Time {
            start: Instant::now(),
            now: Mutex::new(Duration::ZERO),
            step,
            script: Mutex::new(
                script
                    .iter()
                    .rev()
                    .map(|s| Duration::from_secs(*s))
                    .collect(),
            ),
            pauses: Mutex::default(),
            lines: Mutex::default(),
        })
    }
    fn set(&self, at: Duration) {
        *self.now.lock().unwrap() = at;
    }
    fn pauses(&self) -> Vec<Duration> {
        self.pauses.lock().unwrap().clone()
    }
    fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }
}

/// The stand-in git, shell builtins and git only. Its remote calls (fetch, ls-remote or push) are counted from 1; call `n` writes the text of `answers/<n>` (else of
/// `answers/rest`, when there is one) to stderr and exits 128, after it ran the real git when `land` is set (the call reached the
/// remote and its answer was lost). A call with no text runs the real git, as does every other git command.
struct StandIn {
    dir: PathBuf,
    bin: PathBuf,
}

const STAND_IN: &str = r#"#!/bin/sh
d=${0%/*}
for a in "$@"; do
  case "$a" in
    fetch|ls-remote|push)
      n=0
      [ -f "$d/count" ] && read -r n < "$d/count"
      n=$((n + 1))
      echo "$n" > "$d/count"
      f="$d/answers/$n"
      [ -f "$f" ] || f="$d/answers/rest"
      if [ -f "$f" ]; then
        if [ -f "$d/land" ]; then git "$@" >/dev/null 2>&1; fi
        while IFS= read -r l; do printf '%s\n' "$l" >&2; done < "$f"
        exit 128
      fi
      break ;;
  esac
done
exec git "$@"
"#;

impl StandIn {
    fn new(root: &Path) -> StandIn {
        use std::os::unix::fs::PermissionsExt;
        let dir = root.join("stand-in");
        std::fs::create_dir_all(dir.join("answers")).unwrap();
        let bin = dir.join("git");
        std::fs::write(&bin, STAND_IN).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        StandIn { dir, bin }
    }
    /// The first `n` remote calls are answered `text`.
    fn first(root: &Path, n: u32, text: &str) -> StandIn {
        let s = Self::new(root);
        for i in 1..=n {
            s.answer(i, text);
        }
        s
    }
    fn answer(&self, n: u32, text: &str) {
        std::fs::write(self.dir.join("answers").join(n.to_string()), text).unwrap();
    }
    fn rest(&self, text: &str) {
        std::fs::write(self.dir.join("answers").join("rest"), text).unwrap();
    }
    fn land(&self) {
        std::fs::write(self.dir.join("land"), "").unwrap();
    }
    /// The remote calls the stand-in saw.
    fn calls(&self) -> u32 {
        std::fs::read_to_string(self.dir.join("count")).map_or(0, |s| s.trim().parse().unwrap())
    }
}

/// The git of a test: the stand-in, the standard tries, and the clock, pause and log of `t`.
fn git_of(s: &StandIn, home: &Path, t: &Arc<Time>) -> Git {
    let (c, p, l) = (t.clone(), t.clone(), t.clone());
    Git::with(
        &s.bin,
        home,
        GitTries::STANDARD,
        move || {
            let mut now = c.now.lock().unwrap();
            if let Some(at) = c.script.lock().unwrap().pop() {
                *now = at;
            }
            let at = c.start + *now;
            *now += c.step;
            at
        },
        move |d: Duration| -> PauseFuture {
            p.pauses.lock().unwrap().push(d);
            *p.now.lock().unwrap() += d;
            Box::pin(async {})
        },
        move |line: &str| l.lines.lock().unwrap().push(line.to_string()),
    )
}

/// A scratch with a bare remote that holds `main` with one commit, the work repository it came from, an empty bare repository to fetch
/// into, and a home.
struct Place {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    work: PathBuf,
    remote: PathBuf,
    local: PathBuf,
    home: PathBuf,
    sha: String,
}

fn place() -> Place {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let (work, shas) = work_repo(&root, "work", &[&[("app.py", "print('app')\n")]]);
    let remotes = root.join("remotes");
    std::fs::create_dir_all(&remotes).unwrap();
    let remote = publish(&work, &remotes, "neutral-label");
    let local = root.join("local.git");
    std::fs::create_dir_all(&local).unwrap();
    git(&local, &["init", "-q", "--bare", "."]);
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    Place {
        _tmp: tmp,
        root,
        work,
        remote,
        local,
        home,
        sha: shas[0].clone(),
    }
}

/// The remote of `p` with a credential made at run time, so the test can tell that the log line holds neither part.
fn remote_of(p: &Place) -> (Remote, GitCredential) {
    let n = std::process::id();
    let cred = GitCredential {
        username: format!("user-{n}-stand-in"),
        password: format!("pass-{n}-stand-in"),
    };
    (
        Remote {
            url: p.remote.display().to_string(),
            credential: Some(cred.clone()),
        },
        cred,
    )
}

/// Each recorded pause is at most the ceiling of its try (1 s, 2 s, 4 s, ...).
fn under_ceilings(pauses: &[Duration]) {
    for (n, p) in pauses.iter().enumerate() {
        let failed = u32::try_from(n + 1).unwrap();
        assert!(
            *p <= GitTries::STANDARD.ceiling(failed),
            "pause {failed}: {p:?}"
        );
    }
}

/// The one log line of `t`, checked to hold no URL, no credential and none of git's own text.
fn one_line(t: &Time, p: &Place, cred: &GitCredential) -> Value {
    let lines = t.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let raw = &lines[0];
    let url = p.remote.display().to_string();
    for word in [
        url.as_str(),
        "example.invalid",
        cred.username.as_str(),
        cred.password.as_str(),
        "RPC failed",
        "requested URL",
        "hung up",
        "not found",
        "curl",
    ] {
        assert!(!raw.contains(word), "{word:?} in {raw}");
    }
    let line: Value = serde_json::from_str(raw).unwrap();
    assert!(
        line["diagnostic"].as_str().is_some_and(|s| !s.is_empty()),
        "{line}"
    );
    line
}

fn unavailable<T: std::fmt::Debug>(r: Result<T, DeliveryError>) -> String {
    match r {
        Err(DeliveryError::Unavailable(m)) => m,
        other => panic!("not Unavailable: {other:?}"),
    }
}

/// Runs one remote call of `call` (`fetch`, `ls-remote` or `push`) of `g` against the remote of `p`.
async fn one_call(g: &Git, p: &Place, remote: &Remote, call: &str) -> Result<(), DeliveryError> {
    match call {
        "fetch" => g.fetch(&p.local, remote, &[MAIN]).await,
        "ls-remote" => {
            let sha = g.ls_remote(&p.local, remote, "refs/heads/main").await?;
            assert_eq!(sha.as_deref(), Some(p.sha.as_str()));
            Ok(())
        }
        _ => {
            let hr = harness_ref(RUN_ID).unwrap();
            g.push(&p.work, remote, &p.sha, &hr).await?;
            assert_eq!(git(&p.remote, &["rev-parse", hr.as_str()]), p.sha);
            Ok(())
        }
    }
}

const CALLS: [&str; 3] = ["fetch", "ls-remote", "push"];

// ---- which answers are tried again -------------------------------------------------------

#[test]
fn i1430_the_issue_status_reason_and_the_busy_answers_are_tried_again() {
    assert!(endpoint_busy(STATUS_REASON), "the issue's own text");
    assert!(endpoint_busy(BUSY_429));
    assert!(endpoint_busy(BUSY_503));
    for code in [429, 500, 502, 503, 504] {
        assert!(
            endpoint_busy(&format!(
                "error: RPC failed; HTTP {code} curl 22 The requested URL returned error: {code}"
            )),
            "{code}"
        );
        assert!(
            endpoint_busy(&format!(
                "fatal: unable to access 'https://h/': The requested URL returned error: {code}"
            )),
            "curl's words alone, {code}"
        );
        assert!(
            endpoint_busy(&format!("error: RPC failed; HTTP {code}")),
            "git's words alone, {code}"
        );
    }
}

#[test]
fn i1430_every_other_failure_is_answered_at_once() {
    for text in [
        DENIED_401,
        DENIED_403,
        NOT_FOUND,
        "error: RPC failed; HTTP 401 curl 22 The requested URL returned error: 401",
        "error: RPC failed; HTTP 404 curl 22 The requested URL returned error: 404",
        "error: RPC failed; HTTP 501 curl 22 The requested URL returned error: 501",
        "The requested URL returned error: 4290",
        "error: RPC failed; HTTP 5030",
        " ! [rejected]        abc -> refs/heads/harness/x (non-fast-forward)",
        "fatal: couldn't find remote ref refs/heads/main",
        "fatal: '/no/such/path' does not appear to be a git repository",
        "fatal: the remote end hung up unexpectedly",
        "",
    ] {
        assert!(!endpoint_busy(text), "{text:?}");
    }
}

#[test]
fn i1430_the_standard_pauses_double_from_1_s_to_20_s_inside_600_s_of_the_operation() {
    let t = GitTries::STANDARD;
    let ceilings: Vec<u64> = (1..=8).map(|n| t.ceiling(n).as_secs()).collect();
    assert_eq!(ceilings, [1, 2, 4, 8, 16, 20, 20, 20]);
    assert_eq!(t.ceiling(60), Duration::from_secs(20));
    // The function's 900 s timeout less 300 s kept for the rest of the operation.
    assert_eq!(t.bound, Duration::from_secs(900 - 300));
}

#[test]
fn i1430_the_log_names_a_codecommit_repository_and_nothing_else() {
    assert_eq!(
        codecommit_repository(
            "https://git-codecommit.us-west-2.amazonaws.com/v1/repos/hamh-e2e-neutral"
        ),
        Some("hamh-e2e-neutral")
    );
    for url in [
        "/tmp/remotes/hamh-e2e-neutral.git",
        "https://example.invalid/v1/repos/hamh-e2e-neutral",
        "https://git-codecommit.us-west-2.amazonaws.com/v1/repos/",
        "https://git-codecommit.us-west-2.amazonaws.com/v1/repos/a/b",
    ] {
        assert_eq!(codecommit_repository(url), None, "{url}");
    }
}

// ---- fetch, ls-remote and push pass after busy answers ----------------------------------

/// `call` answered `text` on its first `busy` tries passes on the next, after `busy` jittered pauses, and logs one line.
async fn passes_after(call: &str, busy: u32, text: &str) {
    let p = place();
    let s = StandIn::first(&p.root, busy, text);
    let t = Time::new(Duration::ZERO);
    let g = git_of(&s, &p.home, &t);
    let (remote, cred) = remote_of(&p);
    one_call(&g, &p, &remote, call).await.unwrap();
    assert_eq!(s.calls(), busy + 1, "{call}");
    let pauses = t.pauses();
    assert_eq!(pauses.len(), usize::try_from(busy).unwrap(), "{call}");
    under_ceilings(&pauses);
    let line = one_line(&t, &p, &cred);
    assert_eq!(line["gitRemoteCall"], call);
    assert_eq!(
        line["repository"],
        Value::Null,
        "a local path names no CodeCommit repository"
    );
    assert_eq!(line["gitRemoteTries"], busy + 1);
    assert_eq!(line["gitRemoteOutcome"], "answered");
}

#[tokio::test]
async fn i1430_a_fetch_answered_429_twice_passes_on_the_third_try() {
    passes_after("fetch", 2, BUSY_429).await;
}

#[tokio::test]
async fn i1430_an_ls_remote_answered_429_twice_passes_on_the_third_try() {
    passes_after("ls-remote", 2, BUSY_429).await;
}

#[tokio::test]
async fn i1430_a_push_answered_429_twice_passes_on_the_third_try() {
    passes_after("push", 2, BUSY_429).await;
}

#[tokio::test]
async fn i1430_each_remote_call_answered_503_once_passes_on_the_second_try() {
    for call in CALLS {
        passes_after(call, 1, BUSY_503).await;
    }
}

#[tokio::test]
async fn i1430_a_push_that_landed_before_its_429_passes_on_the_next_try() {
    let p = place();
    let s = StandIn::first(&p.root, 1, BUSY_429);
    s.land();
    let t = Time::new(Duration::ZERO);
    let g = git_of(&s, &p.home, &t);
    let (remote, _) = remote_of(&p);
    one_call(&g, &p, &remote, "push").await.unwrap();
    assert_eq!(s.calls(), 2);
}

// ---- the answers no try changes ---------------------------------------------------------

#[tokio::test]
async fn i1430_a_401_a_403_and_a_missing_repository_are_answered_after_one_try() {
    for text in [DENIED_401, DENIED_403, NOT_FOUND] {
        for call in CALLS {
            let p = place();
            let s = StandIn::new(&p.root);
            s.rest(text);
            let t = Time::new(Duration::ZERO);
            let g = git_of(&s, &p.home, &t);
            let (remote, _) = remote_of(&p);
            let m = unavailable(one_call(&g, &p, &remote, call).await);
            assert!(m.starts_with(&format!("git {call}: ")), "{m}");
            assert!(m.contains(text.trim()), "{m}");
            assert_eq!(s.calls(), 1, "{call} {text}");
            assert!(t.pauses().is_empty(), "{call} {text}");
            assert!(
                t.lines().is_empty(),
                "one try writes no line: {call} {text}"
            );
        }
    }
}

#[tokio::test]
async fn i1430_a_refusal_after_busy_answers_ends_the_tries_and_says_refused() {
    let p = place();
    let s = StandIn::first(&p.root, 2, BUSY_429);
    s.rest(DENIED_403);
    let t = Time::new(Duration::ZERO);
    let g = git_of(&s, &p.home, &t);
    let (remote, cred) = remote_of(&p);
    let m = unavailable(one_call(&g, &p, &remote, "fetch").await);
    assert!(m.contains("returned error: 403"), "{m}");
    assert_eq!(s.calls(), 3);
    assert_eq!(t.pauses().len(), 2);
    let line = one_line(&t, &p, &cred);
    assert_eq!(line["gitRemoteTries"], 3);
    assert_eq!(line["gitRemoteOutcome"], "refused");
}

// ---- the bound --------------------------------------------------------------------------

#[tokio::test]
async fn i1430_no_try_starts_past_the_bound_and_the_last_text_is_answered() {
    let p = place();
    let s = StandIn::new(&p.root);
    s.rest(BUSY_429);
    // Each read of the clock moves it on by 100 s: a try takes long while the endpoint is busy. The first read is the start of the
    // call (nothing stamped an operation), each later one comes after a busy answer: the pause after the fifth ends at 500 s and some
    // part of 31 s, inside the bound; a sixth would end at 600 s or later.
    let t = Time::new(Duration::from_secs(100));
    let g = git_of(&s, &p.home, &t);
    let (remote, cred) = remote_of(&p);
    let m = unavailable(one_call(&g, &p, &remote, "fetch").await);
    assert!(m.starts_with("git fetch: "), "{m}");
    assert!(m.contains("HTTP 429"), "the last text: {m}");
    assert_eq!(s.calls(), 6);
    let pauses = t.pauses();
    assert_eq!(pauses.len(), 5);
    under_ceilings(&pauses);
    let mut at = Duration::ZERO;
    for pause in &pauses {
        at += Duration::from_secs(100) + *pause;
        assert!(at < Duration::from_secs(600), "a pause ends at {at:?}");
    }
    let line = one_line(&t, &p, &cred);
    assert_eq!(line["gitRemoteCall"], "fetch");
    assert_eq!(line["gitRemoteTries"], 6);
    assert_eq!(line["gitRemoteOutcome"], "unavailable");
}

#[tokio::test]
async fn i1430_a_call_of_an_operation_already_at_its_bound_starts_no_second_try() {
    let p = place();
    let s = StandIn::new(&p.root);
    s.rest(BUSY_429);
    let t = Time::new(Duration::ZERO);
    let g = git_of(&s, &p.home, &t);
    let (remote, _) = remote_of(&p);
    // The operation started 600 s before this call.
    let start = t.start;
    t.set(Duration::from_secs(600));
    let m = unavailable(within_operation(start, one_call(&g, &p, &remote, "fetch")).await);
    assert!(m.contains("HTTP 429"), "{m}");
    assert_eq!(s.calls(), 1);
    assert!(t.pauses().is_empty());
    assert!(t.lines().is_empty());
}

#[tokio::test]
async fn i1430_the_bound_is_shared_by_the_git_calls_of_one_gateway_operation() {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let remotes_dir = root.join("codecommit");
    let work = root.join("work");
    let home = root.join("home");
    for d in [&remotes_dir, &work, &home] {
        std::fs::create_dir_all(d).unwrap();
    }
    let (target_work, shas) = work_repo(&root, "target-work", &[&[("app.py", "print('app')\n")]]);
    git(&target_work, &["branch", "feature", &shas[0]]);
    publish(&target_work, &remotes_dir, FIXTURE);
    // The stage asks for `feature` with ls-remote (remote call 1, busy; call 2 answers), then fetches the base (remote call 3, busy).
    // The clock: `handle` stamps the operation at 0 s, the ls-remote reads 10 s after its busy answer and tries again, the fetch reads
    // 600 s after its own: the operation reached its bound, so the fetch starts no second try, though the fetch itself began long after
    // the operation did and its own first try would allow one.
    let s = StandIn::new(&root);
    s.answer(1, BUSY_429);
    s.answer(3, BUSY_429);
    let t = Time::scripted(Duration::ZERO, &[0, 10, 600]);
    let gw = Gateway {
        codecommit: FakeCodeCommit::new(&remotes_dir),
        allowlist: FakeAllowlist::with(&[&format!("cc:{FIXTURE}")]),
        blobs: MemBlobs::default(),
        remotes: LocalRemotes::new(&remotes_dir),
        git: git_of(&s, &home, &t),
        stage: "live".into(),
        owner: "team-a".into(),
        bucket: BUCKET.into(),
        work_root: work,
        gitleaks_bin: common_gitleaks_bin(),
        clock: || 1_790_337_600,
        repo_names: Default::default(),
        throttle: Default::default(),
    };
    let GatewayRequest::Stage(mut r) = serde_json::from_value::<GatewayRequest>(json!({
        "operation": "stage", "runId": RUN_ID, "target": format!("cc:{FIXTURE}"), "baseRef": "main", "fetchBranches": ["feature"]
    }))
    .unwrap() else {
        panic!("a stage request")
    };
    r.target = StageTarget::Run(RunTarget::Repo {
        repo: format!("cc:{FIXTURE}").parse().unwrap(),
    });
    // Issue 1395 part two: at planning (`stage`) the busy answer git_tries leaves at the bound is `Throttled`, naming the fetch and the
    // repository (`throttle::at_planning`), so the run machine waits instead of blocking.
    let m = match gw.handle(GatewayRequest::Stage(r)).await {
        Err(DeliveryError::Throttled(m)) => m,
        other => panic!("not Throttled: {other:?}"),
    };
    assert!(
        m.starts_with(&format!("CodeCommit git fetch of {FIXTURE}: ")) && m.contains("HTTP 429"),
        "{m}"
    );
    assert_eq!(s.calls(), 3);
    assert_eq!(t.pauses().len(), 1);
    let lines = t.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    let line: Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(line["gitRemoteCall"], "ls-remote");
    assert_eq!(line["gitRemoteTries"], 2);
    assert_eq!(line["gitRemoteOutcome"], "answered");
    assert!(gw.blobs.keys().is_empty(), "nothing was written");
}

#[tokio::test]
async fn i1430_the_line_of_a_codecommit_remote_names_the_repository_and_not_the_url() {
    let p = place();
    // The stand-in answers every call itself (429, then 403), so the CodeCommit URL never reaches a real git or a network.
    let s = StandIn::first(&p.root, 1, BUSY_429);
    s.rest(DENIED_403);
    let t = Time::new(Duration::ZERO);
    let g = git_of(&s, &p.home, &t);
    let url = "https://git-codecommit.us-west-2.amazonaws.com/v1/repos/hamh-e2e-neutral";
    let (mut remote, cred) = remote_of(&p);
    remote.url = url.to_string();
    let m = unavailable(g.ls_remote(&p.local, &remote, "refs/heads/main").await);
    assert!(m.contains("returned error: 403"), "{m}");
    assert_eq!(s.calls(), 2);
    let line = one_line(&t, &p, &cred);
    assert!(!t.lines()[0].contains(url), "{line}");
    assert!(!t.lines()[0].contains("amazonaws"), "{line}");
    assert_eq!(line["repository"], "hamh-e2e-neutral");
    assert_eq!(line["gitRemoteCall"], "ls-remote");
    assert_eq!(line["gitRemoteOutcome"], "refused");
}

#[tokio::test]
async fn i1430_the_lambdas_git_pauses_for_real_and_answers_after_a_busy_answer() {
    // The git of the Lambda (`Git::new`): the system clock, tokio's sleep (at most 1 s here) and the line on standard output.
    let p = place();
    let s = StandIn::first(&p.root, 1, BUSY_503);
    let g = Git::new(&s.bin, &p.home);
    assert!(format!("{g:?}").contains("GitTries"), "{g:?}");
    let (remote, _) = remote_of(&p);
    let started = Instant::now();
    one_call(&g, &p, &remote, "fetch").await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(s.calls(), 2);
}

#[tokio::test]
async fn i1430_a_git_that_cannot_start_on_a_later_try_ends_the_tries_with_one_line() {
    let p = place();
    let s = StandIn::first(&p.root, 1, BUSY_429);
    let t = Time::new(Duration::ZERO);
    let (l, bin) = (t.clone(), s.bin.clone());
    // The pause after the busy answer takes the stand-in away, so the second try cannot start git at all.
    let g = Git::with(
        &s.bin,
        &p.home,
        GitTries::STANDARD,
        Instant::now,
        move |_d: Duration| -> PauseFuture {
            std::fs::rename(&bin, bin.with_extension("gone")).unwrap();
            Box::pin(async {})
        },
        move |line: &str| l.lines.lock().unwrap().push(line.to_string()),
    );
    let (remote, cred) = remote_of(&p);
    let m = unavailable(one_call(&g, &p, &remote, "fetch").await);
    assert!(m.starts_with("git fetch: "), "{m}");
    assert_eq!(s.calls(), 1);
    let line = one_line(&t, &p, &cred);
    assert_eq!(line["gitRemoteCall"], "fetch");
    assert_eq!(line["gitRemoteTries"], 2);
    assert_eq!(
        line["gitRemoteOutcome"], "unavailable",
        "git did not start: no answer refused the call"
    );
}
