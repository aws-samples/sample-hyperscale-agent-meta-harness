//! Issue 1479: the branch fetch of the stage step takes its refspecs on standard input (`git fetch --stdin`), one `+<full>:<ref>` line each
//! in the order given and a line break after the last, so no list of branches meets the kernel's limit on a command line (E2BIG). The flags
//! and the remote's credential are those of `Git::fetch`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::credential::GitCredential;
use delivery::git::{Git, Remote};
use std::path::{Path, PathBuf};

/// A git that records its arguments (one per line), its standard input and whether the credential variables reached it, and answers 0.
const RECORDER: &str = r#"#!/bin/sh
d=${0%/*}
for a in "$@"; do printf '%s\n' "$a"; done > "$d/args"
cat > "$d/stdin"
if [ -n "$HAMH_GIT_USERNAME" ] && [ -n "$HAMH_GIT_PASSWORD" ]; then echo yes > "$d/cred"; fi
exit 0
"#;

fn recorder(root: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let dir = root.join("recorder");
    std::fs::create_dir_all(&dir).unwrap();
    let bin = dir.join("git");
    std::fs::write(&bin, RECORDER).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

#[tokio::test]
async fn i1479_the_fetch_passes_stdin_and_writes_one_refspec_line_each_in_order() {
    let tmp = tmp();
    let root = tmp.path();
    let bin = recorder(root);
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let repo = root.join("repo.git");
    std::fs::create_dir_all(&repo).unwrap();
    let n = std::process::id();
    let remote = Remote {
        url: root.join("remote.git").display().to_string(),
        credential: Some(GitCredential {
            username: format!("user-{n}-stand-in"),
            password: format!("pass-{n}-stand-in"),
        }),
    };
    let specs = [
        "+refs/heads/feat:refs/hamh/fetch/0",
        "+refs/heads/feat-2:refs/hamh/fetch/1",
        "+refs/heads/base/pkg-01:refs/hamh/fetch/2",
    ];
    Git::new(&bin, &home)
        .fetch_stdin(&repo, &remote, &specs)
        .await
        .unwrap();
    let dir = bin.parent().unwrap();
    let args = std::fs::read_to_string(dir.join("args")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    let at = args.iter().position(|a| *a == "fetch").unwrap();
    assert_eq!(
        &args[at..],
        &[
            "fetch",
            "-q",
            "--no-tags",
            "--no-write-fetch-head",
            "--stdin",
            remote.url.as_str()
        ],
        "{args:?}"
    );
    assert!(!args.iter().any(|a| a.starts_with("+refs/")), "{args:?}");
    assert_eq!(
        std::fs::read_to_string(dir.join("stdin")).unwrap(),
        format!("{}\n", specs.join("\n"))
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("cred")).unwrap(),
        "yes\n",
        "the credential reaches the fetch"
    );
}

/// The host's limit on the bytes of a command line and its environment, read when the test runs.
fn arg_max() -> usize {
    let out = std::process::Command::new("getconf")
        .arg("ARG_MAX")
        .output()
        .unwrap();
    String::from_utf8(out.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[tokio::test]
async fn i1479_a_list_of_refspecs_longer_than_the_command_line_limit_is_fetched_whole() {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let (work, shas) = work_repo(&root, "work", &[&[("app.py", "print('app')\n")]]);
    let remotes = root.join("remotes");
    std::fs::create_dir_all(&remotes).unwrap();
    let remote_dir = publish(&work, &remotes, "many-branches");
    // Names of 200 bytes and more: enough of them that their refspecs together pass the host's limit.
    let pad = "x".repeat(190);
    let limit = arg_max();
    let mut names: Vec<String> = Vec::new();
    let mut bytes = 0usize;
    while bytes <= limit + 4096 {
        let name = format!("refs/heads/b{:06}-{pad}", names.len());
        // The refspec `+<name>:refs/hamh/fetch/<i>` and the byte that ends it on a command line.
        bytes += format!("+{name}:refs/hamh/fetch/{}", names.len()).len() + 1;
        names.push(name);
    }
    let lines: String = names
        .iter()
        .map(|n| format!("create {n} {}\n", shas[0]))
        .collect();
    let mut child = std::process::Command::new("git")
        .args(["update-ref", "--stdin"])
        .current_dir(&remote_dir)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(lines.as_bytes())
            .unwrap();
    }
    assert!(child.wait().unwrap().success());
    let specs: Vec<String> = names
        .iter()
        .enumerate()
        .map(|(i, n)| format!("+{n}:refs/hamh/fetch/{i}"))
        .collect();
    let total: usize = specs.iter().map(|s| s.len() + 1).sum();
    assert!(total > limit, "{total} <= {limit}");
    let specs: Vec<&str> = specs.iter().map(String::as_str).collect();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let repo = root.join("local.git");
    let g = Git::new("git", &home);
    g.init_bare(&repo).await.unwrap();
    let remote = Remote::local(&remote_dir);
    g.fetch_stdin(&repo, &remote, &specs).await.unwrap();
    let got = git(
        &repo,
        &["for-each-ref", "--format=%(refname)", "refs/hamh/fetch/"],
    );
    assert_eq!(got.lines().count(), names.len());
    let last = format!("refs/hamh/fetch/{}", names.len() - 1);
    assert_eq!(git(&repo, &["rev-parse", &last]), shas[0]);
}
