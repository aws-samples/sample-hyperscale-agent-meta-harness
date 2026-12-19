//! Issue 1395, the review of run D1395b, finding 4: the tries of a git remote call pause through a pause the caller gives (`Git::with`, the
//! one retry layer `git_tries` of issue 1430), so a test drives them by hand and counts them instead of timing a whole stage on the wall clock.
//! No network: git runs on local repositories.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::{tmp, work_repo};
use delivery::codecommit_reads::PauseFuture;
use delivery::git::{Git, Remote};
use delivery::git_tries::GitTries;
use delivery::throttle::is_throttle;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A git in front of the real one whose first `fails` fetches end as a throttled fetch of the CodeCommit git endpoint.
fn throttling_git(root: &Path, fails: u32) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = root.join("git-throttled");
    let count = root.join("fetches");
    let count = count.display();
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do\n  if [ \"$a\" = fetch ]; then\n    n=0\n    [ -f '{count}' ] && read n < '{count}'\n    n=$((n + 1))\n    echo \"$n\" > '{count}'\n    if [ \"$n\" -le {fails} ]; then\n      echo 'error: RPC failed; HTTP 429 curl 22 The requested URL returned error: 429' >&2\n      exit 128\n    fi\n    break\n  fi\ndone\nexec git \"$@\"\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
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

#[tokio::test]
async fn d1395bfix_a_throttled_fetch_pauses_through_the_given_pause_and_each_pause_stays_under_its_ceiling()
 {
    let t = tmp();
    let root = t.path();
    let (work, _) = work_repo(root, "src", &[&[("a.txt", "a\n")]]);
    let into = root.join("into");
    std::fs::create_dir_all(root.join("home")).unwrap();
    let (git, seen) = hand_driven_git(throttling_git(root, 2), root.join("home"));
    git.init_bare(&into).await.unwrap();
    git.fetch(
        &into,
        &Remote::local(&work),
        &["refs/heads/main:refs/heads/main"],
    )
    .await
    .unwrap();
    // Two throttled fetches, two pauses, then the fetch that served; no wall clock was asked.
    let p = seen.lock().unwrap().clone();
    assert_eq!(p.len(), 2, "{p:?}");
    let std_tries = GitTries::STANDARD;
    for (k, d) in p.iter().enumerate() {
        assert!(
            *d <= std_tries.ceiling(u32::try_from(k).unwrap() + 1),
            "pause {k}: {d:?}"
        );
    }
}

#[tokio::test]
async fn d1395bfix_a_fetch_throttled_through_its_tries_pauses_one_time_fewer_than_it_tries() {
    let t = tmp();
    let root = t.path();
    let (work, _) = work_repo(root, "src", &[&[("a.txt", "a\n")]]);
    let into = root.join("into");
    std::fs::create_dir_all(root.join("home")).unwrap();
    let (git, seen) = hand_driven_git(throttling_git(root, 100), root.join("home"));
    git.init_bare(&into).await.unwrap();
    let e = git
        .fetch(
            &into,
            &Remote::local(&work),
            &["refs/heads/main:refs/heads/main"],
        )
        .await
        .unwrap_err();
    assert!(is_throttle(&e), "{e}");
    assert_eq!(
        seen.lock().unwrap().len(),
        usize::try_from(BUSY_TRIES - 1).unwrap()
    );
}
