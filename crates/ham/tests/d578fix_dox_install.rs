//! The fixes of the review of run D578: the shipped DOX lint `references/dox_lint.py` of the skill `lifecycle-delivery` travels only with
//! `run.dox = hard`. Ruling 3: `ham rules init` with `on` or `off` after `hard` removes an unedited copy of the lint from `~/.config/ham/skills`
//! (its bytes the pack's) and prints one line that says so; an edited copy is kept and named. The real `ham` binary in a temp HOME; no network
//! and no AWS credentials.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

const LINT: &str = "lifecycle-delivery/references/dox_lint.py";
const PACK_LINT: &str = include_str!(
    "../../../lifecycle/pack/.agents/skills/lifecycle-delivery/references/dox_lint.py"
);

struct Home {
    root: PathBuf,
}

impl Home {
    fn new(label: &str) -> Home {
        static N: AtomicU64 = AtomicU64::new(0);
        let root = loop {
            let candidate = std::env::temp_dir().join(format!(
                "ham-d578fix-{label}-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos()),
                N.fetch_add(1, Ordering::SeqCst)
            ));
            match std::fs::create_dir(&candidate) {
                Ok(()) => break candidate,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => panic!("{}: {e}", candidate.display()),
            }
        };
        Home { root }
    }
    fn skills(&self) -> PathBuf {
        self.root.join(".config/ham/skills")
    }
    fn run(&self, args: &[&str]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ham"));
        cmd.env_clear();
        for (k, v) in std::env::vars() {
            if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
                cmd.env(k, v);
            }
        }
        cmd.args(args)
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &self.root)
            .env("TMPDIR", &self.root);
        cmd.stdin(std::process::Stdio::null()).output().unwrap()
    }
    fn ok(&self, args: &[&str]) -> String {
        let o = self.run(args);
        assert_eq!(code(&o), 0, "{args:?}: {}{}", out(&o), err(&o));
        out(&o)
    }
    fn set(&self, word: &str) {
        self.ok(&["config", "set", "run.dox", word]);
    }
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}
fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}
fn code(o: &Output) -> i32 {
    o.status.code().unwrap()
}

/// Every file below `dir` as (path relative to `dir`, bytes), in path order.
fn tree(dir: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(&p, root, out);
            } else {
                let rel = p.strip_prefix(root).unwrap().to_string_lossy().into_owned();
                out.push((rel, std::fs::read(&p).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

fn pack_without_lint() -> Vec<(String, Vec<u8>)> {
    let pack = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lifecycle/pack");
    let mut want = tree(&pack);
    let before = want.len();
    want.retain(|(p, _)| p != &format!(".agents/skills/{LINT}"));
    assert_eq!(want.len() + 1, before, "the pack holds the lint once");
    want
}

// ---- ruling 2: `ham lifecycle init` copies the lint only with hard -------------------------------------------------------------------

#[test]
fn d578fix_lifecycle_init_without_hard_writes_the_file_set_of_before_byte_for_byte() {
    for word in ["", "on", "off"] {
        let h = Home::new(if word.is_empty() { "repo-none" } else { word });
        if !word.is_empty() {
            h.set(word);
        }
        let repo = h.root.join("repo");
        let text = h.ok(&["lifecycle", "init", repo.to_str().unwrap()]);
        assert_eq!(
            tree(&repo),
            pack_without_lint(),
            "run.dox {word:?}: the pack without the lint, byte for byte"
        );
        assert!(!text.contains("dox_lint.py"), "{word:?}: {text}");
        let json = h.ok(&["lifecycle", "init", repo.to_str().unwrap(), "--json"]);
        let v: serde_json::Value = serde_json::from_str(json.trim()).unwrap();
        let paths: Vec<&str> = v["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths.len(), pack_without_lint().len(), "{paths:?}");
        assert!(
            !paths.iter().any(|p| p.ends_with("dox_lint.py")),
            "{paths:?}"
        );
    }
}

#[test]
fn d578fix_lifecycle_init_with_hard_also_writes_the_lint() {
    let h = Home::new("repo-hard");
    h.set("hard");
    let repo = h.root.join("repo");
    let text = h.ok(&["lifecycle", "init", repo.to_str().unwrap()]);
    assert!(
        text.lines()
            .any(|l| l == format!("  created .agents/skills/{LINT}")),
        "{text}"
    );
    let mut want = pack_without_lint();
    want.push((
        format!(".agents/skills/{LINT}"),
        PACK_LINT.as_bytes().to_vec(),
    ));
    want.sort();
    assert_eq!(
        tree(&repo),
        want,
        "every file of the pack, the lint included"
    );
}

#[test]
fn d578fix_lifecycle_init_with_a_bad_config_writes_no_lint_and_still_succeeds() {
    // A file with an error finding (a value of run.dox this build does not know) is no `hard`: the repository gets the default files.
    for text in [
        "configVersion = 1\n\n[run]\ndox = \"strict\"\n",
        "configVersion = 1\n\n[run]\ndox = \"hard\"\nno_such_key = 1\n",
    ] {
        let h = Home::new("repo-bad");
        let config = h.root.join(".config/ham/config.toml");
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(&config, text).unwrap();
        let repo = h.root.join("repo");
        h.ok(&["lifecycle", "init", repo.to_str().unwrap()]);
        assert_eq!(tree(&repo), pack_without_lint(), "{text:?}");
    }
}

// ---- ruling 3: going back from hard removes an unedited lint ------------------------------------------------------------------------

fn removed_line() -> String {
    format!("removed {LINT} (only run.dox hard installs it; not edited by you)")
}

fn kept_line() -> String {
    format!(
        "kept {LINT} (edited by you; not removed; a run sends it with your skills while it is there)"
    )
}

#[test]
fn d578fix_going_back_from_hard_removes_the_unedited_lint_and_says_so() {
    for back in ["on", "off"] {
        let h = Home::new(&format!("back-{back}"));
        h.set("hard");
        h.ok(&["rules", "init"]);
        let lint = h.skills().join(LINT);
        assert_eq!(std::fs::read_to_string(&lint).unwrap(), PACK_LINT);
        h.set(back);
        let text = h.ok(&["rules", "init"]);
        assert_eq!(
            text.lines().filter(|l| *l == removed_line()).count(),
            1,
            "hard to {back}: one line says the lint went: {text}"
        );
        assert!(!lint.exists(), "hard to {back}: the lint is gone");
        assert!(
            lint.parent().unwrap().join("dox-root.md").is_file(),
            "the starter stays"
        );
        // Nothing is left to remove: the next install says nothing about the lint.
        let again = h.ok(&["rules", "init"]);
        assert!(!again.contains("dox_lint.py"), "{again}");
    }
}

#[test]
fn d578fix_going_back_from_hard_keeps_an_edited_lint_and_names_it() {
    let h = Home::new("back-edited");
    h.set("hard");
    h.ok(&["rules", "init"]);
    let lint = h.skills().join(LINT);
    let mine = format!("{PACK_LINT}# my own rule\n");
    std::fs::write(&lint, &mine).unwrap();
    for back in ["off", "on"] {
        h.set(back);
        let text = h.ok(&["rules", "init"]);
        assert_eq!(
            text.lines().filter(|l| *l == kept_line()).count(),
            1,
            "{back}: the edited lint is named: {text}"
        );
        assert!(!text.contains(&removed_line()), "{text}");
        assert_eq!(std::fs::read_to_string(&lint).unwrap(), mine, "{back}");
    }
    // With hard again the edited lint is the user's, as before.
    h.set("hard");
    let text = h.ok(&["rules", "init"]);
    assert!(
        text.lines()
            .any(|l| l == format!("kept {LINT} (edited by you; not changed)")),
        "{text}"
    );
    assert_eq!(std::fs::read_to_string(&lint).unwrap(), mine);
}

#[test]
fn d578fix_a_lint_that_is_a_link_is_kept() {
    let h = Home::new("back-link");
    h.set("hard");
    h.ok(&["rules", "init"]);
    let lint = h.skills().join(LINT);
    let elsewhere = h.root.join("my-lint.py");
    std::fs::write(&elsewhere, PACK_LINT).unwrap();
    std::fs::remove_file(&lint).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &lint).unwrap();
    h.set("on");
    let text = h.ok(&["rules", "init"]);
    assert!(text.lines().any(|l| l == kept_line()), "{text}");
    assert!(
        std::fs::symlink_metadata(&lint)
            .unwrap()
            .file_type()
            .is_symlink(),
        "a link is the user's"
    );
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), PACK_LINT);
}
