//! Issue 864, point 7, the `ham` half: on a backend that runs a newer version than main, `ham update --check` and `ham update` name the command
//! line that puts the stage on main's commit: `./setup.sh --update --revision <main's commit> --force-deploy` with the `--profile`, `--region`
//! and `--prefix` of this client (the profile and Region of its config, the folder its `bin` is in). The source is a git repository in a
//! scratch folder and the backend is the local `/v1` stand-in; no setup runs.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use std::path::{Path, PathBuf};
use support::{BackendHeader, Fake, REGION};

fn next(v: &str, by: u32) -> String {
    let (major, minor) = v.split_once('.').unwrap();
    format!("{major}.{:02}", minor.parse::<u32>().unwrap() + by)
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// A source whose main holds VERSION `version` and a stand-in setup that records that it ran. Returns the repository and its commit.
fn source(root: &Path, version: &str) -> (PathBuf, String) {
    let repo = root.join("source");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("VERSION"), format!("{version}\n")).unwrap();
    std::fs::write(
        repo.join("CHANGELOG.md"),
        format!("# Changelog\n\n## [Unreleased]\n\n## [{version}] - 2026-12-01\n\n- A change.\n"),
    )
    .unwrap();
    std::fs::write(
        repo.join("setup.sh"),
        "#!/bin/sh\ntouch \"$I864_RAN\"\nexit 0\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(
        repo.join("setup.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    git(&repo, &["add", "."]);
    git(
        &repo,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-q",
            "-m",
            "release",
        ],
    );
    let sha = git(&repo, &["rev-parse", "HEAD"]);
    (repo, sha)
}

/// A home whose config names the stand-in, the profile `stage-two` and the Region, with this build's `ham` in `<root>/my clients/bin`.
fn home(fake: &Fake, label: &str, repo: &Path) -> (PathBuf, PathBuf) {
    let root = support::scratch(label);
    std::fs::create_dir_all(root.join("config/ham")).unwrap();
    std::fs::create_dir_all(root.join("downloads")).unwrap();
    std::fs::write(
        root.join("config/ham/config.toml"),
        format!(
            "configVersion = 1\napiEndpoint = \"{}\"\nregion = \"{REGION}\"\nawsProfile = \"stage-two\"\nupdateSource = \"file://{}\"\n",
            fake.endpoint,
            repo.display()
        ),
    )
    .unwrap();
    let script = root.join("creds.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho '{{\"Version\": 1, \"AccessKeyId\": \"{}\", \"SecretAccessKey\": \"{}\", \"SessionToken\": \"{}\", \"Expiration\": \"2099-01-01T00:00:00Z\"}}'\n",
            support::AKID,
            support::SECRET,
            support::TOKEN
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        root.join("aws-config"),
        format!(
            "[profile stage-two]\ncredential_process = {}\nregion = {REGION}\n",
            script.display()
        ),
    )
    .unwrap();
    let bin = root.join("my clients").join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let ham = bin.join("ham");
    if std::fs::hard_link(env!("CARGO_BIN_EXE_ham"), &ham).is_err() {
        std::fs::copy(env!("CARGO_BIN_EXE_ham"), &ham).unwrap();
    }
    (root, ham)
}

async fn run(root: &Path, ham: &Path, args: &[&str]) -> std::process::Output {
    let mut cmd = tokio::process::Command::new(ham);
    cmd.env_clear()
        .args(args)
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("TMPDIR", std::env::temp_dir())
        .env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("HAMH_DOWNLOAD_DIR", root.join("downloads"))
        .env("AWS_CONFIG_FILE", root.join("aws-config"))
        .env("AWS_SHARED_CREDENTIALS_FILE", root.join("aws-credentials"))
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .env("I864_RAN", root.join("setup-ran"))
        .stdin(std::process::Stdio::null());
    for _ in 0..50 {
        match cmd.output().await {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            other => return other.unwrap(),
        }
    }
    panic!("{} stayed busy", ham.display())
}

#[tokio::test]
async fn i864_a_backend_newer_than_main_names_the_revision_of_main_with_the_profile_region_and_prefix()
 {
    let fake = Fake::start().await;
    let newest = next(ham::version::CLIENT, 1);
    *fake.faults.backend_header.lock().unwrap() =
        BackendHeader::Value(next(ham::version::CLIENT, 2));
    let root = support::scratch("i864-revision-src");
    let (repo, sha) = source(&root, &newest);
    let (home, ham) = home(&fake, "i864-revision", &repo);
    let prefix = ham
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .canonicalize()
        .unwrap();
    let want = format!(
        "In a clone of main, run: ./setup.sh --update --revision {sha} --force-deploy --profile stage-two --region {REGION} --prefix '{}' --stage live",
        prefix.display()
    );
    // the check names it
    let o = run(&home, &ham, &["update", "--check"]).await;
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(
        o.status.code(),
        Some(0),
        "{out}{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(
        out.contains("ham update would stop: the backend runs v"),
        "{out}"
    );
    assert!(
        out.contains(&want),
        "TRIGGER PRESENT: the check names the command line that puts this stage on main's commit: {out}"
    );
    assert_eq!(
        out.matches("./setup.sh").count(),
        1,
        "one command, not two: {out}"
    );
    // the update stops and names it too, and no setup runs
    let o = run(&home, &ham, &["update", "--yes"]).await;
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert_eq!(o.status.code(), Some(7), "{err}");
    assert!(err.contains(&want), "{err}");
    assert!(!home.join("setup-ran").exists(), "no setup ran");
}

/// Guard, green on the base too: one backend on main's version is up to date, and the check's lines keep their words.
#[tokio::test]
async fn i864_guard_a_backend_on_main_keeps_the_texts_of_the_check() {
    let fake = Fake::start().await;
    let root = support::scratch("i864-same-src");
    let (repo, sha) = source(&root, ham::version::CLIENT);
    let (home, ham) = home(&fake, "i864-same", &repo);
    let o = run(&home, &ham, &["update", "--check"]).await;
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(o.status.code(), Some(0), "{out}");
    let v = ham::version::CLIENT;
    let source = format!("file://{}", repo.display());
    assert_eq!(
        out,
        format!(
            "Installed: ham v{v} | backend v{v}\nNewest:    v{v} (commit {}, main of {source})\nUp to date.\n",
            &sha[..12]
        )
    );
    assert!(!out.contains("--revision"), "{out}");
}
