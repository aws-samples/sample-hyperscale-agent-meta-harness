//! Issue 1401: the summary of the clean-checkout test report added the pytest counts but took from the unittest steps only the largest.
//!
//! A test command file of one pytest line and four `python3 -m unittest discover -s <dir>` lines on four different folders gave
//! `summary.counts` 109 passed where the steps add up to 256. A unittest group whose steps each discover a folder that no other step's
//! folder equals or holds ran different tests in each step: its counts are added, as a pytest group's whose steps name different files.
//! Any other unittest group, and any group with a step whose command the reading cannot read, keeps the largest of each count.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    TestCommandSource, TestCounts, TestReport, TestReportStatus, TestReportSummary, TestStep,
    TestStepRole, unittest_dir,
};

const RUN: &str = "01K6A0000000000000000014Q1";
const HEAD: &str = "89abcdef0123456789abcdef0123456789abcdef";

fn counts(passed: u32, failed: u32, skipped: u32) -> TestCounts {
    TestCounts {
        passed,
        failed,
        skipped,
    }
}

/// A test step that exited 0, with these counts read by the named runner, or with no counts.
fn step(command: &str, counted: Option<(&str, TestCounts)>) -> TestStep {
    TestStep {
        role: TestStepRole::Test,
        source: TestCommandSource::TestCommandFile,
        command: command.to_string(),
        exit_code: Some(0),
        timed_out: false,
        duration_ms: 1_000,
        limit_s: None,
        counts: counted.map(|(_, c)| c),
        counts_from: counted.map(|(r, _)| r.to_string()),
        output_tail: "OK\n".to_string(),
        output_truncated: false,
        logged: None,
    }
}

fn unit(command: &str, c: TestCounts) -> TestStep {
    step(command, Some(("unittest", c)))
}

fn summary(steps: Vec<TestStep>) -> TestReportSummary {
    let mut r = TestReport::without_steps(RUN, HEAD, TestReportStatus::Ran, None);
    r.steps = steps;
    r.validate(RUN, HEAD).unwrap();
    r.summary()
}

fn discover(dir: &str) -> String {
    format!("python3 -m unittest discover -s {dir}")
}

const R06_UNIT: &str = "PYTHONDONTWRITEBYTECODE=1 python3 -B -m unittest discover -s";

/// The issue's R06 run: five commands, all exit 0, 8 + 21 + 79 + 47 + 101 passed. The commands keep the issue's form; the folder names
/// stand in for the ones of the issue's repository.
#[test]
fn i1401_the_r06_steps_add_up_to_256() {
    let s = summary(vec![
        step(
            "python3 -B -m pytest -q -p no:cacheprovider skills/onboard/tests/test_accept_r06.py",
            Some(("pytest", counts(8, 0, 0))),
        ),
        unit(
            &format!("{R06_UNIT} skills/onboard/tests"),
            counts(21, 0, 0),
        ),
        unit(&format!("{R06_UNIT} skills/review/tests"), counts(79, 0, 0)),
        unit(&format!("{R06_UNIT} skills/search/tests"), counts(47, 0, 0)),
        unit(
            &format!("{R06_UNIT} skills/publish/scripts/tests"),
            counts(101, 0, 0),
        ),
    ]);
    assert_eq!(s.counts, Some(counts(256, 0, 0)));
    assert_eq!(
        s.claim().as_deref(),
        Some("repository tests pass in a clean checkout: 256 of 256")
    );
}

/// The issue's R07 run: pytest 9 passed and four unittest discoveries with skipped tests, 406 passed and 83 skipped in all.
#[test]
fn i1401_the_r07_steps_add_up_to_406_passed_and_83_skipped() {
    let s = summary(vec![
        step(
            "python3 -B -m pytest -q -p no:cacheprovider tools/accept/tests/test_accept_r07.py",
            Some(("pytest", counts(9, 0, 0))),
        ),
        unit(&format!("{R06_UNIT} tools/alpha/tests"), counts(271, 0, 77)),
        unit(&format!("{R06_UNIT} tools/beta/tests"), counts(29, 0, 6)),
        unit(&format!("{R06_UNIT} tools/gamma/tests"), counts(40, 0, 0)),
        unit(
            &format!("{R06_UNIT} tools/delta/scripts/tests"),
            counts(57, 0, 0),
        ),
    ]);
    assert_eq!(s.counts, Some(counts(406, 0, 83)));
    assert_eq!(
        s.claim().as_deref(),
        Some("repository tests pass in a clean checkout: 406 of 406")
    );
}

/// Two discoveries of one folder, written two ways or with two patterns, may run the same tests: the largest of each count stays.
/// Beside them, the same two steps on two folders are added.
#[test]
fn i1401_two_discoveries_of_the_same_folder_keep_the_largest() {
    let apart = summary(vec![
        unit(&discover("tests"), counts(10, 0, 0)),
        unit(&discover("other"), counts(12, 0, 1)),
    ]);
    assert_eq!(apart.counts, Some(counts(22, 0, 1)));
    let same = summary(vec![
        unit(&discover("tests"), counts(10, 0, 0)),
        unit(&discover("./tests/"), counts(12, 0, 1)),
    ]);
    assert_eq!(same.counts, Some(counts(12, 0, 1)));
    let patterns = summary(vec![
        unit(
            "python3 -m unittest discover -s tests -p test_a*.py",
            counts(10, 0, 0),
        ),
        unit(
            "python3 -m unittest discover -s tests -p test_b*.py",
            counts(12, 0, 1),
        ),
    ]);
    assert_eq!(patterns.counts, Some(counts(12, 0, 1)));
}

/// A folder and a folder inside it: the outer discovery runs the inner one's tests too, in either order. A folder whose name only
/// starts with another's (`tests-unit` beside `tests`) is no folder inside it.
#[test]
fn i1401_a_folder_and_a_folder_inside_it_keep_the_largest() {
    let apart = summary(vec![
        unit(&discover("tests"), counts(20, 0, 0)),
        unit(&discover("tests-unit"), counts(5, 0, 0)),
    ]);
    assert_eq!(apart.counts, Some(counts(25, 0, 0)));
    let inside = summary(vec![
        unit(&discover("tests"), counts(20, 0, 0)),
        unit(&discover("tests/unit"), counts(5, 0, 1)),
    ]);
    assert_eq!(inside.counts, Some(counts(20, 0, 1)));
    let inside_first = summary(vec![
        unit(&discover("tests/unit"), counts(5, 0, 1)),
        unit(&discover("tests"), counts(20, 0, 0)),
    ]);
    assert_eq!(inside_first.counts, Some(counts(20, 0, 1)));
    let deep = summary(vec![
        unit(&discover("a"), counts(3, 0, 0)),
        unit(&discover("b"), counts(4, 0, 0)),
        unit(&discover("a/deep/er"), counts(2, 0, 0)),
    ]);
    assert_eq!(deep.counts, Some(counts(4, 0, 0)));
}

/// One step of the group whose command the reading cannot read makes the whole group keep the largest of each count.
#[test]
fn i1401_an_unreadable_step_keeps_the_largest_for_the_group() {
    let readable = summary(vec![
        unit(&discover("pkg/a/tests"), counts(10, 0, 0)),
        unit(&discover("pkg/b/tests"), counts(7, 0, 2)),
        unit(&discover("pkg/c/tests"), counts(3, 0, 0)),
    ]);
    assert_eq!(readable.counts, Some(counts(20, 0, 2)));
    for unreadable in [
        "python3 -m unittest discover -s pkg/c/tests -t .",
        "python3 -m unittest discover pkg/c/tests",
        "cd pkg/c && python3 -m unittest discover -s tests",
        "python3 -m unittest discover -s .",
        "python3 -m unittest discover -s=pkg/c/tests",
        "python3 -m unittest -v test_module",
    ] {
        let s = summary(vec![
            unit(&discover("pkg/a/tests"), counts(10, 0, 0)),
            unit(&discover("pkg/b/tests"), counts(7, 0, 2)),
            unit(unreadable, counts(3, 0, 0)),
        ]);
        assert_eq!(s.counts, Some(counts(10, 0, 2)), "{unreadable}");
    }
}

/// `partialCounts` combines the counted steps by the same rule: two discoveries apart and one command without counts.
#[test]
fn i1401_partial_counts_add_discoveries_apart() {
    let s = summary(vec![
        unit(&discover("svc/one/tests"), counts(30, 0, 1)),
        unit(&discover("svc/two/tests"), counts(12, 0, 0)),
        step("python3 svc/run_checks.py", None),
    ]);
    assert_eq!(s.counts, None);
    let partial = s.partial_counts.unwrap();
    assert_eq!(partial.counted, 2);
    assert_eq!(partial.counts, counts(42, 0, 1));
    assert_eq!(partial.uncounted_command, "python3 svc/run_checks.py");
}

/// The reader alone: the folder each command discovers, written by its parts, or `None`.
#[test]
fn i1401_the_reader_gives_the_folder_or_none() {
    let table: &[(&str, Option<&str>)] = &[
        ("python3 -m unittest discover -s tests", Some("tests")),
        (
            "PYTHONDONTWRITEBYTECODE=1 python3 -B -m unittest discover -s skills/search/tests",
            Some("skills/search/tests"),
        ),
        (
            "A=1 B_2=x python -m unittest discover -s ./a//b/",
            Some("a/b"),
        ),
        (
            "python3.12 -m unittest discover --start-directory src/tests",
            Some("src/tests"),
        ),
        (
            "python3 -m unittest discover --start-directory=src/tests -p 'test_*.py'",
            Some("src/tests"),
        ),
        (
            "python3 -m unittest discover -s t --pattern test_x.py",
            Some("t"),
        ),
        (
            "python3 -m unittest discover -s t --pattern=test_x.py -v",
            Some("t"),
        ),
        (
            ".ham-venv/bin/python -m unittest discover -s tests -b -c -f --locals -q",
            Some("tests"),
        ),
        (
            "python3 -m unittest discover --verbose --quiet --buffer --catch --failfast -s tests",
            Some("tests"),
        ),
        (
            "python3 -I -u -E -O -S -q -B -m unittest discover -s t",
            Some("t"),
        ),
        ("/usr/bin/python3 -m unittest discover -s t", Some("t")),
        // A word the reading does not know, or a form that may name the same tests another way.
        ("python3 -m unittest discover -s tests -t .", None),
        (
            "python3 -m unittest discover -s tests --top-level-directory .",
            None,
        ),
        (
            "python3 -m unittest discover -s tests --top-level-directory=.",
            None,
        ),
        ("python3 -m unittest discover tests", None),
        ("python3 -m unittest discover -s a b", None),
        ("python3 -m unittest discover -s a test_*.py", None),
        ("cd x && python3 -m unittest discover -s tests", None),
        ("cd x; python3 -m unittest discover -s tests", None),
        ("python3 -m unittest discover -s tests | tee log", None),
        ("python3 -m unittest discover -s $DIR", None),
        ("python3 -m unittest discover -s tests > log", None),
        ("python3 -m unittest discover -s .", None),
        ("python3 -m unittest discover -s ./", None),
        ("python3 -m unittest discover -s=tests", None),
        ("python3 -m unittest discover", None),
        ("python3 -m unittest discover -v", None),
        ("python3 -m unittest discover -s", None),
        ("python3 -m unittest discover -s tests -p", None),
        ("python3 -m unittest discover -s /abs/tests", None),
        ("python3 -m unittest discover -s ~/tests", None),
        ("python3 -m unittest discover -s ../tests", None),
        ("python3 -m unittest discover -s 'tests'", None),
        ("python3 -m unittest discover -s tes*", None),
        ("python3 -m unittest discover -s a -s b", None),
        (
            "python3 -m unittest discover -s a --start-directory=b",
            None,
        ),
        ("python3 -m unittest discover -s tests -k slow", None),
        ("python3 -m unittest discover -s tests --durations 3", None),
        ("python3 -m unittest discover -s tests --start=x", None),
        ("python3 -m unittest -v discover -s tests", None),
        ("python3 -m unittest test_module", None),
        ("python3 -m unittest", None),
        ("python3 -X dev -m unittest discover -s tests", None),
        ("python3 -m pytest -q tests", None),
        ("env python3 -m unittest discover -s tests", None),
        ("=1 python3 -m unittest discover -s tests", None),
        ("1A=x python3 -m unittest discover -s tests", None),
        ("python3x -m unittest discover -s tests", None),
        ("python3. -m unittest discover -s tests", None),
        ("", None),
    ];
    for (command, folder) in table {
        assert_eq!(unittest_dir(command).as_deref(), *folder, "{command}");
    }
}

/// A start word with no `/` and a dot may name a module: unittest imports `pkg.tests` when no folder of that name exists, and finds the
/// tests of `pkg/tests`, so the two steps ran the same tests and keep the largest.
#[test]
fn i1401_a_dotted_start_may_name_a_module_and_keeps_the_largest() {
    let s = summary(vec![
        unit(&discover("pkg/tests"), counts(9, 0, 0)),
        unit(&discover("pkg.tests"), counts(9, 0, 0)),
        unit(&discover("other"), counts(4, 0, 0)),
    ]);
    assert_eq!(s.counts, Some(counts(9, 0, 0)));
    assert_eq!(unittest_dir(&discover("pkg.tests")), None);
    assert_eq!(unittest_dir(&discover("./pkg.tests")), None);
    assert_eq!(unittest_dir(&discover(".hidden")), None);
    assert_eq!(
        unittest_dir(&discover("tools/v1.2/tests")).as_deref(),
        Some("tools/v1.2/tests")
    );
}

/// A word the shell expands into other words can move the start folder or add one: braces in the folder, and a pattern with `*`, `?`,
/// `[` or `{` outside quotes. A pattern in one pair of quotes is one word the shell does not expand.
#[test]
fn i1401_words_the_shell_expands_are_not_read() {
    for command in [
        "python3 -m unittest discover -s {a,b}",
        "python3 -m unittest discover -s a{1,2}/tests",
        "python3 -m unittest discover -s a -p test*",
        "python3 -m unittest discover -s a -p test_?.py",
        "python3 -m unittest discover -s a -p [t]est.py",
        "python3 -m unittest discover -s a --pattern {x,y}.py",
        "python3 -m unittest discover -s a --pattern=test*",
        "python3 -m unittest discover --start-directory=src/tests -p test_*.py",
        "python3 -m unittest discover -s a -p 'test_*.py",
        "python3 -m unittest discover -s a -p 'te'st*",
        "python3 -m unittest discover -s a -p \"t\\*\"",
        // One character the shell reads in a pattern outside quotes, each alone.
        "python3 -m unittest discover -s a -p te'st'.py",
        "python3 -m unittest discover -s a -p te\"st\".py",
        "python3 -m unittest discover -s a -p te\\st.py",
        "python3 -m unittest discover -s a -p ~test.py",
        "python3 -m unittest discover -s a -p '",
    ] {
        assert_eq!(unittest_dir(command), None, "{command}");
    }
    for command in [
        "python3 -m unittest discover -s a -p 'test_*.py'",
        "python3 -m unittest discover -s a -p \"test_*.py\"",
        "python3 -m unittest discover -s a --pattern='test_*.py'",
        "python3 -m unittest discover -s a -p test_one.py",
    ] {
        assert_eq!(unittest_dir(command).as_deref(), Some("a"), "{command}");
    }
    let s = summary(vec![
        unit(
            "python3 -m unittest discover -s a -p test*",
            counts(5, 0, 0),
        ),
        unit(&discover("b"), counts(6, 0, 0)),
    ]);
    assert_eq!(s.counts, Some(counts(6, 0, 0)));
}
