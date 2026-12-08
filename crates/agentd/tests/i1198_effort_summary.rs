//! Issue 1198: the summary of a run whose content filter got the one more try at `high` lists that try in `switches` with the kind `effort`,
//! and the detail says so in a sentence of its own after the `Ran on` sentence, which the run card shows on its Detail line.
#![allow(clippy::unwrap_used)]

use agentd::acp::Watched;
use agentd::direct::classify::{PromptDone, RawEnd, classify};
use agentd::direct::summary::{SummaryInputs, build_summary};
use harness_protocol::common::Protocol;
use harness_protocol::direct::{
    DirectGit, DirectModelSpec, DirectNudge, DirectPackages, DirectRulesPreflight, DirectSnapshots,
    DirectSwitch, DirectSwitchKind, DirectTiming, banned_claim_word,
};

const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
/// The sentence of the detail that names the effort switch.
const EFFORT_SENTENCE: &str = "Lowered the reasoning effort to high after a content filter block.";

fn raw() -> RawEnd {
    RawEnd {
        watched: Watched::Done(Ok(PromptDone {
            stop_reason: "end_turn".into(),
            usage: None,
        })),
        cancel_sent: false,
        message: "Counted to ten.".into(),
        setup_error: None,
    }
}

fn switch(n: u32, kind: DirectSwitchKind, from: &str, to: &str) -> DirectSwitch {
    DirectSwitch {
        n,
        at: "2026-12-07T12:40:00Z".into(),
        from: from.into(),
        to: to.into(),
        kind,
        class: "content_filter".into(),
        detail: Some("Internal error: the response was blocked by a content filter".into()),
    }
}

fn inputs(switches: Vec<DirectSwitch>, final_model: Option<&str>) -> SummaryInputs {
    let r = raw();
    SummaryInputs {
        run_id: "01M4XABCDEFGHJKMNPQRSTVWXY".into(),
        classified: classify(&r),
        stop_reason: agentd::direct::classify::stop_reason(&r),
        message: Some(r.message.clone()),
        model: DirectModelSpec {
            id: SONNET.into(),
            region: "us-east-1".into(),
            protocol: Protocol::Converse,
            context_tokens: 1_000_000,
            max_output_tokens: 128_000,
            default_reasoning_effort: Some("xhigh".into()),
        },
        pinned: Some(SONNET.into()),
        engine_name: "cline".into(),
        engine_version: Some("3.0.71".into()),
        engine_binary_sha256: Some("ab".repeat(32)),
        engine_identity: None,
        rules: vec![],
        rules_preflight: DirectRulesPreflight {
            ran: false,
            ms: None,
        },
        request_sha256: "cd".repeat(32),
        prompt_bytes: 13,
        nudge: DirectNudge {
            requested: false,
            honored: false,
        },
        usage: None,
        tool_calls: 0,
        timing: DirectTiming {
            started_at: "2026-12-07T12:39:00Z".into(),
            ended_at: "2026-12-07T12:41:00Z".into(),
            wall_s: 120,
            prompt_s: Some(110),
            max_silent_gap_s: None,
            timed_out_s: None,
        },
        git: DirectGit {
            base_sha: Some("1".repeat(40)),
            run_base_sha: None,
            head_sha: Some("2".repeat(40)),
            committed_by_harness: true,
            files_changed: 1,
            bundle_uri: None,
            bundle_bytes: None,
        },
        snapshots: DirectSnapshots::default(),
        packages: DirectPackages::default(),
        error: None,
        attempts: vec![],
        switches,
        final_model: final_model.map(str::to_string),
        failover: None,
        outage_s: None,
        reasoning_effort: Some("xhigh".into()),
        reasoning_source: None,
    }
}

#[test]
fn i1198_the_detail_names_the_effort_switch_after_the_ran_on_sentence() {
    let s = build_summary(inputs(
        vec![switch(1, DirectSwitchKind::Effort, SONNET, SONNET)],
        None,
    ));
    s.validate().unwrap();
    assert_eq!(s.switches.len(), 1);
    assert_eq!(s.switches[0].kind, DirectSwitchKind::Effort);
    let detail = s.detail.unwrap();
    assert!(
        detail.starts_with(&format!(
            "Ran on {SONNET} after 1 switch. {EFFORT_SENTENCE}"
        )),
        "{detail}"
    );
    assert_eq!(banned_claim_word(EFFORT_SENTENCE), None);
    assert_eq!(s.label, "Cline reported done");
}

#[test]
fn i1198_a_run_without_an_effort_switch_has_no_such_sentence() {
    let s = build_summary(inputs(
        vec![switch(1, DirectSwitchKind::Model, OPUS, SONNET)],
        Some(SONNET),
    ));
    assert!(!s.detail.unwrap().contains(EFFORT_SENTENCE));
    let s = build_summary(inputs(vec![], None));
    assert!(s.detail.is_none_or(|d| !d.contains(EFFORT_SENTENCE)));
}
