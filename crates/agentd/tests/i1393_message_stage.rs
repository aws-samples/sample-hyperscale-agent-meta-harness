//! Protocol 1.90.0 (issue 1393): a message whose branch is staged off the request path reaches agentd
//! with its stage pending (`MessageFetchStage`). When the module takes it, it reads the object at the stage's key: a git bundle is fetched
//! into the clone as `refs/remotes/origin/<branch>` before the text, as a branch staged at once is; the repo-gateway's failure text
//! (`stage_failure_text`) and a stage stored failed give one sentence that names the error, and the text still goes out. While the
//! object is not there yet, the module waits for it within its decision cap, and a bundle that lands meanwhile is used.
//!
//! The fake engine of `direct_messages_world` (`FAKE_ACP_CLINE=1`), the real message module on its server model, and the fake bucket of
//! `direct_support`.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::messages::{Message, Mode, State};
use direct_messages_world::*;
use direct_support::{FakeAws, RUN};
use harness_protocol::messages::{FetchStageState, MessageFetchStage, stage_failure_text};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const MID: &str = "01M5A2R7K3C9XJ4D8E6F000009";
const TEXT: &str = "merge origin/feature/login into the work";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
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

fn key() -> String {
    format!("runs/{RUN}/input/fetch/m-{MID}.bundle")
}

/// `feature/login` on the rig's source repository, bundled as the repo-gateway's `stage-message-branch` does: the branch at
/// `refs/hamh/fetch/m-<MID>`, the base left out. Returns the bundle's bytes and the branch's tip.
fn message_bundle(w: &World) -> (Vec<u8>, String) {
    message_bundle_of(w, MID)
}

/// [`message_bundle`] for the message `id`: the branch at `refs/hamh/fetch/m-<id>`. A second call bundles the branch made by the first.
fn message_bundle_of(w: &World, id: &str) -> (Vec<u8>, String) {
    let src = w.d.dir.join("python-calc");
    let base = git(&src, &["rev-parse", "main"]);
    if git(&src, &["branch", "--list", "feature/login"]).is_empty() {
        git(&src, &["checkout", "-q", "-b", "feature/login", &base]);
        std::fs::write(src.join("login.py"), "def login():\n    return True\n").unwrap();
        git(&src, &["add", "login.py"]);
        git(&src, &["commit", "-q", "-m", "add login"]);
        git(&src, &["checkout", "-q", "main"]);
    }
    let tip = git(&src, &["rev-parse", "feature/login"]);
    let at = format!("refs/hamh/fetch/m-{id}");
    git(&src, &["update-ref", &at, &tip]);
    let out = w.d.dir.join(format!("m-{id}.bundle"));
    let spec = format!("^{base}");
    git(
        &src,
        &["bundle", "create", "-q", out.to_str().unwrap(), &at, &spec],
    );
    git(&src, &["update-ref", "-d", &at]);
    (std::fs::read(&out).unwrap(), tip)
}

fn stage(state: FetchStageState, detail: Option<&str>) -> MessageFetchStage {
    MessageFetchStage {
        branch: "feature/login".into(),
        key: key(),
        state,
        detail: detail.map(str::to_string),
    }
}

/// Runs the agent, sends the message with `s` while its first prompt is open, and gives the second prompt.
async fn second_prompt(w: &World, s: MessageFetchStage) -> String {
    let run = w.run();
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    let epoch = w.epoch().await;
    w.store
        .accept(Message {
            id: MID.into(),
            text: TEXT.into(),
            mode: Mode::Next,
            epoch,
            seq: 0,
        })
        .unwrap();
    w.store.stage_pending(MID, s);
    let resp = run.await.unwrap();
    let got = w.d.prompts_received();
    assert_eq!(got.len(), 2, "{got:?}\n{resp:?}");
    assert_eq!(w.store.state(MID), Some(State::Delivered { turn: 2 }));
    got[1].clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn int_p190_566fix_a_pending_stage_whose_bundle_is_there_is_fetched_before_the_text() {
    let w = World::start(&directive(r#"{"work_ms": 1500}"#), &[], quick(), &pid_dir()).await;
    let (bytes, tip) = message_bundle(&w);
    w.d.aws.put(&key(), bytes);
    let prompt = second_prompt(&w, stage(FetchStageState::Pending, None)).await;
    assert_eq!(
        prompt,
        format!(
            "{}\n\n{TEXT}",
            agentd::direct::messages::fetched_line("feature/login", &tip)
        )
    );
    let origin = git(
        &w.d.worktree(),
        &["rev-parse", "refs/remotes/origin/feature/login"],
    );
    assert_eq!(origin, tip);
}

#[tokio::test(flavor = "multi_thread")]
async fn int_p190_566fix_a_stage_the_gateway_failed_still_delivers_the_text_with_the_error() {
    let w = World::start(&directive(r#"{"work_ms": 1500}"#), &[], quick(), &pid_dir()).await;
    let failure = stage_failure_text("--fetch-branch feature/login: the fetch from cc:x timed out");
    w.d.aws.put(&key(), failure.into_bytes());
    let prompt = second_prompt(&w, stage(FetchStageState::Pending, None)).await;
    let (line, text) = prompt.split_once("\n\n").unwrap();
    let head = agentd::direct::messages::unfetched_head("feature/login");
    assert!(line.starts_with(&head), "{line}");
    assert!(line.contains("the fetch from cc:x timed out"), "{line}");
    assert!(!line.contains('\n'), "one sentence: {line}");
    assert_eq!(text, TEXT);
}

#[tokio::test(flavor = "multi_thread")]
async fn int_p190_566fix_a_stage_stored_failed_delivers_the_text_with_its_sentence() {
    let w = World::start(&directive(r#"{"work_ms": 1500}"#), &[], quick(), &pid_dir()).await;
    let why = "the repo-gateway could not be asked to stage it, so the branch was not staged";
    let prompt = second_prompt(&w, stage(FetchStageState::Failed, Some(why))).await;
    let (line, text) = prompt.split_once("\n\n").unwrap();
    let head = agentd::direct::messages::unfetched_head("feature/login");
    assert!(line.starts_with(&head), "{line}");
    assert!(line.contains("could not be asked to stage it"), "{line}");
    assert_eq!(text, TEXT);
}

#[tokio::test(flavor = "multi_thread")]
async fn int_p190_566fix_a_bundle_that_lands_while_the_module_waits_is_fetched() {
    let w = World::start(&directive(r#"{"work_ms": 1500}"#), &[], quick(), &pid_dir()).await;
    let (bytes, tip) = message_bundle(&w);
    // The repo-gateway finishes a moment after the module first looks.
    let late = FakeAws {
        base: w.d.aws.base.clone(),
        state: w.d.aws.state.clone(),
    };
    let k = key();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(2500)).await;
        late.put(&k, bytes);
    });
    let prompt = second_prompt(&w, stage(FetchStageState::Pending, None)).await;
    assert_eq!(
        prompt,
        format!(
            "{}\n\n{TEXT}",
            agentd::direct::messages::fetched_line("feature/login", &tip)
        )
    );
}

/// A stage that names another key than its message's is not read: the text goes out with the sentence that names the expected key.
#[tokio::test(flavor = "multi_thread")]
async fn int_p190_566fix_a_stage_at_another_key_is_not_read_and_the_text_still_goes() {
    let w = World::start(&directive(r#"{"work_ms": 1500}"#), &[], quick(), &pid_dir()).await;
    let mut s = stage(FetchStageState::Pending, None);
    s.key = format!("runs/{RUN}/input/fetch/m-01M5A2R7K3C9XJ4D8E6F000010.bundle");
    let prompt = second_prompt(&w, s).await;
    let (line, text) = prompt.split_once("\n\n").unwrap();
    assert!(
        line.contains(&format!("the staged bundle is not at {}", key())),
        "{line}"
    );
    assert_eq!(text, TEXT);
}

/// `fetch_branches::place_one` refuses a name that is no branch before git runs, and a bundle that is not there is git's error; the file
/// is removed either way.
#[tokio::test]
async fn int_p190_566fix_place_one_refuses_a_bad_name_and_a_missing_bundle() {
    let dir = crate::common::scratch("i1393-place-one");
    let repo = dir.join("clone");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    let bundle = dir.join("m.bundle");
    std::fs::write(&bundle, b"not a bundle").unwrap();
    let e = agentd::direct::fetch_branches::place_one(&repo, &bundle, MID, "a..b")
        .await
        .unwrap_err();
    assert!(e.contains("no branch name"), "{e}");
    let e = agentd::direct::fetch_branches::place_one(&repo, &bundle, MID, "feature")
        .await
        .unwrap_err();
    assert!(!e.is_empty());
    assert!(!bundle.exists(), "the file is removed");
    assert_eq!(
        agentd::direct::fetch_branches::message_bundle_path(&dir, MID),
        dir.join("fetch").join(format!("m-{MID}.bundle"))
    );
}

/// Issue 1393: the module never sends a message whose stage is pending while the object at its key is
/// missing. It gives the claim back, keeps the message for a later decision and looks at the key again, for as long as the run lasts and
/// not for a quarter of its decision cap. Here the bundle lands after more than the cap, and the branch is in the clone before the text.
#[tokio::test(flavor = "multi_thread")]
async fn int_p190_566fixfix_a_bundle_that_lands_after_the_decision_cap_still_reaches_the_session_before_the_text()
 {
    let mut s = quick();
    s.decision_cap = Duration::from_secs(2);
    let w = World::start(&directive(r#"{"work_ms": 1500}"#), &[], s, &pid_dir()).await;
    let (bytes, tip) = message_bundle(&w);
    let late = FakeAws {
        base: w.d.aws.base.clone(),
        state: w.d.aws.state.clone(),
    };
    let k = key();
    // More than two decision caps after the module first looks (the message is sent while the first prompt is open, 1.5 s of work).
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(7)).await;
        late.put(&k, bytes);
    });
    let prompt = second_prompt(&w, stage(FetchStageState::Pending, None)).await;
    assert_eq!(
        prompt,
        format!(
            "{}\n\n{TEXT}",
            agentd::direct::messages::fetched_line("feature/login", &tip)
        ),
        "the branch comes before the text"
    );
    let origin = git(
        &w.d.worktree(),
        &["rev-parse", "refs/remotes/origin/feature/login"],
    );
    assert_eq!(origin, tip);
}

/// Issue 1393: a run that ends with the stage still pending does not send the text without the branch and does not lose
/// the message: it ends rejected as sealed and the user is told it was not delivered, as for every message the run's end leaves unread.
#[tokio::test(flavor = "multi_thread")]
async fn int_p190_566fixfix_a_run_that_ends_with_the_stage_pending_names_the_message_not_delivered()
{
    use agentd::direct::messages::{MemoryStore, RejectReason};
    use harness_protocol::direct::DirectObservationKind;
    let d = direct_support::Direct::start(direct_support::Opts {
        prompt: directive(r#"{"work_ms": 1500}"#),
        engine_env: env(&[]),
        edit_cfg: cfg(),
        timeout_s: 12,
        ..direct_support::Opts::default()
    })
    .await;
    let w = World::around(d, MemoryStore::new(), quick(), &pid_dir());
    let run = w.run();
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    let epoch = w.epoch().await;
    w.store
        .accept(Message {
            id: MID.into(),
            text: TEXT.into(),
            mode: Mode::Next,
            epoch,
            seq: 0,
        })
        .unwrap();
    w.store
        .stage_pending(MID, stage(FetchStageState::Pending, None));
    run.await.unwrap();
    assert_eq!(
        w.d.prompts_received().len(),
        1,
        "the text did not go out without its branch: {:?}",
        w.d.prompts_received()
    );
    assert_eq!(
        w.store.state(MID),
        Some(State::Rejected(RejectReason::RunSealed)),
        "{:?}",
        w.store.calls()
    );
    let s = w.d.summary();
    let o = s
        .observations
        .iter()
        .find(|o| o.kind == DirectObservationKind::MessageNotDelivered)
        .unwrap_or_else(|| panic!("no observation names the message: {:?}", s.observations));
    assert_eq!(o.message_id.as_deref(), Some(MID));
    let notices: Vec<serde_json::Value> =
        w.d.aws
            .progress("notify")
            .into_iter()
            .map(|(_, v)| v)
            .filter(|v| v["reason"] == "message-not-delivered")
            .collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0]["messageId"], MID);
}

/// Issue 1393: when the module delivers a message whose bundle it placed it tells the ledger the stage is ready, and when it
/// delivers the gateway's failure text it tells it failed with the reason (the outcome `fetch-staged`), so `ham say --json`, `ham messages`
/// and the messages view show what became of the branch and not a stage that stays pending for good.
#[tokio::test(flavor = "multi_thread")]
async fn int_p190_566fixfix_the_module_tells_the_ledger_what_became_of_the_stage() {
    let w = World::start(&directive(r#"{"work_ms": 1500}"#), &[], quick(), &pid_dir()).await;
    let (bytes, _tip) = message_bundle(&w);
    w.d.aws.put(&key(), bytes);
    second_prompt(&w, stage(FetchStageState::Pending, None)).await;
    assert_eq!(
        w.store.stage_result(MID),
        Some((FetchStageState::Ready, None)),
        "{:?}",
        w.store.calls()
    );
    let w = World::start(&directive(r#"{"work_ms": 1500}"#), &[], quick(), &pid_dir()).await;
    w.d.aws.put(
        &key(),
        stage_failure_text("feature/login does not exist in cc:x").into_bytes(),
    );
    second_prompt(&w, stage(FetchStageState::Pending, None)).await;
    assert_eq!(
        w.store.stage_result(MID),
        Some((
            FetchStageState::Failed,
            Some("feature/login does not exist in cc:x".to_string())
        )),
        "{:?}",
        w.store.calls()
    );
}

/// Issue 1393: a read of the stage's key that the bucket refuses for good (403 `AccessDenied`, a bucket or key policy) is no stage that has
/// not landed: the text goes out with one sentence that names the refusal, and the ledger is told the stage failed. A missing key (404,
/// `NoSuchKey`) is still kept back until the bundle lands (`int_p190_566fix_a_bundle_that_lands_while_the_module_waits_is_fetched`).
#[tokio::test(flavor = "multi_thread")]
async fn int_mqi_566fix_an_access_denied_read_of_the_stage_sends_the_text_with_the_reason() {
    let w = World::start(&directive(r#"{"work_ms": 1500}"#), &[], quick(), &pid_dir()).await;
    let (bytes, _tip) = message_bundle(&w);
    w.d.aws.put(&key(), bytes);
    w.d.aws
        .fail_gets_as(&key(), 10_000, direct_support::GetFailure::Denied);
    let run = w.run();
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    let epoch = w.epoch().await;
    w.store
        .accept(Message {
            id: MID.into(),
            text: TEXT.into(),
            mode: Mode::Next,
            epoch,
            seq: 0,
        })
        .unwrap();
    w.store
        .stage_pending(MID, stage(FetchStageState::Pending, None));
    let ended = tokio::time::timeout(Duration::from_secs(40), run).await;
    let resp = ended
        .unwrap_or_else(|_| {
            panic!(
                "the message was kept back for a key agentd may not read: {:?}",
                w.store.calls()
            )
        })
        .unwrap();
    let got = w.d.prompts_received();
    assert_eq!(got.len(), 2, "{got:?}\n{resp:?}");
    let (line, text) = got[1].split_once("\n\n").unwrap();
    let head = agentd::direct::messages::unfetched_head("feature/login");
    assert!(line.starts_with(&head), "{line}");
    assert!(line.contains("AccessDenied"), "{line}");
    assert_eq!(text, TEXT);
    assert_eq!(w.store.state(MID), Some(State::Delivered { turn: 2 }));
    let (state, detail) = w.store.stage_result(MID).unwrap();
    assert_eq!(state, FetchStageState::Failed);
    assert!(detail.unwrap_or_default().contains("AccessDenied"));
}

/// Issue 1393: S3 answers a GET of a missing key with 403 `AccessDenied` to a role whose `s3:ListBucket` has an `s3:prefix` condition (the
/// worker's role), since the GET carries no prefix. Such a 403 is still a stage that has not landed: the module asks a listing of the exact
/// key, finds nothing there and keeps the message back, and once the bundle lands the branch goes in before the text.
#[tokio::test(flavor = "multi_thread")]
async fn int_mqi_566fix_a_missing_stage_key_answered_403_still_waits_for_the_bundle() {
    let w = World::start(&directive(r#"{"work_ms": 1500}"#), &[], quick(), &pid_dir()).await;
    let (bytes, tip) = message_bundle(&w);
    w.d.aws.absent_gets_answer_403(&key());
    let late = FakeAws {
        base: w.d.aws.base.clone(),
        state: w.d.aws.state.clone(),
    };
    let k = key();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(4500)).await;
        late.put(&k, bytes);
    });
    let prompt = second_prompt(&w, stage(FetchStageState::Pending, None)).await;
    assert_eq!(
        prompt,
        format!(
            "{}\n\n{TEXT}",
            agentd::direct::messages::fetched_line("feature/login", &tip)
        ),
        "the 403 of a missing key kept the message back until the bundle landed"
    );
}

/// Issue 1393: a read of the stage's key that fails with an answer that may pass (a 500 through the read's own tries) is no lasting
/// failure: the message is kept back and the key is read again, and the bundle is fetched before the text once the bucket answers.
#[tokio::test(flavor = "multi_thread")]
async fn int_mqi_566fix_a_stage_read_that_fails_for_a_moment_waits_and_fetches_the_bundle() {
    let w = World::start(&directive(r#"{"work_ms": 1500}"#), &[], quick(), &pid_dir()).await;
    let (bytes, tip) = message_bundle(&w);
    w.d.aws.put(&key(), bytes);
    // Two whole reads of three GETs each answer 500; the third read gets the bundle.
    w.d.aws
        .fail_gets_as(&key(), 6, direct_support::GetFailure::Status500);
    let prompt = second_prompt(&w, stage(FetchStageState::Pending, None)).await;
    assert_eq!(
        prompt,
        format!(
            "{}\n\n{TEXT}",
            agentd::direct::messages::fetched_line("feature/login", &tip)
        ),
        "a read that failed for a moment did not send the text without its branch"
    );
}

/// The notices the user was shown about message `id`.
fn notices_of(w: &World, id: &str) -> Vec<serde_json::Value> {
    w.d.aws
        .progress("notify")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| v["messageId"] == id)
        .collect()
}

/// Issue 1393: a `--now` message whose branch the repo-gateway is still staging (its stage is
/// pending and no bundle is staged yet) does not cut the open turn: the turn would lose its work and the message would only wait for its
/// branch. The open turn completes with no `session/cancel`, the user is told once that its branch is being staged, and once the bundle
/// lands the message goes out with the branch line before its text.
#[tokio::test(flavor = "multi_thread")]
async fn int_p190_a_now_message_whose_stage_is_pending_does_not_interrupt() {
    let w = World::start(&directive(r#"{"work_ms": 2500}"#), &[], quick(), &pid_dir()).await;
    let (bytes, tip) = message_bundle(&w);
    let late = FakeAws {
        base: w.d.aws.base.clone(),
        state: w.d.aws.state.clone(),
    };
    let k = key();
    let run = w.run();
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    let epoch = w.epoch().await;
    // The stage is stored with the message, as control-api writes them in one item.
    w.store
        .stage_pending(MID, stage(FetchStageState::Pending, None));
    w.store
        .accept(Message {
            id: MID.into(),
            text: TEXT.into(),
            mode: Mode::Now,
            epoch,
            seq: 0,
        })
        .unwrap();
    // The bundle lands after the open turn has ended by itself.
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(4)).await;
        late.put(&k, bytes);
    });
    let resp = run.await.unwrap();
    let log = w.log();
    assert_eq!(
        log.matches("\ncancel ").count(),
        0,
        "no session/cancel for a message whose branch is being staged:\n{log}"
    );
    assert!(
        !log.contains("stop=cancelled"),
        "the open turn completed:\n{log}"
    );
    let told = notices_of(&w, MID);
    assert_eq!(told.len(), 1, "told once: {told:?}");
    assert_eq!(
        told[0]["detail"], "its branch is being staged; delivered after this turn",
        "{told:?}"
    );
    let got = w.d.prompts_received();
    assert_eq!(got.len(), 2, "{got:?}\n{resp:?}");
    assert_eq!(
        got[1],
        format!(
            "{}\n\n{TEXT}",
            agentd::direct::messages::fetched_line("feature/login", &tip)
        ),
        "the branch comes before the text"
    );
    assert_eq!(w.store.state(MID), Some(State::Delivered { turn: 2 }));
}

/// A module that votes one prompt at the first turn end, ahead of the message module: here a prompt that the provider refuses for good.
struct FailingFollowUp;

impl agentd::direct::hooks::DirectHook for FailingFollowUp {
    fn name(&self) -> &'static str {
        "failing-follow-up"
    }

    fn on_turn_end<'a>(
        &'a self,
        end: &'a agentd::direct::hooks::TurnEnd<'a>,
    ) -> agentd::BoxFuture<'a, agentd::direct::hooks::TurnVote> {
        let n = end.n;
        Box::pin(async move {
            if n != 1 {
                return agentd::direct::hooks::TurnVote::Done;
            }
            let fake = serde_json::json!({
                "work_ms": 5,
                "error": {
                    "message": "Internal error: The security token included in the request is invalid.",
                    "data": {"errorName": "UnrecognizedClientException", "statusCode": 403, "isRetryable": false}
                }
            });
            agentd::direct::hooks::TurnVote::Prompt(format!("Continue the work @fake{fake}"))
        })
    }
}

/// Issue 1393: the seal hold opens only on a seal that every module voted `Done`. A message whose branch is being staged waits in
/// `staging` from the first turn end, where another module's prompt wins; that prompt then fails for good (the provider refuses it). The
/// seal asks no module (`None`: an unanswered prompt), so the run ends at once with the provider's failure, and the message is rejected as
/// sealed and named not delivered, with no wait for a bundle that never lands.
#[tokio::test(flavor = "multi_thread")]
async fn int_mqi_566fix_a_run_whose_last_prompt_fails_with_a_message_in_staging_ends_at_once() {
    use agentd::direct::hooks::DirectHook;
    use agentd::direct::messages::RejectReason;
    use harness_protocol::direct::{DirectObservationKind, DirectOutcome};
    let w = World::start(&directive(r#"{"work_ms": 1500}"#), &[], quick(), &pid_dir()).await;
    let run = w.run_after(vec![
        std::sync::Arc::new(FailingFollowUp) as std::sync::Arc<dyn DirectHook>
    ]);
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    let epoch = w.epoch().await;
    w.store
        .stage_pending(MID, stage(FetchStageState::Pending, None));
    w.store
        .accept(Message {
            id: MID.into(),
            text: TEXT.into(),
            mode: Mode::Next,
            epoch,
            seq: 0,
        })
        .unwrap();
    let t0 = std::time::Instant::now();
    let ended = tokio::time::timeout(Duration::from_secs(40), run).await;
    let took = t0.elapsed();
    let resp = ended
        .unwrap_or_else(|_| {
            panic!(
                "the run was held for the stage after its last prompt failed ({took:?}): {:?}",
                w.store.calls()
            )
        })
        .unwrap();
    let got = w.d.prompts_received();
    assert_eq!(
        got.len(),
        2,
        "the task and the module's prompt: {got:?}\n{resp:?}"
    );
    assert!(got[1].starts_with("Continue the work"), "{got:?}");
    let s = w.d.summary();
    assert_eq!(
        s.outcome,
        DirectOutcome::StoppedProviderError,
        "{}",
        s.label
    );
    assert_eq!(
        w.store.state(MID),
        Some(State::Rejected(RejectReason::RunSealed)),
        "{:?}",
        w.store.calls()
    );
    let o = s
        .observations
        .iter()
        .find(|o| o.kind == DirectObservationKind::MessageNotDelivered)
        .unwrap_or_else(|| panic!("no observation names the message: {:?}", s.observations));
    assert_eq!(o.message_id.as_deref(), Some(MID));
}

/// The second message of [`int_p190_two_staged_messages_keep_the_order_they_were_sent_in`], and its text.
const MID2: &str = "01M5A2R7K3C9XJ4D8E6F000010";
const TEXT2: &str = "and then look at origin/feature/login again";

/// Issue 1393: two messages that bring in a branch keep the order they were sent in. The second
/// one's bundle lands first; the first one's lands later. The first message, which waits at the head of `staging`, is still delivered
/// first, and the second after it.
#[tokio::test(flavor = "multi_thread")]
async fn int_p190_two_staged_messages_keep_the_order_they_were_sent_in() {
    let w = World::start(&directive(r#"{"work_ms": 1500}"#), &[], quick(), &pid_dir()).await;
    let (bytes, tip) = message_bundle(&w);
    let (bytes2, _) = message_bundle_of(&w, MID2);
    let key2 = format!("runs/{RUN}/input/fetch/m-{MID2}.bundle");
    let late = FakeAws {
        base: w.d.aws.base.clone(),
        state: w.d.aws.state.clone(),
    };
    let late2 = FakeAws {
        base: w.d.aws.base.clone(),
        state: w.d.aws.state.clone(),
    };
    let k = key();
    let k2 = key2.clone();
    let run = w.run();
    w.pump();
    w.until("the first prompt to be open", 20, |w| {
        w.count("prompt-open") == 1
    })
    .await;
    let epoch = w.epoch().await;
    for (id, text, key, seq) in [(MID, TEXT, key(), 1), (MID2, TEXT2, key2.clone(), 2)] {
        w.store.stage_pending(
            id,
            MessageFetchStage {
                branch: "feature/login".into(),
                key,
                state: FetchStageState::Pending,
                detail: None,
            },
        );
        w.store
            .accept(Message {
                id: id.into(),
                text: text.into(),
                mode: Mode::Next,
                epoch: epoch.clone(),
                seq,
            })
            .unwrap();
    }
    // Both are kept back in `staging` at the first turn end. The second message's bundle lands first, the first message's well after it,
    // so the module looks at the first one (the head) at least once while the second one's bundle is already there.
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(3)).await;
        late2.put(&k2, bytes2);
        tokio::time::sleep(Duration::from_secs(4)).await;
        late.put(&k, bytes);
    });
    let resp = run.await.unwrap();
    let got = w.d.prompts_received();
    assert_eq!(got.len(), 3, "{got:?}\n{resp:?}");
    let line = agentd::direct::messages::fetched_line("feature/login", &tip);
    assert_eq!(
        got[1],
        format!("{line}\n\n{TEXT}"),
        "the first message goes first: {got:?}"
    );
    assert_eq!(
        got[2],
        format!("{line}\n\n{TEXT2}"),
        "then the second: {got:?}"
    );
    assert_eq!(w.store.state(MID), Some(State::Delivered { turn: 2 }));
    assert_eq!(w.store.state(MID2), Some(State::Delivered { turn: 3 }));
}
