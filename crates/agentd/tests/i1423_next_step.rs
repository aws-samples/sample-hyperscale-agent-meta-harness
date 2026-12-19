//! Issue 1423: the sentence the brake inside a round adds after its first one, the next step for the user. The round watch stops only
//! with the rule `round-no-progress`, which ends the run `stalled`, and `ham resume <runId>` continues a stalled run with the request it was
//! started with. A run started with files that `ham` uploaded is the exception: the service refuses its resume, and `ham continue <runId>`
//! with the same `--attach` continues it and uploads the files again. Before this issue the sentence named `ham pull` and `ham continue` only.
//! Pure functions: no run, no socket file.
#![allow(clippy::unwrap_used)]

use agentd::direct::goal::next_step_words;
use agentd::direct::goal::watch::{Watch, WatchLimits};
use harness_protocol::direct::{DirectOutcome, MAX_DIRECT_DETAIL_CHARS};
use std::time::{Duration, Instant};

const RUN: &str = "01MB2Q7K4D9XJ6C3E8F5R1TVWN";

#[test]
fn i1423_the_next_step_of_a_run_without_uploads_is_ham_resume() {
    let s = next_step_words(RUN, false);
    assert!(s.starts_with("Next: "), "{s}");
    assert!(s.contains(&format!("ham resume {RUN}")), "{s}");
    assert!(!s.contains("ham continue"), "{s}");
    assert!(!s.contains("ham pull"), "{s}");
}

#[test]
fn i1423_the_next_step_of_a_run_with_uploads_is_ham_continue_with_the_same_attach() {
    let s = next_step_words(RUN, true);
    assert!(s.starts_with("Next: "), "{s}");
    assert!(s.contains(&format!("ham continue {RUN} '<prompt>'")), "{s}");
    assert!(s.contains("--attach"), "{s}");
    assert!(!s.contains("ham resume"), "{s}");
    assert!(!s.contains("ham pull"), "{s}");
}

/// The sentence in a real stop of the watch: right after the first sentence, which the label carries, and within the detail's limit.
#[test]
fn i1423_a_stop_of_the_watch_names_the_resume_right_after_its_first_sentence() {
    let t0 = Instant::now();
    let limits = WatchLimits {
        calls: 30,
        window: Duration::from_secs(20 * 60),
        min_calls: 10,
        who: "Cline",
    };
    for uploaded in [false, true] {
        let mut w = Watch::new(limits, t0, Some("t0".into()))
            .with_next_step(next_step_words(RUN, uploaded));
        for i in 0..30u64 {
            w.tool_call(t0 + Duration::from_secs(1 + i));
        }
        let b = w
            .look(t0 + Duration::from_secs(40), Some("t0".into()))
            .expect("30 calls in a row with no change");
        let label = DirectOutcome::StoppedOther.label_for(Some(&b.detail));
        assert!(!label.contains("Next:"), "{label}");
        let (first, rest) = b.detail.split_once(". ").unwrap();
        assert!(first.contains("30 tool calls in a row"), "{first}");
        assert!(rest.starts_with(&next_step_words(RUN, uploaded)), "{rest}");
        assert_eq!(b.detail.contains("ham resume"), !uploaded, "{}", b.detail);
        assert!(b.detail.chars().count() <= MAX_DIRECT_DETAIL_CHARS);
    }
}

fn request_with_uploads(
    uploads: serde_json::Value,
) -> harness_protocol::api::v1::StartDirectRunRequest {
    serde_json::from_value(serde_json::json!({
        "prompt": "p", "target": {"mode": "s3-only"}, "model": "m", "rules": [], "uploads": uploads
    }))
    .unwrap()
}

/// The module's own choice for a start request: the request's `uploads` list decides, not a flag a caller passes by hand.
#[test]
fn i1423_the_module_reads_the_uploads_of_the_start_request() {
    let plain = request_with_uploads(serde_json::json!([]));
    assert_eq!(
        agentd::direct::goal::next_step_of(RUN, &plain),
        format!("Next: ham resume {RUN}.")
    );
    let sent = request_with_uploads(serde_json::json!([
        {"name": "toolchain.tar.gz", "size": 90000, "sha256": "a".repeat(64)}
    ]));
    let s = agentd::direct::goal::next_step_of(RUN, &sent);
    assert!(s.contains(&format!("ham continue {RUN} '<prompt>'")), "{s}");
    assert!(s.contains("--attach"), "{s}");
    assert!(!s.contains("ham resume"), "{s}");
}
