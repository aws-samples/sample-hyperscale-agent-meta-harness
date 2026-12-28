//! The clean-checkout test report plans only the lifecycle log rows of this run (issue 1231).
//!
//! A follow-up run starts from a tree whose `.ham/lifecycle/LOG.md` already holds the rows of the run before it. The report read every `RUN`
//! row of the log and planned the earlier run's commands as if this run had made them, also when this run made no commit at all. A row such as
//! `RUN | pytest same | ...` (the model's shorthand for "the same command as before") was planned and run as `pytest same`. Now:
//!
//! - a row the log held at the run's base commit is not planned; a row this run added is, also when a base row ran the same command;
//! - with no base, every row is read as before;
//! - a pytest row whose bare word names nothing in the tree and is no value of an option (`pytest same`) is no command of the plan, so the plan
//!   goes on to the next source.
//!
//! The tests start no process.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::report::plan::{Plan, PlannedStep, plan, plan_for_run};
use harness_protocol::direct::{TestCommandSource, TestStepRole};
use std::path::{Path, PathBuf};

fn tree(label: &str, files: &[(&str, &str)]) -> PathBuf {
    let root = common::scratch(label).join("tree");
    for (rel, text) in files {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    root
}

fn row(command: &str, exit: i32, passed: u32) -> String {
    format!("RUN | {command} | exit {exit} | pass {passed} fail 0 | {passed} passed\n")
}

fn line_of(s: &PlannedStep) -> String {
    let role = match s.role {
        TestStepRole::Setup => "setup",
        TestStepRole::Test => "test",
    };
    let source = match s.source {
        TestCommandSource::TestCommandFile => "file",
        TestCommandSource::LifecycleLog => "log",
        TestCommandSource::GoalCard => "card",
        TestCommandSource::Detected => "detected",
    };
    format!("{role} {source} {}", s.command)
}

fn lines_of(p: &Plan) -> Vec<String> {
    match p {
        Plan::Steps(s) => s.iter().map(line_of).collect(),
        Plan::NoCommand(why) => panic!("no steps: {why}"),
    }
}

fn run_plan(root: &Path, base_log: Option<&str>) -> Plan {
    plan_for_run(root, None, base_log).0
}

const BASE_LOG: &str = "RUN | npm test | exit 0 | pass 4 fail 0 | 4 passed\nRUN | go test ./... | exit 0 | pass 2 fail 0 | ok\n";

#[test]
fn i1231_rows_the_log_held_at_the_base_are_not_planned() {
    let log = format!("{BASE_LOG}{}", row("pytest -q", 0, 6));
    let root = tree(
        "i1231-base-rows",
        &[
            (".ham/lifecycle/LOG.md", &log),
            ("tests/test_a.py", "def test_a():\n    pass\n"),
        ],
    );
    assert_eq!(
        lines_of(&run_plan(&root, Some(BASE_LOG))),
        ["test log pytest -q"]
    );
}

#[test]
fn i1231_a_run_that_made_no_commit_plans_no_row_of_its_log() {
    // The head is the base: every row of the log is the earlier run's. No other source: the report has no command.
    let root = tree("i1231-no-commit", &[(".ham/lifecycle/LOG.md", BASE_LOG)]);
    if let Plan::Steps(s) = run_plan(&root, Some(BASE_LOG)) {
        panic!(
            "rows of the base were planned: {:?}",
            s.iter().map(line_of).collect::<Vec<_>>()
        );
    }
}

#[test]
fn i1231_a_row_this_run_added_is_planned_also_when_a_base_row_ran_the_same_command() {
    let log = format!("{BASE_LOG}{}", row("npm test", 1, 3));
    let root = tree("i1231-same-command", &[(".ham/lifecycle/LOG.md", &log)]);
    let p = run_plan(&root, Some(BASE_LOG));
    assert_eq!(lines_of(&p), ["test log npm test"]);
    let Plan::Steps(s) = p else { unreachable!() };
    // The row beside the step is this run's, not the base's.
    assert_eq!(s[0].logged.unwrap().exit_code, Some(1));
}

#[test]
fn i1231_a_base_with_no_log_leaves_every_row_planned() {
    let root = tree("i1231-empty-base", &[(".ham/lifecycle/LOG.md", BASE_LOG)]);
    assert_eq!(
        lines_of(&run_plan(&root, Some(""))),
        ["test log npm test", "test log go test ./..."]
    );
}

#[test]
fn i1231_with_no_base_every_row_is_read_as_before() {
    let root = tree("i1231-no-base", &[(".ham/lifecycle/LOG.md", BASE_LOG)]);
    assert_eq!(lines_of(&run_plan(&root, None)), lines_of(&plan(&root)));
    assert_eq!(
        lines_of(&run_plan(&root, None)),
        ["test log npm test", "test log go test ./..."]
    );
}

#[test]
fn i1231_pytest_same_in_a_tree_without_same_and_no_other_source_gives_no_command() {
    let root = tree(
        "i1231-pytest-same",
        &[(".ham/lifecycle/LOG.md", &row("pytest same", 0, 6))],
    );
    for (base, p) in [
        ("a base", run_plan(&root, Some(""))),
        ("no base", plan(&root)),
    ] {
        if let Plan::Steps(s) = p {
            panic!(
                "`pytest same` was planned with {base}: {:?}",
                s.iter().map(line_of).collect::<Vec<_>>()
            );
        }
    }
}

#[test]
fn i1231_pytest_same_beside_test_files_goes_on_to_the_next_source() {
    let root = tree(
        "i1231-pytest-same-files",
        &[
            (".ham/lifecycle/LOG.md", &row("pytest same", 0, 6)),
            ("test_calc.py", "def test_add():\n    assert 1 + 1 == 2\n"),
        ],
    );
    let got = lines_of(&run_plan(&root, Some("")));
    assert!(
        !got.iter().any(|l| l.contains("same")),
        "`pytest same` was planned: {got:?}"
    );
    assert!(
        got.iter().any(|l| l.starts_with("test detected ")),
        "the plan did not go on to the detection: {got:?}"
    );
}

#[test]
fn i1231_a_bare_word_that_names_a_place_of_the_tree_or_follows_an_option_stays() {
    let log = [row("pytest tests", 0, 6), row("pytest -q -p xdist", 0, 6)].concat();
    let root = tree(
        "i1231-words-stay",
        &[
            (".ham/lifecycle/LOG.md", &log),
            ("tests/test_a.py", "def test_a():\n    pass\n"),
        ],
    );
    assert_eq!(
        lines_of(&run_plan(&root, Some(""))),
        ["test log pytest tests", "test log pytest -q -p xdist"]
    );
}

// ---- the clean checkout of a bundle, as the report makes it --------------------------------------------------------------------------

/// A repository whose base commit holds [`BASE_LOG`] and whose head adds `added` to the log (no commit when `added` is empty), the bundle of
/// its head and the clean checkout of that bundle. Returns the checkout and the base commit.
async fn checked_out(label: &str, added: &str) -> (PathBuf, String) {
    let d = common::scratch(label);
    let repo = d.join("repo");
    std::fs::create_dir_all(repo.join(".ham/lifecycle")).unwrap();
    common::git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join(".ham/lifecycle/LOG.md"), BASE_LOG).unwrap();
    common::git(&repo, &["add", "-A"]);
    common::git(&repo, &["commit", "-q", "-m", "base"]);
    let base = common::git(&repo, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    if !added.is_empty() {
        std::fs::write(
            repo.join(".ham/lifecycle/LOG.md"),
            format!("{BASE_LOG}{added}"),
        )
        .unwrap();
        std::fs::write(repo.join("test_a.py"), "def test_a():\n    pass\n").unwrap();
        common::git(&repo, &["add", "-A"]);
        common::git(&repo, &["commit", "-q", "-m", "head"]);
    }
    let head = common::git(&repo, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    let bundle = d.join("bundle");
    common::git(
        &repo,
        &["bundle", "create", "-q", bundle.to_str().unwrap(), "--all"],
    );
    let checkout = d.join("checkout");
    agentd::direct::report::run::checkout(&bundle, &head, &checkout)
        .await
        .unwrap();
    (checkout, base)
}

#[tokio::test(flavor = "multi_thread")]
async fn i1231_the_clean_checkout_reads_the_log_of_the_base_commit() {
    let (checkout, base) = checked_out("i1231-checkout", &row("pytest -q", 0, 6)).await;
    let held = agentd::direct::report::run::base_log(&checkout, Some(&base)).await;
    assert_eq!(held.as_deref(), Some(BASE_LOG));
    assert_eq!(
        lines_of(&plan_for_run(&checkout, None, held.as_deref()).0),
        ["test log pytest -q"]
    );
    // No base: nothing is read and every row is planned.
    assert_eq!(
        agentd::direct::report::run::base_log(&checkout, None).await,
        None
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1231_a_run_that_made_no_commit_has_no_row_of_its_own_in_the_clean_checkout() {
    let (checkout, base) = checked_out("i1231-checkout-same", "").await;
    let held = agentd::direct::report::run::base_log(&checkout, Some(&base)).await;
    if let Plan::Steps(s) = plan_for_run(&checkout, None, held.as_deref()).0 {
        panic!(
            "rows of the base were planned: {:?}",
            s.iter().map(line_of).collect::<Vec<_>>()
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1231_a_base_the_checkout_lacks_reads_every_row() {
    let (checkout, _) = checked_out("i1231-checkout-nolog", &row("pytest -q", 0, 6)).await;
    // The root commit of another history: a commit the checkout has not got is no base it can read.
    assert_eq!(
        agentd::direct::report::run::base_log(&checkout, Some(&"0".repeat(40))).await,
        None
    );
}

/// A follow-up: the seed holds [`BASE_LOG`], the harness's commit takes the earlier records out, and this run writes a log whose row is the
/// same line as a row of the seed. Returns the checkout, the seed and the commit that took the records out.
async fn follow_up_checkout(label: &str) -> (PathBuf, String, String) {
    let d = common::scratch(label);
    let repo = d.join("repo");
    std::fs::create_dir_all(repo.join(".ham/lifecycle")).unwrap();
    common::git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join(".ham/lifecycle/LOG.md"), BASE_LOG).unwrap();
    common::git(&repo, &["add", "-A"]);
    common::git(&repo, &["commit", "-q", "-m", "seed"]);
    let seed = common::git(&repo, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    common::git(&repo, &["rm", "-q", ".ham/lifecycle/LOG.md"]);
    common::git(
        &repo,
        &["commit", "-q", "-m", "take the earlier records out"],
    );
    let records = common::git(&repo, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    std::fs::create_dir_all(repo.join(".ham/lifecycle")).unwrap();
    std::fs::write(
        repo.join(".ham/lifecycle/LOG.md"),
        "RUN | npm test | exit 0 | pass 4 fail 0 | 4 passed\n",
    )
    .unwrap();
    common::git(&repo, &["add", "-A"]);
    common::git(&repo, &["commit", "-q", "-m", "head"]);
    let head = common::git(&repo, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    let bundle = d.join("bundle");
    common::git(
        &repo,
        &["bundle", "create", "-q", bundle.to_str().unwrap(), "--all"],
    );
    let checkout = d.join("checkout");
    agentd::direct::report::run::checkout(&bundle, &head, &checkout)
        .await
        .unwrap();
    (checkout, seed, records)
}

#[tokio::test(flavor = "multi_thread")]
async fn i1231_a_follow_up_reads_the_log_from_the_commit_that_took_the_earlier_records_out() {
    let (checkout, seed, records) = follow_up_checkout("i1231-follow-up").await;
    let at = agentd::direct::report::run::log_base(&checkout, Some(&seed), Some(&records)).await;
    assert_eq!(at.as_deref(), Some(records.as_str()));
    let held = agentd::direct::report::run::base_log(&checkout, at.as_deref()).await;
    // The row this run wrote is the same line as a row of the seed, and it is this run's.
    assert_eq!(
        lines_of(&plan_for_run(&checkout, None, held.as_deref()).0),
        ["test log npm test"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1231_a_records_commit_the_head_does_not_hold_leaves_the_run_base() {
    let (checkout, seed, _) = follow_up_checkout("i1231-follow-up-other").await;
    // A commit the checkout's head does not descend from (here: not in the history at all) is no start of this run's log.
    let other = "1".repeat(40);
    assert_eq!(
        agentd::direct::report::run::log_base(&checkout, Some(&seed), Some(&other))
            .await
            .as_deref(),
        Some(seed.as_str())
    );
    // A commit the checkout has that is no ancestor of its head (a commit on the seed beside the run's work) leaves the run base too.
    let side = side_commit(&checkout);
    assert_eq!(
        agentd::direct::report::run::log_base(&checkout, Some(&seed), Some(&side))
            .await
            .as_deref(),
        Some(seed.as_str())
    );
    assert_eq!(
        agentd::direct::report::run::log_base(&checkout, Some(&seed), None)
            .await
            .as_deref(),
        Some(seed.as_str())
    );
    assert_eq!(
        agentd::direct::report::run::log_base(&checkout, None, None).await,
        None
    );
}

/// `HEAD` names a commit the checkout has, so git would take it: only a full id is read as a base, a records commit or a head.
#[tokio::test(flavor = "multi_thread")]
async fn a_name_git_would_resolve_is_no_commit_id() {
    use agentd::direct::report::run::{base_log, checkout, checkout_commit, log_base};
    use agentd::direct::review::{GitRepo, ReviewRepo};
    let (tree, base) = checked_out("i1231-names", &row("pytest -q", 0, 6)).await;
    assert_eq!(base_log(&tree, Some("HEAD")).await, None);
    let at = log_base(&tree, Some(&base), Some("HEAD")).await;
    assert_eq!(at.as_deref(), Some(base.as_str()));
    assert!(GitRepo::new(&tree, &base).base_top_level().await.is_some());
    assert_eq!(GitRepo::new(&tree, "HEAD").base_top_level().await, None);
    let dest = tree.with_file_name("other");
    let bundle = tree.with_file_name("repo.bundle");
    let head = checkout(&bundle, "HEAD", &dest).await.unwrap_err();
    assert_eq!(head, "the delivered head is not a commit id");
    let head = checkout_commit(&tree, "HEAD", &dest).await.unwrap_err();
    assert_eq!(head, "the base is not a commit id");
}

// ---- the whole run: the report module in the agent, the fake engine --------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn i1231_a_run_whose_base_log_holds_every_row_reports_no_command() {
    use crate::direct_support::{Direct, Opts, RUN};
    use agentd::direct::hooks::{DirectHook, Hooks};
    use agentd::direct::report::{ReportHook, Settings};
    use harness_protocol::direct::{TestReport, TestReportStatus, s3 as keys};
    use std::sync::Arc;
    // The repository's base holds an earlier run's log; the fake engine writes a note and no row; no other source names a command.
    let d = Direct::start(Opts {
        scenario: "report_none",
        timeout_s: 3600,
        repo_moved: vec![("tests/test_calc.py", "tests/calc_check.py")],
        repo_files: vec![(".ham/lifecycle/LOG.md", BASE_LOG)],
        ..Opts::default()
    })
    .await;
    let settings = Settings {
        enabled: true,
        budget: std::time::Duration::from_secs(60),
        step: std::time::Duration::from_secs(30),
        tail: harness_protocol::direct::DEFAULT_REPORT_TAIL_BYTES,
        guess_workspace: true,
        guess_build: None,
    };
    let hooks = Hooks::new(vec![
        Arc::new(ReportHook::new(settings)) as Arc<dyn DirectHook>
    ]);
    let deps = agentd::direct::Deps {
        hooks: Some(hooks),
        ..agentd::direct::Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    let r: TestReport =
        serde_json::from_slice(&d.aws.get(&keys::test_report_key(RUN)).unwrap()).unwrap();
    assert_eq!(r.status, TestReportStatus::NoCommand, "{r:?}");
    assert!(r.steps.is_empty(), "{r:?}");
}

#[test]
fn i1231_a_shorthand_word_that_is_an_option_value_or_names_a_path_stays() {
    let log = [row("pytest -k same", 0, 6), row("pytest -q same", 0, 6)].concat();
    let root = tree(
        "i1231-shorthand-stays",
        &[
            (".ham/lifecycle/LOG.md", &log),
            ("same/test_a.py", "def test_a():\n    pass\n"),
        ],
    );
    assert_eq!(
        lines_of(&run_plan(&root, Some(""))),
        ["test log pytest -q same"],
        "`-k same` is a filter (a part of the suite) and `same` a folder of the tree"
    );
    let root = tree(
        "i1231-shorthand-value",
        &[(".ham/lifecycle/LOG.md", &row("pytest -p same", 0, 6))],
    );
    assert_eq!(
        lines_of(&run_plan(&root, Some(""))),
        ["test log pytest -p same"]
    );
}

#[test]
fn i1231_a_line_the_base_held_once_is_left_out_once() {
    let line = row("npm test", 0, 4);
    let root = tree(
        "i1231-twice",
        &[(".ham/lifecycle/LOG.md", &format!("{line}{line}"))],
    );
    let p = run_plan(&root, Some(&line));
    assert_eq!(lines_of(&p), ["test log npm test"]);
    let root = tree("i1231-once", &[(".ham/lifecycle/LOG.md", &line)]);
    assert!(matches!(run_plan(&root, Some(&line)), Plan::NoCommand(_)));
}

#[test]
fn i1231_a_shorthand_word_of_another_runner_is_its_filter_and_stays() {
    let root = tree(
        "i1231-cargo-same",
        &[(".ham/lifecycle/LOG.md", &row("cargo test same", 0, 6))],
    );
    assert_eq!(
        lines_of(&run_plan(&root, Some(""))),
        ["test log cargo test same"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1231_a_base_that_holds_no_log_reads_as_an_empty_text() {
    // The commit that took the records out holds no LOG.md: every row of the head's log is this run's.
    let (checkout, _, records) = follow_up_checkout("i1231-follow-up-nolog").await;
    assert_eq!(
        agentd::direct::report::run::base_log(&checkout, Some(&records))
            .await
            .as_deref(),
        Some("")
    );
}

#[test]
fn i1231_a_script_only_the_base_rows_ran_is_not_planned() {
    let base = row("bash scripts/test-unit.sh", 0, 3);
    let root = tree(
        "i1231-script",
        &[
            (".ham/lifecycle/LOG.md", &base),
            ("scripts/test-unit.sh", "#!/bin/sh\necho '3 passed'\n"),
        ],
    );
    assert_eq!(
        lines_of(&run_plan(&root, None)),
        ["test log bash scripts/test-unit.sh"]
    );
    if let Plan::Steps(s) = run_plan(&root, Some(&base)) {
        panic!(
            "the base's script was planned: {:?}",
            s.iter().map(line_of).collect::<Vec<_>>()
        );
    }
}

/// A commit on the first commit of `checkout`, beside the head: in the checkout's objects, no ancestor of its head.
fn side_commit(checkout: &Path) -> String {
    let root = common::git(checkout, &["rev-list", "--max-parents=0", "HEAD"])
        .trim()
        .to_string();
    let tree = common::git(checkout, &["rev-parse", &format!("{root}^{{tree}}")])
        .trim()
        .to_string();
    common::git(
        checkout,
        &["commit-tree", &tree, "-p", &root, "-m", "beside"],
    )
    .trim()
    .to_string()
}
