//! Issue 1515: the bundle of a message's branch that takes longer than one decision waits for it. While the branch is staged off the request
//! path (its stage is pending), a time-out is no end: the message is given back, the download goes on beside the run, the other messages
//! go out, and the module looks again a bounded number of times. A branch whose decision lost its time to a slow message store still gets a
//! moment.
//!
//! The rig is the one of `i1510_slow_branch`.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;

use crate::i1257_first_prompt_message::{second_machine_with, task};
use crate::i1510_slow_branch::{delivered, git, key, mid, run, send, settings, stage, text};
use agentd::direct::messages::store::Op;
use agentd::direct::messages::{MemoryStore, Settings, State, fetched_line, unfetched_head};
use direct_messages_world::*;
use harness_protocol::messages::{FetchStageState, MessageFetchStage, StagedMessageBranch};
use std::time::Duration;

/// Message `n` with the branch `b`, whose stage is pending: the bundle is at its key, and nobody told the control plane yet.
fn send_pending(w: &World, n: u32, b: &StagedMessageBranch, epoch: &str) {
    w.store.stage_pending(
        &mid(n),
        MessageFetchStage {
            branch: b.branch.clone(),
            key: b.key.clone(),
            state: FetchStageState::Pending,
            detail: None,
        },
    );
    send(w, n, None, epoch);
}

/// The session of a run whose first prompt is open.
async fn at_work(
    cap: Settings,
) -> (
    World,
    tokio::task::JoinHandle<harness_protocol::runtime::InvocationResponse>,
    String,
) {
    let w = World::start(&directive(r#"{"work_ms": 1500}"#), &[], cap, &pid_dir()).await;
    let r = run(&w);
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    let epoch = w.epoch().await;
    (w, r, epoch)
}

/// The place of the one prompt that carries the text of message `n`.
fn place(got: &[String], n: u32) -> usize {
    let at: Vec<usize> = (0..got.len())
        .filter(|i| got[*i].contains(&text(n)))
        .collect();
    assert_eq!(at.len(), 1, "message {n} goes out once: {got:#?}");
    at[0]
}

/// The download takes 8 s and one decision waits 2 s for it. The message behind it goes out first, and the branch arrives with one download.
#[tokio::test(flavor = "multi_thread")]
async fn i1515_a_pending_branch_slower_than_a_decision_still_arrives_and_holds_no_other_message() {
    let (w, r, epoch) = at_work(settings(Duration::from_secs(4))).await;
    let slow = stage(&w, 1);
    w.d.aws.delay_gets(&key(1), Duration::from_secs(8));
    send_pending(&w, 1, &slow, &epoch);
    send(&w, 2, None, &epoch);
    r.await.unwrap();
    let got = w.d.prompts_received();
    assert!(place(&got, 2) < place(&got, 1), "{got:#?}");
    let line = fetched_line("feature/1", &slow.sha);
    assert_eq!(got[place(&got, 1)], format!("{line}\n\n{}", text(1)));
    assert!(delivered(&w, 1) && delivered(&w, 2));
    assert_eq!(w.d.aws.gets_of(&key(1)).len(), 1, "one download");
    let at = "refs/remotes/origin/feature/1";
    assert_eq!(git(&w.d.worktree(), &["rev-parse", at]), slow.sha);
    let told = w.store.stage_result(&mid(1));
    assert_eq!(told, Some((FetchStageState::Ready, None)));
}

/// The same before the first prompt of a later session: the prompt goes out with the other message, and the slow one follows with its branch.
#[tokio::test(flavor = "multi_thread")]
async fn i1515_a_pending_branch_slower_than_the_first_prompt_follows_with_its_branch() {
    let d2 = second_machine_with(task(), cfg()).await;
    let cap = settings(Duration::from_secs(4));
    let w = World::around(d2, MemoryStore::new(), cap, &pid_dir());
    let slow = stage(&w, 1);
    w.d.aws.delay_gets(&key(1), Duration::from_secs(8));
    send_pending(&w, 1, &slow, "");
    send(&w, 2, None, "");
    let r = run(&w);
    w.pump();
    r.await.unwrap();
    let got = w.d.prompts_received();
    assert_eq!(place(&got, 2), 0, "{got:#?}");
    let one = &got[place(&got, 1)];
    assert!(one.contains(&fetched_line("feature/1", &slow.sha)), "{one}");
    assert!(delivered(&w, 1) && delivered(&w, 2));
}

/// A bundle that never arrives: the looks end, and the text goes out with the reason, after the other message.
#[tokio::test(flavor = "multi_thread")]
async fn i1515_a_pending_branch_that_never_arrives_is_given_up_after_a_bounded_number_of_looks() {
    let cap = Settings {
        store_timeout: Duration::from_millis(400),
        ..settings(Duration::from_secs(4))
    };
    let (w, r, epoch) = at_work(cap).await;
    let slow = stage(&w, 1);
    w.d.aws.delay_gets(&key(1), Duration::from_secs(100));
    send_pending(&w, 1, &slow, &epoch);
    send(&w, 2, None, &epoch);
    let ended = tokio::time::timeout(Duration::from_secs(60), r).await;
    ended.expect("the run is not held for ever").unwrap();
    let got = w.d.prompts_received();
    assert!(place(&got, 2) < place(&got, 1), "{got:#?}");
    let one = &got[place(&got, 1)];
    assert!(one.starts_with(&unfetched_head("feature/1")), "{one}");
    assert!(one.contains("had not arrived"), "{one}");
    let told = w.store.stage_result(&mid(1)).unwrap();
    assert_eq!(told.0, FetchStageState::Failed);
    let claims = |c: &&String| c.starts_with("claim ") && c.contains(&mid(1));
    let calls = w.store.calls();
    // The first claim, one at every fifteenth of the 120 looks (a message the user withdrew is seen then), and the last one.
    assert!(calls.iter().filter(claims).count() <= 10, "{calls:#?}");
}

/// git takes too long for the bundle once. The message keeps its branch: the next look asks git again, without a second download.
#[tokio::test(flavor = "multi_thread")]
async fn i1515_a_git_fetch_that_was_too_slow_once_is_asked_again() {
    let (w, r, epoch) = at_work(settings(Duration::from_secs(4))).await;
    let b = stage(&w, 1);
    // git asks this command for the refs of an alternate object store before it fetches: slow the first time.
    let clone = w.d.worktree();
    let objects = w.d.dir.join("python-calc/.git/objects");
    let alternates = clone.join(".git/objects/info/alternates");
    std::fs::write(alternates, format!("{}\n", objects.display())).unwrap();
    let flag = w.d.dir.join("asked");
    let slow = format!(
        "test -e {0} || {{ touch {0}; sleep 45; }}; true",
        flag.display()
    );
    git(&clone, &["config", "core.alternateRefsCommand", &slow]);
    send_pending(&w, 1, &b, &epoch);
    send(&w, 2, None, &epoch);
    r.await.unwrap();
    assert!(flag.exists(), "TRIGGER PRESENT");
    let got = w.d.prompts_received();
    assert!(place(&got, 2) < place(&got, 1), "{got:#?}");
    let one = &got[place(&got, 1)];
    assert!(one.starts_with(&fetched_line("feature/1", &b.sha)), "{one}");
    assert_eq!(w.d.aws.gets_of(&key(1)).len(), 1, "one download");
}

/// The claim of the message took all the time the decision had for branches. The bundle is there: it gets a moment, and so does git.
#[tokio::test(flavor = "multi_thread")]
async fn i1515_a_branch_behind_a_slow_store_gets_a_moment() {
    for pending in [false, true] {
        // The driver's limit is 20 s; the branches have 8 s of the decision's 12.
        let cap = Settings {
            store_timeout: Duration::from_secs(10),
            ..settings(Duration::from_secs(12))
        };
        let (w, r, epoch) = at_work(cap).await;
        let b = stage(&w, 1);
        w.store.delay(Op::Claim, Duration::from_millis(8500));
        if pending {
            send_pending(&w, 1, &b, &epoch);
        } else {
            send(&w, 1, Some(&b), &epoch);
        }
        r.await.unwrap();
        let got = w.d.prompts_received();
        let one = &got[place(&got, 1)];
        assert!(one.starts_with(&fetched_line("feature/1", &b.sha)), "{one}");
    }
}

/// The user withdraws the message while its branch is on the way: it does not go out, and the run ends.
#[tokio::test(flavor = "multi_thread")]
async fn i1515_a_message_withdrawn_while_its_branch_is_late_does_not_go_out() {
    let (w, r, epoch) = at_work(settings(Duration::from_secs(4))).await;
    let slow = stage(&w, 1);
    w.d.aws.delay_gets(&key(1), Duration::from_secs(8));
    send_pending(&w, 1, &slow, &epoch);
    send(&w, 2, None, &epoch);
    w.until("the other message to go out", 40, |w| delivered(w, 2))
        .await;
    w.store.withdraw(&mid(1)).unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(60), r).await;
    ended.expect("the run ends").unwrap();
    let got = w.d.prompts_received();
    assert!(!got.iter().any(|p| p.contains(&text(1))), "{got:#?}");
    assert_eq!(w.store.state(&mid(1)), Some(State::Withdrawn));
}

/// The bucket is slow to say that the bundle is not there yet: the stage is still at work, so the looks at a late bundle do not run out over it.
#[tokio::test(flavor = "multi_thread")]
async fn i1515_a_branch_that_is_still_being_staged_is_not_given_up_by_a_slow_bucket() {
    let cap = Settings {
        store_timeout: Duration::from_millis(400),
        ..settings(Duration::from_secs(4))
    };
    let (w, r, epoch) = at_work(cap).await;
    let b = stage(&w, 1);
    let bytes = std::fs::read(w.d.dir.join("m-1.bundle")).unwrap();
    w.d.aws.remove(&key(1));
    w.d.aws.delay_gets(&key(1), Duration::from_secs(5));
    send_pending(&w, 1, &b, &epoch);
    // The looks at a late bundle are over 12 s after the first one here.
    tokio::time::sleep(Duration::from_secs(20)).await;
    w.d.aws.put(&key(1), bytes);
    r.await.unwrap();
    let got = w.d.prompts_received();
    let one = &got[place(&got, 1)];
    assert!(one.starts_with(&fetched_line("feature/1", &b.sha)), "{one}");
}

/// A late bundle whose reads fail for a moment again and again: the looks at it end all the same.
#[tokio::test(flavor = "multi_thread")]
async fn i1515_a_late_bundle_whose_reads_keep_failing_is_given_up() {
    let cap = Settings {
        store_timeout: Duration::from_millis(400),
        ..settings(Duration::from_secs(4))
    };
    let (w, r, epoch) = at_work(cap).await;
    let b = stage(&w, 1);
    // The first read outlasts the decision and then finds no object, so the bundle is a late one; every read after it breaks.
    w.d.aws.delay_gets(&key(1), Duration::from_secs(5));
    send_pending(&w, 1, &b, &epoch);
    w.until("the first read", 20, |w| {
        !w.d.aws.gets_of(&key(1)).is_empty()
    })
    .await;
    w.d.aws.remove(&key(1));
    w.d.aws.fail_gets(&key(1), 10_000);
    let ended = tokio::time::timeout(Duration::from_secs(60), r).await;
    ended.expect("the run is not held for ever").unwrap();
    let got = w.d.prompts_received();
    let one = &got[place(&got, 1)];
    assert!(one.starts_with(&unfetched_head("feature/1")), "{one}");
}

/// The check hold of a run ends with a pass while the bundle of a message is late: the seal after the hold waits for it as any seal does.
#[tokio::test(flavor = "multi_thread")]
async fn i1515_the_seal_after_a_check_hold_waits_for_a_late_branch() {
    use crate::d1354pfix_check_hold as hold;
    let w = hold::world(hold::Rig {
        settings: settings(Duration::from_secs(4)),
        ..hold::Rig::default()
    })
    .await;
    let r = w.run();
    w.pump();
    let head = hold::nth_head(&w, 1).await;
    let epoch = w.epoch().await;
    let b = stage(&w, 1);
    w.d.aws.delay_gets(&key(1), Duration::from_secs(20));
    send_pending(&w, 1, &b, &epoch);
    let given_back = |c: &String| c.starts_with("release ") && c.contains(&mid(1));
    w.until("the late message to be given back", 40, |w| {
        w.store.calls().iter().any(given_back)
    })
    .await;
    let pass = hold::message(&mid(2), "the check passed", epoch);
    w.store
        .accept_with_check(pass, hold::check(&head, "passed"))
        .unwrap();
    w.until("the late message to have its end", 60, |w| {
        matches!(
            w.store.state(&mid(1)),
            Some(State::Delivered { .. } | State::Rejected(_))
        )
    })
    .await;
    assert!(delivered(&w, 1), "{:?}", w.store.state(&mid(1)));
    // Its turn made a new candidate, which the run holds for again.
    let head = hold::nth_head(&w, 2).await;
    let pass = hold::message(&mid(3), "the check passed again", w.epoch().await);
    w.store
        .accept_with_check(pass, hold::check(&head, "passed"))
        .unwrap();
    r.await.unwrap();
    let got = w.d.prompts_received();
    let one = &got[place(&got, 1)];
    assert!(one.starts_with(&fetched_line("feature/1", &b.sha)), "{one}");
}

/// Three late bundles behind a slow message store, first heard of at the seal: the decision ends before the driver switches the module off, and
/// each message goes out with its branch.
#[tokio::test(flavor = "multi_thread")]
async fn i1515_late_branches_behind_a_slow_store_do_not_outlast_the_drivers_limit() {
    let cap = Settings {
        store_timeout: Duration::from_secs(10),
        ..settings(Duration::from_secs(12))
    };
    let w = World::start(&directive(r#"{"work_ms": 1500}"#), &[], cap, &pid_dir()).await;
    // No pump: the module learns of the messages from the seal.
    let r = run(&w);
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    let epoch = w.epoch().await;
    let staged: Vec<StagedMessageBranch> = (1..=3).map(|n| stage(&w, n)).collect();
    for (n, b) in (1..).zip(&staged) {
        w.d.aws.delay_gets(&key(n), Duration::from_secs(12));
        send_pending(&w, n, b, &epoch);
    }
    w.store.delay(Op::Seal, Duration::from_secs(6));
    w.store.delay(Op::Claim, Duration::from_secs(3));
    w.store.delay(Op::Release, Duration::from_secs(1));
    r.await.unwrap();
    let got = w.d.prompts_received();
    for (n, b) in (1..).zip(&staged) {
        let one = &got[place(&got, n)];
        assert!(one.starts_with(&fetched_line(&b.branch, &b.sha)), "{one}");
    }
}

/// The user withdraws a message whose download hangs, and nothing else is left to do: the run does not idle until the looks are over (48 s here).
#[tokio::test(flavor = "multi_thread")]
async fn i1515_a_withdrawn_message_whose_download_hangs_does_not_hold_the_run() {
    let cap = Settings {
        store_timeout: Duration::from_millis(1600),
        ..settings(Duration::from_secs(4))
    };
    let (w, r, epoch) = at_work(cap).await;
    let slow = stage(&w, 1);
    w.d.aws.delay_gets(&key(1), Duration::from_secs(200));
    send_pending(&w, 1, &slow, &epoch);
    let given_back = |c: &String| c.starts_with("release ") && c.contains(&mid(1));
    w.until("the late message to be given back", 40, |w| {
        w.store.calls().iter().any(given_back)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    w.store.withdraw(&mid(1)).unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(25), r).await;
    ended.expect("the run ends").unwrap();
    assert_eq!(w.store.state(&mid(1)), Some(State::Withdrawn));
}

/// The same when the bucket answers, slowly, that the bundle is not there: the looks start again each time, and the withdrawal is seen all the same.
#[tokio::test(flavor = "multi_thread")]
async fn i1515_a_withdrawn_message_whose_bundle_never_lands_does_not_hold_the_run() {
    let cap = Settings {
        store_timeout: Duration::from_millis(1600),
        ..settings(Duration::from_secs(4))
    };
    let (w, r, epoch) = at_work(cap).await;
    let b = stage(&w, 1);
    w.d.aws.remove(&key(1));
    // An answer comes every 4 s and a look every 400 ms, so fewer than fifteen looks lie between two answers.
    w.d.aws.delay_gets(&key(1), Duration::from_secs(4));
    send_pending(&w, 1, &b, &epoch);
    let given_back = |c: &String| c.starts_with("release ") && c.contains(&mid(1));
    w.until("the late message to be given back", 40, |w| {
        w.store.calls().iter().any(given_back)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    w.store.withdraw(&mid(1)).unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(25), r).await;
    ended.expect("the run ends").unwrap();
    assert_eq!(w.store.state(&mid(1)), Some(State::Withdrawn));
}

/// The message store fails for a moment while the engine is idle and the run is open for the late bundle alone: the message is not lost.
#[tokio::test(flavor = "multi_thread")]
async fn i1515_a_store_that_fails_for_a_moment_does_not_lose_a_late_message() {
    let cap = Settings {
        store_timeout: Duration::from_millis(1600),
        ..settings(Duration::from_secs(4))
    };
    let (w, r, epoch) = at_work(cap).await;
    let b = stage(&w, 1);
    w.d.aws.delay_gets(&key(1), Duration::from_secs(14));
    send_pending(&w, 1, &b, &epoch);
    let given_back = |c: &String| c.starts_with("release ") && c.contains(&mid(1));
    w.until("the late message to be given back", 40, |w| {
        w.store.calls().iter().any(given_back)
    })
    .await;
    // The claim of the fifteenth look, about 6 s from here, the question what this worker holds and the seal behind them fail at each of their
    // three tries.
    w.store.fail(Op::Claim, 6);
    w.store.fail(Op::Seal, 3);
    r.await.unwrap();
    let got = w.d.prompts_received();
    let one = &got[place(&got, 1)];
    assert!(one.starts_with(&fetched_line("feature/1", &b.sha)), "{one}");
}

/// The notices that name message `n` as not delivered, by the state each one gives.
fn not_delivered(w: &World, n: u32) -> Vec<serde_json::Value> {
    let told = w.d.aws.progress("notify").into_iter().map(|(_, v)| v);
    told.filter(|v| v["reason"] == "message-not-delivered" && v["messageId"] == mid(n).as_str())
        .collect()
}

/// A message waits for a branch that is still being staged, and the message store fails for a moment at its next claim. The message keeps its
/// place: the one that was sent after it does not go out first.
#[tokio::test(flavor = "multi_thread")]
async fn i1515_a_staged_message_whose_claim_fails_keeps_its_place() {
    let (w, r, epoch) = at_work(settings(Duration::from_secs(4))).await;
    let b = stage(&w, 1);
    let bytes = std::fs::read(w.d.dir.join("m-1.bundle")).unwrap();
    w.d.aws.remove(&key(1));
    send_pending(&w, 1, &b, &epoch);
    let given_back = |c: &String| c.starts_with("release ") && c.contains(&mid(1));
    w.until("the message to be given back", 40, |w| {
        w.store.calls().iter().any(given_back)
    })
    .await;
    // One claim fails at each of its three tries.
    w.store.fail(Op::Claim, 3);
    send(&w, 2, None, &epoch);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!delivered(&w, 2), "{:?}", w.store.calls());
    w.d.aws.put(&key(1), bytes);
    r.await.unwrap();
    let got = w.d.prompts_received();
    assert!(place(&got, 1) < place(&got, 2), "{got:#?}");
    let one = &got[place(&got, 1)];
    assert!(one.starts_with(&fetched_line("feature/1", &b.sha)), "{one}");
    assert!(not_delivered(&w, 1).is_empty());
}

/// The branch never lands and every claim fails: the run is not held open until its deadline (120 s here). The person is told that this session
/// gives the message up, once, and the end of the run names it. A late message (the bucket is slow to say that nothing is there) is the same.
#[tokio::test(flavor = "multi_thread")]
async fn i1515_a_message_whose_claims_keep_failing_does_not_hold_the_run() {
    for late in [false, true] {
        let cap = Settings {
            store_timeout: Duration::from_millis(200),
            ..settings(Duration::from_secs(4))
        };
        let (w, r, epoch) = at_work(cap).await;
        let b = stage(&w, 1);
        w.d.aws.remove(&key(1));
        if late {
            w.d.aws.delay_gets(&key(1), Duration::from_secs(4));
        }
        send_pending(&w, 1, &b, &epoch);
        let given_back = |c: &String| c.starts_with("release ") && c.contains(&mid(1));
        w.until("the message to be given back", 40, |w| {
            w.store.calls().iter().any(given_back)
        })
        .await;
        w.store.fail(Op::Claim, 100_000);
        let ended = tokio::time::timeout(Duration::from_secs(60), r).await;
        ended.expect("the run is not held for ever").unwrap();
        let got = w.d.prompts_received();
        assert!(!got.iter().any(|p| p.contains(&text(1))), "{got:#?}");
        let told = not_delivered(&w, 1);
        let states: Vec<_> = told.iter().map(|v| v["state"].clone()).collect();
        assert_eq!(states, ["pending", "rejected"], "late {late}: {told:?}");
        let words = told[0]["detail"].as_str().unwrap();
        assert!(words.starts_with("not delivered in this session: "));
        assert!(words.contains("next session"), "{words}");
        // The client cuts a notice at 160 characters.
        assert!(words.chars().count() <= 160, "{words}");
    }
}
