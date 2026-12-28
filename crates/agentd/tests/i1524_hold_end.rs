//! Issue 1524: a run whose engine closes its pipe during the check hold.
#![allow(clippy::unwrap_used)]

use crate::common;
use agentd::BoxFuture;
use agentd::acp::{AcpClient, Activity};
use agentd::direct::check_hold::{Candidate, CheckHold, CheckPort};
use agentd::direct::collector::DirectCollector;
use agentd::direct::context::ContextDir;
use agentd::direct::driver::{
    CheckWiring, InputWiring, NoProbe, NoRespawn, PromptPlan, run_direct_stages,
};
use agentd::direct::hooks::{DirectHook, Event, Hooks};
use agentd::direct::input::{ChangedFiles, DigestSource, DigestSources, InputPolicy, TreeSource};
use agentd::direct::retry::RetryPolicy;
use agentd::direct::review::{ReviewPlan, ReviewRepo};
use agentd::events::EventRecorder;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, duplex};
use tokio::sync::{Notify, mpsc, watch};

struct Parts(Arc<Notify>);

impl TreeSource for Parts {
    fn changed_files(&self, _limit: usize) -> BoxFuture<'_, Option<ChangedFiles>> {
        let paths = vec!["a.py".to_string()];
        Box::pin(async { Some(ChangedFiles { paths, total: 1 }) })
    }
}

impl DigestSource for Parts {
    fn gather(&self) -> BoxFuture<'_, DigestSources> {
        Box::pin(async { DigestSources::default() })
    }
}

impl ReviewRepo for Parts {
    fn head(&self) -> BoxFuture<'_, Option<String>> {
        Box::pin(async { None })
    }
    fn base_top_level(&self) -> BoxFuture<'_, Option<Vec<String>>> {
        Box::pin(async { None })
    }
    fn untracked(&self) -> BoxFuture<'_, Option<u32>> {
        Box::pin(async { None })
    }
}

/// The hold begins: the engine ends.
impl CheckPort for Parts {
    fn prepare(&self) -> BoxFuture<'_, Result<Candidate, String>> {
        self.0.notify_one();
        let head = "0".repeat(40);
        Box::pin(async {
            Ok(Candidate {
                head,
                copy: 1,
                left_out: 0,
            })
        })
    }
}

struct CancelAtTheEnd(watch::Sender<bool>);

impl DirectHook for CancelAtTheEnd {
    fn name(&self) -> &'static str {
        "cancel-at-the-end"
    }
    fn on_event(&self, event: &Event<'_>) {
        if matches!(event, Event::SessionEnded(_)) {
            self.0.send_replace(true);
        }
    }
}

/// The modules hear that the session is over before the review round's rule is read: a cancel that one of them raises then is the reason.
#[tokio::test(start_paused = true)]
async fn i1524_a_run_that_ends_in_the_hold_judges_its_round_after_the_sessions_end() {
    let (client_w, engine_r) = duplex(1 << 16);
    let (mut out, client_r) = duplex(1 << 16);
    let parts = Arc::new(Parts(Arc::new(Notify::new())));
    let held = parts.0.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(engine_r).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let ask: Value = serde_json::from_str(&line).unwrap();
            let prompt = ask["method"] == "session/prompt";
            if prompt {
                let said = json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "Shall I go on?"}});
                let update = json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s1", "update": said}});
                out.write_all(format!("{update}\n").as_bytes())
                    .await
                    .unwrap();
            }
            let result = json!({"protocolVersion": 1, "sessionId": "s1", "stopReason": "end_turn", "configOptions": [{"id": "model", "currentValue": "m1"}]});
            let answer = json!({"jsonrpc": "2.0", "id": ask["id"], "result": result});
            out.write_all(format!("{answer}\n").as_bytes())
                .await
                .unwrap();
            if prompt {
                held.notified().await;
                return;
            }
        }
    });
    let (cancel_tx, cancel) = watch::channel(false);
    let (_answers, instructions) = mpsc::channel(1);
    let dir = common::scratch("i1524-hold-end");
    let rec = EventRecorder::new("run1", "direct");
    let wiring = InputWiring {
        policy: InputPolicy::default(),
        instructions,
        cancel: cancel.clone(),
        tree: parts.clone(),
        sources: parts.clone(),
        context: ContextDir::create(&dir).unwrap(),
        task: "Do it.".into(),
        delivery: None,
        starter: None,
        pushed: None,
        engine_label: "the engine".into(),
        routes: Vec::new(),
        rec: rec.clone(),
        audit: None,
        log: None,
        review: Some(ReviewPlan::new(
            None,
            true,
            Duration::ZERO,
            "base",
            parts.clone(),
        )),
        check: Some(CheckWiring {
            hold: Arc::new(CheckHold::new(Duration::from_secs(600))),
            port: parts.clone(),
            margin: Duration::ZERO,
        }),
    };
    let plan = PromptPlan {
        cwd: "/work".into(),
        engine: "fake-acp".into(),
        model: "m1".into(),
        prompt: "Do it.".into(),
        nudge: None,
        cancel: Some(cancel),
        timeout: Duration::from_secs(3600),
        silence: Duration::from_secs(900),
        retry: RetryPolicy::off(),
        failover: None,
        engine_stop_resumes: 0,
    };
    let activity = Activity::new();
    let mut client = AcpClient::new(client_r, client_w).with_activity(activity.clone());
    let mut collector = DirectCollector::new(rec.clone())
        .with_hooks(Hooks::new(vec![Arc::new(CancelAtTheEnd(cancel_tx))]));
    let end = run_direct_stages(
        &mut client,
        &mut collector,
        &activity,
        &plan,
        &NoProbe,
        Some(wiring),
        &mut NoRespawn::new(),
    )
    .await;
    let events = format!("{:?}", rec.drain());
    assert!(events.contains("no-result"), "no hold ended: {events}");
    let reason = end.review.and_then(|r| r.reason);
    assert_eq!(reason.as_deref(), Some("cancelled"));
}
