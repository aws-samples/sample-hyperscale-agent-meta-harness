//! The Python test extra of a work tree (issues 1250 and 1275): one rule for the clean-checkout report and for the first prompt.
//!
//! A `pyproject.toml` names the packages of its tests in an extra of `[project.optional-dependencies]` called `test`, `tests` or `testing`
//! (the first of these it has). [`declared`] reads that extra with the packages of `[project] dependencies`, as the report installs them
//! (`report::plan::test_extra_install`, issue 1250). Before the first prompt of a session the driver asks the session's own `python3`
//! which of those packages it does not have ([`missing`]); when one is missing the prompt gets [`line`] before the user's text
//! (issue 1275), so the engine installs the extra once at the start instead of finding `ModuleNotFoundError` in its tests. A tree without
//! such an extra, one the rule takes no packages from, and one whose packages the Python has get no line, and a check that cannot run
//! (no `python3`, a time-out, an exit other than 0) says nothing either: the first prompt is then the one of today.

use crate::direct::report::plan::{
    array_state, image_package, names_own_extra, package_name, project_name, read_source,
    shell_word, without_comment,
};
use crate::engine::LaunchSpec;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The names of the extra of `[project.optional-dependencies]` that holds the packages of the tests, in the order they are looked for
/// (issue 1250): the first one the file has is the test extra.
pub const TEST_EXTRAS: [&str; 3] = ["test", "tests", "testing"];

/// The test extra of a tree: its name in normal form and the requirements the rule takes, `[project] dependencies` first, each trimmed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeclaredExtra {
    pub name: String,
    pub requirements: Vec<String>,
}

impl DeclaredExtra {
    /// The requirements as shell words, one space apart ([`shell_word`]).
    pub fn words(&self) -> String {
        self.requirements
            .iter()
            .map(|r| shell_word(r))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The normal names of the packages whose presence [`missing`] asks about: every requirement without an environment marker (a
    /// requirement with `;` may not apply to this Python, and pip skips it then), each name once, in order.
    pub fn checked_names(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for r in self.requirements.iter().filter(|r| !r.contains(';')) {
            let n = package_name(r);
            if !n.is_empty() && !names.contains(&n) {
                names.push(n);
            }
        }
        names
    }
}

/// The test extra of the tree at `root` with the packages the rule takes: the requirements of `[project] dependencies` and of the extra.
/// The project itself is not built or installed: a requirement that names the project with one of its extras ([`names_own_extra`]) is
/// left out. `None` for a tree with no such extra, when every requirement names a package the image carries ([`image_package`]), when a
/// requirement is empty, starts with `-` (an option of pip), holds `://` (a URL) or a control character, and when the reading is not sure
/// of the file ([`project_test_arrays`]). `[dependency-groups]`, Poetry, a `Pipfile` and `setup.py` have none.
pub fn declared(root: &Path) -> Option<DeclaredExtra> {
    let text = read_source(root, "pyproject.toml")?;
    let (dependencies, extras) = project_test_arrays(&text)?;
    let (name, extra) = TEST_EXTRAS
        .iter()
        .find_map(|name| extras.iter().find(|(n, _)| n == name))?;
    let own = project_name(&text);
    let refused = |r: &&String| {
        r.trim().is_empty()
            || r.trim().starts_with('-')
            || r.contains("://")
            || r.chars().any(char::is_control)
    };
    if dependencies.iter().chain(extra).any(|r| refused(&r)) {
        return None;
    }
    let requirements: Vec<String> = dependencies
        .iter()
        .chain(extra)
        .map(|r| r.trim())
        .filter(|r| !own.as_deref().is_some_and(|own| names_own_extra(r, own)))
        .map(str::to_string)
        .collect();
    if requirements.iter().all(|r| image_package(r)) {
        return None;
    }
    Some(DeclaredExtra {
        name: name.clone(),
        requirements,
    })
}
/// How long the question to the session's Python may take; past it the first prompt says nothing about the extra.
pub const CHECK_LIMIT: Duration = Duration::from_secs(20);

/// The program the session's `python3 -c` runs: it prints, one per line, each name of its arguments (normal names, [`package_name`])
/// that no installed distribution on its `sys.path` has, the user's site folder included (`pip install --user` installs there).
/// Its first statement imports `sys` (built into the interpreter, so no file can take its place) and removes the empty entry of
/// `sys.path`, the folder the check runs in (the work tree), before any standard module is imported: a module at the root of the
/// repository (an `email.py`, a `csv.py`) cannot take the place of one the check imports. No option of the interpreter does this:
/// `-P` exists only from Python 3.11 and an older one exits 2 on it; `-I` would also leave out the user's site folder. The program
/// needs `importlib.metadata` (Python 3.8 and later); an older `python3` exits non-zero on it and the first prompt gets no line.
/// Distributions are compared by their normal names (PEP 503).
const CHECK_PROGRAM: &str = "import sys; sys.path[:] = [p for p in sys.path if p]\n\
import re, importlib.metadata as m\n\
norm = lambda n: re.sub(r'[-_.]+', '-', n or '').lower()\n\
have = {norm(d.metadata['Name']) for d in m.distributions(path=sys.path)}\n\
print('\\n'.join(n for n in sys.argv[1:] if n not in have))\n";

/// The argv of the check of `names`: the engine's `python3` with [`CHECK_PROGRAM`] and the names as its arguments (no shell reads them).
/// It uses no option of the interpreter, so a Python older than 3.11 runs it as well.
pub fn check_argv(names: &[String]) -> Vec<String> {
    let mut argv = vec![
        "python3".to_string(),
        "-c".to_string(),
        CHECK_PROGRAM.to_string(),
    ];
    argv.extend(names.iter().cloned());
    argv
}

/// The names among `names` that the Python of `launch` does not have: [`check_argv`] run as `launch` says (the engine's user, its
/// sandbox, its environment and search path; the argv of `launch` is replaced), bounded by [`CHECK_LIMIT`]. Only a line that is one of
/// the names asked counts. `None` when the check did not start, ran past its limit or exited with another code than 0.
pub async fn missing(launch: &LaunchSpec, names: &[String]) -> Option<Vec<String>> {
    // The engine's own sandbox and user: the check is a process of the engine's family.
    let spec = LaunchSpec {
        argv: check_argv(names),
        env: launch.env.clone(),
        cwd: launch.cwd.clone(),
        path: launch.path.clone(),
        stderr_log: launch.stderr_log.clone(),
        run_as: launch.run_as,
        sandbox: launch.sandbox.clone(),
    };
    let out = crate::direct::preflight::run_listing_command(&spec, CHECK_LIMIT, false)
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let said: Vec<&str> = text.lines().map(str::trim).collect();
    Some(
        names
            .iter()
            .filter(|n| said.contains(&n.as_str()))
            .cloned()
            .collect(),
    )
}

/// The command that installs `extra` for the session's Python: pip of that Python, for the engine's user (`--user`). pip takes the
/// package source of the session from its environment (`PIP_INDEX_URL`: the package proxy), as every other install of the session does.
pub fn install_command(extra: &DeclaredExtra) -> String {
    format!("python3 -m pip install --user -q {}", extra.words())
}

/// The first words of the line: the harness names itself as the writer.
pub const LINE_HEADING: &str = "Python test packages (written by the harness):";

/// The line of the first prompt for `extra` when the session's Python lacks the packages `missing` (issue 1275). The command installs
/// `[project] dependencies` with the extra, and a missing package can be either, so the line asks for the test packages.
pub fn line(extra: &DeclaredExtra, missing: &[String]) -> String {
    format!(
        "{LINE_HEADING} pyproject.toml declares the extra `{}` for the tests, and the session's python3 does not have {}. Install the \
test packages once, before you run the tests: `{}`.",
        extra.name,
        missing.join(", "),
        install_command(extra)
    )
}

/// The line of the first prompt for the tree at `root` (issue 1275), or `None`: the test extra the report's rule takes ([`declared`]),
/// asked of the Python of `launch` ([`missing`]). `None` for a tree with no such extra, an install command longer than a command of the
/// report may be (`MAX_REPORT_COMMAND_CHARS`, as the report's own step), an extra whose packages the Python has (a requirement with an
/// environment marker is not asked about: [`DeclaredExtra::checked_names`]), and a check that cannot say.
pub async fn first_prompt_line(root: &Path, launch: &LaunchSpec) -> Option<String> {
    let root: PathBuf = root.canonicalize().ok()?;
    let extra = declared(&root)?;
    if install_command(&extra).chars().count() > harness_protocol::direct::MAX_REPORT_COMMAND_CHARS
    {
        return None;
    }
    let names = extra.checked_names();
    if names.is_empty() {
        return None;
    }
    let lacking = missing(launch, &names).await?;
    (!lacking.is_empty()).then(|| line(&extra, &lacking))
}

/// A key or a table name of TOML without its blanks and quotes: `"optional-dependencies" . test` is `optional-dependencies.test`.
fn bare_key(key: &str) -> String {
    key.chars()
        .filter(|c| !c.is_whitespace() && *c != '"' && *c != '\'')
        .collect()
}

/// An extra of `[project.optional-dependencies]`: its name in normal form and its requirements.
type Extra = (String, Vec<String>);

/// The `[project]` arrays of a `pyproject.toml` that [`declared`] reads: the `dependencies` and every extra of
/// `optional-dependencies` whose name is one of [`TEST_EXTRAS`], each as its strings. `None` when the reading is not sure what the file
/// says: a value of any key that never closes or holds a string that does not end, a value of one of these keys that is no array of
/// strings, an inline table of the extras that the reading cannot split. The keys are read in the table form (`[project]`,
/// `[project.optional-dependencies]`), as dotted keys (`project.dependencies`, `optional-dependencies.test` under `[project]`) and in the
/// inline form (`optional-dependencies = {test = [...]}`).
fn project_test_arrays(text: &str) -> Option<(Vec<String>, Vec<Extra>)> {
    const EXTRAS_KEY: &str = "project.optional-dependencies";
    let test_extra = |name: &str| TEST_EXTRAS.contains(&package_name(name).as_str());
    // A value that is one array of strings, and nothing else.
    let array = |buf: &str| {
        let (depth, strings) = array_state(buf)?;
        (depth == 0 && buf.starts_with('[') && buf.ends_with(']') && !buf.contains('{'))
            .then_some(strings)
    };
    let mut dependencies = Vec::new();
    let mut extras: Vec<Extra> = Vec::new();
    let mut table = String::new();
    let mut lines = text.lines();
    while let Some(raw) = lines.next() {
        let line = without_comment(raw).unwrap_or(raw).trim();
        if let Some(header) = line.strip_prefix('[') {
            table = bare_key(
                header
                    .trim_start_matches('[')
                    .split(']')
                    .next()
                    .unwrap_or_default(),
            );
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = bare_key(key);
        let path = if table.is_empty() {
            key
        } else {
            format!("{table}.{key}")
        };
        // The value may run over several lines: read on until its brackets close.
        let mut buf = value.trim().to_string();
        while array_state(&buf).is_none_or(|(depth, _)| depth > 0) {
            let next = lines.next()?;
            buf.push(' ');
            buf.push_str(without_comment(next).unwrap_or(next).trim());
        }
        if path == "project.dependencies" {
            dependencies = array(&buf)?;
        } else if path == EXTRAS_KEY {
            for (name, value) in inline_table(&buf)? {
                if test_extra(&name) {
                    extras.push((package_name(&name), array(&value)?));
                }
            }
        } else if let Some(name) = path
            .strip_prefix(EXTRAS_KEY)
            .and_then(|rest| rest.strip_prefix('.'))
            .filter(|name| !name.contains('.') && test_extra(name))
        {
            extras.push((package_name(name), array(&buf)?));
        }
    }
    Some((dependencies, extras))
}

/// The keys and values of a TOML inline table (`{test = ["pytest"], docs = ["sphinx"]}`), split at the commas outside strings and
/// brackets. `None` for a value that is no such table or that the reading cannot split.
fn inline_table(value: &str) -> Option<Vec<(String, String)>> {
    let inner = value.trim().strip_prefix('{')?.strip_suffix('}')?;
    let mut parts = vec![String::new()];
    let (mut depth, mut quote, mut escaped) = (0i32, None::<char>, false);
    for c in inner.chars() {
        match quote {
            Some(_) if escaped => escaped = false,
            Some(q) if c == '\\' && q == '"' => escaped = true,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                '"' | '\'' => quote = Some(c),
                '[' | '{' => depth += 1,
                ']' | '}' => depth -= 1,
                ',' if depth == 0 => {
                    parts.push(String::new());
                    continue;
                }
                _ => {}
            },
        }
        parts.last_mut()?.push(c);
    }
    if quote.is_some() || depth != 0 {
        return None;
    }
    parts
        .into_iter()
        .filter(|p| !p.trim().is_empty())
        .map(|p| {
            let (key, value) = p.split_once('=')?;
            Some((bare_key(key), value.trim().to_string()))
        })
        .collect()
}
