//! Review of issue 1346: the `DISK:` line of a command that ran out of disk stays whole when agentd writes its later head lines on the same
//! step and the step's output fills the whole tail. Each writer (the note of a Cargo workspace, the lines about the plan, the line of a
//! stand-in, the services without a stand-in) kept only its own head lines and cut the rest from the front, so the `DISK:` line went first.
//!
//! The step tests give the writers a step as `run_step_files` leaves it; one test runs a stand-in `cargo` through the module's own
//! `run_planned` for a detected `cargo test` of a workspace, and one runs the whole agent with a Compose file the report starts no server
//! for. No test fills a disk: the line of a full disk is printed by the command.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::direct::report::plan::{Plan, plan_with_notes};
use agentd::direct::report::progress::Progress;
use agentd::direct::report::run::{RunEnv, set_plan_lines, set_plan_note, set_ran_in_line};
use agentd::direct::report::services::{put_head_line, set_no_stand_in_lines};
use agentd::direct::report::{ReportHook, Settings, run_planned};
use agentd::events::EventRecorder;
use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::{
    NOT_RUN_MARK, STAND_IN_PREFIX, TestCommandSource, TestReport, TestReportStatus, TestStep,
    TestStepRole, in_place_line, s3 as keys,
};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

const CAP: usize = 4096;
const DISK_REASON: &str = "NOT RUN: ran out of disk: write failed: No space left on device";
const DISK_LINE: &str = "DISK: 0 MiB free of 100 MiB on the report's volume; the checkout 90 MiB";
const NO_STAND_IN: &str =
    "NO STAND-IN: compose service cache (redis:7 in compose.yaml) was not started: w";
const FILLER: &str = "npm error some long line of a failed install\n";

/// A step whose output starts with `head` and then fills the whole tail of [`CAP`] bytes, as `run_step_files` leaves it.
fn step_with(
    role: TestStepRole,
    command: &str,
    head: &str,
    counts_from: Option<&str>,
    exit_code: i32,
) -> TestStep {
    let mut tail = format!("{head}{}", FILLER.repeat(CAP / 40));
    tail.truncate(CAP);
    TestStep {
        role,
        source: TestCommandSource::Detected,
        command: command.into(),
        exit_code: Some(exit_code),
        timed_out: false,
        duration_ms: 1,
        limit_s: None,
        counts: None,
        counts_from: counts_from.map(str::to_string),
        output_tail: tail,
        output_truncated: true,
        logged: None,
    }
}

/// A step that ran out of disk, with agentd's `DISK:` line after its reason.
fn full_disk(role: TestStepRole, command: &str) -> TestStep {
    step_with(
        role,
        command,
        &format!("{DISK_REASON}\n{DISK_LINE}\n"),
        Some(NOT_RUN_MARK),
        101,
    )
}

fn line_index(step: &TestStep, line: &str) -> Option<usize> {
    step.output_tail.lines().position(|l| l == line)
}

/// The settings of a report whose tail is 4 KiB, the least a stage can set.
fn small_tail() -> Settings {
    Settings::from_vars(&|k: &str| (k == "AGENTD_REPORT_TAIL_KIB").then(|| "4".to_string()))
}

#[test]
fn d1346fix_the_disk_line_stays_when_the_stand_in_line_of_a_service_step_is_written() {
    let mut step = full_disk(TestStepRole::Setup, "ham-services postgres");
    put_head_line(
        &mut step,
        STAND_IN_PREFIX,
        &format!("{STAND_IN_PREFIX}compose service db (postgres:16 in compose.yaml) has no server"),
        CAP,
    );
    assert!(step.stand_in().is_some(), "{}", step.output_tail);
    assert_eq!(
        step.not_run_reason(),
        Some("ran out of disk: write failed: No space left on device")
    );
    assert!(
        line_index(&step, DISK_LINE).is_some(),
        "the DISK line is gone: {}",
        step.output_tail
    );
    assert!(step.output_tail.len() <= CAP, "{}", step.output_tail.len());
}

/// Every later writer in the order the report calls them (`run_steps_from`, `note_left_out`, `make_report`) on one step: each reader still
/// finds its line, and the DISK line stands whole behind the last of agentd's head lines.
#[test]
fn d1346fix_the_disk_line_stays_behind_every_head_line_the_report_writes_later() {
    let mut step = full_disk(TestStepRole::Test, "cargo test");
    // The command's output as it stood after agentd's head (the reason and the DISK line).
    let head = format!("{DISK_REASON}\n{DISK_LINE}\n");
    let output = step.output_tail[head.len()..].to_string();
    set_plan_note(&mut step, Some(14), CAP);
    set_plan_lines(&mut step, &[in_place_line("cargo test -p a", 0)], CAP);
    set_no_stand_in_lines(&mut step, &[NO_STAND_IN.to_string()], CAP);
    set_ran_in_line(&mut step, None, CAP);
    let lines: Vec<&str> = step.output_tail.lines().collect();
    assert_eq!(lines[0], DISK_REASON, "{}", step.output_tail);
    assert_eq!(step.plan_note_members(), Some(14), "{}", step.output_tail);
    assert!(step.in_place_of().is_some(), "{}", step.output_tail);
    assert_eq!(step.no_stand_ins().len(), 1, "{}", step.output_tail);
    assert!(
        line_index(&step, DISK_LINE).is_some(),
        "the DISK line is gone: {}",
        step.output_tail
    );
    assert_eq!(
        line_index(&step, DISK_LINE),
        line_index(&step, NO_STAND_IN).map(|i| i + 1),
        "the DISK line follows the last of agentd's head lines: {}",
        step.output_tail
    );
    assert!(step.output_tail.len() <= CAP, "{}", step.output_tail.len());
    // The end of the output stays: what follows the DISK line is a suffix of the command's output after agentd's head, as in the guard of
    // a disk-full step without a DISK line.
    let at = line_index(&step, DISK_LINE).unwrap();
    let kept = step
        .output_tail
        .splitn(at + 2, '\n')
        .nth(at + 1)
        .unwrap_or_default();
    assert!(!kept.is_empty(), "no output is kept: {}", step.output_tail);
    assert!(
        output.ends_with(kept),
        "the output kept after the DISK line is the end of the command's output: {}",
        step.output_tail
    );
}

/// Guard (green at the base too): a line of that form which a command printed on a step agentd wrote no DISK line for is the command's
/// output, and a writer cuts it from the front like any other output.
#[test]
fn d1346fix_a_disk_line_the_command_printed_on_another_step_is_cut_as_output() {
    let forged = "DISK: printed by the command";
    let mut not_installed = step_with(
        TestStepRole::Test,
        "cargo test",
        &format!("NOT RUN: cargo is not installed here\n{forged}\n"),
        Some(NOT_RUN_MARK),
        127,
    );
    set_plan_note(&mut not_installed, Some(14), CAP);
    assert_eq!(not_installed.plan_note_members(), Some(14));
    assert_eq!(
        line_index(&not_installed, forged),
        None,
        "{}",
        not_installed.output_tail
    );
    let mut ran = step_with(
        TestStepRole::Test,
        "npm test",
        &format!("{forged}\n"),
        None,
        1,
    );
    set_plan_lines(&mut ran, &[in_place_line("npm test -- a.test.js", 0)], CAP);
    assert!(ran.in_place_of().is_some());
    assert_eq!(line_index(&ran, forged), None, "{}", ran.output_tail);
}

/// A stand-in `cargo` that prints more than a tail of 4 KiB, then the words of a full disk, and exits 101.
const FULL_CARGO: &str = "#!/bin/sh\nseq 1 3000\necho 'error: could not write: No space left on device (os error 28)'\nexit 101\n";

/// The module's own steps: a detected `cargo test` of a workspace of two members runs out of disk with more output than its tail holds. The
/// step carries the plan note on the line after its reason and the DISK line behind it.
#[tokio::test(flavor = "multi_thread")]
async fn d1346fix_a_detected_cargo_test_of_a_workspace_that_runs_out_of_disk_keeps_its_disk_line() {
    let root = common::scratch("d1346fix-ws").join("tree");
    for (rel, text) in [
        ("Cargo.toml", "[workspace]\nmembers = [\"a\", \"b\"]\n"),
        (
            "a/Cargo.toml",
            "[package]\nname = \"a\"\nversion = \"0.1.0\"\n",
        ),
        ("a/src/lib.rs", "pub fn one() -> u32 { 1 }\n"),
        (
            "b/Cargo.toml",
            "[package]\nname = \"b\"\nversion = \"0.1.0\"\n",
        ),
        ("b/src/lib.rs", "pub fn two() -> u32 { 2 }\n"),
    ] {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    let bin = common::scratch("d1346fix-ws-bin");
    let cargo = bin.join("cargo");
    std::fs::write(&cargo, FULL_CARGO).unwrap();
    std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
    let env = RunEnv {
        sandbox: None,
        work: common::scratch("d1346fix-ws-work"),
        run_as: None,
        path: vec![bin, PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
        engine_env: BTreeMap::new(),
        engine_home: None,
        cargo_config: None,
        tmp: None,
    };
    let (Plan::Steps(steps), notes) = plan_with_notes(&root) else {
        panic!("no steps");
    };
    let progress = Progress::new(EventRecorder::new("R1", "direct"));
    // Issue 683: a guess of a workspace runs only where the stage turns it on; this test pins the DISK line of one that runs.
    let with_guess = Settings::from_vars(&|k: &str| match k {
        "AGENTD_REPORT_TAIL_KIB" => Some("4".to_string()),
        "AGENTD_REPORT_GUESS_WORKSPACE" => Some("on".to_string()),
        _ => None,
    });
    let (done, _, _) = common::on_a_full_disk(run_planned(
        &env,
        &steps,
        &notes,
        &root,
        &with_guess,
        Instant::now(),
        &progress,
        &[],
        &[],
    ))
    .await;
    let step = done
        .iter()
        .find(|s| s.command == "cargo test")
        .unwrap_or_else(|| panic!("no cargo test step: {done:?}"));
    assert!(
        step.not_run_reason()
            .is_some_and(|r| r.starts_with(common::FULL_DISK)),
        "{}",
        step.output_tail
    );
    assert_eq!(step.plan_note_members(), Some(2), "{}", step.output_tail);
    let lines: Vec<&str> = step.output_tail.lines().collect();
    assert!(
        lines.get(2).is_some_and(|l| l.starts_with("DISK: ")),
        "the DISK line is gone or not behind the plan note: {}",
        step.output_tail
    );
    assert!(step.output_tail.len() <= CAP, "{}", step.output_tail.len());
}

/// The whole agent: the first command of the report runs out of disk with more output than its tail holds, and the Compose file declares
/// a service the report starts no server for. The first step lists that service and keeps the DISK line behind it.
#[tokio::test(flavor = "multi_thread")]
async fn d1346fix_a_whole_report_keeps_the_disk_line_behind_the_services_without_a_stand_in() {
    let d = Direct::start(Opts {
        test_command: Some(
            "seq 1 3000; echo 'npm error nospc write failed: No space left on device'; exit 1\n"
                .to_string(),
        ),
        repo_files: vec![("compose.yaml", "services:\n  cache:\n    image: redis:7\n")],
        timeout_s: 3600,
        ..Opts::default()
    })
    .await;
    let hooks = Hooks::new(vec![Arc::new(
        ReportHook::new(small_tail()).with_volumes(Arc::new(common::FullDisk)),
    ) as Arc<dyn DirectHook>]);
    let deps = Deps {
        hooks: Some(hooks),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    let bytes = d
        .aws
        .get(&keys::test_report_key(RUN))
        .expect("a report was uploaded");
    let r: TestReport = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    let first = &r.steps[0];
    assert_eq!(
        first.not_run_reason(),
        Some(
            format!(
                "{}npm error nospc write failed: No space left on device",
                common::FULL_DISK
            )
            .as_str()
        ),
        "{}",
        first.output_tail
    );
    assert_eq!(first.no_stand_ins().len(), 1, "{}", first.output_tail);
    let lines: Vec<&str> = first.output_tail.lines().collect();
    let at = lines
        .iter()
        .position(|l| l.starts_with("NO STAND-IN: "))
        .unwrap();
    assert!(
        lines.get(at + 1).is_some_and(|l| l.starts_with("DISK: ")),
        "the DISK line is gone or not behind the services without a stand-in: {}",
        first.output_tail
    );
    assert!(
        first.output_tail.len() <= CAP,
        "{}",
        first.output_tail.len()
    );
}

/// Second review: a line the command printed right behind the DISK line, in the form of one of agentd's head lines, stays the command's
/// output behind the DISK line; the writer's own line goes in front of the DISK line and nothing of the command's output moves in front of it.
#[test]
fn d1346fix_a_head_like_line_the_command_printed_stays_behind_the_disk_line() {
    let forged = "NO STAND-IN: printed by the command";
    let mut step = TestStep {
        output_tail: format!("{DISK_REASON}\n{DISK_LINE}\n{forged}\nreal output\n"),
        output_truncated: false,
        ..full_disk(TestStepRole::Test, "cargo test")
    };
    set_plan_note(&mut step, Some(14), CAP);
    assert_eq!(
        step.output_tail,
        format!(
            "{DISK_REASON}\nPLAN NOTE: cargo workspace, 14 members\n{DISK_LINE}\n{forged}\nreal output\n"
        ),
        "the plan note goes in front of the DISK line and the command's lines stay behind it"
    );
    assert!(step.no_stand_ins().is_empty(), "{}", step.output_tail);
}

/// Guard (green at the base too): on a step that ran out of disk with no DISK line, a writer cuts the output from its front as before:
/// what follows the plan note is the end of the command's output.
#[test]
fn d1346fix_a_disk_full_step_without_a_disk_line_gives_way_from_the_front_as_before() {
    let mut step = step_with(
        TestStepRole::Test,
        "cargo test",
        &format!("{DISK_REASON}\n"),
        Some(NOT_RUN_MARK),
        101,
    );
    let output = step.output_tail[DISK_REASON.len() + 1..].to_string();
    set_plan_note(&mut step, Some(14), CAP);
    assert_eq!(step.plan_note_members(), Some(14), "{}", step.output_tail);
    let after_note = step.output_tail.splitn(3, '\n').nth(2).unwrap_or_default();
    assert!(
        output.ends_with(after_note),
        "the output after the note is the end of the command's output: {}",
        step.output_tail
    );
    assert!(step.output_tail.len() <= CAP, "{}", step.output_tail.len());
}

/// Guard (green at the base too): a DISK line the command printed first is removed, and the line after the reason is agentd's.
#[tokio::test(flavor = "multi_thread")]
async fn d1346fix_a_disk_line_the_command_printed_first_gives_way_to_agentds() {
    let root = common::scratch("d1346fix-forged").join("tree");
    let p = root.join(".ham/test-command");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(
        p,
        "echo 'DISK: printed by the command'; echo 'write failed: No space left on device'; exit 1\n",
    )
    .unwrap();
    let env = RunEnv {
        sandbox: None,
        work: common::scratch("d1346fix-forged-work"),
        run_as: None,
        path: vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
        engine_env: BTreeMap::new(),
        engine_home: None,
        cargo_config: None,
        tmp: None,
    };
    let (Plan::Steps(steps), notes) = plan_with_notes(&root) else {
        panic!("no steps");
    };
    let progress = Progress::new(EventRecorder::new("R1", "direct"));
    let (done, _, _) = run_planned(
        &env,
        &steps,
        &notes,
        &root,
        &small_tail(),
        Instant::now(),
        &progress,
        &[],
        &[],
    )
    .await;
    let step = &done[0];
    let lines: Vec<&str> = step.output_tail.lines().collect();
    assert!(
        lines.get(1).is_some_and(|l| l.contains(" MiB free of ")),
        "the line after the reason is agentd's DISK line: {}",
        step.output_tail
    );
    assert_eq!(
        lines.iter().filter(|l| l.starts_with("DISK: ")).count(),
        1,
        "{}",
        step.output_tail
    );
}

/// A writer with nothing to write leaves a full disk-full step with its DISK line byte for byte.
#[test]
fn d1346fix_a_writer_with_nothing_to_write_leaves_the_step_as_it_was() {
    let before = full_disk(TestStepRole::Test, "npm ci");
    let mut step = before.clone();
    set_no_stand_in_lines(&mut step, &[], CAP);
    set_ran_in_line(&mut step, None, CAP);
    set_plan_lines(&mut step, &[], CAP);
    assert_eq!(step, before);
    // A DISK line that ends the output, with or without a newline behind it.
    for tail in [
        format!("{DISK_REASON}\n{DISK_LINE}"),
        format!("{DISK_REASON}\n{DISK_LINE}\n"),
    ] {
        let before = TestStep {
            output_tail: tail,
            output_truncated: false,
            ..full_disk(TestStepRole::Test, "npm ci")
        };
        let mut step = before.clone();
        set_no_stand_in_lines(&mut step, &[], CAP);
        set_ran_in_line(&mut step, None, CAP);
        assert_eq!(step, before);
    }
}
