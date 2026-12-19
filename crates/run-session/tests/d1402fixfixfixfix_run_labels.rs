//! Issues 1402 and 1420, the callback pause: shipped text names issues, never the run that built or reviewed a change. The files git
//! tracks (a walk of the whole tree where there is no git) hold no `D1402`, `D1420` or `run D<digit>` outside the tests, the fixtures and
//! the records folder `.ham/`. Three files of the delivery crate, which this change does not own, still name the review of an earlier run;
//! their counts are held here and may only shrink.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

/// Folders that are build output, caches or the run records, never shipped text.
const SKIP: [&str; 9] = [
    ".git",
    ".ham",
    "target",
    "node_modules",
    ".pnpm-store",
    "cdk.out",
    "__pycache__",
    ".venv",
    "dist",
];
/// Folders of tests and test data: a test may name the review it pins.
const TESTS: [&str; 3] = ["tests", "test", "fixtures"];
/// Files outside the scope of this change that still name an earlier review by its run, with their count of lines.
const OUTSIDE: [(&str, usize); 3] = [
    ("crates/delivery/src/follow_up.rs", 1),
    ("crates/delivery/src/glob.rs", 1),
    ("crates/delivery/src/risk.rs", 3),
];

/// The lines of `bytes` that hold `D1402`, `D1420` or `run D` and a digit.
fn hits(bytes: &[u8]) -> usize {
    let found = |line: &[u8]| {
        line.windows(5).any(|w| w == b"D1402" || w == b"D1420")
            || line
                .windows(6)
                .any(|w| w.starts_with(b"run D") && w[5].is_ascii_digit())
    };
    bytes.split(|b| *b == b'\n').filter(|l| found(l)).count()
}

/// The variables that choose which repository git works on (a git hook sets some of them); the check runs git on the tree it names.
pub(crate) const REPOSITORY_VARIABLES: [&str; 6] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
];

/// `git -C <root>` with the repository variables of the caller removed.
pub(crate) fn git_in(root: &Path) -> std::process::Command {
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C").arg(root);
    for v in REPOSITORY_VARIABLES {
        cmd.env_remove(v);
    }
    cmd
}

/// The files of `root` whose text the check reads: the files git tracks when `root` holds `.git` (an untracked or ignored file, a local
/// log or a run's zip, is no shipped text), else a walk of the tree. Either way the skipped folders and the test folders are left out.
pub(crate) fn shipped_files(root: &Path) -> Vec<PathBuf> {
    if root.join(".git").exists() {
        let out = git_in(root)
            .args(["ls-files", "-z"])
            .output()
            .unwrap_or_else(|e| panic!("git ls-files: {e}"));
        assert!(out.status.success(), "git ls-files: {out:?}");
        return out
            .stdout
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).to_string())
            .filter(|rel| {
                let parts: Vec<&str> = rel.split('/').collect();
                parts[..parts.len() - 1]
                    .iter()
                    .all(|d| !SKIP.contains(d) && !TESTS.contains(d))
            })
            .map(|rel| root.join(rel))
            .filter(|p| p.is_file())
            .collect();
    }
    let mut files = vec![];
    walk(root, &mut files);
    files
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().to_string();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            if !SKIP.contains(&name.as_str()) && !TESTS.contains(&name.as_str()) {
                walk(&entry.path(), out);
            }
        } else if kind.is_file() {
            out.push(entry.path());
        }
    }
}

#[test]
fn d1402fixfixfixfix_shipped_text_names_no_run_label() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap();
    check_no_run_label(&root);
}

/// Issue 1402: the public tree holds far fewer shipped files than this one; the check holds on a small git tree of that shape.
#[test]
fn d1402fixfixfixfix_the_run_label_check_holds_on_a_small_tree() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let git = |args: &[&str]| {
        let out = git_in(&root).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    };
    git(&["init", "-q"]);
    std::fs::create_dir_all(root.join("crates/run-session/src")).unwrap();
    std::fs::create_dir_all(root.join("crates/run-session/tests")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
    std::fs::write(root.join("README.md"), "# issue 1402\n").unwrap();
    std::fs::write(
        root.join("crates/run-session/src/risk_model.rs"),
        "//! issue 762\n",
    )
    .unwrap();
    std::fs::write(root.join("crates/run-session/tests/t.rs"), "// a test\n").unwrap();
    git(&["add", "."]);
    check_no_run_label(&root);
}

/// The run-label check of the tree at `root`: the walk read the tree, and no shipped file names a run past its allowance.
fn check_no_run_label(root: &Path) {
    let root = root.to_path_buf();
    let files = shipped_files(&root);
    let read: Vec<String> = files
        .iter()
        .map(|f| {
            f.strip_prefix(&root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    for named in [
        "Cargo.toml",
        "README.md",
        "crates/run-session/src/risk_model.rs",
    ] {
        assert!(
            read.iter().any(|r| r == named),
            "TRIGGER PRESENT: the walk reads the tree ({named} is not in it)"
        );
    }
    let mut found = vec![];
    for file in files {
        let rel = file
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let n = hits(&std::fs::read(&file).unwrap());
        let allowed = OUTSIDE
            .iter()
            .find(|(p, _)| *p == rel)
            .map_or(0, |(_, n)| *n);
        if n > allowed {
            found.push(format!("{rel}: {n}"));
        }
    }
    found.sort();
    assert!(
        found.is_empty(),
        "shipped text names a run; name the issue instead ({} files): {found:?}",
        found.len()
    );
}

#[test]
fn d1402fixfixfixfix_the_run_label_pattern_finds_what_git_grep_finds() {
    assert_eq!(hits(b"Issue 1420 (the review of run D1402fixfix): x\n"), 1);
    assert_eq!(hits(b"a D1420 b\nReview of run D761 (finding 3)\n"), 2);
    assert_eq!(
        hits(b"issue 1420, the callback pause\nd1402fixfixfix_test\nrun Dx\n"),
        0
    );
}
