//! Scripts that the `ham` tests write and then run. Starting a file by path fails with "Text file busy"
//! (`ErrorKind::ExecutableFileBusy`) while any process holds a write handle on it, and under plain `cargo test` a fork of another
//! test thread holds a copy of every handle of the test process until that child execs. So no test writes a script in the test
//! process and then starts it by path. There are two forms:
//! - [`shell_command`]: a script that a shell runs (`credential_process`, which aws-config runs with `sh -c`; `$EDITOR` and
//!   `$VISUAL`: the CLI runs them with `sh -c`, and the terminal app starts the first word, which this line makes `sh`;
//!   `GIT_SSH_COMMAND`). The file has no execute mode and the command line is `sh '<path>'`: the shell reads the file, and a
//!   file that is only read is never busy.
//! - [`executable`]: a program that is started by path with no shell in between (`awscli::Program::named`, a stand-in found on
//!   `PATH`, an opener, a `setup.sh` or a `git`). A child process (`tee`) writes the file from its standard input and the test
//!   waits for it, then sets mode 0755 by path; the test process never holds a handle on the file that a fork could copy.
//!
//! `tests/i778_script_race.rs` tests both forms and scans the test sources for a script written any other way.
#![allow(dead_code, clippy::unwrap_used)]

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

/// The command line that runs the script at `path` through `sh`: `sh '<path>'`, a path with a space included.
pub fn shell_line(path: &Path) -> String {
    let p = path.display().to_string();
    assert!(!p.contains('\''), "a script path with a single quote: {p}");
    format!("sh '{p}'")
}

/// Writes `text` at `path` with no execute mode, for a shell to run, and returns [`shell_line`] for it.
pub fn shell_command(path: &Path, text: &str) -> String {
    std::fs::write(path, text).unwrap();
    shell_line(path)
}

/// Writes `text` at `path` as a program (mode 0755) that is started by path; a child process writes it.
pub fn executable(path: &Path, text: &str) {
    executable_with(path, text, || {});
}

/// [`executable`] with a hook that runs while the writer child runs, before the test waits for it: the test of the race forks there.
pub fn executable_with(path: &Path, text: &str, during: impl FnOnce()) {
    let mut writer = Command::new("tee")
        .arg("--")
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = writer.stdin.take().unwrap();
    stdin.write_all(text.as_bytes()).unwrap();
    drop(stdin);
    during();
    let status = writer.wait().unwrap();
    assert!(
        status.success(),
        "tee could not write {}: {status}",
        path.display()
    );
    // A change of mode by path opens no handle.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}
