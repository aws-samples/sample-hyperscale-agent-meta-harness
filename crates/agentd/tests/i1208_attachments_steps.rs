//! The steps of the clean-checkout test report get `HAMH_ATTACHMENTS_DIR` (issue 1208).
//!
//! A run whose user attached a file the tests need (a seed, a fixture) names it in `.ham/test-command` through `HAMH_ATTACHMENTS_DIR`, the
//! folder the engine reads it from. The report passed only the package-source and container-runtime variables of the engine's environment
//! on to its steps, so the setup line read `/seed.txt`, failed, and the tests behind it were not run. Now the folder's variable reaches every
//! step; no `AWS_*` variable of the engine does.
//!
//! The steps run through the module's own `run_steps`, as agentd's own user, with no sandbox.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::report::plan::{Plan, plan};
use agentd::direct::report::progress::Progress;
use agentd::direct::report::run::{RunEnv, passes_to_steps};
use agentd::direct::report::{Settings, run_steps};
use agentd::events::EventRecorder;
use harness_protocol::direct::{TestReportStatus, TestStep, TestStepRole};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const TEST_COMMAND: &str = "setup: cat \"$HAMH_ATTACHMENTS_DIR/seed.txt\"\necho \"1 passed in 0.01s\"\necho \"2 passed in 0.01s\"\necho \"3 passed in 0.01s\"\n";

fn tree(label: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = common::scratch(label).join("tree");
    for (rel, text) in files {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    root
}

/// The folder of the attachments with one file, and an engine environment that names it beside variables of the engine's own identity.
fn engine_env(label: &str) -> BTreeMap<String, String> {
    let dir = common::scratch(label).join("attachments");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("seed.txt"), "seed rows\n").unwrap();
    let mut env = BTreeMap::new();
    env.insert(
        "HAMH_ATTACHMENTS_DIR".to_string(),
        dir.display().to_string(),
    );
    env.insert("AWS_PROFILE".to_string(), format!("engine-{label}"));
    env.insert("AWS_REGION".to_string(), "us-west-2".to_string());
    env.insert(
        "AWS_CONFIG_FILE".to_string(),
        dir.join("config").display().to_string(),
    );
    env
}

async fn steps_of(
    root: &Path,
    engine_env: BTreeMap<String, String>,
) -> (Vec<TestStep>, TestReportStatus) {
    let Plan::Steps(planned) = plan(root) else {
        panic!("no steps")
    };
    let env = RunEnv {
        sandbox: None,
        work: common::scratch("i1208-work"),
        run_as: None,
        path: vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
        engine_env,
        engine_home: None,
        cargo_config: None,
        tmp: None,
    };
    let settings = Settings {
        enabled: true,
        budget: Duration::from_secs(60),
        step: Duration::from_secs(30),
        tail: 4096,
        guess_workspace: true,
        guess_build: None,
    };
    let progress = Progress::new(EventRecorder::new("R1", "direct"));
    let (done, status, _) = run_steps(
        &env,
        &planned,
        root,
        &settings,
        Instant::now(),
        &progress,
        &[],
        &[],
    )
    .await;
    (done, status)
}

#[tokio::test(flavor = "multi_thread")]
async fn i1208_a_setup_line_reads_a_file_of_the_attachments_folder_and_the_tests_behind_it_run() {
    let root = tree("i1208-setup", &[(".ham/test-command", TEST_COMMAND)]);
    let (done, status) = steps_of(&root, engine_env("i1208-setup")).await;
    assert_eq!(done.len(), 4, "{done:?}");
    let setup = &done[0];
    assert_eq!(setup.role, TestStepRole::Setup);
    assert_eq!(setup.exit_code, Some(0), "{setup:?}");
    assert!(setup.output_tail.contains("seed rows"), "{setup:?}");
    for (i, s) in done[1..].iter().enumerate() {
        assert_eq!(s.role, TestStepRole::Test);
        assert!(!s.is_not_run(), "{s:?}");
        assert_eq!(s.exit_code, Some(0), "{s:?}");
        assert!(
            s.output_tail.contains(&format!("{} passed", i as u32 + 1)),
            "{s:?}"
        );
    }
    assert_eq!(status, TestReportStatus::Ran);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1208_no_aws_variable_of_the_engine_reaches_a_step() {
    let root = tree(
        "i1208-aws",
        &[(
            ".ham/test-command",
            "sh -c 'env | cut -d= -f1 | sort; echo \"1 passed in 0.01s\"'\n",
        )],
    );
    let (done, _) = steps_of(&root, engine_env("i1208-aws")).await;
    assert_eq!(done.len(), 1, "{done:?}");
    let names: Vec<&str> = done[0].output_tail.lines().collect();
    assert!(names.contains(&"HAMH_ATTACHMENTS_DIR"), "{names:?}");
    for leaked in ["AWS_PROFILE", "AWS_REGION", "AWS_CONFIG_FILE"] {
        assert!(
            !names.contains(&leaked),
            "{leaked} reached the step: {names:?}"
        );
    }
    // The one `AWS_*` name of a step is the harness's own switch, never a value of the engine.
    assert!(
        names
            .iter()
            .filter(|n| n.starts_with("AWS_"))
            .all(|n| *n == "AWS_EC2_METADATA_DISABLED"),
        "{names:?}"
    );
    assert!(passes_to_steps("HAMH_ATTACHMENTS_DIR"));
    assert!(!passes_to_steps("AWS_PROFILE"));
}

#[test]
fn i1208_the_steps_sandbox_keeps_the_attachments_folder_read_only() {
    use agentd::sandbox::{Policy, Sandbox};
    use std::sync::Arc;
    // The engine's launch grants the context folder (the attachments are below it) as an optional read-only folder, as `direct::mod` does.
    let context = Path::new("/var/lib/agentd/run1/direct/context");
    let cfg = agentd::config::Config::from_vars(|k| match k {
        "AGENTD_LISTEN" => Some("0.0.0.0:8080".to_string()),
        "AGENTD_EXE" => Some("/opt/harness/bin/agentd".to_string()),
        _ => None,
    });
    let policy = Policy::for_config(&cfg, None)
        .with_read_write(Path::new("/var/lib/agentd/run1/direct/data"))
        .with_optional_read_only(context);
    let sandbox = Sandbox {
        launcher: PathBuf::from("/opt/harness/bin/agentd"),
        policy: Arc::new(policy),
        identity_helper: None,
    };
    let steps = sandbox.rebased(&[Path::new("/var/lib/agentd/run1/direct/report-x")]);
    assert!(
        steps.policy.read_only.iter().any(|g| g.path == context),
        "{:?}",
        steps.policy.read_only
    );
    assert!(
        !steps
            .policy
            .read_write
            .iter()
            .any(|g| g.path.starts_with(context)),
        "{:?}",
        steps.policy.read_write
    );
}
