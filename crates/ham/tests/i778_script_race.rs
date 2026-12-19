//! Issue 778: the "Text file busy" race of the tests that write a script and run it. Running a file by path fails with
//! `ErrorKind::ExecutableFileBusy` while any process holds a write handle on it, and a fork of another test thread copies
//! every handle of the test process until that child execs. `tests/support/script.rs` writes every script of these tests: a
//! script for a shell as the command line `sh '<path>'`, and a program started by path through a child process. These tests
//! show the race without timing: a model of the fork copies the handles the test process holds at one chosen moment, and a
//! scan of the test sources finds a script written any other way.
#![allow(clippy::unwrap_used)]

use crate::support;
use crate::support::script;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// A fresh folder under TMPDIR with every link resolved, so that the links of `/proc/self/fd` compare equal to its paths, and the guard
/// of its scratch home, which the test keeps until it ends.
fn folder(label: &str) -> (PathBuf, support::Scratch) {
    let home = support::scratch(label);
    (std::fs::canonicalize(&home).unwrap(), home)
}

/// What a fork of another test thread copies at this moment: every handle this process holds on `path`, opened again with
/// its access mode and kept open by a child process (as the fork keeps its copies until it execs) until the test ends it.
/// The workspace forbids `unsafe`, so the test cannot hold a real fork between fork and exec (`pre_exec`); this model holds
/// the same kind of handle for as long as the test needs.
fn fork_copy(path: &Path) -> Child {
    let mut copies = Vec::new();
    for entry in std::fs::read_dir("/proc/self/fd").unwrap() {
        let entry = entry.unwrap();
        if std::fs::read_link(entry.path()).ok().as_deref() != Some(path) {
            continue;
        }
        let info = std::fs::read_to_string(Path::new("/proc/self/fdinfo").join(entry.file_name()))
            .unwrap();
        let flags = info
            .lines()
            .find_map(|l| l.strip_prefix("flags:"))
            .map(|v| u32::from_str_radix(v.trim(), 8).unwrap())
            .unwrap();
        let mut open = std::fs::OpenOptions::new();
        match flags & 0o3 {
            0 => open.read(true),
            1 => open.write(true),
            _ => open.read(true).write(true),
        };
        // Opening /proc/self/fd/<n> opens the same file again, here with the access mode of the handle.
        copies.push(open.open(entry.path()).unwrap());
    }
    assert!(
        copies.len() <= 2,
        "{} handles on {}",
        copies.len(),
        path.display()
    );
    let mut cmd = Command::new("sleep");
    cmd.arg("30")
        .stdin(copies.pop().map_or_else(Stdio::null, Stdio::from))
        .stdout(copies.pop().map_or_else(Stdio::null, Stdio::from));
    cmd.spawn().unwrap()
}

fn end(mut child: Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// While this process holds a write handle on a script it wrote, starting the file by path fails with "Text file busy"; the
/// command line of the shell form reads the same file and runs it.
#[test]
fn i778_a_script_held_open_for_writing_cannot_start_by_path_and_the_shell_form_runs_it() {
    let (dir, _home) = folder("i778-held");
    let path = dir.join("held.sh");
    let mut held = std::fs::File::create(&path).unwrap();
    held.write_all(b"#!/bin/sh\necho held ran\n").unwrap();
    held.flush().unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();

    let by_path = Command::new(&path).output();
    assert_eq!(
        by_path.as_ref().map_err(std::io::Error::kind).err(),
        Some(std::io::ErrorKind::ExecutableFileBusy),
        "{by_path:?}"
    );

    let line = script::shell_line(&path);
    let o = Command::new("sh").arg("-c").arg(&line).output().unwrap();
    assert_eq!(
        text(&o.stdout),
        "held ran\n",
        "`sh -c {line}` exited {:?}: {}",
        o.status.code(),
        text(&o.stderr)
    );
    drop(held);
}

/// The race itself, made certain: a fork happens while [`script::executable`] writes the program. The model of the fork holds
/// what it copied, and the program must still start by path, because the test process holds no handle on it to copy.
#[test]
fn i778_a_fork_while_the_program_is_written_leaves_no_handle_that_blocks_its_start() {
    let (dir, _home) = folder("i778-race");
    // The model copies a write handle and holds it: the file stays busy after this process closed its own handle.
    let probe = dir.join("probe.sh");
    let mut held = std::fs::File::create(&probe).unwrap();
    held.write_all(b"#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let copy = fork_copy(&probe);
    drop(held);
    let busy = Command::new(&probe).output();
    end(copy);
    assert_eq!(
        busy.as_ref().map_err(std::io::Error::kind).err(),
        Some(std::io::ErrorKind::ExecutableFileBusy),
        "the model of a fork holds no copy: {busy:?}"
    );

    let path = dir.join("program");
    let mut forks = Vec::new();
    script::executable_with(&path, "#!/bin/sh\necho program ran\n", || {
        forks.push(fork_copy(&path));
    });
    assert_eq!(
        forks.len(),
        1,
        "the hook runs once, while the file is written"
    );
    let started = Command::new(&path).output();
    forks.into_iter().for_each(end);
    let o = match started {
        Ok(o) => o,
        Err(e) => panic!(
            "a fork during the write left a handle that blocks the start of {}: {e} ({:?})",
            path.display(),
            e.kind()
        ),
    };
    assert_eq!(text(&o.stdout), "program ran\n", "{}", text(&o.stderr));
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o755, "the program is executable");
}

/// A script that a shell runs needs no execute mode, so the shell form sets none: a test that started such a file by path would
/// fail at once instead of racing now and then. Its line runs as aws-config runs `credential_process` and ham runs `$EDITOR`.
#[test]
fn i778_the_shell_form_writes_a_script_without_an_execute_mode_and_runs_it_through_sh() {
    let (dir, _home) = folder("i778-shell");
    let path = dir.join("creds.sh");
    let line = script::shell_command(&path, "#!/bin/sh\necho \"$# $1\"\n");
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode & 0o111, 0, "mode {mode:o}");
    assert_eq!(line, format!("sh '{}'", path.display()));
    let o = Command::new("sh")
        .arg("-c")
        .arg(format!("{line} \"$@\""))
        .arg("ham-editor")
        .arg("/a file")
        .output()
        .unwrap();
    assert_eq!(text(&o.stdout), "1 /a file\n", "{}", text(&o.stderr));
}

/// Shebang literals of a script the tests write; built from parts so that this file does not hold them.
const SHEBANGS: [&str; 3] = [
    concat!("#", "!/bin/sh"),
    concat!("#", "!/usr/bin/env"),
    concat!("#", "!/bin/bash"),
];
/// An execute mode set by the test process.
const EXEC_MODE: &str = concat!("from_mode(0o", "7");

/// Files that hold a shebang literal and lines that set a mode `0o7..` on something that is no script the test process
/// writes and then starts: the most such lines each may hold, and why.
const ALLOWED: &[(&str, usize, &str)] = &[
    (
        "i778_script_race.rs",
        2,
        "holds a write handle on purpose, to show the race the helper avoids",
    ),
    (
        "clone.rs",
        3,
        "run.sh is a fixture whose mode the test checks and that nothing runs; the other two give folders their mode back",
    ),
    (
        "b804_update.rs",
        2,
        "both give folders their mode back after a read-only step",
    ),
    (
        "b1042_small_points.rs",
        1,
        "open_again gives a folder its mode back",
    ),
    (
        "i1270_update_backends.rs",
        1,
        "gives a copy of the ham binary its mode back after a 0111 step: no script, and its start is retried",
    ),
    (
        "i1298_update_any_folder.rs",
        1,
        "ReadOnly gives a folder its mode back",
    ),
];

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// No file of crates/ham/tests but `support/script.rs` writes a shebang script and sets an execute mode on it, except the
/// files of [`ALLOWED`], each with at most its number of such lines.
#[test]
fn i778_no_test_source_writes_and_marks_a_script_outside_the_helper() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut files = Vec::new();
    sources(&root, &mut files);
    files.sort();
    let mut matching = 0;
    let mut found = Vec::new();
    for path in &files {
        let rel = path
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        if rel == "support/script.rs" {
            continue;
        }
        let src = std::fs::read_to_string(path).unwrap();
        let modes = src.lines().filter(|l| l.contains(EXEC_MODE)).count();
        if modes == 0 || !SHEBANGS.iter().any(|s| src.contains(s)) {
            continue;
        }
        matching += 1;
        let allowed = ALLOWED
            .iter()
            .find(|(name, _, _)| *name == rel)
            .map_or(0, |(_, n, _)| *n);
        if modes > allowed {
            found.push(format!(
                "{rel}: {modes} lines set an execute mode, {allowed} allowed"
            ));
        }
    }
    for (name, _, why) in ALLOWED {
        assert!(
            root.join(name).is_file(),
            "{name} is allowed ({why}) but does not exist"
        );
    }
    assert!(
        found.is_empty(),
        "{} of the {matching} files of crates/ham/tests that hold a shebang script and set an execute mode do so outside \
         tests/support/script.rs; write the script with script::shell_command or script::executable:\n{}",
        found.len(),
        found.join("\n")
    );
}
