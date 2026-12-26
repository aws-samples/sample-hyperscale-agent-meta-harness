//! Issue 1339: the report keeps the end of a command's output, and a value it hides can lie across the place where the kept end begins. No part
//! of such a value stays: neither of one the report knows by its form, nor of one it knows by name.
#![allow(clippy::unwrap_used)]

use crate::common;
use agentd::direct::report::parse::OutputScan;
use agentd::direct::report::plan::PlannedStep;
use agentd::direct::report::progress::Progress;
use agentd::direct::report::run::RunEnv;
use agentd::direct::report::{Settings, run_steps};
use agentd::events::EventRecorder;
use harness_core::refusal::redact;
use harness_protocol::direct::{TestCommandSource, TestStepRole};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Instant;

const CAP: usize = 4096;

/// A value made here, so that none of this form is in the file: lower-case letters only.
fn value(n: usize) -> String {
    ('a'..='z').cycle().take(n).collect()
}

/// What the report keeps of `text`, fed in pieces of `piece` bytes.
fn kept(text: &str, piece: usize) -> String {
    let mut scan = OutputScan::new(CAP);
    for part in text.as_bytes().chunks(piece) {
        scan.feed(part);
    }
    let scanned = scan.finish("make test");
    assert_eq!(scanned.truncated, text.len() > CAP);
    redact(&scanned.tail)
}

/// The end of `text` with every value hidden first: what has to be kept, wherever the edge falls.
fn hidden_first(text: &str) -> String {
    let hidden = redact(text);
    hidden[hidden.len().saturating_sub(CAP)..].to_string()
}

/// The edge falls on each byte of a value and of what names it, on one line, behind other words and on the line before it: nothing of the value is
/// kept, and nothing else is lost.
#[test]
fn i1339e_no_part_of_a_value_across_the_edge_of_the_kept_output_stays() {
    // The words of the frame are put together here, so no key stands in this file.
    let frame = |side: &str| format!("-----{side} {} KEY-----", "PRIVATE");
    let body = format!("{}\n", value(30)).repeat(4);
    for line in [
        format!("password: {}", value(40)),
        format!("xa b password: {} c", value(12)),
        format!("z authorization: bearer {} c", value(12)),
        format!("  password:\n  {}", value(12)),
        format!("{}\n{body}{}", frame("BEGIN"), frame("END")),
    ] {
        for fill in ["####\n", "#### ", "#####"] {
            for at in 0..line.len() {
                let sep = if fill == "####\n" { "\n" } else { " " };
                let behind = format!("{sep}{}", fill.repeat(CAP / 5));
                let behind = &behind[..CAP - (line.len() - at)];
                let text = format!("{}{sep}{line}{behind}", fill.repeat(8 * CAP / 5));
                let piece = [1, 700, 100_000][at % 3];
                assert_eq!(
                    kept(&text, piece),
                    hidden_first(&text),
                    "at {at} of {line:?} in {fill:?}"
                );
            }
        }
    }
}

/// So many values are hidden behind it that the kept end reaches back almost to where the reading began, and that place lies in a value whose name
/// was not read: no part of that one stays either.
#[test]
fn i1339e_no_part_of_a_value_stays_when_much_behind_it_was_hidden() {
    let long = format!("password: {}\n", value(200));
    for lines in 80..100 {
        // Values in front too, so the reading begins in one of them wherever that is.
        let text = format!("{}{}", long.repeat(200 + lines), "####\n".repeat(CAP / 10));
        let out = kept(&text, 700);
        let part = |l: &str| !l.is_empty() && value(200).ends_with(l);
        assert_eq!(out.lines().find(|l| part(l)), None, "{lines}");
    }
    for front in 0..60 {
        let hidden = format!("password: {}\n", value(300)).repeat(55 + front % 3);
        let fill = "#".repeat(CAP - 1400 + 20 * front) + "\n";
        let text = format!(
            "{}{hidden}{fill}",
            format!("password: {}\n", value(3000)).repeat(20)
        );
        let out = kept(&text, 100_000);
        let part = |l: &str| !l.is_empty() && value(3000).ends_with(l);
        assert_eq!(out.lines().find(|l| part(l)), None, "front {front}");
    }
}

/// Bytes that are no text, colours, an empty output and the smallest bound break nothing.
#[test]
fn i1339e_any_output_is_kept_within_its_bound() {
    for cap in [1, 2, 50] {
        for text in [
            &b""[..],
            b"\n",
            b"\xff\xfe\x80\n",
            b"\x1b[31mred\x1b[0m\n",
            "\u{e9}".as_bytes(),
        ] {
            let mut scan = OutputScan::new(cap);
            for _ in 0..20_000 {
                scan.feed(text);
            }
            assert!(scan.finish("make test").tail.len() <= cap);
        }
    }
}

/// The password of a server the report started has no form to know it by. It is hidden before agentd's own lines take their room in the output,
/// so the cut that makes the room leaves no part of it.
#[tokio::test(flavor = "multi_thread")]
async fn i1339e_no_part_of_a_servers_password_stays_when_a_line_of_agentd_takes_its_room() {
    let base = common::scratch("i1339e-server");
    let (hidden, filled) = (value(60), base.join("filled"));
    // Every line is the value, so whatever agentd's lines push out, the cut falls in one.
    let command = format!(
        "touch {}; for i in $(seq 100); do echo {hidden}; done; echo 'No space left on device'; echo '1 passed, 2 failed in 0.01s'; exit 1",
        filled.display()
    );
    let env = RunEnv {
        sandbox: None,
        work: base.join("work"),
        run_as: None,
        path: vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
        engine_env: BTreeMap::from([("BROKER_PASSWORD".to_string(), hidden.clone())]),
        engine_home: None,
        cargo_config: None,
        tmp: None,
    };
    let planned = [PlannedStep {
        role: TestStepRole::Test,
        source: TestCommandSource::TestCommandFile,
        command,
        logged: None,
        install: None,
        fallback: None,
    }];
    let settings = Settings {
        tail: CAP,
        ..Settings::from_vars(&|_: &str| None)
    };
    let progress = Progress::new(EventRecorder::new("R1", "direct"));
    let secrets = std::slice::from_ref(&hidden);
    let now = Instant::now();
    let run = run_steps(
        &env,
        &planned,
        &base,
        &settings,
        now,
        &progress,
        &[],
        secrets,
    );
    let (done, ..) = common::on_a_disk_filled_by(&filled, run).await;
    let out = &done[0].output_tail;
    assert!(out.starts_with("NEEDS: ") && out.contains("***"), "{out}");
    let part = |l: &&str| !l.is_empty() && hidden.ends_with(*l);
    assert_eq!(out.lines().find(part), None);
}
