//! `ham pull` and `ham watch` show the end of each failed step's output (issue 1475): under the `Tests` line, for each step of the report
//! in `evidence/test-report.json` that exited with a code other than 0 or timed out and kept output, one block headed
//! ``Last output of `<command>`:`` with the last non-blank lines of its `outputTail`, oldest first, indented. When lines were left out, the block
//! starts with `(earlier lines not shown)`. `ui.failed_output_lines` (0 to 16, default 16) sets how many lines; 0 prints no block. A step
//! that never started gets no block, and a passing report prints nothing new. agentd redacted the text before it was kept, so `ham` shows
//! it as it is. Every value is made at run time; no network beyond the local fake.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{
    DirectOutcome, TestCommandSource, TestCounts, TestReport, TestReportStatus, TestStep,
    TestStepRole,
};
use home::{Home, ham, home, new_run, text};
use std::io::Write;
use support::Fake;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const COMMAND: &str = "standin selftest";
const HEADING: &str = "Last output of `standin selftest`:";
const EARLIER: &str = "  (earlier lines not shown)";

/// The marks of one run, made at run time so that only this test's report can have printed them.
struct Marks {
    first: String,
    second: String,
}

fn marks() -> Marks {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    Marks {
        first: format!("first-final-{}-{n}", std::process::id()),
        second: format!("second-final-{}-{n}", std::process::id()),
    }
}

fn step(command: &str, exit: Option<i32>, tail: String) -> TestStep {
    TestStep {
        role: TestStepRole::Test,
        source: TestCommandSource::TestCommandFile,
        command: command.into(),
        exit_code: exit,
        timed_out: false,
        duration_ms: 10,
        limit_s: None,
        counts: Some(TestCounts {
            passed: 1,
            failed: u32::from(exit != Some(0)),
            skipped: 0,
        }),
        counts_from: Some("node".into()),
        output_tail: tail,
        output_truncated: false,
        logged: None,
    }
}

fn report(run: &str, steps: Vec<TestStep>) -> TestReport {
    TestReport {
        schema_version: 1,
        run_id: run.into(),
        head_sha: HEAD.into(),
        status: TestReportStatus::Ran,
        reason: None,
        started_at: None,
        duration_ms: 100,
        steps,
        summary: None,
    }
}

/// Two failed steps with the same command and different tails, as agentd keeps them: early lines, a redaction marker where a secret
/// stood, blank lines, and a final marker. The first tail has 30 lines of text, more than 16; the second has 3. A passing step and a
/// step that never started stand between and after them.
fn failed_report(run: &str, m: &Marks) -> TestReport {
    let mut first = String::new();
    for i in 1..=27 {
        first.push_str(&format!("early output {i}\n"));
    }
    first.push_str("\nnpm error api_key=<redacted>\n\n");
    first.push_str("  at check (selftest.js:12)\n");
    first.push_str(&format!("{}\n", m.first));
    let second = format!("second run\ntoken=<redacted>\n{}\n", m.second);
    report(
        run,
        vec![
            step(COMMAND, Some(1), first),
            step("standin lint", Some(0), "lint ok\n".into()),
            step(COMMAND, Some(2), second),
            TestStep::not_run(
                TestStepRole::Test,
                TestCommandSource::TestCommandFile,
                "standin e2e",
                "standin is not installed here",
                None,
            ),
        ],
    )
}

fn zip_of(run: &str, r: &TestReport) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    w.start_file(
        format!("calc-{run}-0123456/evidence/test-report.json"),
        opts,
    )
    .unwrap();
    w.write_all(&serde_json::to_vec_pretty(r).unwrap()).unwrap();
    w.finish().unwrap().into_inner()
}

/// A delivered run whose zip holds `r` (made for the run's own id).
async fn delivered(fake: &Fake, label: &str, r: impl Fn(&str) -> TestReport) -> String {
    let run = new_run(fake, label).await;
    fake.mem.inner.lock().unwrap().deliverable = Some(zip_of(&run, &r(&run)));
    fake.mem
        .complete_direct_run(&run, DirectOutcome::ReportedDone, None);
    run
}

fn set_lines(h: &Home, n: u32) {
    let path = h.config.join("ham/config.toml");
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str(&format!("\n[ui]\nfailed_output_lines = {n}\n"));
    std::fs::write(path, text).unwrap();
}

/// The lines of `out` from the `Tests` line on to the next row of the card that is no block line.
fn after_tests(out: &str) -> Vec<String> {
    let lines: Vec<&str> = out.lines().collect();
    let Some(start) = lines.iter().position(|l| l.starts_with("Tests     ")) else {
        return Vec::new();
    };
    lines[start + 1..]
        .iter()
        .take_while(|l| l.starts_with("  ") || l.starts_with("Last output of "))
        .map(|l| (*l).to_string())
        .collect()
}

/// The two blocks at the default of 16 lines: the first keeps its last 16 non-blank lines and says that earlier ones were left out, the
/// second has all three of its lines; the passing step and the step that never started have none.
fn default_blocks(m: &Marks) -> Vec<String> {
    let mut want = vec![HEADING.to_string(), EARLIER.to_string()];
    for i in 15..=27 {
        want.push(format!("  early output {i}"));
    }
    want.push("  npm error api_key=<redacted>".into());
    want.push("    at check (selftest.js:12)".into());
    want.push(format!("  {}", m.first));
    want.push(HEADING.to_string());
    want.push("  second run".into());
    want.push("  token=<redacted>".into());
    want.push(format!("  {}", m.second));
    want
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1475_pull_and_watch_print_the_last_lines_of_each_failed_step_in_order() {
    let fake = Fake::start().await;
    let h = home(&fake, "i1475-blocks");
    let m = marks();
    let run = delivered(&fake, "i1475-blocks", |run| failed_report(run, &m)).await;
    for args in [vec!["pull", run.as_str()], vec!["watch", run.as_str()]] {
        let o = ham(&h, &args).await;
        assert_eq!(o.status.code(), Some(0), "{args:?}: {}", text(&o.stderr));
        let out = text(&o.stdout);
        assert!(
            out.lines().any(|l| l == "Outcome   Cline reported done"),
            "{args:?}: {out}"
        );
        assert_eq!(after_tests(&out), default_blocks(&m), "{args:?}: {out}");
        // The blocks stand directly under the `Tests` line, and nothing of the passing step or of the step that never started is shown.
        assert!(!out.contains("lint ok"), "{out}");
        assert!(!out.contains("Last output of `standin lint`"), "{out}");
        assert!(!out.contains("Last output of `standin e2e`"), "{out}");
        assert!(!out.contains("early output 14\n"), "{out}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1475_the_setting_sets_how_many_lines_and_0_prints_no_block() {
    let fake = Fake::start().await;
    let m = marks();
    let run = delivered(&fake, "i1475-setting", |run| failed_report(run, &m)).await;
    let three = home(&fake, "i1475-three");
    set_lines(&three, 3);
    let want = vec![
        HEADING.to_string(),
        EARLIER.to_string(),
        "  npm error api_key=<redacted>".into(),
        "    at check (selftest.js:12)".into(),
        format!("  {}", m.first),
        HEADING.to_string(),
        "  second run".into(),
        "  token=<redacted>".into(),
        format!("  {}", m.second),
    ];
    let off = home(&fake, "i1475-off");
    set_lines(&off, 0);
    for args in [vec!["pull", run.as_str()], vec!["watch", run.as_str()]] {
        let o = ham(&three, &args).await;
        assert_eq!(o.status.code(), Some(0), "{args:?}: {}", text(&o.stderr));
        assert_eq!(after_tests(&text(&o.stdout)), want, "{args:?}");
        let o = ham(&off, &args).await;
        assert_eq!(o.status.code(), Some(0), "{args:?}: {}", text(&o.stderr));
        let out = text(&o.stdout);
        assert!(out.lines().any(|l| l.starts_with("Tests     ")), "{out}");
        assert!(after_tests(&out).is_empty(), "{args:?}: {out}");
        assert!(!out.contains("Last output of"), "{out}");
    }
    // The key is a registry row: `ham config set` takes 0 to 16 and refuses 17.
    let o = ham(&off, &["config", "set", "ui.failed_output_lines", "16"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let o = ham(&off, &["config", "set", "ui.failed_output_lines", "17"]).await;
    assert_ne!(o.status.code(), Some(0), "{}", text(&o.stdout));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1475_a_passing_report_prints_nothing_new() {
    let fake = Fake::start().await;
    let h = home(&fake, "i1475-green");
    let run = delivered(&fake, "i1475-green", |run| {
        report(
            run,
            vec![step(COMMAND, Some(0), "# pass 1\n# fail 0\n".into())],
        )
    })
    .await;
    for args in [vec!["pull", run.as_str()], vec!["watch", run.as_str()]] {
        let o = ham(&h, &args).await;
        assert_eq!(o.status.code(), Some(0), "{args:?}: {}", text(&o.stderr));
        let out = text(&o.stdout);
        assert!(out.lines().any(|l| l.starts_with("Tests     ")), "{out}");
        assert!(after_tests(&out).is_empty(), "{args:?}: {out}");
        assert!(!out.contains("Last output of"), "{out}");
    }
}

/// The blocks of `report` as `ham_core`'s card holds them, read straight from the report (no stage): what `ham pull` and `ham watch` print.
fn blocks_of(r: &TestReport, lines: usize) -> Vec<String> {
    ham::report::failed_output(r, lines)
}

#[test]
fn i1475_a_line_of_a_block_is_cut_to_the_detail_bound_and_control_bytes_never_reach_the_screen() {
    let long = "x".repeat(harness_protocol::direct::MAX_SUMMARY_DETAIL_CHARS + 50);
    let tail = format!("\u{1b}[31mred\u{1b}[0m and\rback\n{long}\n");
    let r = report("R", vec![step(COMMAND, Some(1), tail)]);
    let got = blocks_of(&r, 16);
    assert_eq!(got.len(), 3, "{got:?}");
    assert_eq!(got[0], HEADING);
    assert!(
        got.iter().all(|l| !l.chars().any(char::is_control)),
        "no escape, carriage return or other control byte is printed: {got:?}"
    );
    assert_eq!(
        got[2],
        format!(
            "  {}",
            "x".repeat(harness_protocol::direct::MAX_SUMMARY_DETAIL_CHARS)
        )
    );
    // A command whose text holds a control byte is shown clean in the heading too.
    let r = report(
        "R",
        vec![step(
            "standin\u{1b}]52;c;e\u{7} run",
            Some(1),
            "one\n".into(),
        )],
    );
    assert!(
        !blocks_of(&r, 16)[0].chars().any(char::is_control),
        "{:?}",
        blocks_of(&r, 16)
    );
    // A timed-out step that kept output has its block; one with no output has none; 0 lines give none.
    let mut timed = step(COMMAND, None, "still going\n".into());
    timed.timed_out = true;
    let empty = step("standin quiet", Some(3), "\n  \n".into());
    let r = report("R", vec![timed, empty]);
    assert_eq!(
        blocks_of(&r, 16),
        [HEADING.to_string(), "  still going".to_string()]
    );
    assert!(blocks_of(&r, 0).is_empty());
}
