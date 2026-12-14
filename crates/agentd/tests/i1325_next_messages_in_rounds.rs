//! Issue 1325: two `next` messages that the user sends while Cline works by itself through the goal plugin's rounds. The REAL goal module
//! and the REAL message module run in the real driver against the engine simulator: `goal_message_in_round` (a follow-up round that is
//! silent for three seconds; a prompt that arrives in a round is answered at once and queued behind it), `goal_round_polling` (a follow-up
//! round of 60 calls that the goal loop's brake ends) and `goal_command_polling` (the first prompt's own run polls a command, the engine
//! goes on by itself, and a prompt that arrives then runs at once before it is answered).
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_messages_world;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::goal::GoalHook;
use agentd::direct::goal::settings::GoalSettings;
use agentd::direct::hooks::DirectHook;
use agentd::direct::messages::{Mode, State};
use common::plugin_folder;
use direct_messages_world::*;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

const A: &str = "Message A: please also add a README line.";
const B: &str = "Message B: and name the function in the README line.";

/// The goal module's settings of `b857_now_in_follow_up_rounds.rs`: the plugin folder of the repository and times short enough to run in
/// seconds.
fn goal_settings() -> GoalSettings {
    let m: BTreeMap<String, String> = [
        (
            "AGENTD_GOAL_PLUGIN_DIR",
            plugin_folder().display().to_string(),
        ),
        ("AGENTD_GOAL_POLL_MS", "20".to_string()),
        ("AGENTD_GOAL_SETTLE_MS", "150".to_string()),
        ("AGENTD_GOAL_DEAD_GRACE_MS", "150".to_string()),
        ("AGENTD_GOAL_KICK_AFTER_S", "1".to_string()),
        ("AGENTD_GOAL_DRAIN_S", "3".to_string()),
        ("AGENTD_GOAL_CLEARED_CONFIRM_MS", "200".to_string()),
        ("AGENTD_GOAL_FALLBACK_QUIET_S", "1".to_string()),
        ("AGENTD_GOAL_CLAIM_WAIT_MS", "300".to_string()),
        ("AGENTD_GOAL_EVENTS_EVERY_S", "0".to_string()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    GoalSettings::from_lookup(&|k| m.get(k).cloned())
}

/// The notices of the run with this reason, as the terminal app receives them.
fn notices(w: &World, reason: &str) -> Vec<serde_json::Value> {
    w.d.aws
        .progress("notify")
        .into_iter()
        .map(|(_, v)| v)
        .filter(|v| v["reason"] == reason)
        .collect()
}

/// How often the engine received a prompt with this text.
fn sent(w: &World, text: &str) -> usize {
    w.d.prompts_received().iter().filter(|p| *p == text).count()
}

/// The place of the first prompt with this text among the prompts the engine received.
fn first_at(w: &World, text: &str) -> Option<usize> {
    w.d.prompts_received().iter().position(|p| p == text)
}

/// A run of the goal loop on `scenario` with the message module last: A is sent once the engine's log holds `after`, B 300 ms later.
async fn two_messages(scenario: &'static str, after: &'static str) -> World {
    let w = World::start_scenario(scenario, quick(), &pid_dir()).await;
    let goal = GoalHook::for_engine("cline", goal_settings())
        .expect("the plugin folder is in the repository");
    let run = w.run_after(vec![goal as Arc<dyn DirectHook>]);
    w.pump();
    w.until(after, 60, move |w| w.log().contains(after)).await;
    w.send("mA", A, Mode::Next).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    w.send("mB", B, Mode::Next).await;
    let _ = run.await.unwrap();
    w
}

/// Both messages reached the engine, A before B, each once, and the control plane holds both delivered.
fn both_went_out_in_order_once(w: &World) {
    let prompts = w.d.prompts_received();
    assert_eq!(sent(w, A), 1, "message A once: {prompts:?}");
    assert_eq!(sent(w, B), 1, "message B once: {prompts:?}");
    assert!(first_at(w, A) < first_at(w, B), "A before B: {prompts:?}");
    for id in ["mA", "mB"] {
        assert!(
            matches!(w.store.state(id), Some(State::Delivered { .. })),
            "{id}: {:?}",
            w.store.state(id)
        );
    }
}

/// The case of the issue with a loop that goes on: the two messages arrive while the engine works through a follow-up round, go out
/// behind it in the order the stage accepted them, each once, and the engine runs each.
#[tokio::test(flavor = "multi_thread")]
async fn i1325_two_next_messages_in_the_follow_up_rounds_go_out_in_order_once_each() {
    let w = two_messages("goal_message_in_round", "round 2 starts").await;
    let log = w.log();
    // TRIGGER PRESENT: both arrived while the engine worked by itself, and it queued each behind its round.
    assert_eq!(
        log.matches("prompt queued during a round").count(),
        2,
        "the messages did not arrive while the engine worked by itself: the test proves nothing\n{log}"
    );
    both_went_out_in_order_once(&w);
    // The engine read them: no notice says otherwise.
    assert!(notices(&w, "message-not-read").is_empty());
    assert_eq!(w.hook.stats().tripwires, 0);
}

/// The case of the issue as it ended: the two messages went out behind a follow-up round, and the goal loop's brake ended the run
/// before the engine reached them. The control plane holds them delivered, so the user is told, once for each, naming it, on the
/// run's notice channel (`turn.progress`, kind `notify`, reason `message-not-read`), oldest first.
#[tokio::test(flavor = "multi_thread")]
async fn i1325_messages_the_engine_never_reached_before_a_brake_ended_the_run_are_named_once_each()
{
    let w = two_messages("goal_round_polling", "round 2 starts").await;
    let log = w.log();
    let agentd_log = w.d.log.lines();
    // TRIGGER PRESENT: both were queued behind the round, and the goal loop's brake ended the run.
    assert_eq!(
        log.matches("prompt queued during a round").count(),
        2,
        "the messages did not arrive while the engine worked by itself: the test proves nothing\n{log}"
    );
    assert!(
        agentd_log.iter().any(|l| l.contains("goal loop brake")),
        "the brake did not end the run: the test proves nothing: {agentd_log:?}"
    );
    both_went_out_in_order_once(&w);
    let told = notices(&w, "message-not-read");
    let ids: Vec<&str> = told
        .iter()
        .filter_map(|v| v["messageId"].as_str())
        .collect();
    assert_eq!(
        ids,
        ["mA", "mB"],
        "one notice for each message, oldest first: {told:?}\n{agentd_log:?}"
    );
    for v in &told {
        assert_eq!(
            v["detail"], "not read; the run ended before this message was reached",
            "{v}"
        );
    }
}

/// A message that went out while a module said the engine works by itself, and whose own run the engine began before it answered the
/// prompt, was read: it is delivered once and never sent again when the engine is idle.
#[tokio::test(flavor = "multi_thread")]
async fn i1325_a_message_the_engine_began_its_run_for_is_not_sent_twice() {
    let w = two_messages("goal_command_polling", "goal claimed").await;
    let agentd_log = w.d.log.lines();
    // TRIGGER PRESENT: the module voted each message while a module said the engine works by itself.
    assert!(
        ["mA", "mB"]
            .iter()
            .all(|id| agentd_log.iter().any(|l| l.contains(&format!(
                "message {id} went out while the engine worked by itself"
            )))),
        "the messages did not go out while the engine worked by itself: the test proves nothing: {agentd_log:?}"
    );
    both_went_out_in_order_once(&w);
    assert!(
        !agentd_log
            .iter()
            .any(|l| l.contains("the message goes out again")),
        "{agentd_log:?}"
    );
    assert!(notices(&w, "message-not-read").is_empty());
}

/// The real goal module; when its brake votes the stop that ends the run, a `next` message is accepted and handed to the message module
/// in the same moment (the events response that carries it arrives then). The poll returns at the stop, so the message module is never
/// asked to vote the message.
struct BrakeThenMessage {
    goal: Arc<GoalHook>,
    store: Arc<agentd::direct::messages::MemoryStore>,
    hook: Arc<agentd::direct::messages::MessagesHook>,
    sent: std::sync::atomic::AtomicBool,
}

impl DirectHook for BrakeThenMessage {
    fn name(&self) -> &'static str {
        self.goal.name()
    }
    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut agentd::direct::hooks::StartupCtx<'b>,
    ) -> agentd::BoxFuture<'a, Result<(), String>> {
        self.goal.on_startup(ctx)
    }
    fn on_wire(&self, wire: &agentd::direct::hooks::Wire<'_>) {
        self.goal.on_wire(wire);
    }
    fn on_event(&self, event: &agentd::direct::hooks::Event<'_>) {
        self.goal.on_event(event);
    }
    fn on_turn_end<'a>(
        &'a self,
        end: &'a agentd::direct::hooks::TurnEnd<'a>,
    ) -> agentd::BoxFuture<'a, agentd::direct::hooks::TurnVote> {
        use agentd::direct::hooks::TurnVote;
        Box::pin(async move {
            let v = self.goal.on_turn_end(end).await;
            if matches!(v, TurnVote::Stop { .. } | TurnVote::StopUnlessAsked { .. })
                && !self.sent.swap(true, std::sync::atomic::Ordering::SeqCst)
                && let Some(epoch) = self.store.current_epoch()
            {
                self.store
                    .accept(agentd::direct::messages::Message {
                        id: MID.into(),
                        text: A.into(),
                        mode: Mode::Next,
                        epoch,
                        seq: 0,
                    })
                    .unwrap();
                self.hook
                    .on_controls(&notice_controls(&self.store.handout()));
            }
            v
        })
    }
    fn on_seal<'a>(
        &'a self,
        end: &'a agentd::direct::hooks::TurnEnd<'a>,
    ) -> agentd::BoxFuture<'a, agentd::direct::hooks::TurnVote> {
        self.goal.on_seal(end)
    }
    fn round_open(&self, prompts_begun: u32) -> bool {
        self.goal.round_open(prompts_begun)
    }
    fn usage_outside_prompts(&self) -> Option<harness_protocol::common::Usage> {
        self.goal.usage_outside_prompts()
    }
    fn on_shutdown<'a>(
        &'a self,
        end: &'a agentd::direct::hooks::Shutdown<'a>,
    ) -> agentd::BoxFuture<'a, ()> {
        self.goal.on_shutdown(end)
    }
    fn on_summary<'a>(
        &'a self,
        ctx: agentd::direct::hooks::SummaryCtx<'a>,
    ) -> agentd::BoxFuture<'a, ()> {
        self.goal.on_summary(ctx)
    }
}

const MID: &str = "01M9P0F1B2C3D4E5F6G7H8J9KM";

/// Issue 1325: a `next` message is accepted and the goal loop's brake ends the run before the message module votes it. The run's
/// end names it exactly once (`message-not-delivered`, rejected, run-sealed), and the control plane's record says it was never sent.
#[tokio::test(flavor = "multi_thread")]
async fn i1325b_a_next_message_the_brake_ends_the_run_before_it_is_voted_is_named_once_and_recorded_never_sent()
 {
    let w = World::start_scenario("goal_round_polling", quick(), &pid_dir()).await;
    let goal = GoalHook::for_engine("cline", goal_settings())
        .expect("the plugin folder is in the repository");
    let wrapper = Arc::new(BrakeThenMessage {
        goal,
        store: w.store.clone(),
        hook: w.hook.clone(),
        sent: std::sync::atomic::AtomicBool::new(false),
    });
    let run = w.run_after(vec![wrapper.clone() as Arc<dyn DirectHook>]);
    let _ = run.await.unwrap();
    let agentd_log = w.d.log.lines();
    // TRIGGER PRESENT: the brake ended the run, and the message was accepted at its stop and never voted.
    assert!(
        agentd_log.iter().any(|l| l.contains("goal loop brake")),
        "the brake did not end the run: the test proves nothing: {agentd_log:?}"
    );
    assert!(
        wrapper.sent.load(std::sync::atomic::Ordering::SeqCst),
        "no message was accepted at the brake's stop: the test proves nothing: {agentd_log:?}"
    );
    assert_eq!(sent(&w, A), 0, "{:?}", w.d.prompts_received());
    let told = notices(&w, "message-not-delivered");
    assert_eq!(told.len(), 1, "{told:?}\n{agentd_log:?}");
    assert_eq!(
        (
            told[0]["messageId"].as_str(),
            told[0]["state"].as_str(),
            told[0]["messageReason"].as_str()
        ),
        (Some(MID), Some("rejected"), Some("run-sealed")),
        "{told:?}"
    );
    assert!(notices(&w, "message-not-read").is_empty());
    assert_eq!(
        w.store.state(MID),
        Some(State::Rejected(
            agentd::direct::messages::RejectReason::RunSealed
        )),
        "{:?}",
        w.store.calls()
    );
}
