//! Issue 524 (Codex as an engine): the words run-session writes for a run of the `codex` profile read Codex: the pull request text, the label of the
//! delivery plan and its evidence, `run.completed` and `run.blocked`, and the stop reason of the Run item. None of them says Cline or the bare
//! profile word. The Cline and OpenCode words stay as `b788_engine_words.rs` pins them.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::common::Engine;
use harness_protocol::direct::{DirectOutcome, DirectSummary, banned_claim_word};
use harness_protocol::envelope::{Envelope, Payload};
use harness_protocol::target::RunTarget;
use run_session::error::RunSessionError;
use run_session::events;
use run_session::ops::{Op, handle};
use run_session::text::{self, PrFacts};
use serde_json::{Value, json};
use support::fakes::*;

fn codex() -> Engine {
    Engine::new("codex").unwrap()
}

fn facts(engine: Engine, message: Option<&str>) -> PrFacts<'_> {
    PrFacts {
        run_id: RUN,
        engine,
        outcome: DirectOutcome::ReportedDone,
        model_id: MODEL,
        wall_s: Some(3_731),
        sessions: None,
        last_session_s: None,
        message,
        message_before_review: None,
        detail: None,
        from_snapshot: false,
        read_back: false,
        snapshot_at: None,
        continues: None,
        starter: None,
        records_commit: None,
        started_from: None,
        review: None,
        switched: None,
        committed_by_harness: false,
    }
}

#[test]
fn i524g_a_codex_description_differs_from_clines_only_in_the_name() {
    let cline = text::description(&facts(Engine::CLINE, Some("Added pct.\nTwo tests.")));
    let codex_text = text::description(&facts(codex(), Some("Added pct.\nTwo tests.")));
    assert_eq!(codex_text.replace("Codex", "Cline"), cline);
    assert!(
        codex_text.starts_with("Codex reported done\n"),
        "{codex_text}"
    );
    assert!(
        codex_text.contains("Codex's last message:\n"),
        "{codex_text}"
    );
    assert!(!codex_text.contains("Cline"), "{codex_text}");
    assert!(!codex_text.contains("codex "), "{codex_text}");
}

#[test]
fn i524g_run_completed_and_run_blocked_of_a_codex_run_read_codex() {
    let label_of = |e: Envelope| match e.payload {
        Payload::Inline { value } => value["label"].clone(),
        _ => panic!("an inline payload"),
    };
    let done = events::run_completed(
        RUN,
        1,
        codex(),
        DirectOutcome::StoppedSessionLost,
        None,
        vec![],
    );
    assert_eq!(label_of(done), json!("Codex stopped: the session was lost"));
    let blocked = events::run_blocked(
        RUN,
        1,
        codex(),
        Some(DirectOutcome::StoppedSessionLost),
        None,
    );
    assert_eq!(
        label_of(blocked),
        json!("Codex stopped: the session was lost")
    );
}

fn codex_summary(outcome: DirectOutcome, message: Option<&str>) -> DirectSummary {
    let mut s = summary(outcome, message, true);
    s.engine.name = "codex".into();
    s.label = outcome.label_for_engine(codex(), s.detail.as_deref());
    s
}

fn codex_world() -> Mem {
    let mem = Mem::default();
    mem.seed_with_members(
        RunTarget::S3Only,
        "Add percent_change(a, b) with tests",
        MODEL,
        json!({"engine": "codex"}),
    );
    mem.set_run_engine(codex());
    mem.put_bundle();
    mem
}

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

async fn plan(mem: &Mem, session: Value) -> Value {
    call(
        mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(), "session": session}),
    )
    .await
    .unwrap()
}

fn done_session() -> Value {
    json!({"turn": turn_output(true), "failure": {}})
}

#[tokio::test]
async fn i524g_the_plan_of_a_codex_run_carries_its_label_and_its_evidence() {
    let mem = codex_world();
    mem.put_summary(&codex_summary(
        DirectOutcome::ReportedDone,
        Some("Added pct."),
    ));
    let p = plan(&mem, done_session()).await;
    assert_eq!(p["label"], "Codex reported done", "{p}");
    assert_eq!(p["package"]["direct"]["label"], "Codex reported done");
    assert_eq!(p["package"]["direct"]["engine"], "codex");
    assert!(!p.to_string().contains("Cline"), "{p}");
    let evidence: Value = serde_json::from_slice(
        &mem.blob(&harness_protocol::direct::s3::evidence_key(RUN))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(evidence["label"], "Codex reported done");
}

#[tokio::test]
async fn i524g_finalize_of_a_codex_run_writes_its_label_and_stop_reason() {
    let mem = codex_world();
    mem.put_summary(&codex_summary(
        DirectOutcome::StoppedSilence,
        Some("Added pct."),
    ));
    let p = plan(&mem, done_session()).await;
    let packaged = json!({"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096});
    call(
        &mem,
        json!({"op": "finalize", "runId": RUN, "plan": p, "validated": {"pass": true}, "packaged": packaged, "prLink": {}, "prFailure": {}}),
    )
    .await
    .unwrap();
    let done = mem
        .events()
        .into_iter()
        .find(|(t, _)| t == "run.completed")
        .unwrap()
        .1;
    let label = done["label"].as_str().unwrap();
    assert_eq!(label, "Codex stopped: no output for the silence limit");
    assert_eq!(banned_claim_word(label), None);
    assert_eq!(
        mem.run().status_reason.unwrap(),
        "silence: Codex sent no output for the silence limit"
    );
}
