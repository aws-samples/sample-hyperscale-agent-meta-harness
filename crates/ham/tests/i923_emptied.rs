//! Issue 923: `ham emptied <older copy> <newer copy> [--base <file>]` compares two downloaded copies of a run's work and lists the files
//! that are empty in the newer copy and were not empty in the older one (or were not in it at all). A copy is the bundle `ham pull`
//! downloads; a copy that holds only what the run changed needs the repository the run started from, which `ham pull` keeps beside it
//! as `<runId>-base.bundle`. The command reads both with git in a private directory, contacts no stage and changes no file it is given.
//!
//! What this file pins, through the compiled binary:
//! * two copies in two parts each (the copy and `<runId>-base.bundle` beside it): the emptied file and the new empty file are listed, a
//!   file that was empty in both and a file with content are not, and `--json` says the same as one object;
//! * a copy with nothing emptied says so with exit code 0;
//! * a copy whose base is neither beside it nor named with `--base` ends with exit code 1 and names the way out; `--base` names it;
//! * a usage error ends with exit code 2.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use home::{Home, home_with, json_lines, text};
use std::path::{Path, PathBuf};

/// A run id of the id alphabet, as `ham pull` names the files.
const RUN: &str = "01M95KF9RAHVKSQBZFCX0RKY0Z";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// The files of one copy: path and content.
type Files<'a> = &'a [(&'a str, &'a str)];

/// Writes `files` into `repo` (and removes every other tracked file), commits them and points `refs/heads/snapshot` at the commit.
fn commit(repo: &Path, files: Files<'_>, msg: &str) -> String {
    for f in git(repo, &["ls-files"]).lines() {
        std::fs::remove_file(repo.join(f)).unwrap();
    }
    for (p, body) in files {
        let path = repo.join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();
    }
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "--allow-empty", "-m", msg]);
    let c = git(repo, &["rev-parse", "HEAD"]);
    git(repo, &["update-ref", "refs/heads/snapshot", &c]);
    c
}

/// A run's base and two copies of its work, as `ham pull` leaves them in the download directory: `<runId>-base.bundle`, and each copy
/// as a bundle of what the run changed, without what the base holds.
struct Downloads {
    dir: PathBuf,
    older: PathBuf,
    newer: PathBuf,
}

fn downloads(h: &Home, older: Files<'_>, newer: Files<'_>) -> Downloads {
    let repo = h.root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "# calc\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    let base = git(&repo, &["rev-parse", "HEAD"]);
    let dir = h.downloads.clone();
    let b = dir.join(format!("{RUN}-base.bundle"));
    git(
        &repo,
        &[
            "bundle",
            "create",
            "-q",
            b.to_str().unwrap(),
            "HEAD",
            "refs/heads/main",
        ],
    );
    let copy = |files: Files<'_>, name: &str| {
        commit(&repo, files, name);
        let p = dir.join(name);
        git(
            &repo,
            &[
                "bundle",
                "create",
                "-q",
                "--version=2",
                p.to_str().unwrap(),
                "refs/heads/snapshot",
                &format!("^{base}"),
            ],
        );
        p
    };
    let older = copy(
        older,
        &format!("{RUN}-before-refusal-01M95KF9RAHVKSQBZFCX0RKY10.bundle"),
    );
    let newer = copy(newer, &format!("{RUN}-snapshot-7.bundle"));
    Downloads { dir, older, newer }
}

const OLDER: Files<'static> = &[
    ("README.md", "# calc\n"),
    ("calc.py", "def add(a, b):\n    return a + b\n"),
    ("tests/__init__.py", ""),
    ("log.txt", "one\n"),
];
const NEWER: Files<'static> = &[
    ("README.md", "# calc\n"),
    ("calc.py", ""),
    ("tests/__init__.py", ""),
    ("tests/test_calc.py", ""),
    ("log.txt", "one\ntwo\n"),
];

fn h(label: &str) -> Home {
    // The command contacts no stage: the endpoint names a port nothing listens on.
    home_with("http://127.0.0.1:9", label, "ham-test")
}

fn names(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    v.sort();
    v
}

#[tokio::test]
async fn emptied_lists_the_files_that_are_empty_in_the_newer_copy_and_were_not_in_the_older() {
    let h = h("i923-emptied");
    let d = downloads(&h, OLDER, NEWER);
    let (older, newer) = (d.older.to_str().unwrap(), d.newer.to_str().unwrap());
    let before = names(&d.dir);
    let o = home::ham(&h, &["emptied", older, newer]).await;
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}{}",
        text(&o.stdout),
        text(&o.stderr)
    );
    let out = text(&o.stdout);
    assert_eq!(
        out.lines().next().unwrap(),
        "2 files are empty in the newer copy and were not in the older one:",
        "{out}"
    );
    assert!(
        out.contains("  calc.py (32 bytes in the older copy)\n"),
        "{out}"
    );
    assert!(
        out.contains("  tests/test_calc.py (not in the older copy)\n"),
        "{out}"
    );
    // Empty in both, or with content in the newer copy: not listed.
    assert!(!out.contains("__init__"), "{out}");
    assert!(!out.contains("log.txt"), "{out}");
    assert!(out.contains(&format!("Older     {older}")), "{out}");
    assert!(out.contains(&format!("Newer     {newer}")), "{out}");
    // The files given are not changed and nothing is left beside them.
    assert_eq!(before, names(&d.dir));

    let o = home::ham(&h, &["--json", "emptied", older, newer]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let lines = json_lines(&o);
    assert_eq!(lines.len(), 1, "{}", text(&o.stdout));
    let j = &lines[0];
    assert_eq!(j["older"], older);
    assert_eq!(j["newer"], newer);
    assert_eq!(j["olderCommit"].as_str().unwrap().len(), 40, "{j}");
    assert_eq!(j["newerCommit"].as_str().unwrap().len(), 40, "{j}");
    let emptied = j["emptied"].as_array().unwrap();
    assert_eq!(emptied.len(), 2, "{j}");
    assert_eq!(emptied[0]["path"], "calc.py");
    assert_eq!(emptied[0]["olderBytes"], 32);
    assert_eq!(emptied[1]["path"], "tests/test_calc.py");
    assert!(emptied[1]["olderBytes"].is_null(), "{j}");
}

#[tokio::test]
async fn emptied_says_so_when_no_file_was_emptied() {
    let h = h("i923-none");
    let d = downloads(&h, OLDER, OLDER);
    let o = home::ham(
        &h,
        &[
            "emptied",
            d.older.to_str().unwrap(),
            d.newer.to_str().unwrap(),
        ],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert_eq!(
        text(&o.stdout).lines().next().unwrap(),
        "No file is empty in the newer copy that was not empty in the older one."
    );
}

#[tokio::test]
async fn a_copy_without_its_base_names_the_way_out_and_base_names_it() {
    let h = h("i923-base");
    let d = downloads(&h, OLDER, NEWER);
    let base = d.dir.join(format!("{RUN}-base.bundle"));
    let moved = h.root.join("elsewhere.bundle");
    std::fs::rename(&base, &moved).unwrap();
    let (older, newer) = (d.older.to_str().unwrap(), d.newer.to_str().unwrap());
    let o = home::ham(&h, &["emptied", older, newer]).await;
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stdout));
    let err = text(&o.stderr);
    assert!(
        err.contains("needs the repository the run started from")
            && err.contains(&format!("{RUN}-base.bundle"))
            && err.contains("--base <file>"),
        "{err}"
    );
    let o = home::ham(
        &h,
        &["emptied", older, newer, "--base", moved.to_str().unwrap()],
    )
    .await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert!(text(&o.stdout).starts_with("2 files are empty"));
}

#[tokio::test]
async fn emptied_usage_errors_end_with_exit_code_2() {
    let h = h("i923-usage");
    for args in [
        vec!["emptied"],
        vec!["emptied", "a.bundle"],
        vec!["emptied", "a.bundle", "b.bundle", "c.bundle"],
        vec!["emptied", "a.bundle", "b.bundle", "--into", "x"],
    ] {
        let o = home::ham(&h, &args).await;
        assert_eq!(o.status.code(), Some(2), "{args:?}: {}", text(&o.stderr));
        assert!(
            text(&o.stderr).contains("usage:"),
            "{args:?}: {}",
            text(&o.stderr)
        );
    }
    // A file that is not there is no usage error: exit 1 with its name.
    let o = home::ham(
        &h,
        &["emptied", "/nonexistent/a.bundle", "/nonexistent/b.bundle"],
    )
    .await;
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stderr));
    assert!(text(&o.stderr).contains("/nonexistent/a.bundle"));
}

#[tokio::test]
async fn copies_named_relative_to_the_working_directory_are_read_there() {
    let h = h("i923-relative");
    let d = downloads(&h, OLDER, NEWER);
    let name = |p: &Path| p.file_name().unwrap().to_str().unwrap().to_string();
    let (older, newer) = (name(&d.older), name(&d.newer));
    // As a person types it in the download directory: the file names alone, and the base found beside them.
    let mut c = home::command(&h, &["emptied", &older, &newer], &[]);
    c.current_dir(&d.dir).stdin(std::process::Stdio::null());
    let o = c.output().await.unwrap();
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert!(
        text(&o.stdout).starts_with("2 files are empty"),
        "{}",
        text(&o.stdout)
    );
    // And a base named relative to the working directory.
    let base = format!("{RUN}-base.bundle");
    let mut c = home::command(&h, &["emptied", &older, &newer, "--base", &base], &[]);
    c.current_dir(&d.dir).stdin(std::process::Stdio::null());
    let o = c.output().await.unwrap();
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
}
