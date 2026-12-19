//! Issue 603: the client's words for the Cline engine key `harness_tools.enabled` (the template line, the shown value, the Settings text and the
//! generated reference row) and the notice the run shows when the engine file switched the harness tools off (`turn.progress`, kind `notify`,
//! reason `tools_off`).
#![allow(clippy::unwrap_used)]

use ham_core::engines::{self, setting_texts, settings_template, shown_value};
use ham_core::notice::{NoticeKind, notice_of};
use harness_protocol::envelope::Envelope;
use serde_json::json;

const RUN: &str = "01M4ZHFBV5SDX7J92E6YRH4QTW";
const DETAIL: &str = "Harness tools off: your engine file switched them off for this run.";

fn notify(reason: &str, detail: Option<&str>) -> Envelope {
    serde_json::from_value(json!({
        "schemaVersion": 1, "eventId": "01M5A2R7K3C9XJ4D8E6F000006", "runId": RUN, "agentId": "direct", "seq": 6,
        "ts": "2026-12-10T08:00:06Z", "type": "turn.progress", "authority": "agent",
        "payload": {"kind": "inline", "value":
            {"turn": 1, "kind": "notify", "reason": reason, "outageMinutes": null, "detail": detail}}
    }))
    .unwrap()
}

#[test]
fn i603_the_template_comments_the_key_out_under_its_table() {
    let text = settings_template("cline").unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let at = lines
        .iter()
        .position(|l| *l == "# [harness_tools]")
        .unwrap_or_else(|| panic!("no table line in:\n{text}"));
    assert_eq!(
        lines.get(at + 1).copied(),
        Some("# enabled = false   # false only (leave the key out to keep the stage's setting)"),
        "{text}"
    );
    // The template sets nothing: every line of the table is a comment, so the file reads as no settings.
    let reading = ham_core::engine_file::read_text(&text, "cline");
    assert!(reading.ok(), "{:?}", reading.problems);
    assert!(reading.config.is_none(), "{text}");
    assert!(
        !text.lines().any(|l| l.trim() == "[harness_tools]"),
        "{text}"
    );
}

#[test]
fn i603_the_shown_value_of_false_reads_off() {
    assert_eq!(shown_value("harness_tools.enabled", "false"), "off");
}

#[test]
fn i603_the_settings_text_row_of_the_key() {
    let texts = setting_texts("cline");
    assert_eq!(texts.len(), 7);
    let t = texts.last().unwrap();
    assert_eq!(t.path, "harness_tools.enabled");
    assert_eq!(t.label, "Harness tools");
    assert_eq!(
        t.help,
        "Switch the harness's tool server off for your runs: set false. Only the stage can turn it on; leave the key out to keep the stage's setting."
    );
    assert_eq!(t.default_shown, "stage setting");
    assert!(
        engines::setting_texts("opencode")
            .iter()
            .all(|t| t.path != "harness_tools.enabled")
    );
}

#[test]
fn i603_the_reference_table_has_the_row_of_the_key() {
    let table = ham_core::settings::reference_markdown();
    assert!(
        table.lines().any(|l| l
            == "| `harness_tools.enabled` | `false` only (in `engines/cline.toml`) | the stage's setting | none | none | next run |"),
        "{table}"
    );
}

#[test]
fn i603_a_tools_off_notice_reads_the_workers_sentence() {
    let n = notice_of(&notify("tools_off", Some(DETAIL))).unwrap();
    assert_eq!(n.text, DETAIL);
    assert!(!n.text.contains("Notice from the run"), "{}", n.text);
    assert_eq!(n.kind, NoticeKind::Notify);
    // The reason word is the worker's (`turn.progress` kind `notify`, reason `tools_off`); no engine is named.
    assert!(!n.text.to_lowercase().contains("cline"), "{}", n.text);
}

#[test]
fn i603_a_tools_off_notice_without_a_sentence_reads_the_fallback() {
    for detail in [None, Some(""), Some("  ")] {
        let n = notice_of(&notify("tools_off", detail)).unwrap();
        assert_eq!(
            n.text, "Harness tools off: you switched them off for this run.",
            "{detail:?}"
        );
    }
}
