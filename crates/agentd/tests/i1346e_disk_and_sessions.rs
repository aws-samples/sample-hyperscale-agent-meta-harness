//! Issues 1339, 1346 and 1500 on one line: what the report says of a full disk stays readable when the same command also says that it runs
//! again in a later session, and only a command that was skipped for the disk makes the sentence say that the disk stopped the report.
#![allow(clippy::unwrap_used)]

use crate::common;
use crate::i1296_report_no_shared_budget::{report_of, stage_with_step};
use agentd::direct::report::Settings;
use agentd::direct::report::part::{AGAIN_PREFIX, NEW_CHECKOUT_PREFIX};
use agentd::direct::report::run::{set_ran_in_line, set_session_line};

/// The line that a command runs again, and that of a new checkout, stand behind the `NEEDS:` line and in front of the `DISK:` line; every
/// line agentd wrote stays whole when the output fills its tail, and the summary still reads the full disk.
#[tokio::test(flavor = "multi_thread")]
async fn i1346e_the_lines_of_a_later_session_hide_no_line_about_the_disk() {
    let filled = common::scratch("i1346e-lines-figures").join("filled");
    let command = format!(
        "touch {}; seq 1 3000; echo 'No space left on device'; echo '1 passed, 2 failed in 0.01s'; exit 1\n",
        filled.display()
    );
    let settings = Settings {
        tail: 4096,
        ..Settings::from_vars(&stage_with_step("30"))
    };
    let run = report_of("i1346e-lines", &command, settings, 0);
    let r = common::on_a_disk_filled_by(&filled, run).await;
    let mut step = r.steps[0].clone();
    let new = format!("{NEW_CHECKOUT_PREFIX}the first test command of session 2");
    let again = format!("{AGAIN_PREFIX}stopped after 70 s when session 1 ended");
    set_session_line(&mut step, NEW_CHECKOUT_PREFIX, &new, 4096);
    set_session_line(&mut step, AGAIN_PREFIX, &again, 4096);
    set_ran_in_line(&mut step, Some("RAN IN: /work | TMPDIR /tmp/r"), 4096);
    let heads: Vec<&str> = step
        .output_tail
        .lines()
        .take(5)
        .map(|l| l.split_inclusive(": ").next().unwrap())
        .collect();
    assert_eq!(
        heads,
        [
            "NEEDS: ",
            "RAN IN: ",
            AGAIN_PREFIX,
            NEW_CHECKOUT_PREFIX,
            "DISK: "
        ],
        "{}",
        step.output_tail
    );
    assert!(step.output_tail.len() <= 4096);
    assert!(
        step.needs()[0]
            .0
            .starts_with("room on the disk (it was full")
    );
    assert_eq!(step.ran_in(), Some(("/work", "/tmp/r")));
}

/// Commands ran behind one that ran out of disk, because the volume had room again: the disk stopped nothing.
#[tokio::test(flavor = "multi_thread")]
async fn i1346e_a_disk_that_had_room_again_stopped_no_report() {
    let filled = common::scratch("i1346e-again-figures").join("filled");
    let file = filled.display();
    let command = format!(
        "exit 1\ntouch {file}; echo 'No space left on device'; sleep 1; rm {file}; exit 101\necho '3 passed in 0.01s'\n"
    );
    let settings = Settings::from_vars(&stage_with_step("30"));
    let run = report_of("i1346e-again", &command, settings, 0);
    let r = common::on_a_disk_filled_by(&filled, run).await;
    assert!(r.steps[1].is_not_run() && !r.steps[2].is_not_run(), "{r:?}");
    let sentence = r.summary().sentence();
    assert!(!sentence.contains("stopped the report"), "{sentence}");
}

/// The end of a session stops a command on a full disk: the cut of its output leaves the `DISK:` line.
#[test]
fn i1346e_the_cut_at_the_end_of_a_session_keeps_the_disk_line() {
    use agentd::direct::report::part::cut_output;
    use harness_protocol::direct::{TestCommandSource, TestStep, TestStepRole};
    let from = TestCommandSource::TestCommandFile;
    let mut step = TestStep::not_run(TestStepRole::Test, from, "make a", "x", None);
    (step.counts_from, step.timed_out) = (None, true);
    let line = "DISK: 0 MiB free of 8000 MiB on the report's volume";
    step.output_tail = format!("{line}\n{}", "more output\n".repeat(2_000));
    cut_output(&mut step);
    assert!(step.output_tail.starts_with(line), "{}", step.output_tail);
    assert!(step.output_tail.len() <= 8 * 1024 && step.output_truncated);
}
