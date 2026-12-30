//! The production launch paths of the clean-checkout report's commands: `run_step` and `capture` with `RunEnv.run_as` set start
//! the command through the real `setpriv` as the test user, and with `RunEnv.sandbox` set through the real `agentd sandbox-exec` in the Landlock
//! domain the report builds (`Sandbox::rebased` of the engine's policy onto the report's folder, as `report::mod` does).
//!
//! Each path needs what the worker has and a contributor's machine may lack, so each test checks for it first and, without it, prints one `NOT RUN:`
//! line with the reason and returns:
//! - the `setpriv` path needs `/usr/bin/setpriv`, a process that holds CAP_SETUID, CAP_SETGID and CAP_CHOWN (a root that keeps its
//!   capabilities), and a scratch folder whose parents the test user may search;
//! - the Landlock path needs a kernel that gives the launcher's domain (Landlock ABI 6, Linux 6.12 or newer): each test first asks the real
//!   launcher to start `/bin/true`;
//! - the nobody route of the Landlock path also needs `ham-nobody-exec --check` to pass (`AGENTD_NOBODY_EXEC`, default
//!   `/opt/harness/bin/ham-nobody-exec`; the Instances machine).
//!
//! Every command is harmless: `id`, `git config`, `touch` and `cat` in scratch folders. No AWS call is made.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::config::Config;
use agentd::direct::report::plan::PlannedStep;
use agentd::direct::report::run::{RunEnv, capture, run_step};
use agentd::sandbox::{Policy, Sandbox, route_of_this_process};
use agentd::workspace::AGENT_AUTHOR;
use harness_protocol::direct::{TestCommandSource, TestStep, TestStepRole};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

/// The test user of the `setpriv` path: the overflow user, which every Linux machine has.
const TEST_USER: (u32, u32) = (65534, 65534);
const SETPRIV: &str = "/usr/bin/setpriv";

fn search_path() -> Vec<PathBuf> {
    let system = [PathBuf::from("/usr/bin"), PathBuf::from("/bin")];
    common::given_pytest().into_iter().chain(system).collect()
}

fn step(command: &str) -> PlannedStep {
    PlannedStep {
        role: TestStepRole::Test,
        source: TestCommandSource::TestCommandFile,
        command: command.to_string(),
        logged: None,
        install: None,
        fallback: None,
    }
}

async fn run_in(env: &RunEnv, cwd: &Path, command: &str) -> TestStep {
    run_step(env, &step(command), cwd, Duration::from_secs(60), 8192).await
}

fn lines(s: &TestStep) -> Vec<&str> {
    s.output_tail.lines().collect()
}

fn has_line(s: &TestStep, want: &str) -> bool {
    s.output_tail.lines().any(|l| l == want)
}

/// The effective capabilities of this process (`CapEff` of `/proc/self/status`).
fn effective_caps() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap_or_default()
        .lines()
        .find_map(|l| l.strip_prefix("CapEff:"))
        .and_then(|v| u64::from_str_radix(v.trim(), 16).ok())
        .unwrap_or(0)
}

/// Why the `setpriv` path cannot run here, or `None` when it can.
fn setpriv_missing(work: &Path) -> Option<String> {
    const CHOWN: u64 = 1 << 0;
    const SETGID: u64 = 1 << 6;
    const SETUID: u64 = 1 << 7;
    if !Path::new(SETPRIV).is_file() {
        return Some(format!("{SETPRIV} is not installed"));
    }
    let caps = effective_caps();
    if caps & (CHOWN | SETGID | SETUID) != CHOWN | SETGID | SETUID {
        return Some(format!(
            "this process lacks CAP_SETUID, CAP_SETGID or CAP_CHOWN (CapEff {caps:016x}); run it as a root that keeps its capabilities"
        ));
    }
    for dir in work.ancestors().skip(1) {
        let mode = std::fs::metadata(dir).map_or(0, |m| m.permissions().mode());
        if mode & 0o001 == 0 {
            return Some(format!(
                "the test user may not search {} (mode {mode:o}); point TMPDIR at a folder whose parents others may search",
                dir.display()
            ));
        }
    }
    None
}

/// pytest writes the counts of the step where agentd reads them on this launch path too (issue 1543).
async fn assert_counts(env: &RunEnv, cwd: &Path) {
    let has = run_in(env, cwd, "python3 -m pytest --version").await;
    if has.exit_code != Some(0) {
        assert!(
            common::given_pytest().is_none(),
            "the pytest this run was given does not run: {}",
            has.output_tail
        );
        eprintln!(
            "NOT RUN: the counts of pytest on this path: {}",
            has.output_tail
        );
        return;
    }
    // The step writes its test file: the checkout can belong to the user that the step runs as.
    let write = "printf 'def test_a(): pass\\ndef test_b(): pass\\n' > test_two.py";
    assert_eq!(run_in(env, cwd, write).await.exit_code, Some(0));
    let s = run_in(env, cwd, "python3 -m pytest -p no:cacheprovider").await;
    assert_eq!(s.exit_code, Some(0), "{s:?}");
    assert_eq!(s.counts.map(|c| c.passed), Some(2), "{s:?}");
}

#[tokio::test]
async fn b1062_a_report_step_with_a_test_user_runs_through_setpriv_as_that_user() {
    let work = common::scratch("b1062-setpriv");
    if let Some(why) = setpriv_missing(&work) {
        eprintln!("NOT RUN: the setpriv path of the report: {why}");
        return;
    }
    // As `report::mod` lays it out: the report folder stays root's, the checkout is the test user's.
    std::fs::set_permissions(&work, std::fs::Permissions::from_mode(0o755)).unwrap();
    let cwd = work.join("checkout");
    std::fs::create_dir_all(&cwd).unwrap();
    agentd::engine::chown_tree(&[&cwd], TEST_USER).await;
    let env = RunEnv {
        work: work.clone(),
        run_as: Some(TEST_USER),
        sandbox: None,
        path: search_path(),
        engine_env: BTreeMap::new(),
        engine_home: None,
        cargo_config: None,
        tmp: None,
    };
    let s = run_in(
        &env,
        &cwd,
        "id -u; id -g; id -G; grep NoNewPrivs /proc/self/status; git config --global user.name; touch \"$HOME/w\" && echo home-ok; touch \"$TMPDIR/w\" && echo tmp-ok; touch made && echo checkout-ok; touch ../not-the-test-users 2>/dev/null && echo ESCAPED-WORK; echo done",
    )
    .await;
    assert_eq!(s.exit_code, Some(0), "{s:?}");
    let want = TEST_USER.0.to_string();
    assert_eq!(
        lines(&s)[..3],
        [want.as_str(), want.as_str(), want.as_str()],
        "the step runs as the test user, with no supplementary group: {}",
        s.output_tail
    );
    assert!(
        has_line(&s, "NoNewPrivs:\t1"),
        "setpriv sets no_new_privs: {}",
        s.output_tail
    );
    assert!(
        has_line(&s, AGENT_AUTHOR.0),
        "the test user reads the identity in its home: {}",
        s.output_tail
    );
    for ok in ["home-ok", "tmp-ok", "checkout-ok", "done"] {
        assert!(has_line(&s, ok), "{ok}: {}", s.output_tail);
    }
    assert!(
        !has_line(&s, "ESCAPED-WORK") && !work.join("not-the-test-users").exists(),
        "the report folder stays root's: {}",
        s.output_tail
    );
    let out = capture(&env, "id -u", &cwd, Duration::from_secs(60)).await;
    assert_eq!(
        out.as_deref(),
        Some(format!("{want}\n").as_str()),
        "a helper of the report runs as the test user too"
    );
    assert_counts(&env, &cwd).await;
}

/// The folders of the run that the engine's sandbox grants, and the report's folder inside the agent data, as `direct::mod` and `report::mod`
/// lay them out.
struct Layout {
    agent_data: PathBuf,
    engine_repo: PathBuf,
    outside: PathBuf,
    work: PathBuf,
    cwd: PathBuf,
}

fn layout(label: &str) -> Layout {
    let root = common::scratch(label);
    let agent_data = root.join("agent-data");
    let engine_repo = root.join("repo");
    let outside = root.join("outside");
    let work = agent_data.join("report-1");
    let cwd = work.join("checkout");
    for d in [&engine_repo, &outside, &cwd]
        .into_iter()
        .cloned()
        .chain(["data", "home", "tmp"].map(|n| agent_data.join(n)))
    {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(outside.join("secret.txt"), "not for the steps\n").unwrap();
    Layout {
        agent_data,
        engine_repo,
        outside,
        work,
        cwd,
    }
}

/// The engine's sandbox of a run in the `landlock` mode with the real launcher (this crate's `agentd`), rebased onto the report's folder.
fn report_sandbox(l: &Layout, nobody: Option<PathBuf>) -> Sandbox {
    let mut cfg = Config::from_vars(|_| None);
    cfg.agentd_exe = PathBuf::from(env!("CARGO_BIN_EXE_agentd"));
    if let Some(bin) = common::given_pytest() {
        // The steps may read its environment and the Python it was made from.
        let python = bin.join("python3").canonicalize().unwrap();
        for program in [bin.join("python3"), python] {
            cfg.engine_path
                .push(program.ancestors().nth(2).unwrap().to_path_buf());
        }
    }
    let (mut policy, _) = Policy::for_config(&cfg, None)
        .with_read_write(&l.engine_repo)
        .with_read_write(&l.agent_data.join("data"))
        .with_read_write(&l.agent_data.join("home"))
        .with_read_write(&l.agent_data.join("tmp"))
        .with_private(&l.agent_data.join("turns"))
        .with_shared_tmp();
    if nobody.is_some() {
        policy = policy.with_nobody(route_of_this_process().unwrap());
    }
    policy.validate().unwrap();
    let engine = Sandbox {
        launcher: cfg.agentd_exe.clone(),
        policy: Arc::new(policy),
        identity_helper: nobody,
    };
    engine.rebased(&[&l.work])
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

fn step_env(l: &Layout, sandbox: Sandbox) -> RunEnv {
    RunEnv {
        work: l.work.clone(),
        run_as: None,
        sandbox: Some(sandbox),
        path: search_path(),
        engine_env: BTreeMap::new(),
        engine_home: None,
        cargo_config: None,
        tmp: None,
    }
}

/// The command of both Landlock tests: what the step may do in its own folders, and what it may not do outside them (the engine's data folder
/// and work tree, which the engine's own domain may write, and a file of the machine no grant names).
fn sandbox_probe(l: &Layout) -> String {
    format!(
        "id -u; git config --global user.name; touch \"$HOME/w\" && echo home-ok; touch \"$TMPDIR/w\" && echo tmp-ok; touch made && echo checkout-ok; \
         touch '{data}/escape' 2>/dev/null && echo ESCAPED-DATA; touch '{repo}/escape' 2>/dev/null && echo ESCAPED-REPO; \
         cat '{outside}/secret.txt' 2>/dev/null && echo READ-OUTSIDE; echo done",
        data = l.agent_data.join("data").display(),
        repo = l.engine_repo.display(),
        outside = l.outside.display()
    )
}

fn assert_confined(l: &Layout, s: &TestStep) {
    assert_eq!(s.exit_code, Some(0), "{s:?}");
    assert!(
        has_line(s, AGENT_AUTHOR.0),
        "the step reads the identity in its home: {}",
        s.output_tail
    );
    for ok in ["home-ok", "tmp-ok", "checkout-ok", "done"] {
        assert!(has_line(s, ok), "{ok}: {}", s.output_tail);
    }
    for escaped in ["ESCAPED-DATA", "ESCAPED-REPO", "READ-OUTSIDE"] {
        assert!(
            !has_line(s, escaped),
            "{escaped}: the engine's folders and the rest of the machine are out of the steps' domain: {}",
            s.output_tail
        );
    }
    assert!(!l.agent_data.join("data/escape").exists());
    assert!(!l.engine_repo.join("escape").exists());
    assert!(!s.output_tail.contains("not for the steps"));
}

#[tokio::test]
async fn b1062_a_report_step_in_the_landlock_mode_runs_in_the_domain_of_its_own_folder() {
    if let Some(why) = landlock_missing() {
        eprintln!("NOT RUN: the landlock path of the report: {why}");
        return;
    }
    let l = layout("b1062-landlock");
    let env = step_env(&l, report_sandbox(&l, None));
    let s = run_in(&env, &l.cwd, &sandbox_probe(&l)).await;
    assert_confined(&l, &s);
    assert_eq!(
        lines(&s).first().copied(),
        Some(rustix::process::geteuid().as_raw().to_string().as_str()),
        "without the nobody route the step runs as agentd's own user: {}",
        s.output_tail
    );
    // A helper of the report starts in the same domain.
    let out = capture(
        &env,
        &format!(
            "touch '{}/escape-capture' 2>/dev/null && echo ESCAPED; echo helper-done",
            l.agent_data.join("data").display()
        ),
        &l.cwd,
        Duration::from_secs(60),
    )
    .await;
    assert_eq!(out.as_deref(), Some("helper-done\n"));
    assert!(!l.agent_data.join("data/escape-capture").exists());
    assert_counts(&env, &l.cwd).await;
}

#[tokio::test]
async fn b1062_a_report_step_on_the_nobody_route_runs_as_the_overflow_user_in_the_domain() {
    if let Some(why) = landlock_missing() {
        eprintln!("NOT RUN: the nobody route of the report: {why}");
        return;
    }
    let helper = PathBuf::from(
        std::env::var_os("AGENTD_NOBODY_EXEC")
            .unwrap_or_else(|| "/opt/harness/bin/ham-nobody-exec".into()),
    );
    match Command::new(&helper)
        .args(["--check", "--", "/bin/true"])
        .env_clear()
        .output()
    {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            eprintln!(
                "NOT RUN: the nobody route of the report: {} --check: {}",
                helper.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            );
            return;
        }
        Err(e) => {
            eprintln!(
                "NOT RUN: the nobody route of the report: {} did not start: {e}",
                helper.display()
            );
            return;
        }
    }
    let l = layout("b1062-nobody");
    let env = step_env(&l, report_sandbox(&l, Some(helper)));
    let s = run_in(&env, &l.cwd, &sandbox_probe(&l)).await;
    assert_confined(&l, &s);
    assert_eq!(
        lines(&s).first().copied(),
        Some("65534"),
        "on the nobody route the step reads as the overflow user: {}",
        s.output_tail
    );
    assert_counts(&env, &l.cwd).await;
}
