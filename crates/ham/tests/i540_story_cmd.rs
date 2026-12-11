//! Issue 540: `ham lifecycle story <file> [--json]`, the story check on this machine. The compiled `ham` prints the report of
//! `ham_core::story` and exits 0 whatever the story lacks (the check is advice), exits 2 for a file it cannot read, and sends nothing: with
//! no backend in the test's home it still answers, and with a stand-in stage configured no request reaches it. A start that attaches a
//! story is not changed by the check: the check is never run by a start, and the request carries the file as it always did.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use home::{Home, home_with, text};
use serde_json::Value;
use support::Fake;

const MODEL: &str = "global.anthropic.claude-sonnet-5-5";
const PROMPT: &str = "Build the story in story.md";

/// A story with three acceptance criteria and two test criteria and no edge cases.
const GAPS: &str = "# Export a report as CSV\n\n## Goal\n\n- A user can download the monthly report as a CSV file.\n\n## Acceptance criteria\n\n- One header line.\n- A value with a comma is quoted.\n- The file is report-<month>.csv.\n\n## Test criteria\n\n- A 3-row report compares byte for byte.\n- A comma value reads back.\n\n## Must not change\n\n- The JSON export.\n";

/// The same story with its edge cases.
fn whole() -> String {
    format!("{GAPS}\n## Edge cases\n\n- An empty report.\n- A month with no data.\n")
}

/// A home with no `config.toml`: no backend, no endpoint, no profile.
fn bare_home(label: &str) -> Home {
    let h = home_with("http://127.0.0.1:9", label, "ham-test");
    std::fs::remove_file(h.config.join("ham/config.toml")).unwrap();
    h
}

fn write(h: &Home, name: &str, body: &str) -> String {
    let p = h.root.join(name);
    std::fs::write(&p, body).unwrap();
    p.display().to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i540_the_compiled_command_prints_the_report_and_exits_0_for_a_story_with_gaps() {
    let h = bare_home("i540-gaps");
    let story = write(&h, "story.md", GAPS);
    let o = home::ham(&h, &["lifecycle", "story", &story]).await;
    let out = text(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}\n{}", text(&o.stderr));
    assert_eq!(out, ham_core::story::check(GAPS).text(), "{out}");
    assert!(out.contains("Edge cases: missing."), "{out}");
    assert!(out.contains("2 of 3 required parts present"), "{out}");
    assert_eq!(text(&o.stderr), "");
    // --json prints one object, the same as the core's.
    let o = home::ham(&h, &["--json", "lifecycle", "story", &story]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v, ham_core::story::check(GAPS).json());
    assert_eq!(v["parts"][3]["state"], "missing");
    // A story with every part exits 0 as well.
    let story = write(&h, "whole.md", &whole());
    let o = home::ham(&h, &["lifecycle", "story", &story]).await;
    assert_eq!(o.status.code(), Some(0));
    assert!(text(&o.stdout).contains("3 of 3 required parts present"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i540_a_file_it_cannot_read_exits_2_and_names_the_file() {
    let h = bare_home("i540-missing");
    let missing = h.root.join("no-such-story.md").display().to_string();
    let o = home::ham(&h, &["lifecycle", "story", &missing]).await;
    assert_eq!(o.status.code(), Some(2), "{}", text(&o.stderr));
    assert!(
        text(&o.stderr).contains("no-such-story.md"),
        "{}",
        text(&o.stderr)
    );
    assert_eq!(text(&o.stdout), "");
    // A folder and a file that is not UTF-8 text are refused the same way.
    let dir = h.root.display().to_string();
    let o = home::ham(&h, &["lifecycle", "story", &dir]).await;
    assert_eq!(o.status.code(), Some(2), "{}", text(&o.stderr));
    let blob = h.root.join("blob.md");
    std::fs::write(&blob, [0xff, 0xfe, 0x00, 0x41]).unwrap();
    let blob = blob.display().to_string();
    let o = home::ham(&h, &["lifecycle", "story", &blob]).await;
    assert_eq!(o.status.code(), Some(2), "{}", text(&o.stderr));
    // A usage error exits 2 too.
    let o = home::ham(&h, &["lifecycle", "story"]).await;
    assert_eq!(o.status.code(), Some(2));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i540_the_command_makes_no_network_call() {
    // A stand-in stage is configured: the command must not reach it, not even for the stage's default engine.
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, "i540-no-call");
    let story = write(&h, "story.md", GAPS);
    for args in [
        vec!["lifecycle", "story", story.as_str()],
        vec!["--json", "lifecycle", "story", story.as_str()],
    ] {
        let o = home::ham(&h, &args).await;
        assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    }
    assert!(
        fake.mem.seen().is_empty(),
        "{} calls",
        fake.mem.seen().len()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i540_the_help_of_lifecycle_names_the_story_form() {
    let h = bare_home("i540-help");
    let o = home::ham(&h, &["lifecycle", "--help"]).await;
    assert_eq!(o.status.code(), Some(0));
    assert!(
        text(&o.stdout).contains("ham lifecycle story <file>"),
        "{}",
        text(&o.stdout)
    );
}

/// The body of the start request that a direct start with `--attach story.md` sends, and what the start printed.
async fn start_body(story: &str, label: &str) -> (Value, String) {
    let fake = Fake::start_with(true).await;
    let h = home::home(&fake, label);
    let path = write(&h, "story.md", story);
    let args = [
        PROMPT,
        "--s3-only",
        "--direct",
        "--model",
        MODEL,
        "--json",
        "--no-rules",
        "--attach",
        &path,
    ];
    let o = home::ham(&h, &args).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let posts = fake.mem.posts("/v1/direct/runs");
    assert_eq!(posts.len(), 1);
    let body: Value = serde_json::from_slice(&posts[0].body).unwrap();
    (body, format!("{}{}", text(&o.stdout), text(&o.stderr)))
}

/// Guard (green at the base too): a start that attaches a story sends the request it always sent. The check is never run by a start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i540_guard_a_start_with_attach_story_md_sends_the_same_request_as_before() {
    let (gaps, said) = start_body(GAPS, "i540-start-gaps").await;
    let (complete, _) = start_body(&whole(), "i540-start-whole").await;
    // The file goes as it is, and the prompt is the prompt typed.
    let items = gaps["attachments"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["name"], "story.md");
    assert_eq!(items[0]["content"], GAPS);
    assert_eq!(gaps["prompt"], PROMPT);
    // What the story lacks changes nothing else of the request: the two starts differ in the attached file alone.
    let strip = |v: &Value| {
        let mut v = v.clone();
        v.as_object_mut().unwrap().remove("attachments");
        v
    };
    assert_eq!(strip(&gaps), strip(&complete));
    // A start prints none of the check's words.
    assert!(!said.contains("required parts present"), "{said}");
    assert!(!said.contains("Advice only"), "{said}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i540_a_story_over_the_size_limit_exits_2_and_one_at_the_limit_is_read() {
    let h = bare_home("i540-size");
    let limit = ham::story_cmd::MAX_STORY_BYTES as usize;
    let mut at = String::from("## Edge cases\n- An empty report.\n");
    at.push_str(&"x".repeat(limit - at.len()));
    assert_eq!(at.len(), limit);
    let ok = write(&h, "at.md", &at);
    let o = home::ham(&h, &["lifecycle", "story", &ok]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert!(text(&o.stdout).contains("Edge cases: present, 1 item."));
    let over = write(&h, "over.md", &format!("{at}x"));
    let o = home::ham(&h, &["lifecycle", "story", &over]).await;
    assert_eq!(o.status.code(), Some(2), "{}", text(&o.stdout));
    assert!(text(&o.stderr).contains("over.md"), "{}", text(&o.stderr));
    assert_eq!(text(&o.stdout), "");
}
