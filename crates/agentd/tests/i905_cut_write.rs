//! Issue 905, item 5: the all-or-nothing restore also refuses a file the checkout began to write and could not
//! finish (`workspace::prepare_from_bundle_state`).
//!
//! A checkout whose write of a file is cut, by a full disk (errno 28) or by a file-size limit, says `error: unable to write file <path>`
//! on its error output, leaves the part it wrote, keeps the file's index entry with empty stat data and still ends with exit 0. The
//! check of the restored tree read only the files that were missing, so such a tree was renamed into place with the file cut short, and
//! the next copy of the work would have committed it. Here the restore's `checkout` runs through a stand-in git that lowers the
//! file-size limit to 16 KiB and ignores `SIGXFSZ`, as a disk that fills does: the write fails with an error and git goes on.
//!
//! agentd starts `git` by name and a test cannot change its own search path, so the test starts itself once more with the stand-in
//! first on the path ([`second_process`], as `i933_git_held.rs` does). No sandboxed process is started.
//!
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::workspace::prepare_from_bundle_state;
use common::{git, python_calc, scratch};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// The run and the agent of these restores: made-up names.
const RUN: &str = "run905cut";
const AGENT: &str = "direct";

/// The variable that tells the second process that the stand-in leads its search path.
const STAND_IN_VAR: &str = "HAMH_I905_CUT_WRITE";

/// The file whose write is cut: larger than the limit the stand-in sets for a checkout.
const BIG: &str = "data/big.txt";
const BIG_BYTES: usize = 200_000;

/// The git of this machine's search path, before the stand-in leads it.
fn real_git() -> PathBuf {
    std::env::var_os("PATH")
        .and_then(|path| {
            std::env::split_paths(&path)
                .map(|dir| dir.join("git"))
                .find(|git| git.is_file() && !git.starts_with(std::env::temp_dir()))
        })
        .expect("git on the search path")
}

/// A `git` whose `checkout` writes no file larger than 16 KiB: the limit `ulimit -f 16` and `SIGXFSZ` ignored, so a write past it fails
/// with `EFBIG` and git goes on, as it does when a disk is full. Every other call is the real git as it is.
fn cutting_git(dir: &Path) -> PathBuf {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = format!(
        "#!/bin/sh\n\
         for a in \"$@\"; do\n\
         if [ \"$a\" = checkout ]; then trap '' XFSZ; ulimit -f 16; break; fi\n\
         done\n\
         exec '{}' \"$@\"\n",
        real_git().display()
    );
    let path = bin.join("git");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

/// In the first process the stand-in is made and the test starts itself once more with it first on the search path, waits for that
/// process and wants it to have passed; the answer is then `false`. In the second process the answer is `true`, and the test goes on.
fn second_process(test: &str) -> bool {
    if std::env::var_os(STAND_IN_VAR).is_some() {
        return true;
    }
    let dir = scratch("i905-cut-git");
    let bin = cutting_git(&dir);
    let search = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env("PATH", search)
        .env(STAND_IN_VAR, "1")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && text.contains("test result: ok. 1 passed"),
        "{test}, in the process whose search path leads with the stand-in git:\n{text}"
    );
    print!("{}", String::from_utf8_lossy(&out.stdout));
    false
}

/// The names in the folder `dir`, sorted; none when it is not there.
fn entries(dir: &Path) -> Vec<String> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = read
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The folder that holds the place of the checkout (`repo`) and the stage beside it (`repo.restoring`).
fn place(root: &Path) -> PathBuf {
    root.join(RUN).join(AGENT)
}

/// A repository of the python-calc fixture with a second commit that adds [`BIG`]: the good commit and the big one.
struct Lab {
    dir: PathBuf,
    repo: PathBuf,
    good: String,
    big: String,
}

fn lab(label: &str) -> Lab {
    let dir = scratch(label);
    let repo = python_calc(&dir);
    let good = git(&repo, &["rev-parse", "HEAD"]);
    std::fs::create_dir_all(repo.join("data")).unwrap();
    std::fs::write(repo.join(BIG), "a".repeat(BIG_BYTES)).unwrap();
    git(&repo, &["add", BIG]);
    git(
        &repo,
        &["commit", "-q", "-m", "a file larger than the limit"],
    );
    let big = git(&repo, &["rev-parse", "HEAD"]);
    Lab {
        dir,
        repo,
        good,
        big,
    }
}

/// A bundle of the branch `name` at `commit`, whole, with a HEAD that names that branch, as the run's own start bundle has one.
fn whole_bundle(l: &Lab, name: &str, commit: &str) -> PathBuf {
    git(&l.repo, &["branch", "-f", name, commit]);
    let path = l.dir.join(format!("{name}.bundle"));
    git(
        &l.repo,
        &["symbolic-ref", "HEAD", &format!("refs/heads/{name}")],
    );
    git(
        &l.repo,
        &["bundle", "create", path.to_str().unwrap(), "HEAD", name],
    );
    git(&l.repo, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    path
}

/// The refusal of a restore whose checkout was cut on [`BIG`]: it names that file, and nothing of the restore is left.
fn assert_refused_and_gone(why: &str, root: &Path) {
    assert!(
        why.contains(BIG),
        "the error names the file cut short: {why}"
    );
    assert!(
        !why.starts_with("git: git checkout"),
        "the refusal is agentd's check, not git's exit: {why}"
    );
    assert!(
        entries(&place(root)).is_empty(),
        "a tree with a file cut short is never moved into place: {:?}",
        entries(&place(root))
    );
}

/// A start bundle (no base) whose checkout is cut on one file larger than the write limit: the restore is refused with that file's
/// name, nothing is left in the place of the checkout or beside it, and the next call with a good bundle restores.
#[test]
fn d905fix_i905_a_restore_whose_checkout_write_is_cut_is_refused_and_names_the_file() {
    if !second_process(
        "i905_cut_write::d905fix_i905_a_restore_whose_checkout_write_is_cut_is_refused_and_names_the_file",
    ) {
        return;
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    let l = lab("i905-cut-alone");
    let big = whole_bundle(&l, "big", &l.big);
    let root = l.dir.join("ws");
    let first = rt.block_on(prepare_from_bundle_state(&root, RUN, AGENT, &big, None));
    let why = first
        .expect_err("TRIGGER PRESENT: the checkout could write only 16 KiB of a 200,000-byte file")
        .to_string();
    assert_refused_and_gone(&why, &root);

    let good = whole_bundle(&l, "good", &l.good);
    let (wt, fresh) = rt
        .block_on(prepare_from_bundle_state(&root, RUN, AGENT, &good, None))
        .expect("the next call restores the good bundle");
    assert!(fresh, "the next call made the checkout itself");
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD"]), l.good);
    assert_eq!(git(&wt.repo, &["status", "--porcelain"]), "");
    assert_eq!(entries(&place(&root)), ["repo"]);
}

/// The restore that takes the base first: a copy above the base whose checkout is cut on the big file is refused the same way.
#[test]
fn d905fix_i905_a_restore_above_the_base_whose_checkout_write_is_cut_is_refused() {
    if !second_process(
        "i905_cut_write::d905fix_i905_a_restore_above_the_base_whose_checkout_write_is_cut_is_refused",
    ) {
        return;
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    let l = lab("i905-cut-above");
    let base = whole_bundle(&l, "base", &l.good);
    git(&l.repo, &["branch", "-f", "copy", &l.big]);
    let copy = l.dir.join("copy.bundle");
    let range = format!("{}..copy", l.good);
    git(
        &l.repo,
        &["bundle", "create", copy.to_str().unwrap(), &range],
    );
    let root = l.dir.join("ws");
    let first = rt.block_on(prepare_from_bundle_state(
        &root,
        RUN,
        AGENT,
        &copy,
        Some(&base),
    ));
    let why = first
        .expect_err("TRIGGER PRESENT: the checkout could write only 16 KiB of a 200,000-byte file")
        .to_string();
    assert_refused_and_gone(&why, &root);
}

/// A file that git wrote whole but that reads as modified because of a line-ending rule (CRLF in the commit, `* text` added later) is
/// no file cut short: the restore is not refused, and the file holds the commit's own bytes.
#[tokio::test]
async fn d905fix_i905_a_crlf_file_written_whole_is_not_refused() {
    let dir = scratch("i905-crlf");
    let repo = python_calc(&dir);
    std::fs::write(repo.join("crlf.txt"), "a\r\nb\r\n").unwrap();
    git(&repo, &["add", "crlf.txt"]);
    git(&repo, &["commit", "-q", "-m", "crlf"]);
    std::fs::write(repo.join(".gitattributes"), "* text\n").unwrap();
    git(&repo, &["add", ".gitattributes"]);
    git(&repo, &["commit", "-q", "-m", "a line-ending rule"]);
    let head = git(&repo, &["rev-parse", "HEAD"]);
    let bundle = dir.join("crlf.bundle");
    git(
        &repo,
        &["bundle", "create", bundle.to_str().unwrap(), "HEAD", "main"],
    );
    let root = dir.join("ws");
    let (wt, fresh) = prepare_from_bundle_state(&root, RUN, AGENT, &bundle, None)
        .await
        .expect("a file written whole is no failure, whatever its line endings");
    assert!(fresh, "the call made the checkout itself");
    assert_eq!(git(&wt.repo, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        std::fs::read(wt.repo.join("crlf.txt")).unwrap(),
        b"a\r\nb\r\n"
    );
    assert_eq!(
        git(&wt.repo, &["status", "--porcelain"]),
        "M crlf.txt",
        "the case is the one of a file that reads as modified right after the checkout"
    );
}
