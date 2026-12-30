//! Issues 1525 and 1543: what a command of the clean-checkout test report prints gives no count, because a test can print the whole output of
//! another run. A count comes only from a file that the tool of the step wrote (`i1543_result_files.rs`).
//!
//! The outputs in `i1525_outputs/` are what the tools printed (pytest 9.1.1, Python 3.12, Node 24, jest 30, vitest 5, Go 1.27, gotestsum 1.13,
//! cargo 1.98, nextest 0.9.146, Maven 3.9.16 with Surefire 3.5.4), without the frames of stack traces. `o_*` are runs with a failed test, `q_*`
//! runs whose options leave the summary out, `i_*` runs that pass, `n_*` runs with a test that prints another run. A stand-in for each tool prints
//! them and writes no file.
#![allow(clippy::unwrap_used)]

use crate::common;

use agentd::direct::report::plan::PlannedStep;
use agentd::direct::report::run::{RunEnv, run_step};
use harness_protocol::direct::{TestCommandSource, TestStep, TestStepRole};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

macro_rules! output {
    ($name:literal) => {
        include_str!(concat!("i1525_outputs/", $name, ".txt"))
    };
}

/// The commands of the tools, each with the output of a run of it.
const OUTER: [(&str, &str); 23] = [
    ("pytest -q", output!("o_pytest_q")),
    ("pytest", output!("o_pytest")),
    ("python3 -m unittest", output!("o_unittest")),
    ("node --test", output!("o_node")),
    ("node --test", output!("o_node_tap")),
    ("npx jest", output!("o_jest")),
    ("npx vitest run", output!("o_vitest")),
    ("go test -v .", output!("o_go")),
    ("gotestsum ./...", output!("o_gotestsum")),
    ("cargo test", output!("o_cargo")),
    ("cargo nextest run", output!("o_nextest")),
    ("cargo nextest run", output!("o_nextest_nc")),
    ("mvn test", output!("o_maven")),
    ("mvn test", output!("o_maven_mm")),
    ("pytest -qq -s", output!("q_pytest_qq_s")),
    ("pytest -qq -rP", output!("q_pytest_qq_rp")),
    ("pytest -qq -rN", output!("q_pytest_qq_rn")),
    ("pytest -q", output!("q_pytest_q_text")),
    ("python3 -m unittest", output!("q_unittest")),
    ("node --test --test-reporter=dot", output!("q_node_dot")),
    ("go test .", output!("q_go")),
    ("mvn -q test", output!("q_maven_q")),
    ("mvn test", output!("q_maven_ps")),
];

/// The runs a test prints: every run above, and these that pass.
const PASSED: [&str; 12] = [
    output!("i_pytest_q"),
    output!("i_pytest"),
    output!("i_unittest"),
    output!("i_node"),
    output!("i_node_tap"),
    output!("i_jest"),
    output!("i_vitest"),
    output!("i_go"),
    output!("i_gotestsum"),
    output!("i_cargo"),
    output!("i_nextest"),
    output!("i_maven"),
];

/// The step of `command` in a folder of its own, where each tool and `scripts/test-all.sh` print `output`.
async fn step_of(root: &Path, at: usize, command: &str, output: &str) -> TestStep {
    let cwd = root.join(format!("w{at}"));
    std::fs::create_dir_all(cwd.join("scripts")).unwrap();
    std::fs::write(cwd.join("output.txt"), output).unwrap();
    std::fs::write(cwd.join("scripts/test-all.sh"), "cat output.txt\n").unwrap();
    let env = RunEnv {
        sandbox: None,
        work: root.join("work"),
        run_as: None,
        path: vec![root.join("bin"), "/usr/bin".into(), "/bin".into()],
        engine_env: BTreeMap::new(),
        engine_home: None,
        cargo_config: None,
        tmp: None,
    };
    let step = PlannedStep {
        role: TestStepRole::Test,
        source: TestCommandSource::TestCommandFile,
        command: command.into(),
        logged: None,
        install: None,
        fallback: None,
    };
    run_step(&env, &step, &cwd, Duration::from_secs(60), 1 << 20).await
}

/// Runs each `(command, output)` by the command of its tool and by a script, and asserts that no step has counts and that each printed its output.
async fn assert_no_counts(label: &str, runs: Vec<(&'static str, String)>) {
    let root = common::scratch(label);
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for tool in [
        "pytest",
        "python3",
        "node",
        "npx",
        "go",
        "gotestsum",
        "cargo",
        "mvn",
    ] {
        std::fs::write(bin.join(tool), "#!/bin/sh\ncat output.txt\n").unwrap();
        let run = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(bin.join(tool), run).unwrap();
    }
    // The first step makes the folders the others share.
    step_of(&root, usize::MAX, "true", "").await;
    let all = runs.into_iter().flat_map(|(command, output)| {
        [command, "sh scripts/test-all.sh"].map(|c| (c, output.clone()))
    });
    let mut waiting: Vec<_> = all.enumerate().collect();
    let mut wrong = Vec::new();
    while !waiting.is_empty() {
        let some = waiting.split_off(waiting.len().saturating_sub(16));
        let tasks = some.into_iter().map(|(at, (command, output))| {
            let root = root.clone();
            tokio::spawn(async move {
                let step = step_of(&root, at, command, &output).await;
                assert_eq!(step.exit_code, Some(0), "{step:?}");
                let printed = step.output_tail.lines().count();
                assert!(printed >= output.lines().count(), "{step:?}");
                (step.counts.is_some() || step.counts_from.is_some())
                    .then(|| format!("{command}: {:?} for\n{output}", step.counts))
            })
        });
        for task in tasks.collect::<Vec<_>>() {
            wrong.extend(task.await.unwrap());
        }
    }
    let first = wrong.iter().min_by_key(|w| w.len());
    assert!(
        wrong.is_empty(),
        "{} counts of a text, one is {}",
        wrong.len(),
        first.unwrap()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1525_a_run_inside_a_run_at_every_line_gives_no_counts() {
    let mut runs = Vec::new();
    for (command, outer) in OUTER {
        for inner in OUTER.map(|(_, o)| o).iter().chain(&PASSED) {
            let lines = outer.lines().map(|l| format!("{l}\n{inner}\n"));
            runs.push((command, lines.collect()));
        }
    }
    assert_no_counts("i1525-nested", runs).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn i1525_a_run_alone_gives_no_counts_by_its_text() {
    let runs = OUTER.map(|(command, output)| (command, output.to_string()));
    assert_no_counts("i1525-alone", runs.to_vec()).await;
}

/// `go test` without `-v` prints nothing of its passed tests: the `--- PASS` lines are those of its own binary, which a test ran with `-test.v`.
#[tokio::test(flavor = "multi_thread")]
async fn i1525_go_test_whose_test_runs_its_own_binary_verbose_has_no_counts() {
    let run = ("go test", output!("n_go").to_string());
    assert_no_counts("i1525-go", vec![run]).await;
}

/// `mvn -q test` that passes prints nothing of its own: the whole log is what a test printed.
#[tokio::test(flavor = "multi_thread")]
async fn i1525_quiet_maven_whose_test_prints_a_maven_log_has_no_counts() {
    let run = ("mvn -q test", output!("n_maven_q").to_string());
    assert_no_counts("i1525-maven", vec![run]).await;
}

/// `pytest -qq` prints no summary line: the one there is stands in the captured output of the failed test.
#[tokio::test(flavor = "multi_thread")]
async fn i1525_pytest_qq_whose_failed_test_prints_a_summary_has_no_counts() {
    let run = ("pytest -qq", output!("n_pytest_qq").to_string());
    assert_no_counts("i1525-pytest", vec![run]).await;
}
