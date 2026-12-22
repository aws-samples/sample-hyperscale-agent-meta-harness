//! A test command file that installs its own tool (issue 1475): `standin --version || npm install -g standin@1.0.0`, then `standin selftest`.
//! The clean-checkout report reads the first line as a setup line, gives its commands `npm_config_prefix=$HOME/.local` beside the package
//! proxy's registry, and puts `$HOME/.local/bin` first on their `PATH`, so the tool a global install puts there is the one the next line runs.
//! A bootstrap line that fails, or a `setup:` line that fails, stops the lines behind it, and the summary names it with its exit code.
//!
//! The steps run a stand-in `npm` made here, first on the engine's `PATH`, through the report's own `run_steps`: in the plain mode, and in
//! the Landlock mode through the real launcher (`agentd sandbox-exec`, the domain `b1062_report_launch_paths` builds) where the kernel gives
//! one. The stand-in checks its exact arguments, the prefix and the registry; it exits 243 (npm's EACCES) unless the prefix is the steps'
//! `$HOME/.local`, as npm does when its global folder is the image's read-only Node tree. No network, no AWS call.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::config::Config;
use agentd::direct::report::plan::{Plan, PlannedStep, plan};
use agentd::direct::report::progress::Progress;
use agentd::direct::report::run::RunEnv;
use agentd::direct::report::{Settings, run_steps};
use agentd::events::EventRecorder;
use agentd::sandbox::{Policy, Sandbox};
use harness_protocol::direct::{TestReport, TestStep, TestStepRole};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

const BOOTSTRAP: &str = "standin --version || npm install -g standin@1.0.0";
const SELFTEST: &str = "standin selftest";

fn executable(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A payload made at run time: the installed tool prints it, so only that tool can have printed it.
fn payload() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    format!("standin-payload-{}-{nanos}", std::process::id())
}

/// The tool the stand-in `npm` installs: `selftest` prints `payload` and one passing test; `fail` prints 40 early lines, a line that holds
/// `secret` and the line `marker`, all on standard error so that their order is fixed (the report reads the two pipes as they come), and
/// exits 1; anything else prints its version.
fn tool_text(payload: &str, secret: &str, marker: &str) -> String {
    format!(
        "#!/bin/sh\n\
         case \"$1\" in\n\
           selftest) echo {payload}; echo '# tests 1'; echo '# pass 1'; echo '# fail 0'; exit 0 ;;\n\
           fail) i=1; while [ $i -le 40 ]; do echo \"early line $i\" >&2; i=$((i+1)); done; echo 'api_key={secret}' >&2; echo '{marker}' >&2; exit 1 ;;\n\
           *) echo 1.0.0 ;;\n\
         esac\n"
    )
}

/// The stand-in `npm` in `bin`. `install -g standin@1.0.0` (exactly those words) with `npm_config_prefix` equal to `$HOME/.local` and the
/// engine's registry copies the tool ([`tool_text`], kept beside it) to `$npm_config_prefix/bin/standin`; the folder is made by the stand-in,
/// as npm makes it. Any other prefix ends with 243, any other call with 9. `force` ends every install with 243.
fn stand_in_npm(bin: &Path, registry: &str, tool: &str, force: bool) {
    let force = if force { "1" } else { "0" };
    executable(&bin.join("standin.tool"), tool);
    executable(
        &bin.join("npm"),
        &format!(
            "#!/bin/sh\n\
             if [ \"$#\" -ne 3 ] || [ \"$1\" != install ] || [ \"$2\" != -g ] || [ \"$3\" != standin@1.0.0 ]; then echo \"npm stand-in: unexpected arguments: $*\" >&2; exit 9; fi\n\
             if [ {force} = 1 ]; then echo 'npm error code EACCES (forced)' >&2; exit 243; fi\n\
             if [ \"$npm_config_registry\" != '{registry}' ]; then echo \"npm stand-in: registry is '$npm_config_registry'\" >&2; exit 9; fi\n\
             if [ -z \"$npm_config_prefix\" ] || [ \"$npm_config_prefix\" != \"$HOME/.local\" ]; then echo \"npm error code EACCES: prefix '$npm_config_prefix'\" >&2; exit 243; fi\n\
             mkdir -p \"$npm_config_prefix/bin\" || exit 243\n\
             cp \"$(dirname \"$0\")/standin.tool\" \"$npm_config_prefix/bin/standin\" || exit 243\n\
             chmod 755 \"$npm_config_prefix/bin/standin\"\n\
             echo 'added 1 package in 1s'\n"
        ),
    );
}

fn tree(root: &Path, text: &str) -> PathBuf {
    let checkout = root.join("checkout");
    std::fs::create_dir_all(checkout.join(".ham")).unwrap();
    std::fs::write(checkout.join(".ham/test-command"), text).unwrap();
    checkout
}

fn steps(checkout: &Path) -> Vec<PlannedStep> {
    match plan(checkout) {
        Plan::Steps(s) => s,
        Plan::NoCommand(why) => panic!("no steps: {why}"),
    }
}

/// The engine's sandbox in the `landlock` mode with the real launcher, rebased onto the report's folder (as `b1062_report_launch_paths`).
fn report_sandbox(root: &Path, work: &Path) -> Sandbox {
    let mut cfg = Config::from_vars(|_| None);
    cfg.agentd_exe = PathBuf::from(env!("CARGO_BIN_EXE_agentd"));
    for d in ["repo", "data", "home", "tmp"] {
        std::fs::create_dir_all(root.join(d)).unwrap();
    }
    let (policy, _) = Policy::for_config(&cfg, None)
        .with_read_write(&root.join("repo"))
        .with_read_write(&root.join("data"))
        .with_read_write(&root.join("home"))
        .with_read_write(&root.join("tmp"))
        .with_private(&root.join("turns"))
        .with_shared_tmp();
    policy.validate().unwrap();
    let engine = Sandbox {
        launcher: cfg.agentd_exe.clone(),
        policy: Arc::new(policy),
        identity_helper: None,
    };
    engine.rebased(&[work])
}

/// Why the real launcher gives no domain here, or `None` when it starts a program in one.
fn landlock_missing() -> Option<String> {
    let policy = Policy::for_config(&Config::from_vars(|_| None), None);
    let out = Command::new(env!("CARGO_BIN_EXE_agentd"))
        .args([
            "sandbox-exec",
            "--policy-json",
            &policy.to_json(),
            "--",
            "/bin/true",
        ])
        .env_clear()
        .output()
        .unwrap();
    (!out.status.success()).then(|| {
        format!(
            "this kernel gives no Landlock domain (Landlock ABI 6, Linux 6.12 or newer): {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Plain,
    Landlock,
}

/// The report of `text` (a `.ham/test-command`) run as the module runs it, with the stand-in `npm` first on the engine's `PATH` and the
/// engine's environment holding the package proxy's registry. The stand-in lives in the report's work folder, which the steps' domain may read.
/// What a report's tool prints that only it can print, made at run time: the payload of `selftest`, and the secret-shaped value and the
/// final marker of `fail`.
struct Planted {
    payload: String,
    secret: String,
    marker: String,
}

async fn report(label: &str, text: &str, mode: Mode, force: bool) -> (TestReport, Planted) {
    let root = common::scratch(label);
    let work = root.join("data").join("report-1");
    let checkout = tree(&work, text);
    let bin = work.join("engine-bin");
    let registry = format!(
        "http://127.0.0.1:{}/npm/",
        40000 + std::process::id() % 20000
    );
    let payload = payload();
    let planted = Planted {
        secret: format!("Sk{}x{}Q", std::process::id(), payload.len() * 7919),
        marker: format!("final-marker-of-{payload}"),
        payload,
    };
    let tool = tool_text(&planted.payload, &planted.secret, &planted.marker);
    stand_in_npm(&bin, &registry, &tool, force);
    let sandbox = (mode == Mode::Landlock).then(|| report_sandbox(&root, &work));
    let env = RunEnv {
        work: work.clone(),
        run_as: None,
        sandbox,
        path: vec![bin, PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
        engine_env: BTreeMap::from([("npm_config_registry".to_string(), registry)]),
        engine_home: None,
        cargo_config: None,
        tmp: None,
    };
    let planned = steps(&checkout);
    let settings = Settings {
        enabled: true,
        budget: Duration::from_secs(60),
        step: Duration::from_secs(30),
        tail: 8192,
        guess_build: None,
        guess_workspace: true,
    };
    let progress = Progress::new(EventRecorder::new("R1", "direct"));
    let (done, status, reason) = run_steps(
        &env,
        &planned,
        &checkout,
        &settings,
        Instant::now(),
        &progress,
        &[],
        &[],
    )
    .await;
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
    (report, planted)
}

fn brief(steps: &[TestStep]) -> Vec<String> {
    steps
        .iter()
        .map(|s| {
            let role = match s.role {
                TestStepRole::Setup => "setup",
                TestStepRole::Test => "test",
            };
            format!(
                "{role} {} exit={:?} not_run={}",
                s.command,
                s.exit_code,
                s.is_not_run()
            )
        })
        .collect()
}

async fn the_bootstrap_line_installs_the_tool_the_next_line_runs(label: &str, mode: Mode) {
    let (r, planted) = report(label, &format!("{BOOTSTRAP}\n{SELFTEST}\n"), mode, false).await;
    let payload = planted.payload;
    assert_eq!(
        brief(&r.steps),
        [
            format!("setup {BOOTSTRAP} exit=Some(0) not_run=false"),
            format!("test {SELFTEST} exit=Some(0) not_run=false"),
        ],
        "{r:#?}"
    );
    assert!(
        r.steps[1].output_tail.lines().any(|l| l == payload),
        "the installed tool ran: {:?}",
        r.steps[1].output_tail
    );
    let s = r.summary();
    assert!(!s.setup_failed, "{s:?}");
    assert_eq!(s.exit_code, Some(0), "{s:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1475_a_bootstrap_line_installs_the_tool_a_later_line_runs() {
    the_bootstrap_line_installs_the_tool_the_next_line_runs("i1475-plain", Mode::Plain).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn i1475_a_bootstrap_line_installs_the_tool_a_later_line_runs_in_the_landlock_mode() {
    if let Some(why) = landlock_missing() {
        eprintln!("NOT RUN: the landlock path of the report: {why}");
        return;
    }
    the_bootstrap_line_installs_the_tool_the_next_line_runs("i1475-landlock", Mode::Landlock).await;
}

/// The skip reason and the sentence of a report whose setup `failed` exited 243 and stopped `SELFTEST`, as the summary writes them
/// (`b825_install_step`: "Setup `npm ci` exited 1 in a clean checkout, so `npm test` and 1 more did not run.").
fn assert_stopped_by(r: &TestReport, failed: &str) {
    assert_eq!(
        brief(&r.steps),
        [
            format!("setup {failed} exit=Some(243) not_run=false"),
            format!("test {SELFTEST} exit=None not_run=true"),
        ],
        "{r:#?}"
    );
    assert_eq!(
        r.steps[1].output_tail,
        format!("NOT RUN: skipped: the setup step `{failed}` failed")
    );
    let s = r.summary();
    assert!(s.setup_failed, "{s:?}");
    assert_eq!(s.failed_command.as_deref(), Some(failed));
    assert_eq!(s.exit_code, Some(243));
    assert_eq!(s.counts, None, "{s:?}");
    assert_eq!(
        s.sentence(),
        format!("Setup `{failed}` exited 243 in a clean checkout, so `{SELFTEST}` did not run.")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1475_a_failed_bootstrap_line_stops_the_later_lines_and_the_summary_names_it_with_243() {
    let (r, _) = report(
        "i1475-forced",
        &format!("{BOOTSTRAP}\n{SELFTEST}\n"),
        Mode::Plain,
        true,
    )
    .await;
    assert_stopped_by(&r, BOOTSTRAP);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1475_a_failed_setup_line_still_stops_the_later_lines() {
    let (r, _) = report(
        "i1475-setup",
        &format!("setup: npm install -g standin@1.0.0\n{SELFTEST}\n"),
        Mode::Plain,
        true,
    )
    .await;
    assert_stopped_by(&r, "npm install -g standin@1.0.0");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1475_the_report_keeps_the_last_lines_of_a_failed_step_with_secrets_redacted() {
    let (r, planted) = report(
        "i1475-tail",
        &format!("{BOOTSTRAP}\nstandin fail\n"),
        Mode::Plain,
        false,
    )
    .await;
    assert_eq!(r.steps.len(), 2, "{r:#?}");
    assert_eq!(r.steps[1].exit_code, Some(1), "{r:#?}");
    // test-report.json as the report writes it (`serde_json::to_vec_pretty`, `report::mod`), read back as `ham` reads it.
    let body = serde_json::to_vec_pretty(&r).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let tail = json["steps"][1]["outputTail"].as_str().unwrap();
    let lines: Vec<&str> = tail.lines().collect();
    assert_eq!(
        lines.last().copied(),
        Some(planted.marker.as_str()),
        "{tail}"
    );
    assert!(lines.contains(&"early line 40"), "{tail}");
    assert!(lines.contains(&"api_key=<redacted>"), "{tail}");
    let text = String::from_utf8(body).unwrap();
    assert!(
        !text.contains(&planted.secret),
        "the planted value is redacted"
    );
}

// ---- the one search list of the steps (`RunEnv::step_path`) ---------------------------------------------------------------------------

/// A plain `RunEnv` of a report in a scratch folder named by `label`, with the engine's folder `engine-bin` first on its `PATH`; with the
/// checkout and the steps' `<home>/.local/bin`, which the test fills.
fn plain_env(label: &str) -> (RunEnv, PathBuf, PathBuf) {
    let root = common::scratch(label);
    let work = root.join("report-1");
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    let bin = work.join("engine-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let local_bin = work.join("home").join(".local").join("bin");
    let env = RunEnv {
        work,
        run_as: None,
        sandbox: None,
        path: vec![bin, PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
        engine_env: BTreeMap::new(),
        engine_home: None,
        cargo_config: None,
        tmp: None,
    };
    (env, cwd, local_bin)
}

fn test_step(command: &str) -> PlannedStep {
    PlannedStep {
        role: TestStepRole::Test,
        source: harness_protocol::direct::TestCommandSource::TestCommandFile,
        command: command.to_string(),
        logged: None,
        install: None,
        fallback: None,
    }
}

#[test]
fn i1475_step_path_puts_the_home_local_bin_before_the_engines_path() {
    let (env, _, local_bin) = plain_env("i1475-step-path");
    let mut want = vec![local_bin];
    want.extend(env.path.iter().cloned());
    assert_eq!(env.step_path(&env.work.join("home")), want);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1475_a_step_finds_its_program_in_the_home_local_bin_and_its_child_gets_that_path() {
    let (env, cwd, local_bin) = plain_env("i1475-lookup");
    // A program only `<home>/.local/bin` holds. The program prints the path it was started as, its `PATH` and the name of its parent.
    executable(
        &local_bin.join("onlyhere"),
        "#!/bin/sh\necho \"argv0=$0\"\necho \"path=$PATH\"\necho \"parent=$(cat /proc/$PPID/comm)\"\n",
    );
    let s = agentd::direct::report::run::run_step(
        &env,
        &test_step("onlyhere"),
        &cwd,
        Duration::from_secs(30),
        8192,
    )
    .await;
    assert_eq!(s.exit_code, Some(0), "{s:?}");
    let found = local_bin.join("onlyhere");
    assert!(
        s.output_tail
            .lines()
            .any(|l| l == format!("argv0={}", found.display())),
        "the step started the program at its place on the steps' list: {}",
        s.output_tail
    );
    // `read_command` found it and started it straight: its parent is the harness, not the `sh -c` a program that was not found goes to.
    assert!(
        !s.output_tail.lines().any(|l| l == "parent=sh"),
        "the step started the program it found, not a shell that searched for it: {}",
        s.output_tail
    );
    let first = format!("path={}:", local_bin.display());
    assert!(
        s.output_tail.lines().any(|l| l.starts_with(&first)),
        "the child's PATH starts with <home>/.local/bin: {}",
        s.output_tail
    );
    // A helper of the report gets the same PATH.
    let out =
        agentd::direct::report::run::capture(&env, "echo \"$PATH\"", &cwd, Duration::from_secs(30))
            .await
            .unwrap();
    assert!(
        out.starts_with(&format!("{}:", local_bin.display())),
        "{out}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1475_the_shell_syntax_check_keeps_the_engines_path() {
    let (env, cwd, local_bin) = plain_env("i1475-sh-n");
    // A `sh` that a step put in `<home>/.local/bin` refuses every line; the syntax check runs the engine's `sh`, so a shell line still reads.
    executable(
        &local_bin.join("sh"),
        "#!/bin/sh\necho 'planted sh: refused' >&2\nexit 2\n",
    );
    let r = agentd::direct::report::run::shell_check(
        &env,
        "true && true",
        &cwd,
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(r, Ok(()));
}

#[test]
fn i1475_the_plan_reads_a_bootstrap_line_as_setup_and_passes_over_one_with_a_tab() {
    let root = common::scratch("i1475-plan");
    let c = tree(&root, &format!("{BOOTSTRAP}\n{SELFTEST}\n"));
    let s = steps(&c);
    let roles: Vec<(TestStepRole, &str)> = s.iter().map(|s| (s.role, s.command.as_str())).collect();
    assert_eq!(
        roles,
        [
            (TestStepRole::Setup, BOOTSTRAP),
            (TestStepRole::Test, SELFTEST)
        ]
    );
    // A line with a tab is passed over by the plan as every such line is: only the test line stays.
    let root = common::scratch("i1475-plan-tab");
    let c = tree(
        &root,
        &format!("standin\t--version || npm install -g standin@1.0.0\n{SELFTEST}\n"),
    );
    let s = steps(&c);
    let roles: Vec<(TestStepRole, &str)> = s.iter().map(|s| (s.role, s.command.as_str())).collect();
    assert_eq!(roles, [(TestStepRole::Test, SELFTEST)]);
    // A file of only a bootstrap line names no test command.
    let root = common::scratch("i1475-plan-only");
    let c = tree(&root, &format!("{BOOTSTRAP}\n"));
    assert!(matches!(plan(&c), Plan::NoCommand(_)));
}
