//! Issue 1413: `push-pr` tries a throttled CreatePullRequest again inside the call, with full jitter under a ceiling of 5, 10, 20, 40,
//! 80, 80, ... s, within the bound `HAMH_DELIVERY_THROTTLE_WAIT_S` and before the invocation's deadline; every other error is answered at
//! once. The push is tried again by the one git layer (`git_tries`, issue 1430) alone, never by this wait. After the push answered, every
//! error keeps its variant and starts with the note that the branch was pushed. The waits here and the git of each world record their
//! pauses and move a clock by hand: no test sleeps.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::codecommit_reads::PauseFuture;
use delivery::error::DeliveryError;
use delivery::follow_up::FollowUp;
use delivery::gateway::{Gateway, GatewayRequest, PushPrRequest};
use delivery::git::Git;
use delivery::git_tries::GIT_TRIES;
use delivery::lambda::{Config, gateway_event_by};
use delivery::throttle::{
    Budget, DEFAULT_THROTTLE_WAIT_S, Step, ThrottleWait, Where, admits, ceiling_ms, is_throttled,
};
use harness_protocol::delivery_problem::{DeliveryStep, of_failure, pushed_note};
use harness_protocol::store::s3::verified_bundle_key;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const AT: u64 = 1_790_337_600;
/// The earlier run of the follow-up case.
const OLD: &str = "01K5ZQ4T8M3N6P7R9S0V1W2X4Z";
/// A service text the log line must never carry.
const SERVICE_TEXT: &str = "Rate exceeded for account principal 7a1c";
/// The time one git try takes on the hand-moved clock of a world's git, in milliseconds.
const GIT_TRY_MS: u64 = 10_000;

/// What a test wait recorded: the pauses (ms), the ceilings the jitter was asked for, the log lines; and the clock it moves (ms).
#[derive(Clone, Default)]
struct Seen {
    clock: Arc<Mutex<u64>>,
    pauses: Arc<Mutex<Vec<u64>>>,
    ceilings: Arc<Mutex<Vec<u64>>>,
    lines: Arc<Mutex<Vec<String>>>,
}

impl Seen {
    fn pauses(&self) -> Vec<u64> {
        self.pauses.lock().unwrap().clone()
    }
    fn lines(&self) -> Vec<Value> {
        self.lines
            .lock()
            .unwrap()
            .iter()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
    fn advance(&self, ms: u64) {
        *self.clock.lock().unwrap() += ms;
    }
    fn now(&self) -> u64 {
        *self.clock.lock().unwrap()
    }
}

/// A wait with the bound `bound_s` whose jitter answers `jitter(ceiling)`; a pause moves the clock by its length.
fn wait(bound_s: u64, jitter: fn(u64) -> u64) -> (ThrottleWait, Seen) {
    let seen = Seen::default();
    let (c1, c2, p, ce, l) = (
        seen.clock.clone(),
        seen.clock.clone(),
        seen.pauses.clone(),
        seen.ceilings.clone(),
        seen.lines.clone(),
    );
    let w = ThrottleWait::with(
        bound_s,
        Arc::new(move || *c1.lock().unwrap()),
        Arc::new(move |ms| {
            p.lock().unwrap().push(ms);
            *c2.lock().unwrap() += ms;
            Box::pin(async {})
        }),
        Arc::new(move |ceiling| {
            ce.lock().unwrap().push(ceiling);
            jitter(ceiling)
        }),
        Arc::new(move |line| l.lock().unwrap().push(line)),
    );
    (w, seen)
}

fn at(step: Step, deadline_ms: u64) -> Where<'static> {
    Where {
        step,
        run_id: RUN,
        repository: FIXTURE,
        deadline_ms,
    }
}

fn throttled() -> DeliveryError {
    DeliveryError::unavailable(format!(
        "CodeCommit CreatePullRequest: ThrottlingException: {SERVICE_TEXT}"
    ))
}

// ---- the marks, the ceilings and the admission -----------------------------------------------------------------------------------

#[test]
fn i1413_only_an_unavailable_error_with_a_throttle_mark_is_a_throttle() {
    for text in [
        "CodeCommit CreatePullRequest: ThrottlingException: slow down",
        "TooManyRequestsException",
        "service error: Rate exceeded",
        "git push: error: RPC failed; HTTP 429 curl 22 The requested URL returned error: 429",
        "git push: The requested URL returned error: 429",
    ] {
        assert!(is_throttled(&DeliveryError::unavailable(text)), "{text}");
    }
    for e in [
        DeliveryError::unavailable("git push: fatal: unable to access the remote: HTTP 503"),
        DeliveryError::unavailable("ReferenceDoesNotExistException: source"),
        DeliveryError::Refused("refused: ThrottlingException".into()),
        DeliveryError::invalid("Rate exceeded"),
        DeliveryError::AccessDenied("HTTP 429".into()),
        DeliveryError::StillFlagged("TooManyRequestsException".into()),
    ] {
        assert!(!is_throttled(&e), "{e:?}");
    }
}

#[test]
fn i1413_the_ceilings_are_5_10_20_40_80_80_seconds() {
    let got: Vec<u64> = (1..=8).map(ceiling_ms).collect();
    assert_eq!(
        got,
        [
            5_000, 10_000, 20_000, 40_000, 80_000, 80_000, 80_000, 80_000
        ]
    );
    assert_eq!(ceiling_ms(u32::MAX), 80_000);
}

#[test]
fn i1413_a_pause_is_admitted_within_the_bound_and_before_the_deadline_only() {
    assert!(admits(0, 5_000, 480, 0, 1_000, 900_000));
    assert!(
        admits(475_000, 5_000, 480, 0, 0, 900_000),
        "the bound itself"
    );
    assert!(
        !admits(475_001, 5_000, 480, 0, 0, 900_000),
        "past the bound"
    );
    assert!(!admits(0, 1, 0, 0, 0, 900_000), "the bound 0");
    // The pause plus twice the longest try must end before the deadline.
    assert!(admits(0, 5_000, 480, 0, 10_000, 25_001));
    assert!(!admits(0, 5_000, 480, 0, 10_000, 25_000));
}

// ---- the tries of one step -------------------------------------------------------------------------------------------------------

/// A step that answers `errors` in turn and then `Ok(n)`, the number of its tries; each try takes `try_ms` on the clock.
async fn tried(
    w: &ThrottleWait,
    seen: &Seen,
    deadline_ms: u64,
    budget: &mut Budget,
    errors: Vec<DeliveryError>,
    try_ms: u64,
) -> (Result<usize, DeliveryError>, usize) {
    let left = Mutex::new(errors.into_iter());
    let calls = Mutex::new(0usize);
    let out = w
        .run(at(Step::PullRequest, deadline_ms), budget, || {
            *calls.lock().unwrap() += 1;
            seen.advance(try_ms);
            let next = left.lock().unwrap().next();
            let n = *calls.lock().unwrap();
            async move {
                match next {
                    Some(e) => Err(e),
                    None => Ok(n),
                }
            }
        })
        .await;
    let n = *calls.lock().unwrap();
    (out, n)
}

#[tokio::test]
async fn i1413_an_error_that_is_no_throttle_is_answered_after_one_try() {
    for e in [
        DeliveryError::unavailable("git push: fatal: unable to access the remote: HTTP 503"),
        DeliveryError::Refused("refused: delivery conflict".into()),
        DeliveryError::invalid("CodeCommit CreatePullRequest: InvalidTitleException"),
    ] {
        let (w, seen) = wait(480, |c| c);
        let (out, n) = tried(
            &w,
            &seen,
            u64::MAX,
            &mut Budget::default(),
            vec![e.clone(), throttled()],
            0,
        )
        .await;
        assert_eq!(out.unwrap_err(), e);
        assert_eq!(n, 1);
        assert!(seen.pauses().is_empty());
        assert!(seen.lines().is_empty(), "a step tried once writes no line");
    }
}

#[tokio::test]
async fn i1413_the_bound_0_makes_one_try() {
    let (w, seen) = wait(0, |c| c);
    let (out, n) = tried(
        &w,
        &seen,
        u64::MAX,
        &mut Budget::default(),
        vec![throttled()],
        0,
    )
    .await;
    assert_eq!(out.unwrap_err(), throttled());
    assert_eq!(n, 1);
    assert!(seen.pauses().is_empty());
    assert_eq!(ThrottleWait::off().bound_s, 0);
    assert_eq!(
        ThrottleWait::default(),
        ThrottleWait::off(),
        "a gateway that names no wait makes no tries"
    );
}

#[tokio::test]
async fn i1413_each_pause_is_at_most_its_ceiling_and_the_pauses_stay_within_the_bound() {
    // A jitter that answers more than its ceiling is held to the ceiling.
    let (w, seen) = wait(400, |_| u64::MAX);
    let always: Vec<DeliveryError> = (0..50).map(|_| throttled()).collect();
    let (out, n) = tried(&w, &seen, u64::MAX, &mut Budget::default(), always, 0).await;
    assert_eq!(
        out.unwrap_err(),
        throttled(),
        "the last error, still Unavailable"
    );
    let ceilings = seen.ceilings.lock().unwrap().clone();
    assert_eq!(
        &ceilings[..7],
        [5_000, 10_000, 20_000, 40_000, 80_000, 80_000, 80_000]
    );
    let pauses = seen.pauses();
    for (p, c) in pauses.iter().zip(&ceilings) {
        assert!(p <= c, "{p} > {c}");
    }
    // 5 + 10 + 20 + 40 + 80 + 80 + 80 + 80 = 395 s; one more pause of 80 s would pass 400 s.
    assert_eq!(
        pauses,
        [
            5_000, 10_000, 20_000, 40_000, 80_000, 80_000, 80_000, 80_000
        ]
    );
    assert!(pauses.iter().sum::<u64>() <= 400_000);
    assert_eq!(n, 9);
    // A jitter of zero pauses not at all and still counts tries: the bound, never a count, ends them.
    let (w, seen) = wait(1, |_| 0);
    let few: Vec<DeliveryError> = (0..30).map(|_| throttled()).collect();
    let (out, n) = tried(&w, &seen, u64::MAX, &mut Budget::default(), few, 0).await;
    assert_eq!(out.unwrap(), 31);
    assert_eq!(n, 31);
}

#[tokio::test]
async fn i1413_no_try_is_admitted_that_would_end_past_the_deadline() {
    // Each try takes 10 s; the deadline is 60 s after the start. After try 1 (at 10 s): 5 + 2 * 10 ends at 35 s: admitted. After try 2
    // (at 25 s): 10 + 20 ends at 55 s: admitted. After try 3 (at 45 s): 20 + 20 would end at 85 s: no try.
    let (w, seen) = wait(480, |c| c);
    let always: Vec<DeliveryError> = (0..10).map(|_| throttled()).collect();
    let (out, n) = tried(&w, &seen, 60_000, &mut Budget::default(), always, 10_000).await;
    assert!(out.is_err());
    assert_eq!(n, 3);
    assert_eq!(seen.pauses(), [5_000, 10_000]);
    assert!(seen.now() < 60_000);
}

#[tokio::test]
async fn i1413_the_bound_is_summed_over_both_steps_of_a_call() {
    let (w, seen) = wait(30, |c| c);
    let mut budget = Budget::default();
    let (out, _) = tried(
        &w,
        &seen,
        u64::MAX,
        &mut budget,
        vec![throttled(), throttled()],
        0,
    )
    .await;
    assert_eq!(out.unwrap(), 3);
    assert_eq!(budget.paused_ms, 15_000);
    // The second step has 15 s left: 5 and 10 s, then no room for 20 s.
    let (out, n) = tried(
        &w,
        &seen,
        u64::MAX,
        &mut budget,
        (0..5).map(|_| throttled()).collect(),
        0,
    )
    .await;
    assert!(out.is_err());
    assert_eq!(n, 3);
    assert_eq!(seen.pauses(), [5_000, 10_000, 5_000, 10_000]);
    assert_eq!(budget.paused_ms, 30_000);
}

#[tokio::test]
async fn i1413_a_step_tried_more_than_once_writes_one_line_without_the_service_text() {
    let (w, seen) = wait(480, |c| c / 2);
    let (out, _) = tried(
        &w,
        &seen,
        u64::MAX,
        &mut Budget::default(),
        vec![throttled(), throttled()],
        0,
    )
    .await;
    assert_eq!(out.unwrap(), 3);
    let lines = seen.lines();
    assert_eq!(lines.len(), 1);
    let l = &lines[0];
    assert_eq!(l["runId"], RUN);
    assert_eq!(l["deliveryStep"], "pull-request");
    assert_eq!(l["repository"], FIXTURE);
    assert_eq!(l["deliveryTries"], 3);
    assert_eq!(l["deliveryThrottledS"], 8, "2.5 s and 5 s, rounded up");
    assert_eq!(l["deliveryTryOutcome"], "answered");
    assert!(l["diagnostic"].as_str().unwrap().ends_with("answered"));
    let raw = seen.lines.lock().unwrap()[0].clone();
    assert!(
        !raw.contains(SERVICE_TEXT) && !raw.contains("ThrottlingException"),
        "{raw}"
    );
    // A step that stays throttled and one that then fails for another reason name their outcome.
    let (w, seen) = wait(5, |c| c);
    let _ = tried(
        &w,
        &seen,
        u64::MAX,
        &mut Budget::default(),
        (0..5).map(|_| throttled()).collect(),
        0,
    )
    .await;
    assert_eq!(seen.lines()[0]["deliveryTryOutcome"], "throttled");
    let (w, seen) = wait(480, |c| c);
    let _ = tried(
        &w,
        &seen,
        u64::MAX,
        &mut Budget::default(),
        vec![throttled(), DeliveryError::invalid("no")],
        0,
    )
    .await;
    assert_eq!(seen.lines()[0]["deliveryTryOutcome"], "failed");
}

// ---- the setting ----------------------------------------------------------------------------------------------------------------

fn env_with(extra: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let mut e: std::collections::BTreeMap<String, String> = [
        ("BUCKET_NAME", BUCKET),
        ("TABLE_NAME", "hamh-live-harness"),
        ("HAMH_STAGE", "live"),
        ("HAMH_OWNER", "team-a"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    for (k, v) in extra {
        e.insert(k.to_string(), v.to_string());
    }
    move |k| e.get(k).cloned()
}

#[test]
fn i1413_the_setting_unset_is_480_and_a_value_of_900_or_a_word_is_refused_at_start() {
    let c = Config::from_lookup(env_with(&[])).unwrap();
    assert_eq!(c.throttle.bound_s, 480);
    assert_eq!(DEFAULT_THROTTLE_WAIT_S, 480);
    for (v, want) in [("0", 0), ("120", 120), ("899", 899)] {
        let c = Config::from_lookup(env_with(&[("HAMH_DELIVERY_THROTTLE_WAIT_S", v)])).unwrap();
        assert_eq!(c.throttle.bound_s, want, "{v}");
    }
    for bad in [
        "900",
        "3600",
        "ten",
        "",
        "+5",
        "-1",
        " 60",
        "60s",
        "99999999999999999999999",
    ] {
        let e =
            Config::from_lookup(env_with(&[("HAMH_DELIVERY_THROTTLE_WAIT_S", bad)])).unwrap_err();
        assert!(
            e.starts_with(&format!("HAMH_DELIVERY_THROTTLE_WAIT_S={bad:?} ")),
            "{e}"
        );
        assert_eq!(e.matches(". ").count(), 0, "one sentence: {e}");
        assert!(e.contains("900"), "{e}");
    }
}

// ---- push-pr over the fakes ------------------------------------------------------------------------------------------------------

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    remotes_dir: PathBuf,
    /// What the gateway's git recorded: its pauses, its log lines, and its own clock (ms since the start of the test).
    git_seen: GitSeen,
    gw: Gateway<FakeCodeCommit, FakeAllowlist, MemBlobs, LocalRemotes>,
}

/// The pauses (ms) and the log lines of the gateway's git, and the clock it moves by hand (ms since the start of the test).
#[derive(Clone, Default)]
struct GitSeen {
    clock: Arc<Mutex<u64>>,
    pauses: Arc<Mutex<Vec<u64>>>,
    lines: Arc<Mutex<Vec<String>>>,
}

impl GitSeen {
    fn pauses(&self) -> Vec<u64> {
        self.pauses.lock().unwrap().clone()
    }
    fn lines(&self) -> Vec<Value> {
        self.lines
            .lock()
            .unwrap()
            .iter()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

/// The git of a test world: `bin`, the standard tries of issue 1430, and a clock moved by hand: each read answers the clock and then moves
/// it on by [`GIT_TRY_MS`] (the time a try takes), and each pause moves it on by its length, is recorded and takes no real time. A push
/// that stays busy reaches the git bound of 600 s within 60 tries, at once.
fn git_of(bin: PathBuf, home: &Path, seen: &GitSeen) -> Git {
    let start = Instant::now();
    let (c, p, pc, l) = (
        seen.clock.clone(),
        seen.pauses.clone(),
        seen.clock.clone(),
        seen.lines.clone(),
    );
    Git::with(
        bin,
        home,
        GIT_TRIES,
        move || {
            let mut now = c.lock().unwrap();
            let at = start + Duration::from_millis(*now);
            *now += GIT_TRY_MS;
            at
        },
        move |d: Duration| -> PauseFuture {
            let ms = u64::try_from(d.as_millis()).unwrap();
            p.lock().unwrap().push(ms);
            *pc.lock().unwrap() += ms;
            Box::pin(async {})
        },
        move |line: &str| l.lock().unwrap().push(line.to_string()),
    )
}

fn world(git_bin: Option<&dyn Fn(&Path) -> PathBuf>, throttle: ThrottleWait) -> World {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let remotes_dir = root.join("codecommit");
    let work = root.join("work");
    let home = root.join("home");
    for d in [&remotes_dir, &work, &home] {
        std::fs::create_dir_all(d).unwrap();
    }
    let bin = git_bin.map_or_else(|| PathBuf::from("git"), |f| f(&root));
    let git_seen = GitSeen::default();
    let gw = Gateway {
        codecommit: FakeCodeCommit::new(&remotes_dir),
        allowlist: FakeAllowlist::with(&[&format!("cc:{FIXTURE}")]),
        blobs: MemBlobs::default(),
        remotes: LocalRemotes::new(&remotes_dir),
        git: git_of(bin, &home, &git_seen),
        stage: "live".into(),
        owner: "team-a".into(),
        bucket: BUCKET.into(),
        work_root: work,
        gitleaks_bin: common_gitleaks_bin(),
        clock: || AT,
        repo_names: Default::default(),
        throttle,
    };
    World {
        _tmp: tmp,
        root,
        remotes_dir,
        git_seen,
        gw,
    }
}

/// A git whose `push` fails `n` times with CodeCommit's HTTP 429 and then runs git; every other call runs git.
fn git_429(n: u32) -> impl Fn(&Path) -> PathBuf {
    move |root: &Path| {
        use std::os::unix::fs::PermissionsExt;
        let bin = root.join("git-429");
        let count = root.join("git-429-count");
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = push ]; then\n    c=$(cat '{c}' 2>/dev/null || echo 0)\n    if [ \"$c\" -lt {n} ]; then\n      echo $((c + 1)) > '{c}'\n      echo 'error: RPC failed; HTTP 429 curl 22 The requested URL returned error: 429' >&2\n      exit 1\n    fi\n  fi\ndone\nexec git \"$@\"\n",
                c = count.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        bin
    }
}

fn bare(w: &World) -> PathBuf {
    w.remotes_dir.join(format!("{FIXTURE}.git"))
}

fn branch_of(w: &World, run: &str) -> Option<String> {
    refs(&bare(w))
        .get(&format!("refs/heads/harness/{run}"))
        .cloned()
}

fn request(run: &str, head: &str, follow_up: Option<FollowUp>) -> PushPrRequest {
    PushPrRequest {
        run_id: run.into(),
        target: format!("cc:{FIXTURE}").parse().unwrap(),
        head_sha: head.into(),
        title: "ham: add percent_change".into(),
        description: "Run description.".into(),
        comments: vec!["| table |".into()],
        source_ref: None,
        follow_up,
        aim_base: None,
        workflow_files: false,
        workflow_base: None,
        risk_base: None,
    }
}

/// The fixture repository and the run's verified bundle of one more commit; the work repository and the head.
fn delivered(w: &World, run: &str) -> (PathBuf, String) {
    let (work, _) = work_repo(
        &w.root,
        "fixture-work",
        &[
            &[
                ("calc.py", "def add(a, b):\n    return a + b\n"),
                ("buildspec.yml", "version: 0.2\n"),
            ],
            &[("tests/test_calc.py", "from calc import add\n")],
        ],
    );
    publish(&work, &w.remotes_dir, FIXTURE);
    commit(&work, &[("notes.md", Some("- percent_change\n"))], "work");
    (work.clone(), bundle(w, &work, run))
}

fn bundle(w: &World, work: &Path, run: &str) -> String {
    let f = w.root.join(format!("{run}.bundle"));
    let head = verified_bundle(work, run, &f);
    w.gw.blobs
        .insert(&verified_bundle_key(run), std::fs::read(&f).unwrap());
    head
}

fn prs_of(w: &World, run: &str) -> usize {
    w.gw.codecommit
        .prs
        .lock()
        .unwrap()
        .iter()
        .filter(|(p, _)| p.client_request_token == format!("hamh-pr-{run}"))
        .count()
}

#[tokio::test]
async fn i1413_a_push_answered_with_http_429_twice_is_tried_three_times_and_the_pull_request_opens()
{
    // One layer of tries for the push (issue 1430): git_tries tries it three times, under its pause ceilings of 1 s and 2 s, and writes
    // one git line; the throttle wait of issue 1413 makes no pause and writes no line for it. The pull request opens.
    let (t, seen) = wait(480, |c| c / 5);
    let f = git_429(2);
    let w = world(Some(&f), t);
    let (_, head) = delivered(&w, RUN);
    let out = w.gw.push_pr(&request(RUN, &head, None)).await.unwrap();
    assert_eq!(out.pull_request_id, "1");
    assert_eq!(branch_of(&w, RUN), Some(head));
    assert_eq!(seen.pauses(), Vec::<u64>::new(), "the throttle wait paused");
    assert_eq!(
        seen.lines(),
        Vec::<Value>::new(),
        "the throttle wait logged"
    );
    let pauses = w.git_seen.pauses();
    assert_eq!(pauses.len(), 2, "{pauses:?}");
    assert!(pauses[0] <= 1_000 && pauses[1] <= 2_000, "{pauses:?}");
    let lines = w.git_seen.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["gitRemoteCall"], "push");
    assert_eq!(lines[0]["gitRemoteTries"], 3);
    assert_eq!(lines[0]["gitRemoteOutcome"], "answered");
    // And where a second layer would act: a push that git_tries gives up on at its bound is not tried again by the throttle wait,
    // though the wait's 480 s and the deadline leave it room.
    let (t, seen) = wait(480, |c| c / 5);
    let f = git_429(1_000);
    let w = world(Some(&f), t);
    let (_, head) = delivered(&w, RUN);
    let e = w.gw.push_pr(&request(RUN, &head, None)).await.unwrap_err();
    assert_eq!(e.error_type(), "Unavailable");
    assert_eq!(seen.pauses(), Vec::<u64>::new(), "the throttle wait paused");
    assert_eq!(
        seen.lines(),
        Vec::<Value>::new(),
        "the throttle wait logged"
    );
    let lines = w.git_seen.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["gitRemoteCall"], "push");
    assert_eq!(lines[0]["gitRemoteOutcome"], "unavailable");
}

#[tokio::test]
async fn i1413_a_create_pull_request_throttled_twice_opens_once_under_the_same_token() {
    let (t, seen) = wait(480, |c| c);
    let w = world(None, t);
    let (_, head) = delivered(&w, RUN);
    w.gw.codecommit.fail_next("CreatePullRequest");
    w.gw.codecommit.fail_next("CreatePullRequest");
    let out = w.gw.push_pr(&request(RUN, &head, None)).await.unwrap();
    assert_eq!(out.pull_request_id, "1");
    assert_eq!(prs_of(&w, RUN), 1);
    let creates =
        w.gw.codecommit
            .calls()
            .iter()
            .filter(|c| c.starts_with("CreatePullRequest "))
            .count();
    assert_eq!(creates, 3);
    assert_eq!(seen.pauses(), [5_000, 10_000]);
    assert_eq!(seen.lines()[0]["deliveryStep"], "pull-request");
}

#[tokio::test]
async fn i1413_a_push_that_stays_throttled_answers_unavailable_without_the_note_and_pushes_nothing()
{
    let (t, _) = wait(20, |c| c);
    let f = git_429(100);
    let w = world(Some(&f), t);
    let (_, head) = delivered(&w, RUN);
    let e = w.gw.push_pr(&request(RUN, &head, None)).await.unwrap_err();
    assert_eq!(e.error_type(), "Unavailable");
    assert!(!e.to_string().contains("was pushed"), "{e}");
    assert_eq!(branch_of(&w, RUN), None);
    assert_eq!(of_failure(RUN, &e.to_string()).step, DeliveryStep::Push);
}

#[tokio::test]
async fn d1430mfix_a_push_that_stays_busy_ends_without_a_real_wait() {
    // git_tries is the one layer that tries the push again, up to 600 s of its operation (issue 1430). The world's git moves its clock
    // by hand and records its pauses, so a push that stays busy to that bound ends in moments of real time, not ten minutes.
    let (t, _) = wait(20, |c| c);
    let f = git_429(100);
    let w = world(Some(&f), t);
    let (_, head) = delivered(&w, RUN);
    let started = std::time::Instant::now();
    let e = w.gw.push_pr(&request(RUN, &head, None)).await.unwrap_err();
    let took = started.elapsed();
    assert_eq!(e.error_type(), "Unavailable");
    assert!(
        took < std::time::Duration::from_secs(60),
        "the busy push took {took:?} of real time: the world's git sleeps on the real clock"
    );
}

#[tokio::test]
async fn i1413_an_error_after_the_push_keeps_its_variant_and_carries_the_note() {
    let w = world(None, ThrottleWait::off());
    let (_, head) = delivered(&w, RUN);
    w.gw.codecommit.fail_next("CreatePullRequest");
    let e = w.gw.push_pr(&request(RUN, &head, None)).await.unwrap_err();
    assert_eq!(
        e.error_type(),
        "Unavailable",
        "the machine's Retry and Catch see the same errorType"
    );
    let note = pushed_note(&format!("harness/{RUN}"));
    assert_eq!(
        e.to_string(),
        format!(
            "unavailable: {note}CodeCommit CreatePullRequest: ThrottlingException (injected once)"
        )
    );
    assert_eq!(branch_of(&w, RUN), Some(head.clone()));
    let p = of_failure(RUN, &e.to_string());
    assert_eq!(p.step, DeliveryStep::PullRequest);
    assert_eq!(
        p.pushed_branch.as_deref(),
        Some(format!("harness/{RUN}").as_str())
    );
    // A comment after the pull request: the same.
    w.gw.codecommit.fail_next("PostCommentForPullRequest");
    let e = w.gw.push_pr(&request(RUN, &head, None)).await.unwrap_err();
    assert!(
        e.to_string().starts_with(&format!("unavailable: {note}")),
        "{e}"
    );
    // And the retry the machine makes opens the pull request it already made.
    let out = w.gw.push_pr(&request(RUN, &head, None)).await.unwrap();
    assert_eq!(out.pull_request_id, "1");
    assert_eq!(prs_of(&w, RUN), 1);
}

/// Issue 1544: every other answer that waiting cannot change stays an error: only a full repository is called full.
#[tokio::test]
async fn i1544_another_refusal_of_the_pull_request_is_not_called_a_full_repository() {
    let w = world(None, ThrottleWait::off());
    let (_, head) = delivered(&w, RUN);
    w.gw.push_pr(&request(RUN, &head, None)).await.unwrap();
    let changed = PushPrRequest {
        title: "another title under the same token".into(),
        ..request(RUN, &head, None)
    };
    let answer = w.gw.handle(GatewayRequest::PushPr(changed)).await;
    assert_eq!(answer.unwrap_err().error_type(), "Invalid");
}

/// Issue 1544: a repository at the quota of open pull requests is asked once, with no pause, and `push-pr` answers what is wrong and what to
/// do; the branch is there. The `url` is the page of the repository's pull requests, which the packager knows.
#[tokio::test]
async fn i1544_a_full_repository_is_asked_once_and_answers_the_way_out() {
    let (t, seen) = wait(480, |c| c);
    let w = world(None, t);
    let (_, head) = delivered(&w, RUN);
    *w.gw.codecommit.full.lock().unwrap() = true;
    let out =
        w.gw.handle(GatewayRequest::PushPr(request(RUN, &head, None)))
            .await
            .unwrap();
    let page = format!(
        "https://{}.console.aws.amazon.com/codesuite/codecommit/repositories/{FIXTURE}/pull-requests",
        harness_protocol::target::E2E_REGION
    );
    assert_eq!(
        out,
        json!({"url": page, "problem": format!(
            "the branch harness/{RUN} was pushed; cc:{FIXTURE} holds the most open pull requests CodeCommit allows (1,000) and the branch harness/{RUN} holds the work: close old ones with `ham pr close --older-than <days> --repo cc:{FIXTURE}` and open one from that branch in the CodeCommit console ({page})"
        )})
    );
    assert_eq!(branch_of(&w, RUN), Some(head));
    assert_eq!(seen.pauses(), Vec::<u64>::new());
    let calls = w.gw.codecommit.calls.lock().unwrap().clone();
    let creates = calls.iter().filter(|c| c.starts_with("CreatePullRequest"));
    assert_eq!(creates.count(), 1, "{calls:?}");
}

#[test]
fn i1413_after_push_keeps_every_variant() {
    let b = format!("harness/{RUN}");
    let note = pushed_note(&b);
    for e in [
        DeliveryError::Refused("x".into()),
        DeliveryError::invalid("x"),
        DeliveryError::unavailable("x"),
        DeliveryError::AccessDenied("x".into()),
        DeliveryError::StillFlagged("x".into()),
    ] {
        let kind = e.error_type();
        let shown = e.to_string();
        let marked = e.after_push(&b);
        assert_eq!(marked.error_type(), kind);
        let prefix = shown.strip_suffix('x').unwrap();
        assert_eq!(marked.to_string(), format!("{prefix}{note}x"));
        assert_eq!(
            of_failure(RUN, &marked.to_string()).step,
            DeliveryStep::PullRequest,
            "{kind}"
        );
    }
    // Issue 1395: `Throttled` is answered only at planning (`stage`, `new-repo`), never by `push-pr`, so `of_failure` reads no prefix of it;
    // after a push it would still keep its kind and carry the note, as every other variant does.
    let marked = DeliveryError::Throttled("x".into()).after_push(&b);
    assert_eq!(marked.error_type(), "Throttled");
    assert_eq!(marked.to_string(), format!("throttled: {note}x"));
}

#[tokio::test]
async fn i1413_a_follow_up_conflict_before_the_push_has_no_note_and_pushes_nothing() {
    let w = world(None, ThrottleWait::off());
    let (work, old_head) = delivered(&w, OLD);
    let first = w.gw.push_pr(&request(OLD, &old_head, None)).await.unwrap();
    commit(&work, &[("README.md", Some("# calc\n"))], "follow-up work");
    let new_head = bundle(&w, &work, RUN);
    // Someone moved harness/OLD after the old run delivered: a delivery conflict.
    let moved = commit(&work, &[("late.md", Some("late\n"))], "someone's edit");
    git(
        &bare(&w),
        &["fetch", "-q", work.to_str().unwrap(), "HEAD:refs/hamh/late"],
    );
    w.gw.codecommit
        .set_branch(FIXTURE, &format!("harness/{OLD}"), &moved);
    let follow = FollowUp {
        run_id: OLD.into(),
        head_sha: old_head,
        pull_request_url: Some(first.url),
    };
    let e =
        w.gw.push_pr(&request(RUN, &new_head, Some(follow)))
            .await
            .unwrap_err();
    assert!(
        matches!(&e, DeliveryError::Refused(m) if m.contains("delivery conflict")),
        "{e:?}"
    );
    assert!(!e.to_string().contains("was pushed"), "{e}");
    assert_eq!(branch_of(&w, RUN), None);
    assert_eq!(of_failure(RUN, &e.to_string()).step, DeliveryStep::Push);
}

#[tokio::test]
async fn i1413_the_lambda_event_takes_the_invocations_deadline() {
    // A deadline that has passed admits no try: the throttled CreatePullRequest is answered after one try, with the note.
    let (t, seen) = wait(480, |c| c);
    let w = world(None, t);
    let (_, head) = delivered(&w, RUN);
    w.gw.codecommit.fail_next("CreatePullRequest");
    let req = json!({
        "operation": "push-pr", "runId": RUN, "target": format!("cc:{FIXTURE}"), "headSha": head,
        "title": "ham: add percent_change", "description": "Run description.", "comments": ["| table |"]
    });
    assert!(matches!(
        serde_json::from_value::<GatewayRequest>(req.clone()).unwrap(),
        GatewayRequest::PushPr(_)
    ));
    let e = gateway_event_by(&w.gw, req.clone(), seen.now())
        .await
        .unwrap_err();
    assert!(e.to_string().contains("was pushed"), "{e}");
    assert!(seen.pauses().is_empty());
    // With time left it is tried again and opens.
    w.gw.codecommit.fail_next("CreatePullRequest");
    let out = gateway_event_by(&w.gw, req, seen.now() + 900_000)
        .await
        .unwrap();
    assert_eq!(out["pullRequestId"], json!("1"));
    assert_eq!(seen.pauses(), [5_000]);
}
