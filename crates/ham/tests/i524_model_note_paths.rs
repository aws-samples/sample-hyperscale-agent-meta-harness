//! Issue 524, the preview switch: the note of a default model that the preview engine does not list (`ResolvedRun::model_note`) is said by the
//! start check (`ham "..." --direct --check`) on standard error, as a shell start and `ham continue` say it. The terminal app says none
//! (docs/user-guide.md, the preview switch).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use home::{ham, text};
use serde_json::Value;
use support::Fake;

const SOL: &str = "aws-mantle/openai.gpt-6.2-sol";
const OPUS: &str = "us.anthropic.claude-opus-5-5";
const PREVIEW_TABLE: &str = "configVersion = 1\n\n[engine]\npreview = [\"codex\"]\n";

/// The lines of `err` that name both models.
fn notes(err: &str) -> Vec<&str> {
    err.lines()
        .filter(|l| l.contains("Claude Opus 5.5") && l.contains("GPT-6.2 Sol"))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i524_the_start_check_says_the_note_of_a_default_model_codex_does_not_list() {
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "i524-check-note");
    let file = h.config.join("ham/config.toml");
    let mut t = std::fs::read_to_string(&file).unwrap();
    t.push_str(&format!("defaultModel = \"{OPUS}\"\n{PREVIEW_TABLE}"));
    std::fs::write(file, t).unwrap();
    let o = ham(
        &h,
        &[
            "create hello.txt",
            "--s3-only",
            "--direct",
            "--no-rules",
            "--engine",
            "codex",
            "--check",
        ],
    )
    .await;
    let err = text(&o.stderr);
    let checks = fake.mem.posts("/v1/direct/runs/check");
    assert_eq!(checks.len(), 1, "{}{err}", text(&o.stdout));
    let body: Value = serde_json::from_slice(&checks[0].body).unwrap();
    assert_eq!(body["model"].as_str(), Some(SOL), "{err}");
    assert!(
        fake.mem.posts("/v1/direct/runs").is_empty(),
        "a run was started"
    );
    let n = notes(&err);
    assert_eq!(n.len(), 1, "one note names both models:\n{err}");
    assert!(n[0].contains("default_model"), "{err}");
}
