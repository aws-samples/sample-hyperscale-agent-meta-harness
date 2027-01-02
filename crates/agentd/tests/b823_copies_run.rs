//! The copies of the work over whole turns, in process (the fake AWS and the fake engine of `direct_support`). However a turn ends,
//! the snapshot pair in the bucket is the end state of the work, saved before the session's own bundle and before anything can refuse a
//! delivery; while the engine works, a tool call that changed the tree is copied without waiting for the timer.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use crate::b860_thin_support::later_session;
use common::git;
use direct_support::{Direct, Opts, RUN, checkout_of_copy};
use harness_protocol::direct::{DirectOutcome, s3 as keys};
use harness_protocol::envelope::EventType;
use harness_protocol::runtime::TurnOutcome;
use std::path::PathBuf;
use std::time::Duration;

/// `snapshot.json` as the bucket holds it now.
fn record(d: &Direct) -> Option<serde_json::Value> {
    d.aws
        .get(&keys::snapshot_json_key(RUN))
        .map(|b| serde_json::from_slice(&b).unwrap())
}

/// A checkout of the snapshot bundle in the bucket, on its `snapshot` branch: the copy alone when it holds the whole history (the
/// command the client prints), and on the bundle the run started from when the copy needs it, as every reader does.
fn clone_of_snapshot(d: &Direct, name: &str) -> PathBuf {
    checkout_of_copy(&d.aws, &d.dir, &keys::snapshot_bundle_key(RUN), name)
}

/// The records of the copies of the work that the bucket holds, oldest first: every version of `snapshot.json`. A copy has its record
/// once its store has ended: the bundle is uploaded first, the record last (`Copies::store`). The fake store has a record at once (the
/// run's events reach the plane in batches).
fn copy_records(d: &Direct) -> Vec<serde_json::Value> {
    d.aws
        .versions_of(&keys::snapshot_json_key(RUN))
        .iter()
        .map(|(_, b)| serde_json::from_slice(b).unwrap())
        .collect()
}

/// The `savedCopy` members of the run's progress events, in order.
fn saved_copies(d: &Direct) -> Vec<serde_json::Value> {
    d.aws
        .events()
        .into_iter()
        .filter(|(t, _)| *t == EventType::TurnProgress)
        .filter_map(|(_, v)| v.get("savedCopy").cloned())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn b823_when_the_engine_stops_the_snapshot_is_the_final_head() {
    // The copies while the engine works are off, so the one copy is the copy of the end: such a run had no snapshot.
    let d = Direct::start(Opts {
        snapshot_every_s: Some(0),
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let head = resp.last_commit_sha.clone().unwrap();
    let s = d.summary();

    let r = record(&d).expect("the end of the turn saved a copy");
    assert_eq!(r["schemaVersion"], 1);
    assert_eq!(r["final"], true, "{r}");
    assert_eq!(r["headSha"], head.as_str(), "the copy is the final head");
    assert_eq!(r["baseSha"], s.git.base_sha.clone().unwrap().as_str());
    assert_eq!(r["count"], 1);
    let clone = clone_of_snapshot(&d, "final");
    assert_eq!(git(&clone, &["rev-parse", "HEAD"]), head);
    assert!(
        std::fs::read_to_string(clone.join("src/calc.py"))
            .unwrap()
            .contains("percent_change")
    );
    // It is the commit the session's own bundle carries.
    assert_eq!(s.git.head_sha.as_deref(), Some(head.as_str()));
    assert!(d.aws.get(&keys::bundle_key(RUN)).is_some());

    // The summary counts it and the run was told once, after both objects were stored.
    assert_eq!(s.snapshots.count, 1, "{:?}", s.snapshots);
    assert_eq!(s.snapshots.last_at.as_deref(), r["at"].as_str());
    assert_eq!(s.snapshots.failures, 0);
    let copies = saved_copies(&d);
    assert_eq!(copies.len(), 1, "{copies:?}");
    assert_eq!(copies[0]["final"], true);
    assert_eq!(copies[0]["headSha"], head.as_str());
    assert_eq!(copies[0]["count"], 1);
    assert_eq!(copies[0]["at"], r["at"]);
    assert_eq!(copies[0]["session"], 1);
    // Issue 915: the copy of the end is no look of the copy task, so its event says nothing of a look's time.
    assert!(
        copies[0].get("lookMs").is_none(),
        "the copy of the end has no lookMs: {copies:?}"
    );
    // The event has no kind, no text and no tool call id: a client that does not know the member shows nothing for it.
    for (t, v) in d.aws.events() {
        if t == EventType::TurnProgress && v.get("savedCopy").is_some() {
            assert!(
                v.get("kind").is_none() && v.get("text").is_none() && v.get("toolCallId").is_none(),
                "{v}"
            );
        }
    }
    // The engine's repository has no snapshot ref.
    assert!(git(&d.worktree(), &["branch", "--list", "snapshot"]).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn b823_a_session_bundle_that_cannot_upload_still_leaves_the_final_copy() {
    let d = Direct::start(Opts::default()).await;
    // The delivery's input cannot be stored: the copy of the work does not depend on it. (The timer is the default, 60 s.)
    d.aws.fail_puts("turns/1/bundle", u32::MAX);
    let (_, resp) = d.invoke().await;
    assert!(
        d.aws.get(&keys::bundle_key(RUN)).is_none(),
        "TRIGGER PRESENT: the session's bundle is not in the bucket"
    );
    assert!(resp.bundle_uri.is_none());
    let r = record(&d).expect("the final copy");
    assert_eq!(r["final"], true);
    let clone = clone_of_snapshot(&d, "final");
    assert!(
        std::fs::read_to_string(clone.join("src/calc.py"))
            .unwrap()
            .contains("percent_change")
    );
    // The copy holds the engine's edits as one commit on the base.
    assert_eq!(
        git(&clone, &["rev-parse", "HEAD"]),
        r["headSha"].as_str().unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn b823_a_run_the_user_stopped_keeps_its_final_copy() {
    let mut opts = Opts {
        scenario: "end_turn_done",
        engine_env: vec![("FAKE_ACP_HOLD_PROMPTS", "1".into())],
        ..Opts::default()
    };
    opts.timeout_s = 60;
    let d = Direct::start(opts).await;
    d.aws.cancel_on(EventType::TurnStarted);
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Cancelled);
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedByUser);
    let r = record(&d).expect("a stop by the user saves the end state");
    assert_eq!(r["final"], true);
    assert_eq!(r["headSha"].as_str(), s.git.head_sha.as_deref());
}

#[tokio::test(flavor = "multi_thread")]
async fn b823_an_engine_that_died_keeps_its_final_copy() {
    let d = Direct::start(Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_DIE_ON_PROMPT", "3".into())],
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Failed);
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedEngineDied);
    let r = record(&d).expect("an engine that died leaves the end state");
    assert_eq!(r["final"], true);
    assert_eq!(r["headSha"].as_str(), s.git.head_sha.as_deref());
    // The last copy the run was told of is the copy of the end; an earlier one (after a tool call) is not final.
    let copies = saved_copies(&d);
    assert_eq!(copies.last().unwrap()["final"], true);
    assert_eq!(copies.last().unwrap()["count"], r["count"]);
    assert!(
        copies[..copies.len() - 1]
            .iter()
            .all(|c| c.get("final").is_none()),
        "{copies:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn b823_with_the_copies_switched_off_the_end_state_is_still_saved() {
    let d = Direct::start(Opts {
        snapshot_every_s: Some(0),
        engine_env: vec![("FAKE_ACP_SILENCE_S", "2".into())],
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed);
    let copies = saved_copies(&d);
    assert_eq!(
        copies.len(),
        1,
        "no copy while the engine worked, one at the end: {copies:?}"
    );
    assert_eq!(copies[0]["final"], true);
    assert_eq!(
        record(&d).unwrap()["headSha"].as_str(),
        resp.last_commit_sha.as_deref()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn b823_a_tool_call_that_changed_the_tree_is_copied_without_waiting_for_the_timer() {
    // The timer is an hour away; the engine edits two files and then stays silent for four seconds before it ends its turn.
    let d = Direct::start(Opts {
        scenario: "writes_files",
        snapshot_every_s: Some(3_600),
        engine_env: vec![("FAKE_ACP_SILENCE_S", "4".into())],
        edit_cfg: Some(Box::new(|c| {
            c.direct.snapshot_floor = Some(Duration::from_millis(50))
        })),
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let copies = saved_copies(&d);
    assert!(
        copies.len() >= 2,
        "a copy after the tool calls and the copy of the end: {copies:?}"
    );
    let first = &copies[0];
    assert!(
        first.get("final").is_none(),
        "the first copy was made while the engine worked: {first}"
    );
    assert_eq!(first["count"], 1);
    let last = copies.last().unwrap();
    assert_eq!(last["final"], true);
    assert_eq!(last["headSha"].as_str(), resp.last_commit_sha.as_deref());
    // The first version of the record in the bucket is the copy made while the engine worked: it holds the edits already.
    let versions = d.aws.versions_of(&keys::snapshot_json_key(RUN));
    assert!(versions.len() >= 2, "{}", versions.len());
    let v1: serde_json::Value = serde_json::from_slice(&versions[0].1).unwrap();
    assert!(v1.get("final").is_none(), "{v1}");
    assert_eq!(v1["headSha"], first["headSha"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn b823_a_copy_that_cannot_be_saved_is_said_once_and_named_in_the_turns_error() {
    let d = Direct::start(Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_SILENCE_S", "3".into())],
        edit_cfg: Some(Box::new(|c| {
            c.direct.snapshot_interval = Some(Duration::from_millis(400))
        })),
        ..Opts::default()
    })
    .await;
    d.aws.fail_puts("snapshot.bundle", u32::MAX);
    let (_, resp) = d.invoke().await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "a copy that fails never ends the turn"
    );
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone);
    assert!(
        s.snapshots.failures >= 2,
        "the copies while it worked and the copy of the end: {:?}",
        s.snapshots
    );
    assert_eq!(s.snapshots.count, 0);
    assert!(
        saved_copies(&d).is_empty(),
        "no stored copy, so the run is told of none"
    );
    // The run is told once, not once per failure.
    let said: Vec<serde_json::Value> = d
        .aws
        .progress("notify")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| v["reason"] == "copy_not_saved")
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(
        said[0]["detail"],
        "A copy of the work could not be saved; ham keeps trying."
    );
    // The end of the turn names the copy it could not store.
    let error = s.error.clone().unwrap_or_default();
    assert!(error.contains("final copy:"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn b823_a_run_that_never_had_a_checkout_saves_no_copy() {
    // The repository bundle is missing: the run fails before the engine starts and before there is any work tree.
    let d = Direct::start(Opts {
        no_bundle: true,
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Failed);
    assert_eq!(d.summary().outcome, DirectOutcome::StoppedSetupFailed);
    assert!(record(&d).is_none());
    assert!(d.aws.get(&keys::snapshot_bundle_key(RUN)).is_none());
    assert!(saved_copies(&d).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn b823_a_session_that_cannot_set_up_its_copies_says_so_and_names_it_at_the_end() {
    let d = Direct::start(Opts {
        scenario: "writes_files",
        ..Opts::default()
    })
    .await;
    // The place of the private repository is taken by a file, so the repository cannot be made.
    let agent_data = d.app.cfg.data_root.join(RUN).join("direct");
    std::fs::create_dir_all(&agent_data).unwrap();
    std::fs::write(agent_data.join("snapshot.git"), b"in the way").unwrap();
    let (_, resp) = d.invoke().await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "a session without copies still ends its turn"
    );
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone);
    assert!(
        record(&d).is_none(),
        "TRIGGER PRESENT: no copy could be made"
    );
    assert!(s.snapshots.failures >= 1, "{:?}", s.snapshots);
    // The run is told once that this session saves no copies.
    let said: Vec<serde_json::Value> = d
        .aws
        .progress("notify")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| v["reason"] == "copy_not_saved")
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(
        said[0]["detail"],
        "Copies of the work cannot be saved in this session. The work is kept only if the run delivers it."
    );
    // The end of the turn names the copy it could not make.
    let error = s.error.clone().unwrap_or_default();
    assert!(error.contains("final copy:"), "{error}");
    // The delivery's own input is there all the same.
    assert!(d.aws.get(&keys::bundle_key(RUN)).is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn b823_a_copy_of_the_end_that_takes_too_long_gives_way_to_the_delivery() {
    let d = Direct::start(Opts {
        scenario: "writes_files",
        snapshot_every_s: Some(0),
        edit_cfg: Some(Box::new(|c| {
            c.direct.final_copy_budget = Duration::from_millis(500)
        })),
        ..Opts::default()
    })
    .await;
    // The store takes 20 s to answer the upload of the copy; the session's own bundle goes up at once.
    d.aws.delay_puts("snapshot.bundle", Duration::from_secs(20));
    let began = std::time::Instant::now();
    let (_, resp) = d.invoke().await;
    let took = began.elapsed();
    assert_eq!(resp.outcome, TurnOutcome::Completed);
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::ReportedDone);
    assert!(
        d.aws.get(&keys::bundle_key(RUN)).is_some(),
        "the bundle that delivery reads is stored"
    );
    assert!(
        took < Duration::from_secs(20),
        "the end of the turn did not wait for the copy: {took:?}"
    );
    let error = s.error.clone().unwrap_or_default();
    assert!(
        error.contains("final copy: not confirmed within"),
        "{error}"
    );
    assert!(saved_copies(&d).is_empty(), "no stored copy is announced");
    // Nothing tries again after the end, so the run is not told that ham keeps trying.
    let said: Vec<serde_json::Value> = d
        .aws
        .progress("notify")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| v["reason"] == "copy_not_saved")
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(
        said[0]["detail"],
        "The last copy of the work could not be saved."
    );
}

/// The engine replaces `.git` by a file that names a directory of its own. agentd makes no end commit and no session bundle there
/// (`a_repository_the_engine_redirected_gets_no_commit_and_no_bundle_from_agentd`), so the copy of the end is what keeps the work: the tree as
/// it is, in a commit that holds the whole tree, made without the engine's settings.
#[tokio::test(flavor = "multi_thread")]
async fn b823_a_checkout_whose_git_directory_moved_still_gets_a_copy_of_its_end() {
    let d = Direct::start(Opts {
        scenario: "writes_files",
        engine_env: vec![("WRAP_GIT_REDIRECT", "1".into())],
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    d.wait_healthy().await;
    assert!(
        std::fs::symlink_metadata(d.worktree().join(".git"))
            .unwrap()
            .file_type()
            .is_file(),
        "TRIGGER: `.git` is a file"
    );
    assert!(
        d.aws.get(&keys::bundle_key(RUN)).is_none(),
        "no session bundle: {resp:?}"
    );
    let s = d.summary();
    let r = record(&d).unwrap_or_else(|| {
        panic!(
            "TRIGGER PRESENT: no copy of the end of the work the engine left; error {:?}",
            s.error
        )
    });
    assert_eq!(r["final"], true, "{r}");
    let clone = clone_of_snapshot(&d, "clone");
    let left = std::fs::read_to_string(d.worktree().join("src/calc.py")).unwrap();
    assert_eq!(
        std::fs::read_to_string(clone.join("src/calc.py")).unwrap(),
        left,
        "the copy holds the file as the engine left it"
    );
    assert!(
        !d.agent_data().join("home/filter-used").exists(),
        "agentd's git ran the engine's clean filter"
    );
    assert!(
        !s.error.clone().unwrap_or_default().contains("final copy:"),
        "{:?}",
        s.error
    );
    assert_eq!(saved_copies(&d).last().unwrap()["final"], true);
}

/// The `copy_not_saved` notices of the run, in order.
fn copy_notices(d: &Direct) -> Vec<String> {
    d.aws
        .progress("notify")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| v["reason"] == "copy_not_saved")
        .map(|v| v["detail"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// A look whose uploads failed does not hold the next look back: the next tick of the timer tries again, as the run was told. Before, the
/// copy task waited nine times the whole look, the failed uploads included (4,446 s after a look of 494 s in the product).
#[tokio::test(flavor = "multi_thread")]
async fn b823_after_a_copy_that_failed_the_next_look_comes_at_the_next_tick() {
    let d = Direct::start(Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_SILENCE_S", "10".into())],
        edit_cfg: Some(Box::new(|c| {
            c.direct.snapshot_interval = Some(Duration::from_millis(300));
            c.direct.snapshot_floor = Some(Duration::from_millis(50));
            c.direct.upload_retry_pause = Duration::from_millis(500);
        })),
        ..Opts::default()
    })
    .await;
    // The four tries of the first copy's bundle answer 500 (about 3.5 s with the pauses of 0.5, 1 and 2 s); the store takes every PUT after.
    d.aws.fail_puts("snapshot.bundle", 4);
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let copies = saved_copies(&d);
    assert!(
        copies.iter().any(|c| c.get("final").is_none()),
        "TRIGGER PRESENT: after the failed copy no copy was made while the engine worked on for about 6 s with a 300 ms timer: \
         {copies:?}; notices {:?}",
        copy_notices(&d)
    );
    assert_eq!(
        copy_notices(&d),
        vec!["A copy of the work could not be saved; ham keeps trying.".to_string()]
    );
}

/// Under a timer the user lengthened (`run.copy_every_minutes`), a copy that failed is tried again after the retry time, not at the
/// next tick of that timer. The timer here is ten minutes. The scenario has two tool calls: the first asks for the first look, and the
/// second, which ends while that look runs, asks for one more. Both of these looks fail here, so the third try can only come from the
/// timer. Before, that was the next tick: a failure at minute 60 of an hourly timer left the work without a copy until minute 120.
///
/// The third try is held against the tick it must come before, not against a stretch of the engine's work. The engine is stepped
/// (`FAKE_ACP_STEP_FILE`): it writes its two edits, its words and its usage figure and holds its answer to the prompt back, so it
/// works on until the test lets it end. The test lets it end when the bucket holds the record of a copy, or when the tick of the
/// ten-minute timer could have come. That tick is counted from an instant the test read before the second look can have begun: the
/// store had not yet seen the fourth and last try of the first look's bundle. The timer counts from the start of a look, so a worker
/// that waits for the tick stores its third copy later than that instant plus ten minutes on any machine, and the test fails.
/// A worker that tries again after the retry time stores it as soon as the spacing of the looks allows (`Cadence::delay`: nine times
/// the git work of the look before it), which is seconds, and on a disk that makes git slow still far from ten minutes.
///
/// The form before this one let the engine work for ten seconds and asked for the third try inside them. In a first run right after
/// a large fresh build, while the disk still wrote the build out, the git work of a look took seconds, the spacing put the third try
/// behind the engine's end, and the test failed with a worker that was right.
#[tokio::test(flavor = "multi_thread")]
async fn b841_copy_a_copy_that_failed_is_tried_again_before_the_next_tick_of_a_long_timer() {
    // The timer of the run: the tick that the third try must come before.
    const TIMER: Duration = Duration::from_secs(600);
    let steps = common::scratch("b841-long-timer").join("engine-steps");
    // The first six messages of the reply are the two edits (a tool call and its update each), the engine's words and its usage
    // figure. The seventh is its answer to the prompt, which it holds back until this file holds a larger number.
    std::fs::write(&steps, "6\n").unwrap();
    let d = Direct::start(Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_STEP_FILE", steps.display().to_string())],
        // The time limit of the turn lies behind the tick: a worker that waits for the tick is seen waiting for it.
        timeout_s: 900,
        edit_cfg: Some(Box::new(|c| {
            c.direct.snapshot_interval = Some(TIMER);
            c.direct.snapshot_floor = Some(Duration::from_millis(50));
            // In place of the minute of `snapshot::COPY_RETRY`.
            c.direct.snapshot_retry = Some(Duration::from_millis(300));
            c.direct.upload_retry_pause = Duration::from_millis(200);
        })),
        ..Opts::default()
    })
    .await;
    // The four tries of a copy's bundle answer 500 (about 1.4 s with the pauses of 0.2, 0.4 and 0.8 s), for the look the first tool call
    // asked for and for the look the second one asked for; the store takes every PUT after.
    d.aws.fail_puts("snapshot.bundle", 8);
    let bundle = keys::snapshot_bundle_key(RUN);
    let gate = async {
        // The last instant read before the store was seen with fewer than four tries of the bundle: the first look had not ended
        // then, so the second look had not begun.
        let mut before_look_2 = std::time::Instant::now();
        let seen = loop {
            let now = std::time::Instant::now();
            let tries = d.aws.put_attempts(&bundle);
            if tries < 4 {
                before_look_2 = now;
            }
            let stored = copy_records(&d);
            // Read after the store: a record that is seen was stored before this instant.
            let after = std::time::Instant::now();
            if !stored.is_empty() {
                break Some((after.duration_since(before_look_2), stored));
            }
            // The tick could have come, or the turn has ended without a copy in the bucket.
            if (tries >= 4 && after >= before_look_2 + TIMER) || d.result_path().exists() {
                break None;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        // The engine ends when the worker has read the store's answer to the record of that copy, at the latest ten seconds
        // after the record was seen: the store has a record before its answer is on the way, the worker tells the run of the
        // copy right after it has read that answer (`Copies::store`), and the end of the turn ends the copy task.
        if seen.is_some() {
            let until = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                let (given, read) = d.aws.put_answers("snapshot.json");
                if (given >= 1 && read == given)
                    || d.result_path().exists()
                    || std::time::Instant::now() >= until
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }
        // The engine ends either way, so that a run without a third try still ends and the assertion below can say so.
        std::fs::write(&steps, "1000000\n").unwrap();
        seen
    };
    let ((_, resp), third) = tokio::join!(d.invoke(), gate);
    let tries = d.aws.put_attempts(&bundle);
    let Some((after, stored)) = third else {
        panic!(
            "after the two failed copies no copy was made before the tick of the ten-minute timer could come: the next try waited \
             for that tick; tries of the bundle {tries}, notices {:?}, copies {:?}",
            copy_notices(&d),
            saved_copies(&d)
        );
    };
    println!(
        "B841 THIRD TRY: its copy was in the bucket {after:?} after the first look had failed; tries of the bundle {tries}"
    );
    assert!(
        stored[0].get("final").is_none(),
        "the first copy in the bucket is the copy of the end: the turn ended before a third try came: {stored:?}"
    );
    assert!(
        after < TIMER,
        "the third try stored its copy {after:?} after the first look had failed: the tick of the ten-minute timer can have \
         brought it"
    );
    assert!(
        tries >= 9,
        "TRIGGER PRESENT is not shown: a copy was stored after {tries} tries of its bundle, so fewer than eight tries failed before it"
    );
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert_eq!(
        copy_notices(&d),
        vec!["A copy of the work could not be saved; ham keeps trying.".to_string()],
        "TRIGGER PRESENT: the copies the tool calls asked for failed, under a timer of ten minutes"
    );
    let copies = saved_copies(&d);
    assert!(
        copies.iter().any(|c| c.get("final").is_none()),
        "the run was not told of the copy that the third try stored while the engine worked on: {copies:?}"
    );
}

/// The time an upload takes is not counted in the spacing: a copy whose bundle took long to go up is followed by the next look as soon
/// as a tool call asks for it. Before, the next look waited nine times the whole look, upload and all (27 s after an upload of 3 s).
///
/// The look after the slow upload is held against the spacing that the upload's length would give, not against a stretch of the
/// engine's work. The engine is stepped (`FAKE_ACP_STEP_FILE`): its first edit asks for the first look, and it then works on until the
/// test lets it go. The test holds the upload of that look's bundle itself (`hold_put_body`): for nine times the time from the edit to
/// the upload, which is at least the git work of the look, and for 3 s at the least and 15 s at the most (the store of a look has
/// 30 s). When the held upload has gone through and the worker has read the store's answer to the copy's record, the engine makes
/// its second edit, and the end of that tool call asks for the next look. The timer of the run is an hour, so no tick comes, and the
/// spacing has the cap of a run (five minutes). A worker that counts the git work alone has waited out its spacing while the upload
/// was held and looks at once: its copy is in the bucket about one look's git work later. A worker that counts the upload looks nine
/// times the held time later at the earliest. The test asks for the copy inside seven times the held time, on any machine.
///
/// One bound is left. When the git work of a look takes more than about 1.7 s the hold stays at its 15 s. The spacing of a worker
/// that is right (nine times that git work) then ends after the upload has, and the test fails for it when the git work of one look
/// takes about 12 s or more.
///
/// The form before this one let the engine work for eight seconds and asked for the second copy inside them, and inside 4 s of the
/// first. When every git call waited 0.45 s the second copy came behind the engine's end and the test failed with a worker that was
/// right.
#[tokio::test(flavor = "multi_thread")]
async fn b823_a_slow_upload_does_not_space_the_next_copy() {
    // No tick comes inside the time limit of the turn, and the spacing has the cap of a run (`COPY_SPACING_MAX`).
    const TIMER: Duration = Duration::from_secs(3600);
    // The shortest and the longest time the test holds the upload. The store of a look has 30 s (`COPY_STORE_LIMIT`).
    const HELD_MIN: Duration = Duration::from_secs(3);
    const HELD_MAX: Duration = Duration::from_secs(15);
    let steps = common::scratch("b823-slow-upload").join("engine-steps");
    // The first two messages of the reply are the first edit: a tool call and its update.
    std::fs::write(&steps, "2\n").unwrap();
    let d = Direct::start(Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_STEP_FILE", steps.display().to_string())],
        // The time limit of the turn ends a run in which a step of the watcher below never comes.
        timeout_s: 900,
        edit_cfg: Some(Box::new(|c| {
            c.direct.snapshot_interval = Some(TIMER);
            // The floor of a look a tool call asks for (15 s in production) is no part of this test.
            c.direct.snapshot_floor = Some(Duration::from_millis(50));
        })),
        ..Opts::default()
    })
    .await;
    // The upload of the first copy's bundle is held until the test lets it go.
    d.aws.hold_put_body("snapshot.bundle", 0);
    let watcher = async {
        // Every wait below ends when its step has come, or when the turn has ended without it.
        let turn_ended = || d.result_path().exists();
        // The first edit is in the tree when its file holds the function it adds (`fixtures/python-calc`, the scenario's first edit).
        let edited_file = d.worktree().join("src/calc.py");
        while !std::fs::read_to_string(&edited_file)
            .is_ok_and(|text| text.contains("percent_change"))
        {
            if turn_ended() {
                return Err("the engine's first edit did not come");
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let edited = std::time::Instant::now();
        while !d.aws.put_body_held() {
            if turn_ended() {
                return Err("no look uploaded a copy after the first edit");
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // From the edit to the upload: the tool call's end, the git work of the look and the way to the store.
        let to_upload = edited.elapsed();
        let held = (to_upload * 9).clamp(HELD_MIN, HELD_MAX);
        tokio::time::sleep(held).await;
        d.aws.release_put_body();
        // The slow upload has ended when the worker has read the store's answer to the record of its copy (`Copies::store`).
        loop {
            let (given, read) = d.aws.put_answers("snapshot.json");
            if given >= 1 && read == given {
                break;
            }
            if turn_ended() {
                return Err("the copy with the slow upload was not stored");
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let stored = std::time::Instant::now();
        // The second edit: the end of its tool call asks for the next look.
        std::fs::write(&steps, "4\n").unwrap();
        let next = loop {
            let copies = copy_records(&d);
            // Read after the store: a record that is seen was stored before this instant.
            let after = stored.elapsed();
            if copies.len() >= 2 {
                break Some((after, copies));
            }
            if after >= held * 7 || turn_ended() {
                break None;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        // The engine ends either way, so that a run without the next copy still ends and the assertion below can say so.
        std::fs::write(&steps, "1000000\n").unwrap();
        Ok((to_upload, held, next))
    };
    let ((_, resp), seen) = tokio::join!(d.invoke(), watcher);
    let (to_upload, held, next) = seen.unwrap_or_else(|step| {
        panic!(
            "TRIGGER PRESENT is not shown: {step}: {resp:?}; copies {:?}",
            saved_copies(&d)
        )
    });
    let Some((gap, copies)) = next else {
        panic!(
            "no copy followed the slow upload inside {:?}, seven times the {held:?} the upload was held: the spacing counted the \
             upload, which puts the next look nine times that behind it; the upload began {to_upload:?} after the first edit; \
             copies {:?}",
            held * 7,
            saved_copies(&d)
        );
    };
    println!(
        "B823 SLOW UPLOAD: the next copy was in the bucket {gap:?} after the slow upload had ended; the upload was held {held:?} and \
         began {to_upload:?} after the first edit"
    );
    assert!(
        copies[1].get("final").is_none(),
        "the second copy in the bucket is the copy of the end: no look followed the slow upload while the engine worked: {copies:?}"
    );
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
}

/// One request of the copy of the end that gets no answer leaves time for its retry. Before, the request limit (120 s in the product) was as
/// long as the whole budget of the copy, so no retry ran and the bucket kept an older copy than the work the session's bundle holds.
///
/// The request without an answer is the first request of the copy of the end, in every run. The engine is stepped
/// (`FAKE_ACP_STEP_FILE`): its first edit asks for a look, and it then works on until the test lets it go. The timer of the run and
/// the floor of a look that a tool call asks for are an hour each, so that look is the only one before the end. When the worker has
/// read the store's answer to the record of its copy, the test tells the store to leave the next upload of a copy's bundle without
/// an answer, writes one more file and lets the engine end. The worker gives a request up when nothing of it moved for 30 s
/// (`s3::NO_PROGRESS`) and tries again, inside the first try of the copy of the end. The budget of that copy is five minutes here,
/// so the retry has its time on any machine.
///
/// The test takes those 30 s in every run. One bound is left: the git work of the copy of the end, the 30 s and the retry fit in
/// the five minutes while that git work takes less than about four and a half minutes.
///
/// The form before this one gave the copy of the end a budget of 2 s and the engine four seconds of work. When every git call
/// waited 0.45 s the git work of the copy alone took longer than the budget and the test failed with a worker that was right. A timer
/// of 0.3 s ran beside it, and a look of that timer could take the request without an answer in the place of the copy of the end.
#[tokio::test(flavor = "multi_thread")]
async fn b823_a_copy_of_the_end_whose_first_request_hangs_is_stored_by_its_retry() {
    // Neither a tick nor the floor of a second look comes inside the time limit of the turn.
    const FAR: Duration = Duration::from_secs(3600);
    // What the worker waits for an answer that does not come (`s3::NO_PROGRESS`).
    const NO_PROGRESS: Duration = Duration::from_secs(30);
    let steps = common::scratch("b823-end-hangs").join("engine-steps");
    // The first two messages of the reply are the first edit: a tool call and its update.
    std::fs::write(&steps, "2\n").unwrap();
    let d = Direct::start(Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_STEP_FILE", steps.display().to_string())],
        // The time limit of the turn ends a run in which the first copy never comes.
        timeout_s: 900,
        edit_cfg: Some(Box::new(|c| {
            c.direct.snapshot_interval = Some(FAR);
            c.direct.snapshot_floor = Some(FAR);
            c.direct.final_copy_budget = Duration::from_secs(300);
            c.direct.upload_retry_pause = Duration::from_millis(100);
        })),
        ..Opts::default()
    })
    .await;
    let watcher = async {
        // The look of the first edit is over when the worker has read the store's answer to the record of its copy
        // (`Copies::store`). No look follows it before the end: the timer and the floor are an hour.
        loop {
            let (given, read) = d.aws.put_answers("snapshot.json");
            if record(&d).is_some() && given >= 1 && read == given {
                break;
            }
            if d.result_path().exists() {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // From now on the next PUT of a copy's bundle gets no answer, and the engine ends: that PUT is the first request of the
        // copy of the end.
        d.aws
            .delay_next_puts("snapshot.bundle", Duration::from_secs(3600), 1);
        std::fs::write(
            d.worktree().join("late.txt"),
            "written after the first copy\n",
        )
        .unwrap();
        let let_go = std::time::Instant::now();
        std::fs::write(&steps, "1000000\n").unwrap();
        Some(let_go)
    };
    let ((_, resp), let_go) = tokio::join!(d.invoke(), watcher);
    let took = let_go
        .unwrap_or_else(|| {
            panic!("TRIGGER PRESENT is not shown: no first copy before the turn ended: {resp:?}")
        })
        .elapsed();
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d.summary();
    println!(
        "B823 END COPY: the turn ended {took:?} after the engine was let go; error {:?}",
        s.error
    );
    assert!(
        took >= NO_PROGRESS,
        "TRIGGER PRESENT is not shown: the turn ended {took:?} after the engine was let go, so no request of the copy of the end \
         was left without an answer for the {NO_PROGRESS:?} after which the worker gives a request up"
    );
    let head = resp.last_commit_sha.clone().unwrap();
    let r = record(&d).expect("a copy");
    assert_eq!(
        r["headSha"].as_str(),
        Some(head.as_str()),
        "TRIGGER PRESENT: the copy in the bucket is an older one ({r}) than the final head; error {:?}",
        s.error
    );
    assert_eq!(r["final"], true, "{r}");
    let clone = clone_of_snapshot(&d, "clone");
    assert!(clone.join("late.txt").is_file());
    assert!(
        !s.error.clone().unwrap_or_default().contains("final copy:"),
        "{:?}",
        s.error
    );
    assert!(copy_notices(&d).is_empty(), "{:?}", copy_notices(&d));
    assert!(
        !d.log
            .lines()
            .iter()
            .any(|l| l.contains("final copy stored at the second try")),
        "the copy of the end was stored by its second try, after the session's bundle: the request that got no answer was not \
         tried again inside the first try"
    );
}

/// A copy of the end whose four tries failed is tried once more after the session's own bundle is stored. Before, the bucket kept no copy
/// of the end at all, and the turn's error named it.
#[tokio::test(flavor = "multi_thread")]
async fn b823_a_copy_of_the_end_that_failed_is_tried_again_once_the_sessions_bundle_is_stored() {
    let d = Direct::start(Opts {
        scenario: "writes_files",
        snapshot_every_s: Some(0),
        edit_cfg: Some(Box::new(|c| {
            c.direct.upload_retry_pause = Duration::from_millis(100);
        })),
        ..Opts::default()
    })
    .await;
    d.aws.fail_puts("snapshot.bundle", 4);
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d.summary();
    assert!(
        d.aws.get(&keys::bundle_key(RUN)).is_some(),
        "the session's bundle"
    );
    let r = record(&d).unwrap_or_else(|| {
        panic!(
            "TRIGGER PRESENT: no copy of the end after its first try failed; error {:?}",
            s.error
        )
    });
    assert_eq!(r["final"], true, "{r}");
    assert_eq!(r["headSha"].as_str(), resp.last_commit_sha.as_deref());
    assert_eq!(d.aws.put_attempts(&keys::snapshot_bundle_key(RUN)), 5);
    assert!(
        !s.error.clone().unwrap_or_default().contains("final copy:"),
        "{:?}",
        s.error
    );
    assert!(
        copy_notices(&d).is_empty(),
        "nothing failed in the end: {:?}",
        copy_notices(&d)
    );
}

// Issue 1129: the times and the reason of the copies that could not be saved are in the summary, beside their count.
#[tokio::test(flavor = "multi_thread")]
async fn i1129_a_copy_that_cannot_be_saved_puts_its_times_and_its_reason_in_the_summary() {
    use harness_protocol::direct::DirectCopyFailure;
    let d = Direct::start(Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_SILENCE_S", "3".into())],
        edit_cfg: Some(Box::new(|c| {
            c.direct.snapshot_interval = Some(Duration::from_millis(400))
        })),
        ..Opts::default()
    })
    .await;
    d.aws.fail_puts("snapshot.bundle", u32::MAX);
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed);
    let s = d.summary();
    assert!(s.snapshots.failures >= 2, "{:?}", s.snapshots);
    let first = s
        .snapshots
        .first_failed_at
        .clone()
        .expect("the first failure's time");
    let last = s
        .snapshots
        .last_failed_at
        .clone()
        .expect("the last failure's time");
    for at in [&first, &last] {
        assert!(
            at.len() == 20 && at.ends_with('Z') && at.as_bytes()[10] == b'T',
            "{at}"
        );
    }
    // The engine is silent for three seconds after its first edits, and copies fail all that time: the first failure and the last one,
    // the copy of the end, are seconds apart.
    assert!(
        first < last,
        "the first failure keeps its own time: {first} {last}"
    );
    assert_eq!(
        s.snapshots.last_failure,
        Some(DirectCopyFailure::Other),
        "a bucket that refuses the upload is no full disk: {:?}",
        s.snapshots
    );
}

// The fix round of issue 1129: two copies that failed for different reasons leave the reason of the second one. The tries of the first
// copy are answered with no space left on device, every later try with a plain failure of the bucket. The bucket stands in for a full
// disk: no stand-in disk can be made to answer errno 28, and the worker reads the reason from the error's words, whichever step failed.
#[tokio::test(flavor = "multi_thread")]
async fn i1129_two_failed_copies_with_different_reasons_leave_the_reason_of_the_second() {
    use harness_protocol::direct::DirectCopyFailure;
    let d = Direct::start(Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_SILENCE_S", "3".into())],
        edit_cfg: Some(Box::new(|c| {
            c.direct.snapshot_interval = Some(Duration::from_millis(400))
        })),
        ..Opts::default()
    })
    .await;
    d.aws.fail_puts_saying(
        "snapshot.bundle",
        agentd::direct::UPLOAD_RETRIES + 1,
        "No space left on device",
    );
    d.aws.fail_puts("snapshot.bundle", u32::MAX);
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed);
    let lines = d.log.lines();
    let failed: Vec<&String> = lines
        .iter()
        .filter(|l| {
            l.starts_with("direct turn snapshot failed: ")
                || l.starts_with("direct turn final copy failed: ")
        })
        .collect();
    assert!(
        failed
            .first()
            .is_some_and(|l| l.contains("No space left on device")),
        "TRIGGER PRESENT: the first copy failed for want of room: {failed:?}"
    );
    assert!(
        failed
            .iter()
            .skip(1)
            .any(|l| !l.contains("No space left on device")),
        "TRIGGER PRESENT: a later copy failed for another reason: {failed:?}"
    );
    let s = d.summary();
    assert!(s.snapshots.failures >= 2, "{:?}", s.snapshots);
    assert_eq!(
        s.snapshots.last_failure,
        Some(DirectCopyFailure::Other),
        "the reason is the last failure's, not the first one's: {:?}",
        s.snapshots
    );
}

// The fix round of issue 1129: in a whole run, a copy that failed for want of room has the root volume looked at by the storage
// watch (the call in the copies' count of failures), and a root volume below the low mark is said once, by the prompt loop at the
// session's first boundary, and not again by the watch (the latch the two share, and the prompt loop's way through it).
#[tokio::test(flavor = "multi_thread")]
async fn i1129_a_copy_that_failed_for_want_of_room_has_the_root_volume_looked_at_and_its_warning_said_once()
 {
    let d = Direct::start(Opts {
        scenario: "writes_files",
        engine_env: vec![("FAKE_ACP_SILENCE_S", "3".into())],
        edit_cfg: Some(Box::new(|c| {
            c.direct.snapshot_interval = Some(Duration::from_millis(400));
            // Every root volume is below this mark: its early warning is due at the session's first measurement.
            c.direct.disk_low_mb = u64::MAX / 4;
        })),
        ..Opts::default()
    })
    .await;
    d.aws
        .fail_puts_saying("snapshot.bundle", u32::MAX, "No space left on device");
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed);
    let lines = d.log.lines();
    assert!(
        lines
            .iter()
            .any(|l| l
                .starts_with("direct turn disk low: The session's root volume is running low: ")),
        "TRIGGER PRESENT: the prompt loop said the early warning first: {lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.starts_with(
            "direct turn storage: after a copy of the work failed with no space left on device, the root volume, which holds the copies and the session's temp folder, "
        )),
        "the failed copy had the root volume looked at: {lines:?}"
    );
    let low: Vec<serde_json::Value> = d
        .aws
        .progress("notify")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| {
            v["reason"] == "disk_low"
                && v["detail"]
                    .as_str()
                    .is_some_and(|t| t.starts_with("The session's root volume is running low: "))
        })
        .collect();
    assert_eq!(low.len(), 1, "one early warning for one crossing: {low:?}");
}

// The fix round of issue 1129: a session that cannot make the private repository of its copies counts that failure with its time and
// its reason, as a failed copy is counted.
#[tokio::test(flavor = "multi_thread")]
async fn i1129_a_session_that_cannot_make_the_repository_of_its_copies_records_when_and_why() {
    let d = Direct::start(Opts {
        scenario: "writes_files",
        ..Opts::default()
    })
    .await;
    let agent_data = d.app.cfg.data_root.join(RUN).join("direct");
    std::fs::create_dir_all(&agent_data).unwrap();
    std::fs::write(agent_data.join("snapshot.git"), b"in the way").unwrap();
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed);
    assert!(
        d.log
            .lines()
            .iter()
            .any(|l| l.starts_with("direct turn snapshots off: ")),
        "TRIGGER PRESENT: the repository could not be made"
    );
    let s = d.summary().snapshots;
    assert_eq!(s.failures, 1, "{s:?}");
    assert!(s.first_failed_at.is_some(), "{s:?}");
    assert_eq!(s.first_failed_at, s.last_failed_at, "{s:?}");
    assert!(s.last_failure.is_some(), "{s:?}");
}

/// The engine of `d` runs `commands` and ends before its prompt; a lock of git's index is left, so the end commit fails.
fn ends_before_its_prompt(d: &Direct, commands: &str) {
    let engine = d.dir.join("engine-bin/fake-acp-engine");
    let script = std::fs::read_to_string(&engine).unwrap();
    let (rules, _) = script.split_once(" esac\n").unwrap();
    let ends = format!("{rules} esac\n{commands}\ntouch .git/index.lock\nexit 1\n");
    std::fs::write(&engine, ends).unwrap();
}

fn end_record(d: &Direct) -> serde_json::Value {
    let error = d.summary().error.unwrap_or_default();
    assert!(error.contains("index.lock"), "no end commit: {error}");
    let record = d.aws.get(&keys::snapshot_json_key(RUN)).unwrap();
    serde_json::from_slice(&record).unwrap()
}

/// A repository that holds a text file with CRLF line ends against its own `.gitattributes`: git stages the file with other bytes although
/// nobody changed it.
fn crlf_repository() -> Opts {
    Opts {
        repo_files: vec![("w.txt", "a\r\nb\r\n"), ("attributes", "*.txt text\n")],
        repo_moved: vec![("attributes", ".gitattributes")],
        ..Opts::default()
    }
}

/// Issue 1541: the engine never started and the end commit failed. What git alone makes of the files is no work, so the copy of the end names
/// the base and the stage delivers nothing.
#[tokio::test(flavor = "multi_thread")]
async fn i1541_line_ends_that_git_would_change_are_no_work_of_a_session_that_never_started() {
    let d = Direct::start(crlf_repository()).await;
    ends_before_its_prompt(&d, "");
    d.invoke().await;
    assert_eq!(d.summary().outcome, DirectOutcome::StoppedSetupFailed);
    let record = end_record(&d);
    assert_eq!(record["headSha"], record["baseSha"], "{record}");
}

/// Issue 1541: nor are they when the engine process could not be started. The `python3` of the check before the start leaves the lock that fails
/// the end commit.
#[tokio::test(flavor = "multi_thread")]
async fn i1541_line_ends_that_git_would_change_are_no_work_when_the_engine_cannot_be_started() {
    let mut opts = crlf_repository();
    opts.rules = vec![]; // their check would start the engine first
    opts.repo_files.push((
        "pyproject.toml",
        "[project]\nname = \"x\"\n\n[project.optional-dependencies]\ntest = [\"i1541-never-installed\"]\n",
    ));
    let d = Direct::start(opts).await;
    let bin = d.dir.join("engine-bin");
    let engine = bin.join("fake-acp-engine");
    std::fs::write(bin.join("python3"), "#!/bin/sh\ntouch .git/index.lock\n").unwrap();
    std::fs::set_permissions(
        bin.join("python3"),
        std::fs::metadata(&engine).unwrap().permissions(),
    )
    .unwrap();
    std::fs::write(&engine, "#!/no-such-interpreter\n").unwrap();
    d.invoke().await;
    let detail = d.summary().detail.unwrap();
    assert!(
        detail.contains("engine start:"),
        "TRIGGER PRESENT: {detail}"
    );
    let record = end_record(&d);
    assert_eq!(record["headSha"], record["baseSha"], "{record}");
}

/// Root invariant 9: what the engine did is in the copy of the end, also a new mode alone, and also when the session is invoked again on the tree
/// that holds it and that second engine changes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn i1541_work_an_earlier_invocation_left_stays_in_the_copy_of_the_end() {
    for work in ["echo work > work.txt", "chmod +x src/calc.py"] {
        let d = Direct::start(crlf_repository()).await;
        for (n, commands) in [work, ""].into_iter().enumerate() {
            ends_before_its_prompt(&d, commands);
            d.invoke().await;
            let record = end_record(&d);
            assert_ne!(record["headSha"], record["baseSha"], "{work} {n}: {record}");
            let bundle = keys::snapshot_bundle_key(RUN);
            let clone = checkout_of_copy(&d.aws, &d.dir, &bundle, &format!("end-{n}"));
            let mode = std::fs::metadata(clone.join("src/calc.py")).unwrap();
            let mode = std::os::unix::fs::PermissionsExt::mode(&mode.permissions());
            assert!(
                clone.join("work.txt").is_file() || mode & 0o100 != 0,
                "{work} {n}"
            );
        }
    }
}

/// Root invariant 9: an engine that got its prompt and converted the line ends of a file worked, although git stages the file as it did before.
#[tokio::test(flavor = "multi_thread")]
async fn i1541_line_ends_the_engine_converted_are_in_the_copy_of_the_end() {
    // The engine changes nothing else, so only the line ends are its work.
    let d = Direct::start(Opts {
        scenario: "gave_up_no_change",
        ..crlf_repository()
    })
    .await;
    let engine = d.dir.join("engine-bin/fake-acp-engine");
    let script = std::fs::read_to_string(&engine).unwrap();
    let works = " esac\nsed -i 's/\\r$//' w.txt\ntouch .git/index.lock\n";
    std::fs::write(&engine, script.replacen(" esac\n", works, 1)).unwrap();
    d.invoke().await;
    assert_eq!(d.prompts_received().len(), 1);
    let record = end_record(&d);
    assert_ne!(record["headSha"], record["baseSha"], "{record}");
}

/// Issue 1541, root invariant 9: a later session puts back the file that the end commit of the session before left out. When that later session
/// never starts and its end commit fails, the file is in its copy of the end, which is the newest of the run.
#[tokio::test(flavor = "multi_thread")]
async fn i1541_a_file_put_back_from_the_session_before_stays_in_the_copy_of_the_end() {
    let d1 = Direct::start(Opts {
        repo_files: vec![(".hamignore", "notes.txt\n")],
        ..Opts::default()
    })
    .await;
    let engine = d1.dir.join("engine-bin/fake-acp-engine");
    let script = std::fs::read_to_string(&engine).unwrap();
    let (rules, _) = script.split_once(" esac\n").unwrap();
    let ends = format!("{rules} esac\necho kept > notes.txt\nexit 1\n");
    std::fs::write(&engine, ends).unwrap();
    d1.invoke().await;
    let s = d1.summary();
    let base = s.git.base_sha.clone().unwrap();
    assert_eq!(s.git.head_sha.as_ref(), Some(&base));
    assert_eq!(s.left_out.unwrap().first, "notes.txt");

    let bundle = keys::bundle_key_t(RUN, 1);
    let object = d1.aws.get(&bundle).unwrap();
    let d2 = later_session(Opts::default(), &d1, &bundle, object, &base, &base).await;
    for key in [
        keys::summary_key_t(RUN, 1),
        keys::snapshot_bundle_key_t(RUN, 1),
        keys::snapshot_json_key_t(RUN, 1),
    ] {
        d2.aws.put(&key, d1.aws.get(&key).unwrap());
    }
    ends_before_its_prompt(&d2, "");
    d2.invoke().await;
    let bundle = keys::snapshot_bundle_key_t(RUN, 2);
    let clone = checkout_of_copy(&d2.aws, &d2.dir, &bundle, "end");
    assert!(clone.join("notes.txt").is_file());
}
