//! The rules preflight names the cause when the launcher of a Landlock sandbox could not start the listing program (issue 1491). Since the
//! review of issue 1484 the launcher exits `agentd::sandbox::NOT_STARTED_EXIT` (122) with one line `agentd::sandbox::not_started_line` when
//! its exec of the program fails once every check passed; the preflight appended a launcher line only for `REFUSED_EXIT` (125), so its error
//! read `rules preflight: the listing exited with exit status: 122` and dropped the cause.
//!
//! The stand-in launchers here are small Python programs in a scratch folder that behave as the real launcher does once its checks pass: they
//! execute the program at the position `Sandbox::wrap` puts it in, and print the launcher's one line and exit with its code when that exec
//! fails. They switch no user and install no domain and no filter, and nothing reaches the network. The program that cannot be executed is a
//! file of one line, `#!` and the absolute path of a file that does not exist in the scratch folder.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::preflight::run_listing;
use agentd::engine::LaunchSpec;
use agentd::sandbox::{NOT_STARTED_EXIT, NOT_STARTED_PREFIX, REFUSED_EXIT, not_started_line};
use common::scratch;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// The error of a listing that exited 122 with nothing appended.
const BARE_122: &str = "rules preflight: the listing exited with exit status: 122";

/// How the launcher's refusal line starts.
const REFUSED_PREFIX: &str = concat!("agentd sandbox", "-exec: refused: ");

/// The Python interpreter of the stand-ins, by its absolute path.
fn python() -> Result<PathBuf, String> {
    ["/usr/bin/python3", "/bin/python3", "/usr/local/bin/python3"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
        .ok_or_else(|| "no python3 in /usr/bin, /bin or /usr/local/bin".to_string())
}

/// The interpreter of the stand-ins, or `None` after the `NOT RUN:` line of a machine that has none.
fn python_or_not_run() -> Option<PathBuf> {
    match python() {
        Ok(p) => Some(p),
        Err(why) => {
            common::not_run(Err(why));
            None
        }
    }
}

fn write_program(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A Python bytes literal of `text` (each byte as a `\xNN` escape, so no quote, backslash or line end of the text needs care).
fn py_bytes(text: &str) -> String {
    let mut out = String::from("b'");
    for b in text.as_bytes() {
        out.push_str(&format!("\\x{b:02x}"));
    }
    out.push('\'');
    out
}

/// A stand-in for the sandbox launcher (its arguments: the subcommand, `--policy-json <json> --`, then the program and its arguments): it
/// executes the program as the real launcher does once its checks pass; when that exec fails it prints the launcher's one line
/// ([`NOT_STARTED_PREFIX`] `<program>: <cause>`) and exits [`NOT_STARTED_EXIT`].
fn exec_launcher(dir: &Path, python: &Path) -> PathBuf {
    let p = dir.join("launcher");
    write_program(
        &p,
        &format!(
            "#!{}\nimport os, sys\nprogram = sys.argv[5]\ntry:\n    os.execv(program, sys.argv[5:])\nexcept OSError as e:\n    \
             sys.stderr.write('{NOT_STARTED_PREFIX}%s: %s (os error %d)\\n' % (program, os.strerror(e.errno), e.errno))\n    \
             sys.exit({NOT_STARTED_EXIT})\n",
            python.display()
        ),
    );
    p
}

/// A stand-in launcher that refuses: it writes `stderr` and exits [`REFUSED_EXIT`]; the program never starts.
fn refusing_launcher(dir: &Path, python: &Path, stderr: &str) -> PathBuf {
    let p = dir.join("refusing-launcher");
    write_program(
        &p,
        &format!(
            "#!{}\nimport os, sys\nos.write(2, {})\nsys.exit({REFUSED_EXIT})\n",
            python.display(),
            py_bytes(stderr)
        ),
    );
    p
}

/// A listing program that ran: it writes `stderr` and exits `code`.
fn speaking_program(dir: &Path, python: &Path, stderr: &str, code: u8) -> PathBuf {
    let p = dir.join("listing");
    write_program(
        &p,
        &format!(
            "#!{}\nimport os, sys\nos.write(2, {})\nsys.exit({code})\n",
            python.display(),
            py_bytes(stderr)
        ),
    );
    p
}

/// A listing program that cannot be executed: its `#!` names a file that does not exist in `dir`.
fn unstartable_program(dir: &Path) -> PathBuf {
    let missing = dir.join("no-such-interpreter");
    assert!(!missing.exists());
    let p = dir.join("listing");
    write_program(&p, &format!("#!{}\n", missing.display()));
    p
}

/// A launch of `program` with no sandbox, in a fresh repository and temp folder of `dir`.
fn spec_of(dir: &Path, program: &Path) -> LaunchSpec {
    let (repo, tmp) = (dir.join("repo"), dir.join("tmp"));
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    LaunchSpec {
        argv: vec![
            program.display().to_string(),
            "config".into(),
            "rules".into(),
            "--json".into(),
        ],
        env: [
            ("TMPDIR", tmp.display().to_string()),
            ("HOME", dir.display().to_string()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect(),
        cwd: repo,
        path: vec!["/usr/bin".into(), "/bin".into()],
        stderr_log: dir.join("listing-stderr.log"),
        run_as: None,
        sandbox: None,
    }
}

/// `spec` behind `launcher`, as the driver's launch in the `landlock` mode on the route without the nobody helper.
fn behind(mut spec: LaunchSpec, launcher: PathBuf) -> LaunchSpec {
    spec.sandbox = Some(agentd::sandbox::Sandbox {
        launcher,
        policy: std::sync::Arc::new(agentd::sandbox::Policy::for_config(
            &agentd::config::Config::from_vars(|_| None),
            None,
        )),
        identity_helper: None,
    });
    spec
}

#[tokio::test(flavor = "multi_thread")]
async fn i1491_a_listing_its_launcher_could_not_start_names_the_cause() {
    let Some(py) = python_or_not_run() else {
        return;
    };
    let dir = scratch("i1491-a");
    let program = unstartable_program(&dir);
    let spec = behind(spec_of(&dir, &program), exec_launcher(&dir, &py));
    let e = run_listing(&spec).await.unwrap_err();
    let cause = std::io::Error::from_raw_os_error(2).to_string();
    assert_eq!(
        e,
        format!(
            "{BARE_122}: {}",
            not_started_line(&program.display().to_string(), &cause)
        )
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1491_a_refused_launch_still_names_its_refusal() {
    let Some(py) = python_or_not_run() else {
        return;
    };
    let dir = scratch("i1491-b");
    let program = unstartable_program(&dir);
    let refusal = format!("{REFUSED_PREFIX}Landlock enforced only part of the policy");
    let launcher = refusing_launcher(&dir, &py, &format!("{refusal}\n"));
    let spec = behind(spec_of(&dir, &program), launcher);
    let e = run_listing(&spec).await.unwrap_err();
    assert!(
        e.starts_with("rules preflight: the listing exited with exit status: 125"),
        "{e}"
    );
    assert!(e.ends_with(&format!(": {refusal}")), "{e}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1491_a_122_from_a_program_with_another_line_appends_nothing() {
    let Some(py) = python_or_not_run() else {
        return;
    };
    let dir = scratch("i1491-c");
    let program = speaking_program(&dir, &py, "the program's own words\n", NOT_STARTED_EXIT);
    let spec = behind(spec_of(&dir, &program), exec_launcher(&dir, &py));
    assert_eq!(run_listing(&spec).await.unwrap_err(), BARE_122);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1491_a_not_started_line_that_is_not_the_first_line_appends_nothing() {
    let Some(py) = python_or_not_run() else {
        return;
    };
    let dir = scratch("i1491-d");
    let stderr = format!(
        "a line of the program\n{NOT_STARTED_PREFIX}/x: No such file or directory (os error 2)\n"
    );
    let program = speaking_program(&dir, &py, &stderr, NOT_STARTED_EXIT);
    let spec = behind(spec_of(&dir, &program), exec_launcher(&dir, &py));
    assert_eq!(run_listing(&spec).await.unwrap_err(), BARE_122);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1491_a_not_started_line_without_a_sandbox_appends_nothing() {
    let Some(py) = python_or_not_run() else {
        return;
    };
    let dir = scratch("i1491-e");
    let stderr = format!("{NOT_STARTED_PREFIX}/x: No such file or directory (os error 2)\n");
    let program = speaking_program(&dir, &py, &stderr, NOT_STARTED_EXIT);
    let spec = spec_of(&dir, &program);
    assert!(spec.sandbox.is_none());
    assert_eq!(run_listing(&spec).await.unwrap_err(), BARE_122);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1491_a_blank_first_line_before_a_not_started_line_appends_nothing() {
    let Some(py) = python_or_not_run() else {
        return;
    };
    let dir = scratch("i1491-f");
    let stderr = format!("\n{NOT_STARTED_PREFIX}/x: No such file or directory (os error 2)\n");
    let program = speaking_program(&dir, &py, &stderr, NOT_STARTED_EXIT);
    let spec = behind(spec_of(&dir, &program), exec_launcher(&dir, &py));
    assert_eq!(run_listing(&spec).await.unwrap_err(), BARE_122);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1491_a_not_started_line_ending_in_crlf_is_appended_without_the_cr() {
    let Some(py) = python_or_not_run() else {
        return;
    };
    let dir = scratch("i1491-g");
    let line = format!("{NOT_STARTED_PREFIX}/x: No such file or directory (os error 2)");
    let program = speaking_program(&dir, &py, &format!("{line}\r\n"), NOT_STARTED_EXIT);
    let spec = behind(spec_of(&dir, &program), exec_launcher(&dir, &py));
    assert_eq!(
        run_listing(&spec).await.unwrap_err(),
        format!("{BARE_122}: {line}")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1491_a_not_started_line_is_appended_scrubbed() {
    let Some(py) = python_or_not_run() else {
        return;
    };
    let dir = scratch("i1491-i");
    // A program whose name holds a tab: the launcher's line names it as it is, and the error carries it on one line, the tab a space.
    let missing = dir.join("no-such-interpreter");
    let program = dir.join("list\ting");
    write_program(&program, &format!("#!{}\n", missing.display()));
    let spec = behind(spec_of(&dir, &program), exec_launcher(&dir, &py));
    let cause = std::io::Error::from_raw_os_error(2).to_string();
    let line = not_started_line(&program.display().to_string(), &cause);
    assert!(line.contains('\t'));
    assert_eq!(
        run_listing(&spec).await.unwrap_err(),
        format!("{BARE_122}: {}", line.replace('\t', " "))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1491_a_refusal_after_other_lines_is_still_found() {
    let Some(py) = python_or_not_run() else {
        return;
    };
    let dir = scratch("i1491-h");
    let program = unstartable_program(&dir);
    let refusal = format!("{REFUSED_PREFIX}no_new_privs is not set");
    let launcher = refusing_launcher(&dir, &py, &format!("a warning\n{refusal}\n"));
    let spec = behind(spec_of(&dir, &program), launcher);
    assert_eq!(
        run_listing(&spec).await.unwrap_err(),
        format!("rules preflight: the listing exited with exit status: 125: {refusal}")
    );
}
