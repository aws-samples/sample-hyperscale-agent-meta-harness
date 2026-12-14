//! Issue 939: a session that is invoked a second time on the same machine goes on numbering its copies after the copies of its
//! first invocation, so that a number names one copy of the run.
//!
//! The real driver in process, the fake engine, a fake AWS whose bucket keeps versions. Session 1 is invoked once and runs to its
//! end, which saves the copy of the end and its record (`.../turns/1/snapshot.json`). The same session is then invoked again on
//! the same machine: it finds the checkout of its first invocation and saves copies of its own under the same key. Every record
//! of the key names another number, and each is larger than the one before.
//!
//! Issue 1358: a copy takes its number when its commit and its bundle are written, before its store. A look whose store the end of
//! the engine's turn cuts (`ended why=store`) keeps that number, because its bundle may be in the bucket under it, and the copy of
//! the end takes the next one. `i1358_a_look_of_the_second_invocation_...` makes that cut happen on purpose in the second invocation.
//! A look that the end cuts before its store, in the hash of its bundle, has sent nothing and gives its number back
//! (`i1358_a_copy_that_sent_nothing_to_the_bucket_gives_its_number_back`).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::snapshot::Snapshotter;
use direct_support::{Direct, Opts, REAL_WORK_WITHIN, RUN};
use harness_protocol::direct::s3 as keys;
use harness_protocol::runtime::TurnOutcome;
use serde_json::Value;
use std::time::{Duration, Instant};

/// The numbers of every version of the record of the copies of session 1, oldest first.
fn numbers_of_session_one(d: &Direct) -> Vec<u64> {
    d.aws
        .versions_of(&keys::snapshot_json_key_t(RUN, 1))
        .iter()
        .map(|(_, b)| {
            serde_json::from_slice::<Value>(b).unwrap()["count"]
                .as_u64()
                .unwrap()
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn i939_a_second_invocation_of_a_session_goes_on_from_the_number_of_the_copy_of_the_end() {
    let d = Direct::start(Opts::default()).await;
    let deps = agentd::direct::Deps::default();
    let first = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    assert_eq!(first.outcome, TurnOutcome::Completed, "{first:?}");
    let after_first = numbers_of_session_one(&d);
    assert!(
        !after_first.is_empty(),
        "the first invocation stored no record of a copy"
    );
    std::fs::write(
        d.worktree().join("late.txt"),
        "written before the second invocation\n",
    )
    .unwrap();
    let lines_of_first = d.log.lines().len();
    let second = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    // A second invocation ends with an error of its own (the session's summary is in the bucket already); its engine worked.
    assert_eq!(
        second.stop_reason.as_deref(),
        Some("end_turn"),
        "the second invocation did not run its engine: {second:?}"
    );
    let all = numbers_of_session_one(&d);
    assert!(
        all.len() > after_first.len(),
        "the second invocation stored no record of a copy: {all:?}"
    );
    let (first_log, second_log) = logs_of(&d, lines_of_first);
    numbers_go_on(&all, after_first.len(), &first_log, &second_log);
}

/// The worker's log of each invocation, apart: the lines the first one wrote (the first `first` lines of the test's log) and the
/// lines the second one wrote.
fn logs_of(d: &Direct, first: usize) -> (Vec<String>, Vec<String>) {
    let mut lines = d.log.lines();
    let second = lines.split_off(first);
    (lines, second)
}

/// Issue 1358: whether `log` has the save line of copy `n` and that line says the copy was not stored in its store step: the store
/// failed (`failed why=store`, `Copies::look_failed` and the copy of the end) or the end of the copy task cut it (`ended why=store`,
/// `StoreCut`). A copy whose bundle was sent may be in the bucket under its number, so the number stays taken. A copy that failed or
/// was cut before its store sent nothing and gave its number back (`Snapshotter::before_send`): no gap has such a line as its reason.
fn not_stored_in(log: &[String], n: u64) -> bool {
    let failed = format!("direct turn copy look n={n} failed why=store ");
    let ended = format!("direct turn copy look n={n} ended why=store ");
    log.iter()
        .any(|l| l.contains(&failed) || l.contains(&ended))
}

/// The numbers of the records of session 1 over its two invocations: `all` is every record, oldest first, and the first `first_len`
/// of them are those of the first invocation; `first_log` and `second_log` are what each invocation wrote to the worker's log
/// ([`logs_of`]).
///
/// Every record names another number, each larger than the one before, and the second invocation's records come after the copy of
/// the end of the first. A number between them may be missing (issue 1358): a copy takes its number when its commit and
/// its bundle are written, before its store, and one whose store failed or was cut keeps it, because its bundle may be in the
/// bucket under that number and giving it back would let two copies carry it. So a missing number is accepted only when the
/// invocation that took it has the save line of that copy and the line says its store did not store it ([`not_stored_in`]).
fn numbers_go_on(all: &[u64], first_len: usize, first_log: &[String], second_log: &[String]) {
    let end_of_first = *all[..first_len].last().unwrap();
    let later = &all[first_len..];
    assert!(
        later[0] > end_of_first,
        "the first copy of the second invocation follows the copy of the end of the first: {all:?}"
    );
    assert!(
        all.windows(2).all(|w| w[0] < w[1]),
        "a number names more than one copy of the session: the copy of the end of the first invocation is copy \
         {end_of_first}, and the copies of the second invocation are {later:?} (every record: {all:?})"
    );
    // The first invocation counts from 0: the session is the first of its run, and it found no checkout of its own.
    let last = *all.last().unwrap();
    for n in (1..last).filter(|n| !all.contains(n)) {
        let (log, which) = if n <= end_of_first {
            (first_log, "first")
        } else {
            (second_log, "second")
        };
        assert!(
            not_stored_in(log, n),
            "copy {n} has no record, and the {which} invocation's log has no line that says copy {n} was not stored (every \
             record: {all:?}); the save lines of that invocation:\n{}",
            log.iter()
                .filter(|l| l.contains("direct turn copy look n="))
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
}

/// The save line a look writes, with only the fields the helper reads, for the tests of [`numbers_go_on`] itself.
fn save_line(n: u64, outcome: &str) -> String {
    format!(
        "direct turn copy look n={n} {outcome} by=tool engine=moved ms total=1 keep=0 bytes=1 kept=0"
    )
}

/// Issue 1358: the helper fails when two stored copies carry one number.
#[test]
#[should_panic(expected = "a number names more than one copy of the session")]
fn i1358_the_numbers_fail_when_two_stored_copies_carry_one_number() {
    let second = vec![save_line(2, "stored"), save_line(2, "stored")];
    numbers_go_on(&[1, 2, 2], 1, &[save_line(1, "stored")], &second);
}

#[test]
#[should_panic(
    expected = "the first copy of the second invocation follows the copy of the end of the first"
)]
fn i1358_the_numbers_fail_when_the_second_invocation_starts_again_from_one() {
    let first = vec![save_line(1, "stored"), save_line(2, "stored")];
    numbers_go_on(&[1, 2, 1], 2, &first, &[save_line(1, "stored")]);
}

/// Issue 1358: the helper fails on a missing number that no line of its invocation names as not stored: a line of the other
/// invocation, or one that says the copy was stored, does not count.
#[test]
#[should_panic(
    expected = "copy 2 has no record, and the second invocation's log has no line that says copy 2 was not stored"
)]
fn i1358_the_numbers_fail_on_a_gap_that_no_line_names_as_not_stored() {
    let first = vec![save_line(1, "stored"), save_line(2, "ended why=store")];
    numbers_go_on(
        &[1, 3],
        1,
        &first,
        &[save_line(2, "stored"), save_line(3, "stored")],
    );
}

/// Issue 1358: the helper takes a missing number that its invocation's log names as not stored, cut or failed.
#[test]
fn i1358_the_numbers_take_a_gap_whose_copy_was_not_stored() {
    numbers_go_on(
        &[1, 3],
        1,
        &[save_line(1, "stored")],
        &[save_line(2, "ended why=store"), save_line(3, "stored")],
    );
    numbers_go_on(
        &[2, 4],
        1,
        &[save_line(1, "failed why=store")],
        &[save_line(3, "ended why=store")],
    );
}

/// Issue 1358: a copy whose hash failed sent nothing and gave its number back, so a gap whose only line is `failed why=hash` fails.
#[test]
#[should_panic(
    expected = "copy 2 has no record, and the second invocation's log has no line that says copy 2 was not stored"
)]
fn i1358_the_numbers_fail_on_a_gap_whose_copy_failed_before_its_store() {
    let second = vec![save_line(2, "failed why=hash"), save_line(3, "stored")];
    numbers_go_on(&[1, 3], 1, &[save_line(1, "stored")], &second);
}

/// Issue 1358: the step of a look between the copy's number and its store, the hash of the bundle (`Snapshotter::before_send`). A
/// look whose hash fails, or that the end of the copy task cuts in it (the copy task is aborted and the look is dropped where it
/// waits), has sent nothing to the bucket: its number is given back and the tree is copied again, so the next copy carries the number
/// and no number is skipped. A hash that ends keeps the number. Before, both kept it: under load the copy of the end of the second
/// invocation of `i939_...` took 3 after a look cut in its hash had taken 2, with no line for copy 2.
#[tokio::test]
async fn i1358_a_copy_that_sent_nothing_to_the_bucket_gives_its_number_back() {
    let dir = common::scratch("i1358-unsent");
    let repo = common::python_calc(&dir);
    let base = common::git(&repo, &["rev-parse", "HEAD"]);
    let data = dir.join("agent-data");
    std::fs::create_dir_all(&data).unwrap();
    let mut snap = Snapshotter::new(&data, &repo, &base).await.unwrap();
    std::fs::write(repo.join("work.txt"), "round 1\n").unwrap();
    let first = snap.snapshot().await.unwrap().expect("the tree changed");
    assert_eq!(first.count, 1);

    // The hash of the next copy fails.
    std::fs::write(repo.join("work.txt"), "round 2\n").unwrap();
    let made = snap.snapshot().await.unwrap().expect("the tree changed");
    assert_eq!(made.count, 2);
    let failed = snap
        .before_send(async { Err::<(), String>("snapshot: the bundle was not hashed".to_string()) })
        .await;
    assert!(failed.is_err());
    let again = snap
        .snapshot()
        .await
        .unwrap()
        .expect("the tree of a copy that sent nothing is copied again, unchanged");
    assert_eq!(
        again.count, 2,
        "TRIGGER PRESENT: a copy whose hash failed kept its number"
    );

    // The end of the copy task cuts the hash: the look is dropped where it waits.
    let cut = tokio::time::timeout(
        Duration::from_millis(10),
        snap.before_send(std::future::pending::<Result<(), String>>()),
    )
    .await;
    assert!(cut.is_err(), "the hash never ends");
    let after_cut = snap
        .snapshot()
        .await
        .unwrap()
        .expect("the tree of a copy that sent nothing is copied again, unchanged");
    assert_eq!(
        after_cut.count, 2,
        "TRIGGER PRESENT: a copy whose hash was cut kept its number"
    );

    // A hash that ends: the store may send the bundle, and the number stays taken.
    snap.before_send(async { Ok::<(), String>(()) })
        .await
        .unwrap();
    std::fs::write(repo.join("work.txt"), "round 3\n").unwrap();
    let next = snap.snapshot().await.unwrap().expect("the tree changed");
    assert_eq!(next.count, 3);
}

/// Issue 1358: the second invocation's look of a tool call is cut in its store by the end of the engine's turn. The test holds the
/// upload of that look's bundle in the fake bucket (`FakeAws::hold_put_body`), lets the engine end only once the upload is held,
/// and lets the upload go only after the invocation has ended: the look has taken its number, sent its bundle, and stored no record,
/// and the copy of the end takes the next number. No sleep decides it: the engine is stepped (`FAKE_ACP_STEP_FILE`) and the test
/// waits for what it can see.
#[tokio::test(flavor = "multi_thread")]
async fn i1358_a_look_of_the_second_invocation_that_the_engines_end_cuts_in_its_store_keeps_its_number()
 {
    let steps = common::scratch("i1358-cut-look").join("engine-steps");
    // The first invocation's engine makes every edit at once.
    std::fs::write(&steps, "1000000\n").unwrap();
    let d = Direct::start(Opts {
        engine_env: vec![("FAKE_ACP_STEP_FILE", steps.display().to_string())],
        ..Opts::default()
    })
    .await;
    let deps = agentd::direct::Deps::default();
    let first = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    assert_eq!(first.outcome, TurnOutcome::Completed, "{first:?}");
    let after_first = numbers_of_session_one(&d);
    assert!(
        !after_first.is_empty(),
        "the first invocation stored no record of a copy"
    );
    std::fs::write(
        d.worktree().join("late.txt"),
        "written before the second invocation\n",
    )
    .unwrap();
    // The second invocation's engine makes its first edit (a tool call and its update) and then waits for the test.
    std::fs::write(&steps, "2\n").unwrap();
    // The upload of the next bundle of a copy is held in its body: the look that sends it waits in its store.
    d.aws.hold_put_body("snapshot.bundle", 0);
    let lines_of_first = d.log.lines().len();
    let watcher = async {
        let began = Instant::now();
        while !d.aws.put_body_held() {
            assert!(
                began.elapsed() < REAL_WORK_WITHIN,
                "TRIGGER PRESENT is not shown: no look of the second invocation sent the bundle of a copy; log:\n{}",
                d.log.lines().join("\n")
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // The look waits in its store: the engine ends now, and the end of its turn cuts the look.
        std::fs::write(&steps, "1000000\n").unwrap();
    };
    let (second, ()) = tokio::join!(
        agentd::direct::run_with(&d.app, d.req.clone(), &deps),
        watcher
    );
    d.aws.release_put_body();
    assert_eq!(
        second.stop_reason.as_deref(),
        Some("end_turn"),
        "the second invocation did not run its engine: {second:?}"
    );
    let (first_log, second_log) = logs_of(&d, lines_of_first);
    assert!(
        second_log
            .iter()
            .any(|l| l.contains("direct turn copy look n=") && l.contains(" ended why=store ")),
        "TRIGGER PRESENT is not shown: no look of the second invocation was cut in its store; log:\n{}",
        second_log.join("\n")
    );
    let all = numbers_of_session_one(&d);
    assert!(
        all.len() > after_first.len(),
        "the second invocation stored no record of a copy: {all:?}"
    );
    // The number of the cut look stays taken: its bundle may be in the bucket under it, so no record of a later copy carries it.
    let cut: Vec<u64> = second_log
        .iter()
        .filter(|l| l.contains(" ended why=store "))
        .filter_map(|l| {
            l.split_whitespace()
                .find_map(|w| w.strip_prefix("n=")?.parse().ok())
        })
        .collect();
    for n in &cut {
        assert!(
            !all.contains(n),
            "the look cut in its store took copy {n}, and a later copy carries {n} too: two copies of one number (every \
             record: {all:?})"
        );
    }
    numbers_go_on(&all, after_first.len(), &first_log, &second_log);
}

/// Issue 1358: the look of the copy task hashes its bundle inside `Snapshotter::before_send`, so a look that the end of the copy task
/// cuts in its hash gives its number back. The look is private to the copy task and the cut is a matter of timing in a whole run, so
/// the call is read from the source, as `b823_look_cadence.rs` reads the copy task: the one hash of a look's bundle is the work of a
/// `before_send` call in the same statement.
#[test]
fn i1358_the_look_hashes_its_bundle_inside_before_send() {
    // The code only, one space between words: a comment that names `before_send` must not stand for the call.
    let source = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/direct/mod.rs"))
        .unwrap()
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ");
    let hash = "hash_bundle(&mut made, &bound.git)";
    assert_eq!(
        source.matches(hash).count(),
        1,
        "the look hashes its bundle once"
    );
    let at = source.find(hash).unwrap();
    let statement = &source[source[..at].rfind(';').unwrap()..at];
    assert!(
        statement.contains(".before_send("),
        "the hash of the look's bundle is not the work of `before_send`: a look cut in its hash keeps its number: {statement}"
    );
}
