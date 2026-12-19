//! Issue 1301: `ham rules init` brings an installed `continue.md` up to date the way it does the default rules file and
//! `review.md`. The default nudge now names the file in which agentd keeps the run's request (`$HAMH_TASK_FILE`), but `init` created
//! `continue.md` only where there was none and kept any file that was there, so a machine that ran `ham rules init` before kept the earlier
//! default "Re-read my request." (the first default of 2026-10-13 also sends nudges: `max_nudges: 3`). Now a `continue.md` that holds exactly
//! an earlier default (`crates/ham-core/assets/default-continue.history.json`, read by `pack::refresh_default_continue`) was never edited:
//! `init` replaces it and says `updated ... (was an earlier default; not edited by you)`. A file a person changed is kept byte for byte, with
//! the words of before. The real `ham` binary in a temp HOME; no network, no AWS credentials.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham_core::pack::History;
use ham_core::rules::{CONTINUE_NAME, DEFAULT_CONTINUE};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::process::{Command, Output};

/// Every earlier text of the default `continue.md` (`git show 99e52e4a0:crates/ham-core/assets/default-continue.md` and `git show
/// d7f23b77e:...`, both of 2026-10-13), with its SHA-256: the same list `crates/ham-core/tests/i1301_continue_default.rs` pins.
const EARLIER: &[(&str, &str, &str)] = &[
    (
        "99e52e4a0",
        "---\nmax_nudges: 3\n---\nRe-read my request. If anything is unmet, continue. If it is all done and the full tests pass, reply DONE and a summary.\n",
        "d6ed66b0c061ff61c6e53e57fb745c0bedf411a7ba10fd9fdd5b50574acc45a6",
    ),
    (
        "d7f23b77e",
        "---\nmax_nudges: 0\n---\nRe-read my request. If anything is unmet, continue. If it is all done and the full tests pass, reply DONE and a summary.\n",
        "e2cace36fb08600f3b988f646a71ef8bbe412c99339334c860d1e11e5b2dde4a",
    ),
];

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

struct Home {
    root: support::Scratch,
}

impl Home {
    fn new(label: &str) -> Home {
        Home {
            root: support::scratch(label),
        }
    }
    fn config_dir(&self) -> PathBuf {
        self.root.join(".config/ham")
    }
    fn continue_md(&self) -> PathBuf {
        self.config_dir().join(CONTINUE_NAME)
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
    /// A machine that ran `ham rules init` when `text` was the default nudge file: the file is there, nothing else.
    fn with_continue(&self, text: &[u8]) {
        std::fs::create_dir_all(self.config_dir()).unwrap();
        std::fs::write(self.continue_md(), text).unwrap();
    }
    /// The lines of the output that name the nudge file.
    fn continue_lines(&self, o: &Output) -> Vec<String> {
        let path = self.continue_md().display().to_string();
        out(o)
            .lines()
            .filter(|l| l.contains(&path))
            .map(str::to_string)
            .collect()
    }
    fn updated_line(&self) -> String {
        format!(
            "updated {} (was an earlier default; not edited by you)",
            self.continue_md().display()
        )
    }
    fn kept_line(&self) -> String {
        format!(
            "kept {} (already there; not changed)",
            self.continue_md().display()
        )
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

#[test]
fn d1301fix_the_earlier_defaults_are_the_texts_of_git_and_the_history_lists_them() {
    for (commit, text, digest) in EARLIER {
        assert_eq!(sha(text.as_bytes()), *digest, "{commit}");
        assert!(
            History::default_continue()
                .earlier_version(CONTINUE_NAME, text.as_bytes())
                .is_some(),
            "{commit}: the history lists it"
        );
        assert_ne!(*text, DEFAULT_CONTINUE, "{commit}");
    }
}

#[test]
fn d1301fix_rules_init_replaces_each_unedited_earlier_default_continue_md_and_says_so() {
    for (commit, text, _) in EARLIER {
        let h = Home::new("d1301fix-continue-earlier");
        h.with_continue(text.as_bytes());
        let o = h.run(&["rules", "init", "--no-skills"]);
        assert_eq!(code(&o), 0, "{commit}: {}{}", out(&o), err(&o));
        assert_eq!(
            std::fs::read_to_string(h.continue_md()).unwrap(),
            DEFAULT_CONTINUE,
            "{commit}: the file is the current default, which names the kept request"
        );
        assert_eq!(
            h.continue_lines(&o),
            [h.updated_line()],
            "{commit}: one line about the nudge file, the updated line:\n{}",
            out(&o)
        );
    }
}

#[test]
fn d1301fix_rules_init_keeps_an_edited_continue_md_byte_for_byte() {
    let h = Home::new("d1301fix-continue-edited");
    let edited = format!("{}Also keep the red records.\n", EARLIER[0].1);
    h.with_continue(edited.as_bytes());
    let mtime = std::fs::metadata(h.continue_md())
        .unwrap()
        .modified()
        .unwrap();
    let o = h.run(&["rules", "init", "--no-skills"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert_eq!(std::fs::read(h.continue_md()).unwrap(), edited.as_bytes());
    assert_eq!(
        std::fs::metadata(h.continue_md())
            .unwrap()
            .modified()
            .unwrap(),
        mtime,
        "the file was not written"
    );
    assert_eq!(h.continue_lines(&o), [h.kept_line()], "{}", out(&o));
}

#[test]
fn d1301fix_the_current_default_continue_md_is_kept_as_already_there() {
    let h = Home::new("d1301fix-continue-current");
    h.with_continue(EARLIER[1].1.as_bytes());
    assert_eq!(code(&h.run(&["rules", "init", "--no-skills"])), 0);
    assert_eq!(
        std::fs::read_to_string(h.continue_md()).unwrap(),
        DEFAULT_CONTINUE,
        "the first init brought the earlier default up to date"
    );
    let o = h.run(&["rules", "init", "--no-skills"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert_eq!(h.continue_lines(&o), [h.kept_line()], "{}", out(&o));
    assert_eq!(
        std::fs::read_to_string(h.continue_md()).unwrap(),
        DEFAULT_CONTINUE
    );
}

#[test]
fn d1301fix_a_link_to_an_earlier_continue_md_is_kept_and_its_target_is_not_written() {
    let h = Home::new("d1301fix-continue-link");
    std::fs::create_dir_all(h.config_dir()).unwrap();
    let target = h.root.join("dotfiles-continue.md");
    std::fs::write(&target, EARLIER[0].1).unwrap();
    std::os::unix::fs::symlink(&target, h.continue_md()).unwrap();
    let o = h.run(&["rules", "init", "--no-skills"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(
        std::fs::symlink_metadata(h.continue_md())
            .unwrap()
            .file_type()
            .is_symlink(),
        "still a link"
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), EARLIER[0].1);
    assert_eq!(h.continue_lines(&o), [h.kept_line()], "{}", out(&o));
}

#[test]
fn d1301fix_a_continue_md_that_cannot_be_read_stops_init_with_a_sentence() {
    use std::os::unix::fs::PermissionsExt;
    let h = Home::new("d1301fix-continue-unreadable");
    h.with_continue(EARLIER[0].1.as_bytes());
    std::fs::set_permissions(h.continue_md(), std::fs::Permissions::from_mode(0o000)).unwrap();
    // A user who may read a file without the permission (root) cannot show the failure; the check is skipped for them.
    if std::fs::read(h.continue_md()).is_err() {
        let o = h.run(&["rules", "init", "--no-skills"]);
        assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));
        assert!(
            err(&o).starts_with(&format!("ham: {}: ", h.continue_md().display())),
            "the sentence names the file: {}",
            err(&o)
        );
        assert!(h.continue_lines(&o).is_empty(), "{}", out(&o));
    }
    std::fs::set_permissions(h.continue_md(), std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        std::fs::read_to_string(h.continue_md()).unwrap(),
        EARLIER[0].1,
        "the file is as it was"
    );
}
