//! Issue 683, done-when 4: "Do not add five minutes when a run has nothing to report." When nothing names a test command, the report guesses
//! from the manifests of the tree (plan source 4, `Detected`). In a Cargo workspace of two or more members that
//! guess is a whole-workspace `cargo test`, which in every recorded case built for the whole limit of a command and reported nothing.
//!
//! By default such a guess is listed as not run at once and never started: the step carries the reason and the plan note of the workspace, no
//! limit and no counts, and the report stays `ran`. The steps behind it run as before. A stage turns the old path back on with
//! `AGENTD_REPORT_GUESS_WORKSPACE` (`1`, `on`, `true`, `yes`); a user runs the command by naming it (`.ham/test-command`, `--test-command`).
//!
//! The steps run stand-in programs made here through the module's own `run_planned`. The stand-in `cargo` writes a marker file when it
//! starts, so a test can tell whether the guess was started at all.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::report::plan::{Plan, PlanNotes, PlannedStep, plan_with_notes, plan_with_sent};
use agentd::direct::report::progress::Progress;
use agentd::direct::report::run::RunEnv;
use agentd::direct::report::{Settings, run_planned};
use agentd::events::EventRecorder;
use harness_protocol::direct::{
    ReportProgress, ReportProgressState, TestCommandSource, TestReport, TestReportStatus,
    TestStepRole,
};
use harness_protocol::envelope::Payload;
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// The reason of a guessed whole-workspace `cargo test` that was not started, as the report writes it.
const REASON: &str = "no test command is named and this guess builds every member; name one in .ham/test-command or with --test-command";

/// A stand-in `cargo` that records its start in `marker`, then prints the counts of three passing tests.
fn cargo_script(marker: &Path) -> String {
    format!(
        "#!/bin/sh\necho started >> '{}'\necho 'running 3 tests'\necho 'test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s'\nexit 0\n",
        marker.display()
    )
}

/// A stand-in `mvn` that prints the counts of four passing tests.
const MVN: &str = "#!/bin/sh\necho '[INFO] Tests run: 4, Failures: 0, Errors: 0, Skipped: 0'\necho '[INFO] BUILD SUCCESS'\nexit 0\n";

/// A folder of stand-in programs, and the marker the stand-in `cargo` writes when it starts.
fn bin(label: &str) -> (PathBuf, PathBuf) {
    let dir = common::scratch(&format!("{label}-bin"));
    let marker = dir.join("cargo-started");
    for (name, script) in [("cargo", cargo_script(&marker)), ("mvn", MVN.to_string())] {
        let p = dir.join(name);
        std::fs::write(&p, script).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    (dir, marker)
}

/// A Cargo workspace of two members with no test command of its own, and `extra` files.
fn workspace(label: &str, extra: &[(&str, &str)]) -> PathBuf {
    let root = common::scratch(label).join("tree");
    let mut files = vec![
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
    ];
    files.extend_from_slice(extra);
    write_tree(&root, &files);
    root
}

fn write_tree(root: &Path, files: &[(&str, &str)]) {
    for (rel, text) in files {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
}

/// The stage's settings with `vars` set, as the module reads them.
fn settings(vars: &[(&str, &str)]) -> Settings {
    let vars: Vec<(String, String)> = vars
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect();
    Settings::from_vars(&|k| vars.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone()))
}

/// The value of the switch in the settings' `Debug` form, so the test builds against a worker without the field and fails on its assertion there.
fn switch_of(vars: &[(&str, &str)]) -> Option<String> {
    let text = format!("{:?}", settings(vars));
    text.split("guess_workspace: ")
        .nth(1)
        .and_then(|rest| rest.split([',', ' ']).next())
        .map(str::to_string)
}

/// The report of the plan of `root` with the stand-ins of `bin`, and the `running` progress events it wrote.
async fn report_of(
    label: &str,
    root: &Path,
    bin: PathBuf,
    s: &Settings,
) -> (TestReport, Vec<ReportProgress>) {
    report_from(label, root, bin, s, Instant::now()).await
}

/// [`report_of`] for a report whose steps began at `started`.
async fn report_from(
    label: &str,
    root: &Path,
    bin: PathBuf,
    s: &Settings,
    started: Instant,
) -> (TestReport, Vec<ReportProgress>) {
    let (Plan::Steps(steps), notes) = plan_with_notes(root) else {
        panic!("no steps");
    };
    report_of_plan(label, bin, s, started, root, &steps, &notes).await
}

/// The report of `steps` with `notes`, run at `root` with the stand-ins of `bin`, and the `running` progress events it wrote.
async fn report_of_plan(
    label: &str,
    bin: PathBuf,
    s: &Settings,
    started: Instant,
    root: &Path,
    steps: &[PlannedStep],
    notes: &PlanNotes,
) -> (TestReport, Vec<ReportProgress>) {
    let env = RunEnv {
        sandbox: None,
        work: common::scratch(&format!("{label}-work")),
        run_as: None,
        path: vec![bin, PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
        engine_env: BTreeMap::new(),
        engine_home: None,
        cargo_config: None,
        tmp: None,
    };
    report_in_env(&env, s, started, root, steps, notes).await
}

/// [`report_of_plan`] with the steps' environment given (a stage's launcher, review of issue 1484).
async fn report_in_env(
    env: &RunEnv,
    s: &Settings,
    started: Instant,
    root: &Path,
    steps: &[PlannedStep],
    notes: &PlanNotes,
) -> (TestReport, Vec<ReportProgress>) {
    let rec = EventRecorder::new("R1", "direct");
    let progress = Progress::new(rec.clone());
    let (done, status, reason) =
        run_planned(env, steps, notes, root, s, started, &progress, &[], &[]).await;
    let running = rec
        .drain()
        .iter()
        .filter_map(|e| match &e.payload {
            Payload::Inline { value } => ReportProgress::from_value(value),
            _ => None,
        })
        .filter(|p| p.state == ReportProgressState::Running)
        .collect();
    let report = TestReport {
        schema_version: 1,
        run_id: "R1".into(),
        head_sha: "a".repeat(40),
        status,
        reason,
        started_at: None,
        duration_ms: 1,
        steps: done,
        summary: None,
    };
    report.validate("R1", &"a".repeat(40)).unwrap();
    (report, running)
}

/// The step of a guessed whole-workspace `cargo test` that was not started, as the default leaves it.
fn assert_left_out(r: &TestReport, at: usize) {
    let step = &r.steps[at];
    assert_eq!(step.role, TestStepRole::Test, "{r:?}");
    assert_eq!(step.source, TestCommandSource::Detected, "{r:?}");
    assert_eq!(step.command, "cargo test", "{r:?}");
    assert!(step.is_not_run(), "{r:?}");
    assert!(!step.timed_out, "{r:?}");
    assert_eq!(step.not_run_reason(), Some(REASON), "{r:?}");
    // The reason fits whole in the summary, which keeps 120 characters of it.
    assert!(REASON.chars().count() <= 120, "{REASON}");
    let lines: Vec<&str> = step.output_tail.lines().collect();
    assert_eq!(
        lines,
        [
            format!("NOT RUN: {REASON}").as_str(),
            "PLAN NOTE: cargo workspace, 2 members"
        ],
        "{}",
        step.output_tail
    );
    assert_eq!(step.plan_note_members(), Some(2), "{r:?}");
    assert_eq!(step.limit_s, None, "{r:?}");
    assert_eq!(step.exit_code, None, "{r:?}");
    assert_eq!(step.counts, None, "{r:?}");
    assert_eq!(step.duration_ms, 0, "{r:?}");
    assert_eq!(step.counts_from.as_deref(), Some("not run"), "{r:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i683s_a_guessed_cargo_test_of_a_workspace_is_listed_as_not_run_and_never_started() {
    let root = workspace("i683s-default", &[]);
    let (programs, marker) = bin("i683s-default");
    let (r, running) = report_of("i683s-default", &root, programs, &settings(&[])).await;
    assert!(!marker.exists(), "the guess was started: {r:?}");
    assert!(
        running.is_empty(),
        "no command was said to run: {running:?}"
    );
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert_eq!(r.reason, None, "{r:?}");
    assert_eq!(r.steps.len(), 1, "{r:?}");
    assert_left_out(&r, 0);
    let s = r.summary();
    assert_eq!(s.status, TestReportStatus::Ran, "{s:?}");
    assert_eq!(s.claim(), None, "{s:?}");
    assert_eq!(s.counts, None, "{s:?}");
    assert_eq!(s.failed_command, None, "{s:?}");
    assert_eq!(s.timed_out, None, "{s:?}");
    assert_eq!(s.test_command_outcomes, None, "{s:?}");
    assert!(!s.all_exit_zero, "{s:?}");
    let sentence = s.sentence();
    assert_eq!(sentence, format!("NOT RUN: `cargo test` ({REASON})."));
    assert!(!sentence.contains("ham config set"), "{sentence}");
    // The note of the workspace still names how many members the guess would have run.
    assert!(
        s.plan_note().is_some_and(|n| n.contains("2 members")),
        "{:?}",
        s.plan_note()
    );
}

/// Issue 1473: the default report of the two-member workspace lists the guess as not run, and the note of the summary, which EVIDENCE.md
/// prints, says that the command would run the whole workspace and was not started, never that it runs.
#[tokio::test(flavor = "multi_thread")]
async fn i1473_the_note_of_the_left_out_guess_says_it_would_run_and_was_not_started() {
    let root = workspace("i1473-default", &[]);
    let (programs, marker) = bin("i1473-default");
    let (r, _) = report_of("i1473-default", &root, programs, &settings(&[])).await;
    assert!(!marker.exists(), "the guess was started: {r:?}");
    assert_left_out(&r, 0);
    let s = r.summary();
    assert_eq!(s.sentence(), format!("NOT RUN: `cargo test` ({REASON})."));
    let note = s.plan_note().unwrap_or_default();
    assert!(note.contains("would run"), "{note}");
    assert!(note.contains("2 members"), "{note}");
    assert!(note.contains("but it was not started"), "{note}");
    assert!(!note.contains("It runs"), "{note}");
}

/// Issue 1473: with the stage switch on, the guess runs, and its note still says that it runs.
#[tokio::test(flavor = "multi_thread")]
async fn i1473_with_the_stage_switch_on_the_note_still_says_it_runs() {
    let root = workspace("i1473-on", &[]);
    let (programs, marker) = bin("i1473-on");
    let vars = [("AGENTD_REPORT_GUESS_WORKSPACE", "on")];
    let (r, _) = report_of("i1473-on", &root, programs, &settings(&vars)).await;
    assert!(marker.exists(), "the guess was not started: {r:?}");
    let s = r.summary();
    let note = s.plan_note().unwrap_or_default();
    assert!(
        note.contains("It runs the tests of the whole workspace, 2 members."),
        "{note}"
    );
    assert!(!note.contains("would run"), "{note}");
    assert!(!note.contains("not started"), "{note}");
}

/// A folder whose `cargo` the kernel cannot start: one line, `#!` and the absolute path of a file that is not there, so the step runner starts
/// it directly (it has an interpreter line) and the start fails with "No such file or directory" (issue 1484). No shell reads it.
fn unstartable_bin(label: &str) -> PathBuf {
    let dir = common::scratch(&format!("{label}-bin"));
    let missing = dir.join("no-such-interpreter");
    assert!(!missing.exists());
    let p = dir.join("cargo");
    std::fs::write(&p, format!("#!{}\n", missing.display())).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    dir
}

/// Issue 1484: with the stage switch on, a guessed workspace `cargo test` whose process cannot be started is listed as not run with the reason
/// "the command could not be started: <cause>", no limit, no exit code and no time, and the note says it would run and was not started.
#[tokio::test(flavor = "multi_thread")]
async fn i1484_a_guessed_workspace_test_that_cannot_be_started_is_not_run() {
    let root = workspace("i1484-guess", &[]);
    let programs = unstartable_bin("i1484-guess");
    let vars = [("AGENTD_REPORT_GUESS_WORKSPACE", "on")];
    let (r, running) = report_of("i1484-guess", &root, programs.clone(), &settings(&vars)).await;
    // The screen heard that the command starts before the start failed; that event stays (issue 1484 leaves it as it is).
    assert_eq!(running.len(), 1, "{running:?}");
    assert_eq!(
        running[0].command.as_deref(),
        Some("cargo test"),
        "{running:?}"
    );
    let cause = std::io::Error::from_raw_os_error(2).to_string();
    let reason = format!("the command could not be started: {cause}");
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert_eq!(r.reason, None, "{r:?}");
    assert_eq!(r.steps.len(), 1, "{r:?}");
    let step = &r.steps[0];
    assert_eq!(step.command, "cargo test", "{r:?}");
    assert!(step.is_not_run(), "{r:?}");
    assert!(!step.timed_out, "{r:?}");
    assert_eq!(step.not_run_reason(), Some(reason.as_str()), "{r:?}");
    assert!(
        reason.starts_with("the command could not be started: "),
        "{reason}"
    );
    assert!(reason.chars().count() <= 120, "{reason}");
    assert_eq!(step.limit_s, None, "{r:?}");
    assert_eq!(step.exit_code, None, "{r:?}");
    assert_eq!(step.counts, None, "{r:?}");
    assert_eq!(step.duration_ms, 0, "{r:?}");
    assert_eq!(step.counts_from.as_deref(), Some("not run"), "{r:?}");
    assert_eq!(step.plan_note_members(), Some(2), "{r:?}");
    assert!(
        !step
            .output_tail
            .contains(programs.to_string_lossy().as_ref()),
        "{r:?}"
    );
    let s = r.summary();
    assert_eq!(s.status, TestReportStatus::Ran, "{s:?}");
    assert_eq!(s.failed_command, None, "{s:?}");
    assert_eq!(s.claim(), None, "{s:?}");
    assert_eq!(s.sentence(), format!("NOT RUN: `cargo test` ({reason})."));
    let note = s.plan_note().unwrap_or_default();
    assert_eq!(
        note,
        "The repository names no test command, so the harness chose `cargo test` from the manifest (Cargo.toml). \
         It would run the tests of the whole workspace, 2 members, but it was not started. \
         A `.ham/test-command` file in the repository names a narrower command.",
        "{note}"
    );
    assert!(
        note.contains(
            "It would run the tests of the whole workspace, 2 members, but it was not started."
        ),
        "{note}"
    );
    assert!(!note.contains("It runs"), "{note}");
}

/// The steps' environment of a stage (review of issue 1484): the stand-ins of `bin` on the search path behind a launcher. With `sandbox` the
/// launcher is a stand-in for agentd's sandbox launcher (it installs no filter and no domain); without it a test user (this process's own ids, so no real switch) and a stand-in `setpriv`
/// first on the search path. Each stand-in executes the program and, when that exec fails, prints the real launcher's line and exits with its
/// code (122 for the sandbox launcher; 127 for setpriv when the program was not found). Python programs; no network.
fn stage_env(label: &str, bin: PathBuf, sandbox: bool) -> Option<RunEnv> {
    use std::os::unix::fs::MetadataExt;
    let Some(python) = ["/usr/bin/python3", "/bin/python3", "/usr/local/bin/python3"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
    else {
        common::not_run(Err(
            "no python3 in /usr/bin, /bin or /usr/local/bin".to_string()
        ));
        return None;
    };
    let launchers = common::scratch(&format!("{label}-launchers"));
    let write = |name: &str, body: String| {
        let p = launchers.join(name);
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    };
    let work = common::scratch(&format!("{label}-work"));
    let mut env = RunEnv {
        sandbox: None,
        work: work.clone(),
        run_as: None,
        path: vec![bin, PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
        engine_env: BTreeMap::new(),
        engine_home: None,
        cargo_config: None,
        tmp: None,
    };
    if sandbox {
        let launcher = write(
            "launcher",
            format!(
                "#!{}\nimport os, sys\nprogram = sys.argv[5]\ntry:\n    os.execv(program, sys.argv[5:])\nexcept OSError as e:\n    \
                 sys.stderr.write('{}%s: %s (os error %d)\\n' % (program, os.strerror(e.errno), e.errno))\n    \
                 sys.exit(122)\n",
                python.display(),
                // The launcher's line (`agentd::sandbox::NOT_STARTED_PREFIX`), written out so the test builds on a tree without it; split as in
                // `direct_report_command.rs`.
                concat!("agentd sandbox", "-exec: could not start ")
            ),
        );
        env.sandbox = Some(agentd::sandbox::Sandbox {
            launcher,
            policy: std::sync::Arc::new(agentd::sandbox::Policy::for_config(
                &agentd::config::Config::from_vars(|_| None),
                None,
            )),
            identity_helper: None,
        });
    } else {
        write(
            "setpriv",
            format!(
                "#!{}\nimport errno, os, sys\nargs = sys.argv[sys.argv.index('--') + 1:]\ntry:\n    os.execvp(args[0], args)\nexcept OSError as e:\n    \
                 sys.stderr.write('setpriv: failed to execute %s: %s\\n' % (args[0], os.strerror(e.errno)))\n    \
                 sys.exit(127 if e.errno == errno.ENOENT else 126)\n",
                python.display()
            ),
        );
        env.path.insert(0, launchers.clone());
        let me = std::fs::metadata(&work).unwrap();
        env.run_as = Some((me.uid(), me.gid()));
    }
    Some(env)
}

/// Review of issue 1484, finding 1: on a stage the guessed workspace `cargo test` starts behind a launcher, which starts; the program it cannot
/// start fails inside it. Behind the sandbox launcher and behind setpriv the step reads NOT RUN with the same words as a start agentd itself could
/// not make, has no limit, and the plan note says it would run and was not started.
#[tokio::test(flavor = "multi_thread")]
async fn d1484fix_a_guessed_workspace_test_its_launcher_could_not_start_is_not_run() {
    for sandbox in [true, false] {
        let label = format!(
            "d1484fix-guess-{}",
            if sandbox { "sandbox" } else { "setpriv" }
        );
        let root = workspace(&label, &[]);
        let programs = unstartable_bin(&label);
        let Some(env) = stage_env(&label, programs.clone(), sandbox) else {
            return;
        };
        let vars = [("AGENTD_REPORT_GUESS_WORKSPACE", "on")];
        let (Plan::Steps(steps), notes) = plan_with_notes(&root) else {
            panic!("no steps");
        };
        let (r, _) = report_in_env(
            &env,
            &settings(&vars),
            Instant::now(),
            &root,
            &steps,
            &notes,
        )
        .await;
        let reason = format!(
            "the command could not be started: {}",
            std::io::Error::from_raw_os_error(2)
        );
        assert_eq!(r.status, TestReportStatus::Ran, "{sandbox}: {r:?}");
        assert_eq!(r.steps.len(), 1, "{sandbox}: {r:?}");
        let step = &r.steps[0];
        assert_eq!(step.command, "cargo test", "{r:?}");
        assert!(step.is_not_run(), "{sandbox}: {r:?}");
        assert_eq!(
            step.not_run_reason(),
            Some(reason.as_str()),
            "{sandbox}: {r:?}"
        );
        assert_eq!(step.limit_s, None, "{sandbox}: {r:?}");
        assert_eq!(step.exit_code, None, "{sandbox}: {r:?}");
        assert_eq!(step.counts, None, "{sandbox}: {r:?}");
        assert_eq!(step.duration_ms, 0, "{sandbox}: {r:?}");
        assert!(
            !step
                .output_tail
                .contains(programs.to_string_lossy().as_ref()),
            "{sandbox}: {r:?}"
        );
        let s = r.summary();
        assert_eq!(s.failed_command, None, "{sandbox}: {s:?}");
        assert!(!s.all_exit_zero, "{sandbox}: {s:?}");
        assert_eq!(s.sentence(), format!("NOT RUN: `cargo test` ({reason})."));
        let note = s.plan_note().unwrap_or_default();
        assert!(
            note.contains(
                "It would run the tests of the whole workspace, 2 members, but it was not started."
            ),
            "{sandbox}: {note}"
        );
        assert!(!note.contains("It runs"), "{sandbox}: {note}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i683s_the_stage_switch_runs_the_workspace_guess_as_before() {
    for on in ["on", "1", "true", "YES"] {
        let label = format!("i683s-on-{}", on.to_ascii_lowercase());
        let vars = [("AGENTD_REPORT_GUESS_WORKSPACE", on)];
        assert_eq!(
            switch_of(&vars).as_deref(),
            Some("true"),
            "{on:?} turns it on"
        );
        let root = workspace(&label, &[]);
        let (programs, marker) = bin(&label);
        let (r, running) = report_of(&label, &root, programs, &settings(&vars)).await;
        assert!(marker.exists(), "{on:?}: the guess was not started: {r:?}");
        assert_eq!(running.len(), 1, "{on:?}: {running:?}");
        assert_eq!(
            running[0].command.as_deref(),
            Some("cargo test"),
            "{running:?}"
        );
        assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
        let step = &r.steps[0];
        assert!(!step.is_not_run(), "{on:?}: {r:?}");
        assert_eq!(step.exit_code, Some(0), "{r:?}");
        assert_eq!(step.counts.map(|c| c.passed), Some(3), "{r:?}");
        assert!(step.limit_s.is_some(), "{r:?}");
        assert_eq!(step.plan_note_members(), Some(2), "{r:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i683s_a_maven_build_behind_the_left_out_cargo_guess_still_runs() {
    let root = workspace(
        "i683s-mixed",
        &[(
            "pom.xml",
            "<project><modelVersion>4.0.0</modelVersion><groupId>x</groupId><artifactId>y</artifactId><version>1</version></project>\n",
        )],
    );
    let (programs, marker) = bin("i683s-mixed");
    let (r, running) = report_of("i683s-mixed", &root, programs, &settings(&[])).await;
    assert!(!marker.exists(), "the cargo guess was started: {r:?}");
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert_eq!(r.steps.len(), 2, "{r:?}");
    assert_left_out(&r, 0);
    let mvn = &r.steps[1];
    assert_eq!(mvn.command, "mvn -B test", "{r:?}");
    assert_eq!(mvn.source, TestCommandSource::Detected, "{r:?}");
    assert!(!mvn.is_not_run(), "{r:?}");
    assert_eq!(mvn.exit_code, Some(0), "{r:?}");
    assert_eq!(
        mvn.counts.map(|c| (c.passed, c.failed)),
        Some((4, 0)),
        "{r:?}"
    );
    assert!(mvn.limit_s.is_some(), "{r:?}");
    // The one command that ran is said to run, as command 2 of 2.
    assert_eq!(running.len(), 1, "{running:?}");
    assert_eq!(
        running[0].command.as_deref(),
        Some("mvn -B test"),
        "{running:?}"
    );
    assert_eq!(
        (running[0].step, running[0].of),
        (Some(2), Some(2)),
        "{running:?}"
    );
    let s = r.summary();
    assert_eq!(s.counts.map(|c| c.passed), Some(4), "{s:?}");
}

#[test]
fn i683s_the_switch_is_off_unless_the_stage_turns_it_on() {
    assert_eq!(switch_of(&[]).as_deref(), Some("false"), "unset is off");
    for off in ["", "  ", "off", "0", "maybe", "no", "false", "OFF"] {
        assert_eq!(
            switch_of(&[("AGENTD_REPORT_GUESS_WORKSPACE", off)]).as_deref(),
            Some("false"),
            "{off:?} is off"
        );
    }
    for on in ["1", "on", "true", "yes", "YES", " On ", "TRUE"] {
        assert_eq!(
            switch_of(&[("AGENTD_REPORT_GUESS_WORKSPACE", on)]).as_deref(),
            Some("true"),
            "{on:?} is on"
        );
    }
    // The build allowance is its own setting and stays the last field (`i683_the_build_allowance_is_off_unless_the_stage_sets_it`).
    let text = format!("{:?}", settings(&[("AGENTD_REPORT_GUESS_WORKSPACE", "on")]));
    assert!(text.ends_with("guess_build: None }"), "{text}");
}

/// Controls, green on the base and after the change: a guessed `cargo test` of a single package, and a `cargo test` the repository names in
/// `.ham/test-command` in a workspace of two members, are both started by default.
#[tokio::test(flavor = "multi_thread")]
async fn i683s_a_single_package_guess_and_a_named_cargo_test_still_run_by_default() {
    let single = common::scratch("i683s-single").join("tree");
    write_tree(
        &single,
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"a\"\nversion = \"0.1.0\"\n",
            ),
            ("src/lib.rs", "pub fn one() -> u32 { 1 }\n"),
        ],
    );
    let named = workspace("i683s-named", &[(".ham/test-command", "cargo test\n")]);
    for (label, root, source) in [
        ("i683s-single", single, TestCommandSource::Detected),
        ("i683s-named", named, TestCommandSource::TestCommandFile),
    ] {
        let (programs, marker) = bin(label);
        let (r, running) = report_of(label, &root, programs, &settings(&[])).await;
        assert!(marker.exists(), "{label}: cargo was not started: {r:?}");
        assert_eq!(running.len(), 1, "{label}: {running:?}");
        assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
        assert_eq!(r.steps.len(), 1, "{r:?}");
        assert_eq!(r.steps[0].source, source, "{r:?}");
        assert_eq!(r.steps[0].command, "cargo test", "{r:?}");
        assert_eq!(r.steps[0].exit_code, Some(0), "{r:?}");
        assert_eq!(r.steps[0].counts.map(|c| c.passed), Some(3), "{r:?}");
    }
}

/// When the lifecycle log runs a whole suite of its own (Maven) and only a part of the Rust tests, the report adds the `cargo test` of
/// the workspace behind the model's command (`PlanNotes::chosen_from`), in place of the Rust rows. It is not the guess of a repository that
/// names nothing, so the default runs it.
#[tokio::test(flavor = "multi_thread")]
async fn i683s_a_cargo_test_added_behind_the_models_commands_still_runs_by_default() {
    let root = workspace(
        "i683s-stand-in",
        &[
            (
                ".ham/lifecycle/LOG.md",
                "RUN | mvn -B test | exit 0 | pass 4 fail 0 | ok\nRUN | cargo test --test smoke | exit 0 | pass 3 fail 0 | ok\n",
            ),
            (
                "pom.xml",
                "<project><modelVersion>4.0.0</modelVersion><groupId>x</groupId><artifactId>y</artifactId><version>1</version></project>\n",
            ),
        ],
    );
    let (Plan::Steps(steps), notes) = plan_with_notes(&root) else {
        panic!("no steps");
    };
    let at = steps
        .iter()
        .position(|s| s.source == TestCommandSource::Detected && s.command == "cargo test")
        .unwrap_or_else(|| panic!("no detected cargo test: {steps:?}"));
    assert!(
        notes.stand_ins.iter().any(|(place, _)| *place == at),
        "the cargo test is a stand-in: {notes:?}"
    );
    assert!(
        notes.chosen_from.is_some_and(|from| at >= from),
        "the cargo test is the report's addition behind the model's command: {notes:?}"
    );
    let (programs, marker) = bin("i683s-stand-in");
    let (r, _) = report_of("i683s-stand-in", &root, programs, &settings(&[])).await;
    assert!(marker.exists(), "the stand-in was not started: {r:?}");
    let cargo = r
        .steps
        .iter()
        .find(|s| s.command == "cargo test")
        .unwrap_or_else(|| panic!("no cargo test step: {r:?}"));
    assert!(!cargo.is_not_run(), "{r:?}");
    assert_eq!(cargo.counts.map(|c| c.passed), Some(3), "{r:?}");
    assert!(cargo.in_place_of().is_some(), "{}", cargo.output_tail);
}

/// A report whose overall time is already spent ends as before, `timed_out`, with every command listed as not started for that time: the
/// leaving out of the guess comes after that check and does not turn such a report into one that `ran`.
#[tokio::test(flavor = "multi_thread")]
async fn i683s_a_spent_report_time_still_ends_the_report_as_timed_out() {
    let root = workspace("i683s-spent", &[]);
    let (programs, marker) = bin("i683s-spent");
    let s = settings(&[("AGENTD_REPORT_BUDGET_S", "1")]);
    let started = Instant::now()
        .checked_sub(std::time::Duration::from_secs(5))
        .unwrap();
    let (r, running) = report_from("i683s-spent", &root, programs, &s, started).await;
    assert!(!marker.exists(), "{r:?}");
    assert!(running.is_empty(), "{running:?}");
    assert_eq!(r.status, TestReportStatus::TimedOut, "{r:?}");
    assert_eq!(
        r.reason.as_deref(),
        Some(harness_protocol::direct::STAGE_TIME_BETWEEN_REASON),
        "{r:?}"
    );
    assert_eq!(
        r.steps[0].not_run_reason(),
        Some(harness_protocol::direct::STAGE_TIME_NOT_STARTED),
        "{r:?}"
    );
}

/// The guess is left out at its own place: a command that stands before it in the plan (the Python suite of the same tree) runs first, and
/// is said to run as command 1 of 2.
#[tokio::test(flavor = "multi_thread")]
async fn i683s_a_command_before_the_left_out_guess_runs_in_its_place() {
    let root = workspace(
        "i683s-before",
        &[
            ("pytest.ini", "[pytest]\n"),
            ("tests/test_a.py", "def test_a():\n    assert True\n"),
        ],
    );
    let (programs, marker) = bin("i683s-before");
    std::fs::write(
        programs.join("python3"),
        "#!/bin/sh\necho '1 passed in 0.01s'\nexit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(
        programs.join("python3"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let (r, running) = report_of("i683s-before", &root, programs, &settings(&[])).await;
    assert!(!marker.exists(), "{r:?}");
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert_eq!(r.steps.len(), 2, "{r:?}");
    assert_eq!(r.steps[0].command, "python3 -m pytest -q", "{r:?}");
    assert_eq!(r.steps[0].exit_code, Some(0), "{r:?}");
    assert_left_out(&r, 1);
    assert_eq!(running.len(), 1, "{running:?}");
    assert_eq!(
        (running[0].step, running[0].of),
        (Some(1), Some(2)),
        "{running:?}"
    );
}

/// When the log names only a part of the Rust tests and nothing else, the plan is the one the manifests give, and its `cargo test`
/// stands in place of the logged rows (`PlanNotes::stand_ins`). A stand-in keeps running by default.
#[tokio::test(flavor = "multi_thread")]
async fn i683s_a_detected_cargo_test_that_stands_in_for_logged_rows_still_runs_by_default() {
    let root = workspace(
        "i683s-held",
        &[(
            ".ham/lifecycle/LOG.md",
            "RUN | cargo test --test smoke | exit 0 | pass 3 fail 0 | ok\n",
        )],
    );
    let (Plan::Steps(steps), notes) = plan_with_notes(&root) else {
        panic!("no steps");
    };
    assert_eq!(steps.len(), 1, "{steps:?}");
    assert_eq!(steps[0].source, TestCommandSource::Detected, "{steps:?}");
    assert_eq!(notes.chosen_from, None, "{notes:?}");
    assert_eq!(
        notes
            .stand_ins
            .iter()
            .map(|(at, _)| *at)
            .collect::<Vec<_>>(),
        [0],
        "{notes:?}"
    );
    let (programs, marker) = bin("i683s-held");
    let (r, running) = report_of("i683s-held", &root, programs, &settings(&[])).await;
    assert!(marker.exists(), "the stand-in was not started: {r:?}");
    assert_eq!(running.len(), 1, "{running:?}");
    assert!(!r.steps[0].is_not_run(), "{r:?}");
    assert_eq!(r.steps[0].counts.map(|c| c.passed), Some(3), "{r:?}");
    assert!(
        r.steps[0].in_place_of().is_some(),
        "{}",
        r.steps[0].output_tail
    );
}

/// A detected `cargo test` that the report added behind the model's own commands (`PlanNotes::chosen_from`) is never the left-out guess, also
/// when no stand-in note covers it: the rule of the plan's place, held apart from the rule of the stand-ins. The plan is built here, because
/// every such step the planner makes today is a stand-in as well.
#[tokio::test(flavor = "multi_thread")]
async fn i683s_a_cargo_test_from_the_place_of_the_reports_additions_is_never_left_out() {
    let root = workspace("i683s-chosen", &[]);
    let (Plan::Steps(steps), _) = plan_with_notes(&root) else {
        panic!("no steps");
    };
    assert_eq!(steps.len(), 1, "{steps:?}");
    let notes = PlanNotes {
        chosen_from: Some(0),
        ..PlanNotes::default()
    };
    let (programs, marker) = bin("i683s-chosen");
    let (r, running) = report_of_plan(
        "i683s-chosen",
        programs,
        &settings(&[]),
        Instant::now(),
        &root,
        &steps,
        &notes,
    )
    .await;
    assert!(
        marker.exists(),
        "the report's addition was not started: {r:?}"
    );
    assert_eq!(running.len(), 1, "{running:?}");
    assert!(!r.steps[0].is_not_run(), "{r:?}");
    assert_eq!(r.steps[0].counts.map(|c| c.passed), Some(3), "{r:?}");
}

/// A `cargo test` named in the file sent with `ham run --test-command <file>` runs in a workspace of two members: a named command is never
/// the guess. (The plan of a sent file has source `TestCommandFile`, so this pins code that was right before the change too.)
#[tokio::test(flavor = "multi_thread")]
async fn i683s_a_cargo_test_sent_with_the_run_still_runs_by_default() {
    let root = workspace("i683s-sent", &[]);
    let (Plan::Steps(steps), notes) = plan_with_sent(&root, Some("cargo test\n")) else {
        panic!("no steps");
    };
    assert_eq!(
        steps[0].source,
        TestCommandSource::TestCommandFile,
        "{steps:?}"
    );
    let (programs, marker) = bin("i683s-sent");
    let (r, running) = report_of_plan(
        "i683s-sent",
        programs,
        &settings(&[]),
        Instant::now(),
        &root,
        &steps,
        &notes,
    )
    .await;
    assert!(marker.exists(), "the sent command was not started: {r:?}");
    assert_eq!(running.len(), 1, "{running:?}");
    assert_eq!(r.steps[0].counts.map(|c| c.passed), Some(3), "{r:?}");
}
