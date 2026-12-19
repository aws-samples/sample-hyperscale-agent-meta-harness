//! `ham rules init` and the review file. A new default of the review prompt reaches a machine that already has `review.md`.
//! `init` wrote the file once and kept whatever was there, and the client sends that file in place of the product's default: a changed
//! default reached new installs only. Now an installed `review.md` that holds exactly an earlier default
//! (`crates/ham-core/assets/default-review.history.json`; the recorded copies are the entries of `fixtures/rules/review-defaults.json`, taken
//! from git) was never edited, and `init` replaces it and says `updated ... (was an earlier default; not edited by you)`, as it does for the
//! default rules file (`tests/rules_default_refresh.rs`). A file a person changed is kept byte for byte, with the words of before. The real
//! `ham` binary in a temp HOME; no network, no AWS credentials.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham_core::rules::default_review_file;
use harness_protocol::direct::DEFAULT_REVIEW_PROMPT;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::PathBuf;
use std::process::{Command, Output};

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
    fn review_md(&self) -> PathBuf {
        self.config_dir().join("review.md")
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
    /// A machine that ran `ham rules init` when `text` was the default review file: the file is there, nothing else.
    fn with_review(&self, text: &[u8]) {
        std::fs::create_dir_all(self.config_dir()).unwrap();
        std::fs::write(self.review_md(), text).unwrap();
    }
    /// The visible and hidden names of the config folder, sorted.
    fn config_names(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.config_dir())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
    fn updated_line(&self) -> String {
        format!(
            "updated {} (was an earlier default; not edited by you)",
            self.review_md().display()
        )
    }
    fn kept_line(&self) -> String {
        format!(
            "kept {} (already there; not changed)",
            self.review_md().display()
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

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// (commit, text) of every recorded copy of the review file that is not the current default, oldest first.
fn earlier() -> Vec<(String, String)> {
    let raw = std::fs::read_to_string(repo().join("fixtures/rules/review-defaults.json")).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let current = default_review_file();
    doc["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["commit"].as_str().unwrap().to_string(),
                f["text"].as_str().unwrap().to_string(),
            )
        })
        .filter(|(_, text)| *text != current)
        .collect()
}

/// The file release 5.44 wrote.
fn release_5_44() -> String {
    earlier()
        .into_iter()
        .find(|(commit, _)| commit == "a7fa791de")
        .unwrap()
        .1
}

/// The lines of the output that name the review file.
fn review_lines(h: &Home, o: &Output) -> Vec<String> {
    let path = h.review_md().display().to_string();
    out(o)
        .lines()
        .filter(|l| l.contains(&path))
        .map(str::to_string)
        .collect()
}

#[test]
fn b1041_a_bare_init_replaces_the_unedited_review_file_of_release_5_44_and_says_so() {
    let h = Home::new("b1041-544");
    h.with_review(release_5_44().as_bytes());
    let o = h.run(&["rules", "init"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert_eq!(
        std::fs::read_to_string(h.review_md()).unwrap(),
        default_review_file(),
        "the file is the current default"
    );
    assert_eq!(
        review_lines(&h, &o),
        [h.updated_line()],
        "one line about the review file, the updated line:\n{}",
        out(&o)
    );
    // The rest of the install goes ahead beside it.
    assert!(h.config_dir().join("rules/10-lifecycle.md").exists());
    assert!(h.config_dir().join("continue.md").exists());
}

#[test]
fn b1041_every_earlier_review_file_is_replaced() {
    let files = earlier();
    assert!(
        files.len() >= 4,
        "the four earlier defaults of release 5.44 and before, and every later one"
    );
    for (commit, text) in files {
        let h = Home::new("b1041-each");
        h.with_review(text.as_bytes());
        let o = h.run(&["rules", "init", "--no-skills"]);
        assert_eq!(code(&o), 0, "{commit}: {}{}", out(&o), err(&o));
        assert_eq!(
            std::fs::read_to_string(h.review_md()).unwrap(),
            default_review_file(),
            "{commit}"
        );
        assert_eq!(review_lines(&h, &o), [h.updated_line()], "{commit}");
    }
}

#[test]
fn b1041_the_current_review_file_is_kept_as_already_there_and_a_second_init_changes_nothing() {
    let h = Home::new("b1041-current");
    h.with_review(release_5_44().as_bytes());
    assert_eq!(code(&h.run(&["rules", "init"])), 0);
    assert_eq!(
        std::fs::read_to_string(h.review_md()).unwrap(),
        default_review_file(),
        "the first init brought the earlier default up to date"
    );
    let mtime = std::fs::metadata(h.review_md())
        .unwrap()
        .modified()
        .unwrap();
    let o = h.run(&["rules", "init"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert_eq!(review_lines(&h, &o), [h.kept_line()], "{}", out(&o));
    assert_eq!(
        std::fs::read_to_string(h.review_md()).unwrap(),
        default_review_file()
    );
    assert_eq!(
        std::fs::metadata(h.review_md())
            .unwrap()
            .modified()
            .unwrap(),
        mtime,
        "the file was not written"
    );
    // A fresh home: created, as before.
    let fresh = Home::new("b1041-fresh");
    let o = fresh.run(&["rules", "init"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert_eq!(
        std::fs::read_to_string(fresh.review_md()).unwrap(),
        default_review_file()
    );
    let lines = review_lines(&fresh, &o);
    assert!(
        lines.len() == 1
            && lines[0].starts_with(&format!("created {}:", fresh.review_md().display())),
        "{lines:?}"
    );
}

#[test]
fn b1041_a_review_file_a_person_changed_is_kept_byte_for_byte_with_the_words_of_before() {
    let old = release_5_44();
    let front = default_review_file()
        .strip_suffix(DEFAULT_REVIEW_PROMPT)
        .unwrap()
        .to_string();
    let body = old.strip_prefix(front.as_str()).unwrap().to_string();
    let facts_line_end = old.find("\n1 Scope").unwrap();
    let edits: Vec<(&str, Vec<u8>)> = vec![
        (
            "a line of their own at the end",
            format!("{old}7 Mine.\n").into_bytes(),
        ),
        (
            "one blank at the end of a line",
            format!("{} {}", &old[..facts_line_end], &old[facts_line_end..]).into_bytes(),
        ),
        (
            "no final line break",
            old.strip_suffix('\n').unwrap().as_bytes().to_vec(),
        ),
        ("a second final line break", format!("{old}\n").into_bytes()),
        (
            "line ends of another system",
            old.replace('\n', "\r\n").into_bytes(),
        ),
        (
            "one line end of another system",
            old.replacen('\n', "\r\n", 1).into_bytes(),
        ),
        ("a blank line in front", format!("\n{old}").into_bytes()),
        (
            "a byte order mark in front",
            format!("\u{feff}{old}").into_bytes(),
        ),
        (
            "one letter changed",
            old.replacen("Scope", "scope", 1).into_bytes(),
        ),
        (
            "their own guard with the earlier default's body",
            format!("---\nguard_minutes: 45\n---\n{body}").into_bytes(),
        ),
        (
            "the key of the comment switched on",
            old.replacen("# guard_minutes", "guard_minutes", 1)
                .into_bytes(),
        ),
        ("the frontmatter removed", body.clone().into_bytes()),
        ("the text twice", format!("{old}{body}").into_bytes()),
        ("the frontmatter alone", front.clone().into_bytes()),
        ("an empty file", Vec::new()),
        ("bytes that are no text", vec![0xff, 0xfe, 0x00, 0x41]),
        (
            "the current default with a line of their own",
            format!("{}Mine.\n", default_review_file()).into_bytes(),
        ),
        (
            "an earlier default of the rules file",
            std::fs::read(repo().join("fixtures/lifecycle/baseline-rules/00-my-rules.md")).unwrap(),
        ),
        (
            "their own review",
            b"---\nguard_minutes: 45\n---\nMy review.\n".to_vec(),
        ),
    ];
    for (what, bytes) in edits {
        assert_ne!(bytes, old.as_bytes(), "{what}: the edit changes the text");
        let h = Home::new("b1041-edited");
        h.with_review(&bytes);
        let o = h.run(&["rules", "init", "--no-skills"]);
        assert_eq!(code(&o), 0, "{what}: {}{}", out(&o), err(&o));
        assert_eq!(
            std::fs::read(h.review_md()).unwrap(),
            bytes,
            "{what}: byte for byte"
        );
        assert_eq!(review_lines(&h, &o), [h.kept_line()], "{what}");
        assert!(
            !h.config_names().iter().any(|n| n.contains("ham-new")),
            "{what}: no temporary file: {:?}",
            h.config_names()
        );
    }
}

#[test]
fn b1041_an_empty_review_file_is_kept_and_show_still_refuses_it() {
    let h = Home::new("b1041-empty");
    h.with_review(b"");
    let o = h.run(&["rules", "init", "--no-skills"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert_eq!(std::fs::read(h.review_md()).unwrap(), b"");
    assert_eq!(review_lines(&h, &o), [h.kept_line()]);
    // What a run start says about such a file is unchanged: it is the user's to write or delete.
    let o = h.run(&["rules", "show"]);
    assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));
    assert!(
        err(&o).contains("review.md") && err(&o).contains("is empty"),
        "{}",
        err(&o)
    );
}

#[test]
fn b1041_a_link_to_an_earlier_review_file_is_kept_and_its_target_is_not_written() {
    let h = Home::new("b1041-link");
    std::fs::create_dir_all(h.config_dir()).unwrap();
    let target = h.root.join("dotfiles-review.md");
    std::fs::write(&target, release_5_44()).unwrap();
    symlink(&target, h.review_md()).unwrap();
    let o = h.run(&["rules", "init", "--no-skills"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(
        std::fs::symlink_metadata(h.review_md())
            .unwrap()
            .file_type()
            .is_symlink(),
        "still a link"
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), release_5_44());
    assert_eq!(review_lines(&h, &o), [h.kept_line()], "{}", out(&o));
    // A link to nothing and a folder where the file belongs are kept too, as before.
    let dangling = Home::new("b1041-dangling");
    std::fs::create_dir_all(dangling.config_dir()).unwrap();
    symlink(dangling.root.join("not-there.md"), dangling.review_md()).unwrap();
    let o = dangling.run(&["rules", "init", "--no-skills"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert_eq!(review_lines(&dangling, &o), [dangling.kept_line()]);
    assert!(
        std::fs::symlink_metadata(dangling.review_md())
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(!dangling.root.join("not-there.md").exists());
    let folder = Home::new("b1041-folder");
    std::fs::create_dir_all(folder.review_md()).unwrap();
    let o = folder.run(&["rules", "init", "--no-skills"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert_eq!(review_lines(&folder, &o), [folder.kept_line()]);
    assert!(folder.review_md().is_dir());
}

#[test]
fn b1041_the_other_install_forms_refresh_the_review_file_too() {
    for args in [
        vec!["rules", "init", "--pack", "none"],
        vec!["rules", "init", "--no-skills"],
        vec!["rules", "init", "--skills-as-rules"],
        vec!["rules", "init", "--skills"],
    ] {
        let h = Home::new("b1041-forms");
        h.with_review(release_5_44().as_bytes());
        let o = h.run(&args);
        assert_eq!(code(&o), 0, "{args:?}: {}{}", out(&o), err(&o));
        assert_eq!(
            std::fs::read_to_string(h.review_md()).unwrap(),
            default_review_file(),
            "{args:?}"
        );
        assert_eq!(review_lines(&h, &o), [h.updated_line()], "{args:?}");
    }
}

#[test]
fn b1041_the_replacement_keeps_the_mode_and_leaves_no_temporary_file() {
    let h = Home::new("b1041-mode");
    h.with_review(release_5_44().as_bytes());
    std::fs::set_permissions(h.review_md(), std::fs::Permissions::from_mode(0o600)).unwrap();
    let o = h.run(&["rules", "init", "--no-skills"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert_eq!(
        std::fs::read_to_string(h.review_md()).unwrap(),
        default_review_file(),
        "the file was replaced"
    );
    assert_eq!(
        std::fs::metadata(h.review_md())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(h.config_names(), ["continue.md", "review.md", "rules"]);
}

#[test]
fn b1041_after_the_update_the_next_run_sends_the_current_review_prompt() {
    let h = Home::new("b1041-show");
    let old = release_5_44();
    // The point on revert tests of the current default; the file release 5.44 wrote does not hold it.
    let point_5 = DEFAULT_REVIEW_PROMPT
        .lines()
        .find(|l| l.starts_with("5 "))
        .unwrap();
    assert!(
        !old.contains(point_5),
        "the earlier file holds the earlier point 5"
    );
    h.with_review(old.as_bytes());
    assert_eq!(code(&h.run(&["rules", "init", "--no-skills"])), 0);
    let o = h.run(&["rules", "show", "--json"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    let v: serde_json::Value = serde_json::from_str(&out(&o)).unwrap();
    assert_eq!(
        v["review"]["text"], DEFAULT_REVIEW_PROMPT,
        "the review member of the next run is the current default, byte for byte"
    );
    assert!(
        v["review"]["text"].as_str().unwrap().contains(point_5),
        "the next run sends the current point 5"
    );
}

#[test]
fn b1041_a_review_file_that_cannot_be_read_stops_init_with_a_sentence() {
    let h = Home::new("b1041-unreadable");
    h.with_review(release_5_44().as_bytes());
    std::fs::set_permissions(h.review_md(), std::fs::Permissions::from_mode(0o000)).unwrap();
    // A user who may read a file without the permission (root) cannot show the failure; the check is skipped for them.
    if std::fs::read(h.review_md()).is_err() {
        let o = h.run(&["rules", "init", "--no-skills"]);
        assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));
        let said = err(&o);
        assert!(
            said.starts_with(&format!("ham: {}: ", h.review_md().display())),
            "the sentence names the file: {said}"
        );
        assert!(
            review_lines(&h, &o).is_empty(),
            "no line claims the file was kept or updated: {}",
            out(&o)
        );
    }
    std::fs::set_permissions(h.review_md(), std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        std::fs::read_to_string(h.review_md()).unwrap(),
        release_5_44(),
        "the file is as it was"
    );
}

#[test]
fn b1041_a_replacement_that_cannot_be_written_leaves_the_old_file_whole() {
    let h = Home::new("b1041-readonly");
    // A machine that has everything `init` writes, with the review file of release 5.44.
    assert_eq!(code(&h.run(&["rules", "init", "--no-skills"])), 0);
    std::fs::write(h.review_md(), release_5_44()).unwrap();
    let names = h.config_names();
    std::fs::set_permissions(h.config_dir(), std::fs::Permissions::from_mode(0o555)).unwrap();
    // A user who may write into a read-only folder (root) cannot show the failure; the check is skipped for them.
    let probe = h.config_dir().join(".probe");
    let can_write = std::fs::write(&probe, b"x").is_ok();
    if can_write {
        std::fs::remove_file(&probe).unwrap();
    } else {
        let o = h.run(&["rules", "init", "--no-skills"]);
        assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));
        let said = err(&o);
        assert!(
            said.starts_with("ham: ") && said.contains(&h.config_dir().display().to_string()),
            "the sentence names the place: {said}"
        );
        assert!(
            !out(&o).contains(&h.updated_line()),
            "nothing claims an update: {}",
            out(&o)
        );
        assert_eq!(
            std::fs::read_to_string(h.review_md()).unwrap(),
            release_5_44(),
            "the old file is whole"
        );
        assert_eq!(h.config_names(), names, "no new file is left");
    }
    std::fs::set_permissions(h.config_dir(), std::fs::Permissions::from_mode(0o755)).unwrap();
}
