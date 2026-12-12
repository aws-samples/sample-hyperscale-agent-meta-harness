//! Issue 524 (Codex as an engine): a person reads the name Codex wherever a run of the `codex` profile is named. The display table names it, so the
//! fifteen outcome sentences of a Codex run read "Codex ...", never Cline's name and never the bare profile word, and the summary validator takes a
//! Codex sentence only for a Codex run. The Cline and OpenCode sentences stay as `b788_engine_labels.rs` pins them.

#![allow(clippy::unwrap_used)]

use harness_protocol::common::{ENGINE_DISPLAY_NAMES, Engine};
use harness_protocol::direct::{
    DirectOutcome, DirectSummary, DirectSummaryError, HARNESS_STOP_PREFIX, banned_claim_word,
};
use serde_json::{Value, json};

/// The fifteen sentences of a Codex run, written out by hand: the test fails if the code moves a letter.
const CODEX: [(DirectOutcome, &str); 15] = [
    (DirectOutcome::ReportedDone, "Codex reported done"),
    (DirectOutcome::StoppedSetupFailed, "Codex did not start"),
    (
        DirectOutcome::StoppedNoMessage,
        "Codex stopped: it ended its turn without a message",
    ),
    (
        DirectOutcome::StoppedMaxTokens,
        "Codex stopped: it reached the output limit",
    ),
    (
        DirectOutcome::StoppedMaxRequests,
        "Codex stopped: it reached its request limit",
    ),
    (
        DirectOutcome::StoppedRefusal,
        "Codex stopped: the model refused",
    ),
    (
        DirectOutcome::StoppedByUser,
        "Codex stopped: you stopped the run",
    ),
    (
        DirectOutcome::StoppedEngineCancelled,
        "Codex stopped: Codex ended the run itself",
    ),
    (
        DirectOutcome::StoppedProviderError,
        "Codex stopped: the model provider failed",
    ),
    (
        DirectOutcome::StoppedEngineDied,
        "Codex stopped: the Codex process failed",
    ),
    (
        DirectOutcome::StoppedSilence,
        "Codex stopped: no output for the silence limit",
    ),
    (
        DirectOutcome::StoppedTimeout,
        "Codex stopped: the run reached its time limit",
    ),
    (
        DirectOutcome::StoppedOther,
        "Codex stopped: the engine reported an unknown stop reason",
    ),
    (
        DirectOutcome::StoppedSessionLost,
        "Codex stopped: the session was lost",
    ),
    (
        DirectOutcome::StoppedNoChanges,
        "Codex stopped: it ended its turn without changing a file",
    ),
];

fn codex() -> Engine {
    Engine::new("codex").unwrap()
}

#[test]
fn i524g_the_display_name_of_codex_is_codex() {
    assert_eq!(codex().display_name(), "Codex");
    assert!(
        ENGINE_DISPLAY_NAMES.contains(&("codex", "Codex")),
        "{ENGINE_DISPLAY_NAMES:?}"
    );
    // The two engines that run today keep their names.
    assert_eq!(Engine::CLINE.display_name(), "Cline");
    assert_eq!(Engine::OPENCODE.display_name(), "OpenCode");
}

#[test]
fn i524g_the_fifteen_codex_sentences_are_pinned() {
    assert_eq!(CODEX.len(), DirectOutcome::ALL.len());
    let order: Vec<DirectOutcome> = CODEX.iter().map(|(o, _)| *o).collect();
    assert_eq!(order, DirectOutcome::ALL.to_vec(), "declaration order");
    for (outcome, sentence) in CODEX {
        assert_eq!(
            outcome.label_for_engine(codex(), None),
            sentence,
            "{outcome:?}"
        );
        assert_eq!(outcome.label_text(codex()), sentence, "{outcome:?}");
    }
}

#[test]
fn i524g_every_codex_sentence_names_codex_and_never_cline_or_the_profile_word() {
    for outcome in DirectOutcome::ALL {
        for detail in [None, Some("silence 900 s"), Some("")] {
            let label = outcome.label_for_engine(codex(), detail);
            assert!(label.starts_with("Codex "), "{outcome:?}: {label}");
            assert!(!label.contains("Cline"), "{outcome:?}: {label}");
            assert!(!label.contains("codex"), "{outcome:?}: {label}");
            assert_eq!(banned_claim_word(&label), None, "{outcome:?}: {label}");
        }
    }
    let d = format!("{HARNESS_STOP_PREFIX} the run made no progress for 3 rounds. More.");
    assert_eq!(
        DirectOutcome::StoppedOther.label_for_engine(codex(), Some(&d)),
        "Codex stopped: the harness ended the run (the run made no progress for 3 rounds)"
    );
}

/// The smallest summary the reader accepts (the shape of `b788_engine_labels.rs`); the outcome and the label are set by the caller.
fn summary(engine: &str, outcome: DirectOutcome, label: &str) -> DirectSummary {
    let v: Value = json!({
        "schemaVersion": 1, "runId": "01M3QA3YCXGFW428XNGR7R8VWD", "agentId": "direct", "turn": 1,
        "outcome": "stopped_setup_failed", "label": "Cline did not start",
        "detail": "request.json sha256 differs", "stopReason": null, "turnOutcome": "failed",
        "clineMessage": null, "error": "request.json sha256 differs",
        "model": {"id": "aws-mantle/openai.gpt-6.2-sol", "region": "us-east-1"},
        "engine": {"name": engine},
        "rules": [], "rulesPreflight": {"ran": false},
        "request": {"sha256": "9f".repeat(32), "promptBytes": 0},
        "nudge": {"requested": false, "honored": false},
        "usage": null, "toolCalls": 0,
        "timing": {"startedAt": "2026-10-13T18:00:00Z", "endedAt": "2026-10-13T18:00:01Z", "wallS": 1},
        "git": {"committedByHarness": false, "filesChanged": 0},
        "snapshots": {"count": 0},
        "packages": {"enabled": false, "requests": 0, "bytes": 0, "byPrefix": {}, "statuses": {}},
        "faultHint": null,
        "versions": {"agentd": "0.1.0", "protocol": "1.58.0"}
    });
    let mut s: DirectSummary = serde_json::from_value(v).unwrap();
    s.outcome = outcome;
    s.detail = None;
    s.label = label.to_string();
    s
}

#[test]
fn i524g_the_validator_takes_a_codex_sentence_only_for_a_codex_run() {
    for (outcome, sentence) in CODEX {
        assert_eq!(
            summary("codex", outcome, sentence).validate(),
            Ok(()),
            "{outcome:?}"
        );
        for other in ["cline", "opencode"] {
            assert_eq!(
                summary(other, outcome, sentence).validate(),
                Err(DirectSummaryError::LabelMismatch),
                "{other} {outcome:?}"
            );
        }
        // A Codex run whose label carries Cline's name has no valid label.
        assert_eq!(
            summary("codex", outcome, outcome.label()).validate(),
            Err(DirectSummaryError::LabelMismatch),
            "{outcome:?}"
        );
    }
}
