//! Issue 1298: `ham update` and `ham update --check` work from any working folder, a read-only one included. With no download folder set
//! (no `HAMH_DOWNLOAD_DIR`, no `download_dir`) the download folder is the folder `ham` runs in; a look that installs nothing reads the newest
//! commit in a folder of its own under the temporary folder (`TMPDIR`) and removes it, and only an update that goes ahead clones the commit
//! into the download folder. A download folder that cannot be written stops such an update before anything changes, with one sentence that
//! names the folder and how to choose another, unless an earlier update's copy of the commit is already there (review of issue 1298). The tests run the compiled `ham` against the local `/v1` stand-in; the update source is a git
//! repository in a scratch folder (`file://`) and setup is a stand-in that records where it ran; nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use serde_json::Value;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use support::{AKID, BackendHeader, Fake, REGION, SECRET, TOKEN};

/// The version after this build's (`5.65` gives `5.66`).
fn newer() -> String {
    let (major, minor) = ham::version::CLIENT.split_once('.').unwrap();
    format!("{major}.{:02}", minor.parse::<u32>().unwrap() + 1)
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

/// The stand-in of `setup.sh --update`: it records its arguments, the folder it runs in and the commit there in `$I1298_RECORD`, then
/// installs a client that prints `ham v$I1298_VERSION` by a rename, as the real setup does.
const SETUP: &str = r#"#!/bin/sh
printf '%s\n' "$*" > "$I1298_RECORD"
pwd -P >> "$I1298_RECORD"
git rev-parse HEAD >> "$I1298_RECORD"
prefix=""
while [ $# -gt 0 ]; do
  case $1 in --prefix) prefix=$2; shift ;; esac
  shift
done
bin=$prefix/bin
ln "$bin/ham" "$bin/ham.prev" 2>/dev/null || cp -p "$bin/ham" "$bin/ham.prev"
printf '#!/bin/sh\necho "ham v%s"\n' "$I1298_VERSION" > "$bin/.ham.setup-new"
chmod 755 "$bin/.ham.setup-new"
mv -f "$bin/.ham.setup-new" "$bin/ham"
exit 0
"#;

/// A source repository whose main holds VERSION `version`, a changelog and the stand-in setup; returns its `file://` address and the commit.
fn source(root: &Path, version: &str) -> (String, String) {
    let repo = root.join("source");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("VERSION"), format!("{version}\n")).unwrap();
    std::fs::write(
        repo.join("CHANGELOG.md"),
        format!(
            "# Changelog\n\n## [Unreleased]\n\n## [{version}] - 2026-12-11\n\n- The newest change.\n\n## [{}] - 2026-12-01\n\n- An older change.\n",
            ham::version::CLIENT
        ),
    )
    .unwrap();
    let setup = repo.join("setup.sh");
    std::fs::write(&setup, SETUP).unwrap();
    std::fs::set_permissions(&setup, std::fs::Permissions::from_mode(0o755)).unwrap();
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
    (format!("file://{}", repo.display()), sha)
}

/// One caller: a home with a config that sets no download folder, the working folder `ham` runs in, its own temporary folder and the
/// record of the stand-in setup.
struct Caller {
    root: PathBuf,
    work: PathBuf,
    tmp: PathBuf,
    record: PathBuf,
    sha: String,
    newest: String,
}

impl Caller {
    fn new(fake: &Fake, label: &str) -> Caller {
        let root = support::scratch(label);
        let newest = newer();
        let (url, sha) = source(&root, &newest);
        let c = Caller {
            work: root.join("work"),
            tmp: root.join("tmp"),
            record: root.join("setup-record.txt"),
            root,
            sha,
            newest,
        };
        std::fs::create_dir_all(&c.work).unwrap();
        std::fs::create_dir_all(&c.tmp).unwrap();
        std::fs::create_dir_all(c.root.join("config/ham")).unwrap();
        // No downloadDir: the download folder is the folder ham runs in.
        std::fs::write(
            c.root.join("config/ham/config.toml"),
            format!(
                "configVersion = 1\napiEndpoint = \"{}\"\nregion = \"{}\"\nawsProfile = \"ham-test\"\nupdateSource = \"{url}\"\n",
                fake.endpoint, REGION
            ),
        )
        .unwrap();
        let script = c.root.join("creds.sh");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho '{{\"Version\": 1, \"AccessKeyId\": \"{AKID}\", \"SecretAccessKey\": \"{SECRET}\", \"SessionToken\": \"{TOKEN}\", \"Expiration\": \"2099-01-01T00:00:00Z\"}}'\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            c.root.join("aws-config"),
            format!(
                "[profile ham-test]\ncredential_process = {}\nregion = {REGION}\n",
                script.display()
            ),
        )
        .unwrap();
        std::fs::write(c.root.join("aws-credentials"), "").unwrap();
        c
    }

    /// This build's `ham` in `<root>/bin`, the layout setup installs: a hard link when the scratch folder is on the same volume, else a copy.
    fn installed(&self) -> PathBuf {
        let bin = self.root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let to = bin.join("ham");
        if std::fs::hard_link(env!("CARGO_BIN_EXE_ham"), &to).is_err() {
            std::fs::copy(env!("CARGO_BIN_EXE_ham"), &to).unwrap();
        }
        to
    }

    /// `program` with `args` in the folder `cwd`, in a clean environment with no download folder and `TMPDIR` the caller's own, with
    /// `extra` on top.
    async fn run(
        &self,
        program: &Path,
        cwd: &Path,
        args: &[&str],
        extra: &[(&str, &str)],
    ) -> std::process::Output {
        let mut cmd = tokio::process::Command::new(program);
        cmd.env_clear();
        for (k, v) in std::env::vars() {
            if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
                cmd.env(k, v);
            }
        }
        cmd.args(args)
            .current_dir(cwd)
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("TMPDIR", &self.tmp)
            .env("HOME", &self.root)
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("XDG_STATE_HOME", self.root.join("state"))
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("AWS_CONFIG_FILE", self.root.join("aws-config"))
            .env(
                "AWS_SHARED_CREDENTIALS_FILE",
                self.root.join("aws-credentials"),
            )
            .env("AWS_EC2_METADATA_DISABLED", "true")
            .env("I1298_RECORD", &self.record)
            .env("I1298_VERSION", &self.newest)
            .envs(extra.iter().copied())
            .stdin(std::process::Stdio::null());
        // A copy of the binary another test thread forked during may still be open for writing in that child until it execs: retry briefly.
        for _ in 0..50 {
            match cmd.output().await {
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
                other => return other.unwrap(),
            }
        }
        panic!("{} stayed busy", program.display())
    }

    /// The copy an update that goes ahead keeps: `ham-update-<12 of the commit>`.
    fn copy_name(&self) -> String {
        format!("ham-update-{}", &self.sha[..12])
    }

    /// A `PATH` whose `git` appends its arguments to `log` and then runs git itself.
    fn path_with_a_git_that_logs(&self, log: &Path) -> String {
        let tools = self.root.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        let git = tools.join("git");
        std::fs::write(
            &git,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\nexec \"{}\" \"$@\"\n",
                log.display(),
                on_path("git").display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        format!(
            "{}:{}",
            tools.display(),
            std::env::var("PATH").unwrap_or_default()
        )
    }
}

fn on_path(program: &str) -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join(program))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("{program} is not on PATH"))
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn left_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// `dir` made read-only (0555) while the value lives, and writable again when it is dropped, so the scratch folder can be removed.
struct ReadOnly(PathBuf);

impl ReadOnly {
    fn of(dir: &Path) -> ReadOnly {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let held = ReadOnly(dir.to_path_buf());
        // The test means something only for a caller the mode binds (a session started by SSM in /usr/bin is one).
        assert!(
            std::fs::create_dir(dir.join(".i1298-probe")).is_err(),
            "this test user can write into a 0555 folder (root?), so a read-only folder cannot be made here"
        );
        held
    }
}

impl Drop for ReadOnly {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
    }
}

/// A folder outside the scratch folder (the `/dev/shm` one of the other-file-system case), removed when the value is dropped, a panic
/// included, so a failing test leaves nothing behind there.
struct RemovedOnDrop(PathBuf);

impl Drop for RemovedOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const CHECK_JSON: [&str; 3] = ["update", "--check", "--json"];
const YES: [&str; 2] = ["update", "--yes"];

fn ham_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_ham"))
}

/// The report of issue 1298: `ham update --check --json` from a folder the caller cannot write answers (it failed with `git clone failed:
/// ... could not create work tree dir ... Permission denied`), and writes nothing there.
#[tokio::test]
async fn i1298_check_from_a_read_only_working_folder_answers_and_writes_nothing_there() {
    let fake = Fake::start().await;
    let c = Caller::new(&fake, "i1298-check-ro");
    let o = {
        let _ro = ReadOnly::of(&c.work);
        c.run(ham_bin(), &c.work, &CHECK_JSON, &[]).await
    };
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(
        o.status.code(),
        Some(0),
        "--check from a read-only working folder: {out}{err}"
    );
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["commit"], Value::String(c.sha.clone()), "{out}");
    assert_eq!(v["newest"], Value::String(c.newest.clone()), "{out}");
    assert_eq!(left_in(&c.work), Vec::<String>::new(), "the working folder");
    assert_eq!(
        left_in(&c.tmp),
        Vec::<String>::new(),
        "the look removed its folder in the temporary folder"
    );
}

/// `--check` from a writable working folder reads the commit under the temporary folder, never in the working folder, and leaves nothing in
/// either.
#[tokio::test]
async fn i1298_check_from_a_writable_working_folder_reads_under_the_temporary_folder_and_leaves_nothing()
 {
    let fake = Fake::start().await;
    let c = Caller::new(&fake, "i1298-check-rw");
    let log = c.root.join("git-log.txt");
    let path = c.path_with_a_git_that_logs(&log);
    let o = c
        .run(ham_bin(), &c.work, &CHECK_JSON, &[("PATH", &path)])
        .await;
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(o.status.code(), Some(0), "{out}{err}");
    assert!(out.contains(&c.sha), "{out}");
    let calls = std::fs::read_to_string(&log).unwrap();
    let clones: Vec<&str> = calls
        .lines()
        .filter(|l| l.split_whitespace().any(|w| w == "clone"))
        .collect();
    assert_eq!(clones.len(), 1, "{calls}");
    let under_tmp = format!("{}/.ham-update-", c.tmp.display());
    assert!(
        clones[0].contains(&under_tmp),
        "the look clones under the temporary folder {}: {}",
        c.tmp.display(),
        clones[0]
    );
    assert!(
        !clones[0].contains(&format!("{}/", c.work.display())),
        "the look does not clone in the working folder: {}",
        clones[0]
    );
    assert_eq!(left_in(&c.work), Vec::<String>::new(), "the working folder");
    assert_eq!(
        left_in(&c.tmp),
        Vec::<String>::new(),
        "the temporary folder"
    );
}

/// The folder a look left in the temporary folder (a `ham` killed while it read the commit) is removed by the next look when its process
/// runs no more; a look's folder whose process runs, and every other name, stay.
#[tokio::test]
async fn i1298_a_look_removes_what_an_earlier_look_left_in_the_temporary_folder() {
    let fake = Fake::start().await;
    let c = Caller::new(&fake, "i1298-sweep-tmp");
    let mut ended = std::process::Command::new("true").spawn().unwrap();
    let gone = ended.id();
    ended.wait().unwrap();
    let here = std::process::id();
    let left = format!(".ham-update-{gone}-1794653542885024410");
    std::fs::create_dir_all(c.tmp.join(&left).join("ham-update-0123456789ab/.git")).unwrap();
    let running = format!(".ham-update-{here}-1794653542885024411");
    std::fs::create_dir_all(c.tmp.join(&running).join("kept")).unwrap();
    std::fs::create_dir_all(c.tmp.join("someone-else").join("kept")).unwrap();
    let o = c.run(ham_bin(), &c.work, &CHECK_JSON, &[]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert_eq!(
        left_in(&c.tmp),
        vec![running, "someone-else".to_string()],
        "only the folder of the look whose process {gone} is gone was removed"
    );
}

/// An update that goes ahead clones the commit it installs into the download folder, which is the working folder when no download folder is
/// set, and setup runs in that copy; the temporary folder keeps nothing. With the temporary folder on another file system, where the look's
/// clone cannot be renamed into the download folder, the copy is made there all the same and gets the same checks.
#[tokio::test]
async fn i1298_an_update_that_goes_ahead_clones_into_the_download_folder() {
    let fake = Fake::start().await;
    *fake.faults.backend_header.lock().unwrap() = BackendHeader::Value(newer());
    let c = Caller::new(&fake, "i1298-ahead");
    let bin = c.installed();
    let o = c.run(&bin, &c.work, &YES, &[]).await;
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(o.status.code(), Some(0), "{out}{err}");
    assert!(
        out.contains(&format!(
            "Updated: ham v{} | backend v{}",
            c.newest, c.newest
        )),
        "{out}"
    );
    let copy = c.work.canonicalize().unwrap().join(c.copy_name());
    let record = std::fs::read_to_string(&c.record).unwrap();
    let lines: Vec<&str> = record.lines().collect();
    assert_eq!(
        lines[1],
        copy.display().to_string(),
        "setup ran in the copy in the download folder"
    );
    assert_eq!(lines[2], c.sha, "the copy holds the commit that was shown");
    assert_eq!(left_in(&c.work), vec![c.copy_name()]);
    assert_eq!(
        left_in(&c.tmp),
        Vec::<String>::new(),
        "the temporary folder"
    );

    // The temporary folder on another file system: the rename fails and the copy is cloned in the download folder again.
    let shm = Path::new("/dev/shm");
    let other = shm.is_dir()
        && std::fs::metadata(shm).unwrap().dev() != std::fs::metadata(&c.root).unwrap().dev();
    let tmp = shm.join(format!(
        "ham-i1298-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    if !other || std::fs::create_dir(&tmp).is_err() {
        println!(
            "I1298 NOT RUN: no writable /dev/shm on another file system than {}",
            c.root.display()
        );
        return;
    }
    // Review of issue 1298: the folder is outside the session's TMPDIR, so it is removed also when the test panics below.
    let _gone = RemovedOnDrop(tmp.clone());
    let c = Caller::new(&fake, "i1298-ahead-other-fs");
    let bin = c.installed();
    let o = c
        .run(&bin, &c.work, &YES, &[("TMPDIR", tmp.to_str().unwrap())])
        .await;
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    let tmp_left = left_in(&tmp);
    let _ = std::fs::remove_dir_all(&tmp);
    assert_eq!(o.status.code(), Some(0), "{out}{err}");
    let copy = c.work.canonicalize().unwrap().join(c.copy_name());
    let record = std::fs::read_to_string(&c.record).unwrap();
    let lines: Vec<&str> = record.lines().collect();
    assert_eq!(lines[1], copy.display().to_string());
    assert_eq!(lines[2], c.sha);
    assert_eq!(left_in(&c.work), vec![c.copy_name()]);
    assert_eq!(
        tmp_left,
        Vec::<String>::new(),
        "the temporary folder on the other file system"
    );
}

/// A set download folder behaves as before for an update that goes ahead: the copy is made there, setup runs in it, and the working
/// folder is not touched.
#[tokio::test]
async fn i1298_a_set_download_folder_keeps_the_copy_of_an_update_that_goes_ahead() {
    let fake = Fake::start().await;
    *fake.faults.backend_header.lock().unwrap() = BackendHeader::Value(newer());
    let c = Caller::new(&fake, "i1298-set-dl");
    let downloads = c.root.join("downloads");
    std::fs::create_dir_all(&downloads).unwrap();
    let bin = c.installed();
    let o = c
        .run(
            &bin,
            &c.work,
            &YES,
            &[("HAMH_DOWNLOAD_DIR", downloads.to_str().unwrap())],
        )
        .await;
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(o.status.code(), Some(0), "{out}{err}");
    let copy = downloads.canonicalize().unwrap().join(c.copy_name());
    let record = std::fs::read_to_string(&c.record).unwrap();
    assert_eq!(record.lines().nth(1).unwrap(), copy.display().to_string());
    assert_eq!(left_in(&downloads), vec![c.copy_name()]);
    assert_eq!(left_in(&c.work), Vec::<String>::new());
}

/// An update that would go ahead into a download folder it cannot write stops before anything changes: no question, no setup, no copy, the
/// running ham as it was, and one sentence that names the folder and how to choose another. Both when the folder is the working folder (no
/// download folder set) and when a setting names it.
#[tokio::test]
async fn i1298_an_unwritable_download_folder_stops_an_update_before_any_change_with_its_sentence() {
    let fake = Fake::start().await;
    *fake.faults.backend_header.lock().unwrap() = BackendHeader::Value(newer());
    let c = Caller::new(&fake, "i1298-unwritable");
    let bin = c.installed();
    let before = std::fs::read(&bin).unwrap();
    let named = c.root.join("downloads");
    std::fs::create_dir_all(&named).unwrap();
    let named_text = named.display().to_string();
    for (folder, extra) in [
        (c.work.clone(), vec![]),
        (
            named.clone(),
            vec![("HAMH_DOWNLOAD_DIR", named_text.as_str())],
        ),
    ] {
        let o = {
            let _ro = ReadOnly::of(&folder);
            c.run(&bin, &c.work, &YES, &extra).await
        };
        let (out, err) = (text(&o.stdout), text(&o.stderr));
        let shown = folder.display().to_string();
        assert_eq!(o.status.code(), Some(1), "{shown}: {out}{err}");
        let sentence = err
            .lines()
            .find(|l| l.contains("cannot be written"))
            .unwrap_or_else(|| panic!("no sentence about the download folder {shown}:\n{err}"));
        for words in [
            "ham update: the download folder ",
            shown.as_str(),
            "download_dir",
            "HAMH_DOWNLOAD_DIR",
            "Nothing was changed.",
        ] {
            assert!(
                sentence.contains(words),
                "{words:?} is missing from: {sentence}"
            );
        }
        assert!(!c.record.exists(), "setup did not run");
        assert_eq!(
            std::fs::read(&bin).unwrap(),
            before,
            "the running ham is as it was"
        );
        assert!(!bin.with_file_name("ham.prev").exists());
        assert_eq!(left_in(&folder), Vec::<String>::new(), "{shown}");
        assert_eq!(
            left_in(&c.tmp),
            Vec::<String>::new(),
            "the temporary folder"
        );
    }
}

/// Review of issue 1298: an earlier update's copy of the same commit is already in the download folder, and that folder can no longer be
/// written. The update needs no new folder there (the look reads the copy at its place and the checkout happens inside it), so it goes
/// ahead as before issue 1298: setup runs in that copy, and the download folder and the temporary folder gain nothing.
#[tokio::test]
async fn d1298fix_an_existing_copy_in_a_read_only_download_folder_still_updates() {
    let fake = Fake::start().await;
    *fake.faults.backend_header.lock().unwrap() = BackendHeader::Value(newer());
    let c = Caller::new(&fake, "d1298fix-existing-copy");
    let config = std::fs::read_to_string(c.root.join("config/ham/config.toml")).unwrap();
    let url = config
        .lines()
        .find_map(|l| l.strip_prefix("updateSource = "))
        .unwrap()
        .trim_matches('"')
        .to_string();
    // The copy an earlier update kept: a clone of the source in the download folder, which is the working folder here.
    git(&c.work, &["clone", "-q", "--", &url, &c.copy_name()]);
    let bin = c.installed();
    let o = {
        let _ro = ReadOnly::of(&c.work);
        c.run(&bin, &c.work, &YES, &[]).await
    };
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(
        o.status.code(),
        Some(0),
        "an existing copy in a read-only download folder: {out}{err}"
    );
    let copy = c.work.canonicalize().unwrap().join(c.copy_name());
    let record = std::fs::read_to_string(&c.record).unwrap();
    let lines: Vec<&str> = record.lines().collect();
    assert_eq!(
        lines[1],
        copy.display().to_string(),
        "setup ran in the copy that was there"
    );
    assert_eq!(lines[2], c.sha, "the copy holds the commit that was shown");
    assert_eq!(left_in(&c.work), vec![c.copy_name()]);
    assert_eq!(
        left_in(&c.tmp),
        Vec::<String>::new(),
        "the temporary folder"
    );
}

/// A temporary folder the caller cannot write stops a look with one line that names it and `TMPDIR`, and nothing is written in the working
/// folder; a `TMPDIR` the caller can write then lets the same check answer.
#[tokio::test]
async fn i1298_a_temporary_folder_that_cannot_be_written_is_named_with_tmpdir() {
    let fake = Fake::start().await;
    let c = Caller::new(&fake, "i1298-tmp-ro");
    let o = {
        let _ro = ReadOnly::of(&c.tmp);
        c.run(ham_bin(), &c.work, &CHECK_JSON, &[]).await
    };
    let err = text(&o.stderr);
    assert_eq!(o.status.code(), Some(1), "{err}");
    let line = err
        .lines()
        .find(|l| l.contains("temporary folder"))
        .unwrap_or_else(|| panic!("no line about the temporary folder:\n{err}"));
    assert!(
        line.contains(&c.tmp.display().to_string()) && line.contains("TMPDIR"),
        "{line}"
    );
    assert_eq!(left_in(&c.work), Vec::<String>::new());
    let o = c.run(ham_bin(), &c.work, &CHECK_JSON, &[]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
}

/// A download folder that a setting names and that does not exist yet is made by an update that goes ahead, below a parent the caller can
/// write, and holds the copy setup ran in. The clone the look made is moved there, so git clones once.
#[tokio::test]
async fn i1298_an_update_makes_a_download_folder_that_does_not_exist_yet() {
    let fake = Fake::start().await;
    *fake.faults.backend_header.lock().unwrap() = BackendHeader::Value(newer());
    let c = Caller::new(&fake, "i1298-dl-new");
    let downloads = c.root.join("not").join("yet");
    let log = c.root.join("git-log.txt");
    let path = c.path_with_a_git_that_logs(&log);
    let bin = c.installed();
    let o = c
        .run(
            &bin,
            &c.work,
            &YES,
            &[
                ("HAMH_DOWNLOAD_DIR", downloads.to_str().unwrap()),
                ("PATH", &path),
            ],
        )
        .await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert_eq!(left_in(&downloads), vec![c.copy_name()]);
    let record = std::fs::read_to_string(&c.record).unwrap();
    let copy = downloads.canonicalize().unwrap().join(c.copy_name());
    assert_eq!(record.lines().nth(1).unwrap(), copy.display().to_string());
    let calls = std::fs::read_to_string(&log).unwrap();
    let clones = calls
        .lines()
        .filter(|l| l.split_whitespace().any(|w| w == "clone"))
        .count();
    assert_eq!(
        clones, 1,
        "the look's clone was moved, not fetched twice:\n{calls}"
    );
}

/// A config with a `[[backend]]` table takes the update over every backend, which gained the same stop: a download folder it cannot write
/// stops it before any setup with the sentence, and a check of that config answers from the read-only working folder.
#[tokio::test]
async fn i1298_an_update_over_backend_tables_stops_on_an_unwritable_download_folder() {
    let fake = Fake::start().await;
    *fake.faults.backend_header.lock().unwrap() = BackendHeader::Value(newer());
    let c = Caller::new(&fake, "i1298-tables");
    let config = c.root.join("config/ham/config.toml");
    let text_before = std::fs::read_to_string(&config).unwrap();
    let source = text_before
        .lines()
        .find_map(|l| l.strip_prefix("updateSource = "))
        .unwrap()
        .to_string();
    std::fs::write(
        &config,
        format!(
            "configVersion = 1\nupdateSource = {source}\n\n[[backend]]\nalias = \"work\"\napiEndpoint = \"{}\"\nregion = \"{REGION}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint
        ),
    )
    .unwrap();
    let bin = c.installed();
    let (check, update) = {
        let _ro = ReadOnly::of(&c.work);
        (
            c.run(ham_bin(), &c.work, &CHECK_JSON, &[]).await,
            c.run(&bin, &c.work, &YES, &[]).await,
        )
    };
    assert_eq!(check.status.code(), Some(0), "{}", text(&check.stderr));
    let err = text(&update.stderr);
    assert_eq!(update.status.code(), Some(1), "{err}");
    let shown = c.work.display().to_string();
    assert!(
        err.lines()
            .any(|l| l.contains("cannot be written") && l.contains(&shown)),
        "{err}"
    );
    assert!(!c.record.exists(), "setup did not run");
    assert_eq!(left_in(&c.work), Vec::<String>::new());
}

/// The look's folder under the shared temporary folder is private: mode 0700 while git clones into it. A `git` on `PATH` writes the mode of
/// that folder to a file right after the clone, then runs as git.
#[tokio::test]
async fn i1298_the_look_folder_under_the_temporary_folder_is_private() {
    let fake = Fake::start().await;
    let c = Caller::new(&fake, "i1298-private");
    let seen = c.root.join("modes.txt");
    let tools = c.root.join("tools-mode");
    std::fs::create_dir_all(&tools).unwrap();
    let git = tools.join("git");
    std::fs::write(
        &git,
        format!(
            "#!/bin/sh\n\"{}\" \"$@\" || exit $?\nfor arg in \"$@\"; do\n  [ \"$arg\" = clone ] || continue\n  for d in \"{}\"/.ham-update-*; do stat -c '%a' \"$d\" >> \"{}\"; done\ndone\n",
            on_path("git").display(),
            c.tmp.display(),
            seen.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        tools.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let o = c
        .run(ham_bin(), &c.work, &CHECK_JSON, &[("PATH", &path)])
        .await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    assert_eq!(
        std::fs::read_to_string(&seen).unwrap().trim(),
        "700",
        "the mode of the look's folder while it read the commit"
    );
}

/// `ham help update` says where the look reads and where an update clones: it names the temporary folder's variable and both ways to choose
/// the download folder, which the help before issue 1298 named none of.
#[tokio::test]
async fn i1298_the_help_of_ham_update_says_where_the_look_reads_and_where_an_update_clones() {
    let fake = Fake::start().await;
    let c = Caller::new(&fake, "i1298-help");
    let o = c.run(ham_bin(), &c.work, &["help", "update"], &[]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let help = text(&o.stdout);
    for name in ["TMPDIR", "download_dir", "HAMH_DOWNLOAD_DIR"] {
        assert!(help.contains(name), "{name} is missing from: {help}");
    }
}

/// The text of the section under `heading` of the user guide, blanks squeezed.
fn guide_section(heading: &str) -> String {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/user-guide.md");
    let guide = std::fs::read_to_string(path).unwrap();
    let mut out = String::new();
    let mut level = 0;
    for line in guide.lines() {
        let hashes = line.bytes().take_while(|b| *b == b'#').count();
        let title = line.trim_start_matches('#').trim();
        if level == 0 {
            if hashes > 0 && title == heading {
                level = hashes;
            }
            continue;
        }
        if hashes > 0 && hashes <= level && line.as_bytes().get(hashes) == Some(&b' ') {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    assert!(level > 0, "the guide has no section {heading:?}");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The guide's `ham update` section says where the look reads and where an update clones: it names the temporary folder's variable and both
/// ways to choose the download folder, which it named none of before issue 1298.
#[test]
fn i1298_the_guide_says_where_the_look_reads_and_where_an_update_clones() {
    let body = guide_section("Update with ham update");
    for name in ["`TMPDIR`", "`download_dir`", "`HAMH_DOWNLOAD_DIR`"] {
        assert!(body.contains(name), "{name} is missing from: {body}");
    }
}

/// Review of issue 1298: the guide claimed that a plain `ham update` works from any folder, which an update that goes ahead from a folder
/// it cannot write disproves (exit 1, `i1298_an_unwritable_download_folder_stops_an_update_before_any_change_with_its_sentence`). Only the
/// check works from any folder, so the section never puts the update itself in that claim.
#[test]
fn d1298fix_the_guide_does_not_say_that_an_update_works_from_any_folder() {
    let body = guide_section("Update with ham update");
    for claim in [
        "`ham update` and `ham update --check` work from any folder",
        "`ham update` works from any folder",
    ] {
        assert!(!body.contains(claim), "the guide still says {claim:?}");
    }
}
