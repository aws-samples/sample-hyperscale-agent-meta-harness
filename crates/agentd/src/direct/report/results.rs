//! The result file of a step (issue 1543): the only source of a count.
//!
//! What a command prints can be the output of another run, so no text gives a count. pytest and `cargo nextest run` are asked for a file in a
//! folder made for this one step, in a way that no test and no run started by a test inherits: pytest by a plugin that takes its own variables
//! out again, nextest by a settings file of the lowest rank. Every other command, and one whose file is missing, cut or not of the form, has no
//! counts. `direct/AGENTS.md` says why the other tools are not asked.

use super::parse::last_bytes;
use super::plan::base;
use super::run::RunEnv;
use crate::direct::tail_of_file;
use crate::engine::sandbox_starts_behind_helper;
use harness_protocol::direct::{TestCounts, TestStep};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};

const PLUGIN: &str = include_str!("hamh_result.py");
/// The most of a result file that is read. The start of a longer one is missing then, and it does not parse.
const MAX_RESULT_BYTES: usize = 16 * 1024 * 1024;
/// Options of nextest that name other settings than the checkout's, or run a test more than once.
const NOT_ASKED: [&str; 7] = [
    "--config-file",
    "--tool-config-file",
    "--manifest-path",
    "--archive-file",
    "--cargo-metadata",
    "--workspace-remap",
    "--stress",
];
/// How the lines of pytest's script start as pip and uv write it, beside its call.
const INSTALLED: [&str; 9] = [
    "#",
    "import re",
    "import sys",
    "from pytest import ",
    "from _pytest.config import ",
    "if __name__ == ",
    "if sys.argv[0].endswith(",
    "elif sys.argv[0].endswith(",
    "sys.argv[0] = ",
];
/// What the harness adds, said in front of the output of the first step it is added to.
pub(super) const SAID: &str = "hamh report: test counts come from a file that the tool writes. For it the harness gives pytest a plugin (PYTEST_PLUGINS, PYTHONPATH) and `cargo nextest run` a --tool-config-file; which tests run and the exit code stay the command's own (nextest ends with 110 when it cannot write the file).\n";

/// The folder beside those of the steps that is there once [`SAID`] was said.
const SAID_DIR: &str = "said";

/// Keeps the steps of the report in `work` from saying [`SAID`]: an earlier session of the run said it on a step whose result stands.
pub(super) fn said_before(work: &Path) {
    let _ = std::fs::create_dir_all(work.join("results").join(SAID_DIR));
}

/// The file that one step was asked for.
#[derive(Debug)]
pub struct Asked {
    dir: PathBuf,
    nextest: bool,
}

impl Asked {
    /// Adds to `argv` and `vars` what makes the tool write its file; `None`, with nothing added, for a command that is not asked.
    pub fn of(
        env: &RunEnv,
        cwd: &Path,
        argv: &mut Vec<String>,
        vars: &mut BTreeMap<String, String>,
    ) -> Option<Self> {
        let nextest = nextest_options(argv, cwd);
        if nextest.is_none() && !runs_pytest(argv) {
            return None;
        }
        let dir = env.work.join("results").join(crate::time::new_ulid());
        std::fs::create_dir_all(&dir).ok()?;
        let place = dir.display().to_string();
        // The step's own process is the one agentd started, or the one child of the identity helper.
        let own_pid = match sandbox_starts_behind_helper(env.sandbox.as_ref()) {
            true => "getppid",
            false => "getpid",
        };
        let (name, text) = match nextest {
            Some(_) => (
                "nextest.toml",
                format!(
                    "[profile.default.junit]\npath = \"{place}/nextest.xml\"\nreport-skipped = \"all\"\nstore-failure-output = false\n"
                ),
            ),
            None => ("hamh_result.py", PLUGIN.replace("OWN_PID", own_pid)),
        };
        std::fs::write(dir.join(name), text).ok()?;
        if let Some((uid, gid)) = env.run_as {
            for path in [&dir, &dir.join(name)] {
                std::os::unix::fs::chown(path, Some(uid), Some(gid)).ok()?;
            }
        }
        if let Some(at) = nextest {
            let file = format!("hamh:{place}/{name}");
            argv.splice(at..at, ["--tool-config-file".to_string(), file]);
        } else {
            for (name, value, sep) in [
                ("PYTHONPATH", place.as_str(), ':'),
                ("PYTEST_PLUGINS", "hamh_result", ','),
            ] {
                let own = vars.get(name).filter(|own| !own.is_empty());
                let own = own.map_or_else(String::new, |own| format!("{sep}{own}"));
                vars.insert(name.into(), format!("{value}{own}"));
            }
        }
        Some(Self {
            dir,
            nextest: nextest.is_some(),
        })
    }

    /// Gives `step`, whose process was `pid`, the counts of its file, unless the step was stopped, and says once what was added.
    pub fn tell(&self, step: &mut TestStep, pid: Option<u32>, cap: usize) {
        if !step.timed_out
            && let Some((runner, counts)) = self.counts(pid)
        {
            step.counts = Some(counts);
            step.counts_from = Some(runner.to_string());
        }
        if std::fs::create_dir(self.dir.with_file_name(SAID_DIR)).is_ok() {
            let (kept, cut) = last_bytes(&step.output_tail, cap.saturating_sub(SAID.len()));
            step.output_tail = format!("{SAID}{kept}");
            step.output_truncated |= cut;
        }
    }

    fn counts(&self, pid: Option<u32>) -> Option<(&'static str, TestCounts)> {
        let read = |name: &str| tail_of_file(&self.dir.join(name), MAX_RESULT_BYTES);
        if self.nextest {
            return Some(("nextest", nextest_counts(&read("nextest.xml")?)?));
        }
        let text = read(&format!("{}.json", pid?))?;
        Some(("pytest", serde_json::from_str(&text).ok()?))
    }
}

/// Whether `program` is a compiled program and no script that may run it more than once.
fn is_binary(program: &str) -> bool {
    let mut magic = [0; 4];
    std::fs::File::open(program).is_ok_and(|mut f| f.read_exact(&mut magic).is_ok())
        && magic == *b"\x7fELF"
}

/// Where the options of `cargo [+toolchain] nextest run` start in `argv`; `None` for another command and for one whose file would be the
/// project's own: settings with a `junit` table, or that cannot be read, say what stands in it. A script named cargo may run
/// nextest more than once, and the file would be the last run's.
fn nextest_options(argv: &[String], cwd: &Path) -> Option<usize> {
    let at = 1 + usize::from(argv.get(1)?.starts_with('+'));
    let runs = base(&argv[0]) == "cargo"
        && is_binary(&argv[0])
        && argv.get(at)? == "nextest"
        && argv.get(at + 1)? == "run"
        && !argv
            .iter()
            .any(|w| NOT_ASKED.iter().any(|o| w.starts_with(o)));
    let settings = cwd.join(".config/nextest.toml");
    let plain = settings.symlink_metadata().is_err()
        || tail_of_file(&settings, MAX_RESULT_BYTES).is_some_and(|s| !s.contains("junit"));
    (runs && plain).then_some(at + 2)
}

/// Whether `argv` is `<python> -m pytest ...` or pytest's own script, in a Python that takes `PYTHONPATH`: in one that a script wraps or that
/// gets options (`-I`, `-E`) the plugin may not be found, and pytest would then fail. The script is pytest's own when it holds nothing but the
/// lines that the installers write: any other program of the name may run pytest more than once.
fn runs_pytest(argv: &[String]) -> bool {
    let python = |program: &str| base(program).starts_with("python") && is_binary(program);
    if !matches!(base(&argv[0]), "pytest" | "py.test") {
        return argv.len() > 2 && argv[1] == "-m" && argv[2] == "pytest" && python(&argv[0]);
    }
    let script = std::fs::read_to_string(&argv[0]).unwrap_or_default();
    let (first, rest) = script.split_once('\n').unwrap_or_default();
    let own = |l: &str| {
        let l = l.trim();
        let call = l
            .strip_prefix("sys.exit(")
            .and_then(|c| c.strip_suffix("())"));
        l.is_empty()
            || matches!(call, Some("_console_main" | "console_main" | "main"))
            || (INSTALLED.iter().any(|p| l.starts_with(p))
                && !l.contains("main(")
                && !l.contains(" as "))
    };
    first.strip_prefix("#!").is_some_and(python) && rest.lines().all(own)
}

/// The counts of nextest's JUnit file: the sums of its test binaries. A setup script has a suite of its own and is no test. A `<` in a text of
/// a test is written `&lt;`, so no text makes a suite. nextest before 0.9.143 leaves the skipped tests out, and then there are no counts.
fn nextest_counts(text: &str) -> Option<TestCounts> {
    let mut sum = TestCounts::default();
    let whole = text.strip_prefix("<?xml")?.strip_suffix("</testsuites>")?;
    for suite in whole.split("<testsuite ").skip(1) {
        let (tag, _) = suite.split_once('>')?;
        if tag.starts_with("name=\"@setup-script:") {
            continue;
        }
        let n = |name: &str| -> Option<u32> {
            let (_, value) = tag.split_once(&format!(" {name}=\""))?;
            value.split('"').next()?.parse().ok()
        };
        let (failed, skipped) = (n("failures")?.checked_add(n("errors")?)?, n("skipped")?);
        let passed = n("tests")?.checked_sub(failed)?.checked_sub(skipped)?;
        sum.passed = sum.passed.checked_add(passed)?;
        sum.failed = sum.failed.checked_add(failed)?;
        sum.skipped = sum.skipped.checked_add(skipped)?;
    }
    Some(sum)
}
