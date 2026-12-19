//! Issues 1430 and 1413 together, once both landed branches are merged: one retry bound per gateway operation and one retry layer for git
//! calls. `push-pr` runs inside `git_tries::within_operation` whichever entry point the Lambda uses (`handle`, `handle_by`,
//! `gateway_event_by`), so every git call of one `push-pr` shares the bound of `GitTries::STANDARD` and the call ends inside the delivery
//! function's timeout (`DELIVERY_TIMEOUT_S` of `infra/lib/config.ts`, read here). `git_tries` is the one layer that retries a busy git
//! endpoint; `ThrottleWait` (`HAMH_DELIVERY_THROTTLE_WAIT_S`) tries only CreatePullRequest again and never wraps the push. Real git runs
//! through a stand-in program written under TMPDIR at run time; the remotes are local bare repositories; the clocks move by hand and the
//! pauses are recorded, so no test waits.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::codecommit_reads::PauseFuture;
use delivery::error::DeliveryError;
use delivery::gateway::{Gateway, GatewayRequest};
use delivery::git::Git;
use delivery::git_tries::GitTries;
use delivery::lambda::gateway_event_by;
use delivery::throttle::{FUNCTION_TIMEOUT_S, ThrottleWait};
use harness_protocol::store::s3::verified_bundle_key;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A made-up run id.
const RUN_ID: &str = "01MA1430M7X2K4Q6R8S9T0V1W2";
/// What git wrote to stderr for the six runs of issue 1430.
const BUSY_429: &str = "error: RPC failed; HTTP 429 curl 22 The requested URL returned error: 429\nfatal: the remote end hung up unexpectedly\n";
/// The seconds kept for the rest of an operation after its last git try (`git_tries`): the bound is the function's timeout less these.
const KEPT_FOR_THE_REST_S: u64 = 300;
/// The start of the test on the throttle wait's clock, Unix milliseconds.
const AT_MS: u64 = 1_790_337_600_000;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn delivery_timeout_s() -> u64 {
    let config = std::fs::read_to_string(repo_root().join("infra/lib/config.ts")).unwrap();
    let stack = std::fs::read_to_string(repo_root().join("infra/lib/stacks/delivery.ts")).unwrap();
    let found = regex::Regex::new(r"(?m)^export const DELIVERY_TIMEOUT_S = (\d+);$")
        .unwrap()
        .captures(&config)
        .expect("infra/lib/config.ts holds `export const DELIVERY_TIMEOUT_S = <seconds>;`");
    assert!(
        regex::Regex::new(r"(?m)^const TIMEOUT_S = DELIVERY_TIMEOUT_S;$")
            .unwrap()
            .is_match(&stack),
        "delivery.ts takes TIMEOUT_S from config.ts DELIVERY_TIMEOUT_S"
    );
    assert!(
        regex::Regex::new(r"\btimeout: TIMEOUT_S\b")
            .unwrap()
            .is_match(&stack),
        "the delivery functions run with TIMEOUT_S"
    );
    found[1].parse().unwrap()
}

// ---- the clock, the pauses and the logs of a test -------------------------------------------------------------------------------

/// One clock for git and for the throttle wait, moved by hand: a read of the git clock answers the clock and then moves it on by `step`
/// (the time a try takes); each pause, git's or the wait's, moves it on by its length and is recorded. A read of the wait's clock moves
/// nothing.
struct Time {
    start: Instant,
    now: Mutex<Duration>,
    step: Duration,
    git_pauses: Mutex<Vec<Duration>>,
    git_lines: Mutex<Vec<String>>,
    wait_pauses: Mutex<Vec<u64>>,
    wait_lines: Mutex<Vec<String>>,
}

impl Time {
    fn new(step: Duration) -> Arc<Time> {
        Arc::new(Time {
            start: Instant::now(),
            now: Mutex::new(Duration::ZERO),
            step,
            git_pauses: Mutex::default(),
            git_lines: Mutex::default(),
            wait_pauses: Mutex::default(),
            wait_lines: Mutex::default(),
        })
    }
    fn now(&self) -> Duration {
        *self.now.lock().unwrap()
    }
    /// The wait's clock: `AT_MS` at the start of the test.
    fn now_ms(&self) -> u64 {
        AT_MS + u64::try_from(self.now().as_millis()).unwrap()
    }
    fn git_pauses(&self) -> Vec<Duration> {
        self.git_pauses.lock().unwrap().clone()
    }
    fn git_lines(&self) -> Vec<Value> {
        lines(&self.git_lines)
    }
    fn wait_pauses(&self) -> Vec<u64> {
        self.wait_pauses.lock().unwrap().clone()
    }
    fn wait_lines(&self) -> Vec<Value> {
        lines(&self.wait_lines)
    }
}

fn lines(m: &Mutex<Vec<String>>) -> Vec<Value> {
    m.lock()
        .unwrap()
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// The git of a test: the stand-in, the standard tries, and the clock, the pause and the log of `t`.
fn git_of(bin: &Path, home: &Path, t: &Arc<Time>) -> Git {
    let (c, p, l) = (t.clone(), t.clone(), t.clone());
    Git::with(
        bin,
        home,
        GitTries::STANDARD,
        move || {
            let mut now = c.now.lock().unwrap();
            let at = c.start + *now;
            *now += c.step;
            at
        },
        move |d: Duration| -> PauseFuture {
            p.git_pauses.lock().unwrap().push(d);
            *p.now.lock().unwrap() += d;
            Box::pin(async {})
        },
        move |line: &str| l.git_lines.lock().unwrap().push(line.to_string()),
    )
}

/// The throttle wait of a test with the bound `bound_s`: the clock of `t`, a jitter that answers the ceiling, recorded pauses that move
/// the clock, recorded lines.
fn wait_of(bound_s: u64, t: &Arc<Time>) -> ThrottleWait {
    let (c, p, l) = (t.clone(), t.clone(), t.clone());
    ThrottleWait::with(
        bound_s,
        Arc::new(move || c.now_ms()),
        Arc::new(move |ms| {
            p.wait_pauses.lock().unwrap().push(ms);
            *p.now.lock().unwrap() += Duration::from_millis(ms);
            Box::pin(async {})
        }),
        Arc::new(|ceiling| ceiling),
        Arc::new(move |line| l.wait_lines.lock().unwrap().push(line)),
    )
}

/// The stand-in git, shell builtins and git only: its remote calls (fetch, ls-remote or push) are counted from 1 and their verbs
/// written down; call `n` writes the text of `answers/<n>` (else of `answers/<verb>-rest`, when there is one) to stderr and exits 128.
/// A call with no text runs the real git, as does every other git command.
const STAND_IN: &str = r#"#!/bin/sh
d=${0%/*}
for a in "$@"; do
  case "$a" in
    fetch|ls-remote|push)
      n=0
      [ -f "$d/count" ] && read -r n < "$d/count"
      n=$((n + 1))
      echo "$n" > "$d/count"
      echo "$a" >> "$d/verbs"
      f="$d/answers/$n"
      [ -f "$f" ] || f="$d/answers/$a-rest"
      if [ -f "$f" ]; then
        while IFS= read -r l; do printf '%s\n' "$l" >&2; done < "$f"
        exit 128
      fi
      break ;;
  esac
done
exec git "$@"
"#;

struct StandIn {
    dir: PathBuf,
    bin: PathBuf,
}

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
    /// Remote call `n` is answered `text`.
    fn answer(&self, n: u32, text: &str) {
        std::fs::write(self.dir.join("answers").join(n.to_string()), text).unwrap();
    }
    /// Every remote call of `verb` without an answer of its own is answered `text`.
    fn rest(&self, verb: &str, text: &str) {
        std::fs::write(self.dir.join("answers").join(format!("{verb}-rest")), text).unwrap();
    }
    /// The verbs of the remote calls the stand-in saw, in order.
    fn verbs(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("verbs"))
            .map(|s| s.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }
    fn pushes(&self) -> usize {
        self.verbs().iter().filter(|v| *v == "push").count()
    }
}

// ---- push-pr over the fakes ------------------------------------------------------------------------------------------------------

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    remotes_dir: PathBuf,
    stand_in: StandIn,
    gw: Gateway<FakeCodeCommit, FakeAllowlist, MemBlobs, LocalRemotes>,
}

/// A gateway whose git is the stand-in on the clock of `t` and whose throttle wait has the bound `bound_s` on the same clock.
fn world(t: &Arc<Time>, bound_s: u64) -> World {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let remotes_dir = root.join("codecommit");
    let work = root.join("work");
    let home = root.join("home");
    for d in [&remotes_dir, &work, &home] {
        std::fs::create_dir_all(d).unwrap();
    }
    let stand_in = StandIn::new(&root);
    let gw = Gateway {
        codecommit: FakeCodeCommit::new(&remotes_dir),
        allowlist: FakeAllowlist::with(&[&format!("cc:{FIXTURE}")]),
        blobs: MemBlobs::default(),
        remotes: LocalRemotes::new(&remotes_dir),
        git: git_of(&stand_in.bin, &home, t),
        stage: "live".into(),
        owner: "team-a".into(),
        bucket: BUCKET.into(),
        work_root: work,
        gitleaks_bin: common_gitleaks_bin(),
        clock: || 1_790_337_600,
        repo_names: Default::default(),
        throttle: wait_of(bound_s, t),
    };
    World {
        _tmp: tmp,
        root,
        remotes_dir,
        stand_in,
        gw,
    }
}

/// The fixture repository and the run's verified bundle of one more commit; the head.
fn delivered(w: &World) -> String {
    let (work, _) = work_repo(
        &w.root,
        "fixture-work",
        &[&[("calc.py", "def add(a, b):\n    return a + b\n")]],
    );
    publish(&work, &w.remotes_dir, FIXTURE);
    commit(&work, &[("notes.md", Some("- percent_change\n"))], "work");
    let f = w.root.join(format!("{RUN_ID}.bundle"));
    let head = verified_bundle(&work, RUN_ID, &f);
    w.gw.blobs
        .insert(&verified_bundle_key(RUN_ID), std::fs::read(&f).unwrap());
    head
}

fn push_pr_event(head: &str) -> Value {
    json!({
        "operation": "push-pr", "runId": RUN_ID, "target": format!("cc:{FIXTURE}"), "headSha": head,
        "title": "ham: add percent_change", "description": "Run description.", "comments": ["| table |"]
    })
}

fn push_pr_request(head: &str) -> GatewayRequest {
    serde_json::from_value(push_pr_event(head)).unwrap()
}

fn branch_of(w: &World) -> Option<String> {
    refs(&w.remotes_dir.join(format!("{FIXTURE}.git")))
        .get(&format!("refs/heads/harness/{RUN_ID}"))
        .cloned()
}

fn creates(w: &World) -> usize {
    w.gw.codecommit
        .calls()
        .iter()
        .filter(|c| c.starts_with("CreatePullRequest "))
        .count()
}

fn unavailable<T: std::fmt::Debug>(r: Result<T, DeliveryError>) -> String {
    match r {
        Err(DeliveryError::Unavailable(m)) => m,
        other => panic!("not Unavailable: {other:?}"),
    }
}

/// The entry points of a gateway operation the Lambda can use.
#[derive(Clone, Copy, Debug)]
enum Entry {
    Handle,
    HandleBy,
    LambdaEvent,
    /// `Gateway::push_pr` called on its own, outside any of the three above.
    PushPr,
}

/// Every entry point of a push-pr.
const ENTRIES: [Entry; 4] = [
    Entry::Handle,
    Entry::HandleBy,
    Entry::LambdaEvent,
    Entry::PushPr,
];

/// `push-pr` of `head` through `entry`, with the invocation's deadline the delivery timeout after the start of the test's clock.
async fn push_pr_through(
    w: &World,
    t: &Time,
    entry: Entry,
    head: &str,
) -> Result<Value, DeliveryError> {
    let deadline_ms = t.now_ms() + delivery_timeout_s() * 1_000;
    match entry {
        Entry::Handle => w.gw.handle(push_pr_request(head)).await,
        Entry::HandleBy => w.gw.handle_by(push_pr_request(head), deadline_ms).await,
        Entry::LambdaEvent => gateway_event_by(&w.gw, push_pr_event(head), deadline_ms).await,
        Entry::PushPr => {
            let GatewayRequest::PushPr(r) = push_pr_request(head) else {
                panic!("a push-pr request")
            };
            w.gw.push_pr(&r)
                .await
                .map(|out| serde_json::to_value(out).unwrap())
        }
    }
}

/// The bundle fetch of a push-pr (its remote call 1) answered busy five times while each try takes 100 s: it passes on its sixth try,
/// when the operation is about 600 s old, the bound of `GitTries::STANDARD`.
fn fetch_busy_to_the_bound(w: &World) {
    for n in 1..=5 {
        w.stand_in.answer(n, BUSY_429);
    }
}

// ---- ruling 1: one bound per operation, push-pr too ------------------------------------------------------------------------------

#[tokio::test]
async fn d1430m_push_pr_shares_one_bound_and_ends_inside_the_delivery_timeout_through_every_entry()
{
    let timeout = Duration::from_secs(delivery_timeout_s());
    for entry in ENTRIES {
        // The push (remote call 7) is answered busy from then on. One bound for the operation: the push starts no second try, and
        // the call ends inside the delivery function's timeout. A bound of its own for the push would try it for another 600 s.
        let t = Time::new(Duration::from_secs(100));
        let w = world(&t, 0);
        let head = delivered(&w);
        fetch_busy_to_the_bound(&w);
        w.stand_in.rest("push", BUSY_429);
        let m = unavailable(push_pr_through(&w, &t, entry, &head).await);
        assert!(
            m.contains("git push: ") && m.contains("HTTP 429"),
            "{entry:?}: {m}"
        );
        assert_eq!(
            w.stand_in.verbs(),
            ["fetch", "fetch", "fetch", "fetch", "fetch", "fetch", "push"],
            "{entry:?}: the push of an operation at its bound starts no second try"
        );
        assert!(
            t.now() < timeout,
            "{entry:?}: push-pr ended {:?} after it started, past the delivery timeout of {timeout:?}",
            t.now()
        );
        assert_eq!(branch_of(&w), None, "{entry:?}");
        let bound = timeout - Duration::from_secs(KEPT_FOR_THE_REST_S);
        let mut at = Duration::from_secs(100);
        for p in t.git_pauses() {
            at += Duration::from_secs(100) + p;
            assert!(
                at <= bound + Duration::from_secs(100),
                "{entry:?}: a git pause ends at {at:?}"
            );
        }
    }
}

// ---- ruling 2: one retry layer for git calls -------------------------------------------------------------------------------------

#[tokio::test]
async fn d1430m_a_busy_push_is_tried_by_git_tries_alone_and_never_by_the_throttle_wait() {
    // The setting of issue 1413 at its default, 480 s: it governs CreatePullRequest only. The push starts when the operation is at its
    // bound and is answered busy: git_tries makes its one try, and the throttle wait makes no pause and writes no line for the push, so
    // one push has one layer of tries.
    for entry in ENTRIES {
        let t = Time::new(Duration::from_secs(100));
        let w = world(&t, 480);
        let head = delivered(&w);
        fetch_busy_to_the_bound(&w);
        w.stand_in.rest("push", BUSY_429);
        let m = unavailable(push_pr_through(&w, &t, entry, &head).await);
        assert!(
            m.contains("git push: ") && m.contains("HTTP 429"),
            "{entry:?}: {m}"
        );
        assert_eq!(
            t.wait_pauses(),
            Vec::<u64>::new(),
            "{entry:?}: the throttle wait paused for the push"
        );
        assert_eq!(
            t.wait_lines(),
            Vec::<Value>::new(),
            "{entry:?}: the throttle wait logged the push"
        );
        assert_eq!(w.stand_in.pushes(), 1, "{entry:?}");
        let calls: Vec<Value> = t
            .git_lines()
            .iter()
            .map(|l| l["gitRemoteCall"].clone())
            .collect();
        assert_eq!(calls, [json!("fetch")], "{entry:?}: one line, the fetch's");
        assert_eq!(creates(&w), 0, "{entry:?}");
    }
}

#[tokio::test]
async fn d1430m_a_push_busy_three_times_logs_one_git_line_and_no_throttle_line() {
    // The push meets three busy answers early in the operation and lands on its fourth try: git_tries alone tried it, and the wait
    // (480 s) neither paused nor logged.
    let t = Time::new(Duration::ZERO);
    let w = world(&t, 480);
    let head = delivered(&w);
    for n in 2..=4 {
        w.stand_in.answer(n, BUSY_429);
    }
    let out = push_pr_through(&w, &t, Entry::LambdaEvent, &head)
        .await
        .unwrap();
    assert_eq!(out["pullRequestId"], json!("1"));
    assert_eq!(branch_of(&w), Some(head));
    assert_eq!(w.stand_in.pushes(), 4);
    assert!(t.wait_pauses().is_empty(), "{:?}", t.wait_pauses());
    assert!(t.wait_lines().is_empty(), "{:?}", t.wait_lines());
    let lines = t.git_lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["gitRemoteCall"], "push");
    assert_eq!(lines[0]["gitRemoteTries"], 4);
    assert_eq!(lines[0]["gitRemoteOutcome"], "answered");
}

#[tokio::test]
async fn d1430m_the_setting_0_tries_create_pull_request_once_and_git_tries_still_tries_the_push() {
    // HAMH_DELIVERY_THROTTLE_WAIT_S=0: the call it governs, CreatePullRequest, is tried once. The push is git_tries' alone: two busy
    // answers, then it lands, and the error after it carries the note that the branch was pushed.
    let t = Time::new(Duration::ZERO);
    let w = world(&t, 0);
    let head = delivered(&w);
    w.stand_in.answer(2, BUSY_429);
    w.stand_in.answer(3, BUSY_429);
    w.gw.codecommit.fail_next("CreatePullRequest");
    let e = push_pr_through(&w, &t, Entry::HandleBy, &head)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("was pushed"), "{e}");
    assert_eq!(branch_of(&w), Some(head));
    assert_eq!(creates(&w), 1, "CreatePullRequest is tried once");
    assert!(t.wait_pauses().is_empty());
    assert!(t.wait_lines().is_empty());
    assert_eq!(w.stand_in.pushes(), 3);
    let lines = t.git_lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0]["gitRemoteCall"], "push");
    assert_eq!(lines[0]["gitRemoteTries"], 3);
    assert_eq!(lines[0]["gitRemoteOutcome"], "answered");
}

// ---- ruling 3: the function's timeout is the infra number, defined once -----------------------------------------------------------

#[test]
fn d1430m_the_gateway_timeout_is_the_delivery_timeout_of_infra() {
    let timeout = delivery_timeout_s();
    assert_eq!(FUNCTION_TIMEOUT_S, timeout);
    assert_eq!(
        GitTries::STANDARD.bound,
        Duration::from_secs(timeout - KEPT_FOR_THE_REST_S),
        "the git bound is the delivery timeout less the time kept for the rest of the operation"
    );
}

#[test]
fn d1430m_the_crate_defines_the_function_timeout_once() {
    // A constant whose name says timeout and whose value is the delivery timeout's number: one in the crate's sources, so no second
    // copy can drift from the one the test above ties to infra. A copy in another form counts too: `from_secs(900)` under any name, or
    // the same seconds written as minutes (`15 * 60`), on any line that is not a comment.
    let timeout_s = delivery_timeout_s();
    let timeout = timeout_s.to_string();
    let def = regex::Regex::new(&format!(
        r"(?m)^\s*(pub(\([a-z]+\))? )?const [A-Z_]*TIMEOUT[A-Z_]*: [^=]+= [^;]*\b{timeout}\b"
    ))
    .unwrap();
    let mut forms = vec![format!(r"from_secs\(\s*{timeout}\s*\)")];
    if timeout_s.is_multiple_of(60) {
        forms.push(format!(r"\b{}\s*\*\s*60\b", timeout_s / 60));
    }
    let other = regex::Regex::new(&forms.join("|")).unwrap();
    let src = repo_root().join("crates/delivery/src");
    let mut found = Vec::new();
    let mut dirs = vec![src];
    while let Some(d) = dirs.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                dirs.push(p);
            } else if p.extension().is_some_and(|x| x == "rs") {
                let text = std::fs::read_to_string(&p).unwrap();
                for m in def.find_iter(&text) {
                    found.push(format!("{}: {}", p.display(), m.as_str().trim()));
                }
                for l in text.lines() {
                    if !l.trim_start().starts_with("//") && other.is_match(l) {
                        found.push(format!("{}: {}", p.display(), l.trim()));
                    }
                }
            }
        }
    }
    assert_eq!(found.len(), 1, "{found:#?}");
}

#[tokio::test]
async fn d1430m_the_longest_push_pr_chain_ends_inside_the_delivery_timeout_of_infra() {
    // The longest chain the code allows: the bundle fetch is busy until the git bound, the push lands, and CreatePullRequest stays
    // throttled under the default wait of 480 s. Every try and pause of the call ends inside the delivery timeout read from infra.
    let timeout = delivery_timeout_s();
    let t = Time::new(Duration::from_secs(100));
    let w = world(&t, 480);
    let head = delivered(&w);
    fetch_busy_to_the_bound(&w);
    for _ in 0..100 {
        w.gw.codecommit.fail_next("CreatePullRequest");
    }
    let e = push_pr_through(&w, &t, Entry::LambdaEvent, &head)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("was pushed"), "{e}");
    assert_eq!(branch_of(&w), Some(head));
    assert!(creates(&w) > 1, "CreatePullRequest was tried again");
    assert!(
        t.now() < Duration::from_secs(timeout),
        "push-pr ended {:?} after it started, past the delivery timeout of {timeout} s",
        t.now()
    );
    let paused_ms: u64 = t.wait_pauses().iter().sum();
    assert!(paused_ms <= 480_000, "{paused_ms}");
}

#[tokio::test]
async fn d1430m_the_time_of_the_push_counts_in_the_longest_try_that_guards_the_pull_request_pauses()
{
    // Issue 1413 makes a CreatePullRequest pause only when the pause and twice the call's longest try end before the deadline; the push
    // is the longest try of a push-pr, and it still counts though the throttle wait no longer tries it again. Each read of the git clock
    // takes 300 s: the stamp of the operation, then the read after the push's one busy answer, so the push takes about 301 s and ends
    // about 601 s after the start. A throttled CreatePullRequest then gets no pause: 601 s, a pause of 5 s and twice 301 s end past the
    // deadline of 900 s.
    let t = Time::new(Duration::from_secs(300));
    let w = world(&t, 480);
    let head = delivered(&w);
    w.stand_in.answer(2, BUSY_429); // remote call 1 is the fetch of the verified bundle
    w.gw.codecommit.fail_next("CreatePullRequest");
    let e = push_pr_through(&w, &t, Entry::HandleBy, &head)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("was pushed"), "{e}");
    assert_eq!(branch_of(&w), Some(head));
    assert_eq!(w.stand_in.pushes(), 2);
    assert_eq!(
        creates(&w),
        1,
        "a CreatePullRequest pause was made though twice the push's time leaves no room before the deadline"
    );
    assert!(t.wait_pauses().is_empty(), "{:?}", t.wait_pauses());
}

#[tokio::test]
async fn d1430m_a_push_busy_to_the_git_bound_gets_no_second_layer_of_tries_while_the_wait_has_room()
{
    // The push starts early, each try takes 10 s, and the endpoint stays busy: git_tries tries it until its 600 s bound and answers
    // `Unavailable`. The deadline is far: with the default 480 s, a second layer around the push would still have room to pause and
    // run git_tries' whole series again. One layer: one series of pushes, one git line, no throttle pause and no throttle line.
    let t = Time::new(Duration::from_secs(10));
    let w = world(&t, 480);
    let head = delivered(&w);
    w.stand_in.rest("push", BUSY_429);
    let GatewayRequest::PushPr(r) = push_pr_request(&head) else {
        panic!("a push-pr request")
    };
    let deadline_ms = t.now_ms() + 100 * delivery_timeout_s() * 1_000;
    let m = unavailable(w.gw.handle_by(GatewayRequest::PushPr(r), deadline_ms).await);
    assert!(m.contains("git push: ") && m.contains("HTTP 429"), "{m}");
    assert!(
        t.wait_pauses().is_empty(),
        "the throttle wait paused for the push: {:?}",
        t.wait_pauses()
    );
    assert!(
        t.wait_lines().is_empty(),
        "the throttle wait logged the push: {:?}",
        t.wait_lines()
    );
    let lines = t.git_lines();
    assert_eq!(lines.len(), 1, "one series of git tries: {lines:?}");
    assert_eq!(lines[0]["gitRemoteCall"], "push");
    assert_eq!(lines[0]["gitRemoteOutcome"], "unavailable");
    assert_eq!(
        lines[0]["gitRemoteTries"],
        json!(w.stand_in.pushes()),
        "every push is a try of the one series"
    );
    assert_eq!(branch_of(&w), None);
}
