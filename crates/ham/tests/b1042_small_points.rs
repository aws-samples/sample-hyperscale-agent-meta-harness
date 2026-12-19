//! Two small points of `ham rules init` and `ham rules edit` that the check left.
//!
//! The sentence of a replacement that cannot be written: an unedited earlier default of `review.md` or of `00-my-rules.md` is replaced
//! through a new file in the same folder. When that folder takes no new file, `ham rules init` ended with a sentence that named the hidden
//! new file (`.review.md.ham-new-<pid>-0`), which no person knows. The sentence now starts with the file itself.
//!
//! `ham rules edit` of a missing default file starts from init and dropped what init printed, so an unedited earlier default that init
//! brought up to date on that path changed without a line. The lines of that init are printed now (`created`, `kept`, `updated`); the exit
//! code and the `saved` line are as before, and an edit of a file that is there runs no init and prints the `saved` line alone.
//!
//! The real `ham` binary in a temp HOME; no network, no AWS credentials.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham_core::rules::{DEFAULT_RULES, default_review_file};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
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
    fn rules_dir(&self) -> PathBuf {
        self.config_dir().join("rules")
    }
    fn rules(&self) -> PathBuf {
        self.rules_dir().join("00-my-rules.md")
    }
    fn review_md(&self) -> PathBuf {
        self.config_dir().join("review.md")
    }
    fn run(&self, args: &[&str], env: &[(&str, &Path)]) -> Output {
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
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd.stdin(std::process::Stdio::null()).output().unwrap()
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

/// The review file release 5.44 wrote: an earlier default (`fixtures/rules/review-defaults.json`, the copy of the rename's commit).
fn review_of_release_5_44() -> String {
    let raw = std::fs::read_to_string(repo().join("fixtures/rules/review-defaults.json")).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&raw).unwrap();
    doc["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["commit"] == "a7fa791de")
        .unwrap()["text"]
        .as_str()
        .unwrap()
        .to_string()
}

/// An earlier default of the rules file: the oldest text of `fixtures/rules/default-earlier/`.
fn earlier_rules_default() -> Vec<u8> {
    let dir = repo().join("fixtures/rules/default-earlier");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    std::fs::read(dir.join(&names[0])).unwrap()
}

/// True when this user may not write into a folder of mode 0555 (root may, and cannot show the failure).
fn closed_for_writing(dir: &Path) -> bool {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let probe = dir.join(".probe");
    if std::fs::write(&probe, b"x").is_ok() {
        std::fs::remove_file(&probe).unwrap();
        return false;
    }
    true
}

fn open_again(dir: &Path) {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
}

// ---- the sentence of a replacement that cannot be written -------------------------------------------------------------------------------

#[test]
fn b1042_a_review_file_whose_replacement_cannot_be_written_is_named_in_the_sentence() {
    let h = Home::new("b1042-review-closed");
    assert_eq!(code(&h.run(&["rules", "init", "--pack", "none"], &[])), 0);
    let old = review_of_release_5_44();
    assert_ne!(old, default_review_file(), "an earlier default");
    std::fs::write(h.review_md(), &old).unwrap();
    if closed_for_writing(&h.config_dir()) {
        let o = h.run(&["rules", "init", "--pack", "none"], &[]);
        open_again(&h.config_dir());
        assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));
        let said = err(&o);
        assert!(
            said.starts_with(&format!("ham: {}: ", h.review_md().display())),
            "the sentence starts with review.md: {said}"
        );
        assert!(
            !said.contains("ham-new"),
            "the hidden new file is not named: {said}"
        );
        assert!(
            said.contains("os error"),
            "the system's reason is in the sentence: {said}"
        );
        assert_eq!(said.lines().count(), 1, "one sentence: {said}");
    }
    open_again(&h.config_dir());
    assert_eq!(
        std::fs::read_to_string(h.review_md()).unwrap(),
        old,
        "the old file is whole"
    );
}

#[test]
fn b1042_a_rules_file_whose_replacement_cannot_be_written_is_named_in_the_sentence() {
    let h = Home::new("b1042-rules-closed");
    let old = earlier_rules_default();
    assert_ne!(old, DEFAULT_RULES.as_bytes(), "an earlier default");
    std::fs::create_dir_all(h.rules_dir()).unwrap();
    std::fs::write(h.rules(), &old).unwrap();
    if closed_for_writing(&h.rules_dir()) {
        let o = h.run(&["rules", "init", "--pack", "none"], &[]);
        open_again(&h.rules_dir());
        assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));
        let said = err(&o);
        assert!(
            said.starts_with(&format!("ham: {}: ", h.rules().display())),
            "the sentence starts with the rules file: {said}"
        );
        assert!(
            !said.contains("ham-new"),
            "the hidden new file is not named: {said}"
        );
        assert!(
            said.contains("os error"),
            "the system's reason is in the sentence: {said}"
        );
        assert_eq!(said.lines().count(), 1, "one sentence: {said}");
    }
    open_again(&h.rules_dir());
    assert_eq!(
        std::fs::read(h.rules()).unwrap(),
        old,
        "the old file is whole"
    );
}

// ---- `ham rules edit` of a missing default file prints the lines of the init it runs --------------------------------------------------

impl Home {
    fn continue_md(&self) -> PathBuf {
        self.config_dir().join("continue.md")
    }
    /// An editor that changes nothing.
    fn quiet_editor(&self) -> PathBuf {
        self.script("quiet.sh", ":")
    }
    fn script(&self, name: &str, body: &str) -> PathBuf {
        // An editor line `sh '<path>'`: ham runs the editor with `sh -c`, so the script is read, never executed.
        let p = self.root.join(name);
        PathBuf::from(crate::support::script::shell_command(
            &p,
            &format!("#!/bin/sh\n{body}\n"),
        ))
    }
    fn edit(&self, which: &[&str]) -> Output {
        let editor = self.quiet_editor();
        let mut args = vec!["rules", "edit"];
        args.extend_from_slice(which);
        self.run(&args, &[("EDITOR", &editor)])
    }
}

fn lines(o: &Output) -> Vec<String> {
    out(o).lines().map(str::to_string).collect()
}

fn updated(path: &Path) -> String {
    format!(
        "updated {} (was an earlier default; not edited by you)",
        path.display()
    )
}

fn kept(path: &Path) -> String {
    format!("kept {} (already there; not changed)", path.display())
}

/// The lines `ham rules init --pack none` prints in a home of its own that holds the same files, with that home's path replaced by
/// this one's: what the init inside `ham rules edit` has to say.
fn init_lines_of_a_twin(h: &Home, label: &str, prepare: &dyn Fn(&Home)) -> Vec<String> {
    let twin = Home::new(label);
    prepare(&twin);
    let o = twin.run(&["rules", "init", "--pack", "none"], &[]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    out(&o)
        .lines()
        .map(|l| {
            l.replace(
                &twin.root.display().to_string(),
                &h.root.display().to_string(),
            )
        })
        .collect()
}

#[test]
fn b1042_edit_in_a_fresh_home_prints_the_created_lines_of_init_and_then_the_saved_line() {
    let h = Home::new("b1042-edit-fresh");
    let o = h.edit(&[]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    let said = lines(&o);
    let (last, before) = said.split_last().expect("the saved line at least");
    let init = init_lines_of_a_twin(&h, "b1042-edit-fresh-twin", &|_| {});
    assert_eq!(init.len(), 3, "init says one line per file: {init:?}");
    assert!(init.iter().all(|l| l.starts_with("created ")), "{init:?}");
    assert_eq!(before, &init[..], "the lines of init, as init prints them");
    assert!(
        last.starts_with(&format!("saved {} (", h.rules().display())),
        "the saved line is last: {said:?}"
    );
    assert_eq!(err(&o), "");
    assert_eq!(std::fs::read_to_string(h.rules()).unwrap(), DEFAULT_RULES);
}

#[test]
fn b1042_edit_says_when_it_brings_an_unedited_review_file_up_to_date() {
    let h = Home::new("b1042-edit-review-old");
    std::fs::create_dir_all(h.config_dir()).unwrap();
    std::fs::write(h.review_md(), review_of_release_5_44()).unwrap();
    // The default rules file is missing, so the edit starts from init, and init replaces the unedited review file.
    let o = h.edit(&[]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert_eq!(
        std::fs::read_to_string(h.review_md()).unwrap(),
        default_review_file(),
        "the review file is the current default"
    );
    let said = lines(&o);
    assert!(
        said.contains(&updated(&h.review_md())),
        "the update of review.md is said: {said:?}"
    );
    assert_eq!(
        said.len(),
        4,
        "three lines of init and the saved line: {said:?}"
    );
    assert!(said[3].starts_with("saved "), "{said:?}");
}

#[test]
fn b1042_edit_review_says_when_it_brings_an_unedited_rules_file_up_to_date() {
    let h = Home::new("b1042-edit-rules-old");
    std::fs::create_dir_all(h.rules_dir()).unwrap();
    std::fs::write(h.rules(), earlier_rules_default()).unwrap();
    // The review file is missing, so the edit starts from init, and init replaces the unedited default rules file.
    let o = h.edit(&["review"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert_eq!(std::fs::read_to_string(h.rules()).unwrap(), DEFAULT_RULES);
    let said = lines(&o);
    assert!(
        said.contains(&updated(&h.rules())),
        "the update of the rules file is said: {said:?}"
    );
    assert!(
        said.iter()
            .any(|l| l.starts_with(&format!("created {}: ", h.review_md().display()))),
        "{said:?}"
    );
    assert!(
        said.last()
            .is_some_and(|l| l.starts_with(&format!("saved {} (", h.review_md().display()))),
        "{said:?}"
    );
}

#[test]
fn b1042_edit_continue_says_what_init_kept_and_changes_no_file_a_person_edited() {
    let h = Home::new("b1042-edit-continue");
    let mine = "# My rules\n\n- Mine alone.\n";
    let my_review = format!("{}\nAnd one line of mine.\n", default_review_file());
    let prepare = |home: &Home| {
        std::fs::create_dir_all(home.rules_dir()).unwrap();
        std::fs::write(home.rules(), mine).unwrap();
        std::fs::write(home.review_md(), &my_review).unwrap();
    };
    prepare(&h);
    let o = h.edit(&["continue"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    let said = lines(&o);
    let (_, before) = said.split_last().expect("the saved line at least");
    let init = init_lines_of_a_twin(&h, "b1042-edit-continue-twin", &prepare);
    assert_eq!(before, &init[..], "the lines of init");
    assert_eq!(said.len(), 4, "{said:?}");
    assert!(
        said[0].starts_with(&format!(
            "kept {} (edited by you; not changed; ",
            h.rules().display()
        )),
        "{said:?}"
    );
    assert!(
        said[1].starts_with(&format!("created {}: ", h.continue_md().display())),
        "{said:?}"
    );
    assert_eq!(said[2], kept(&h.review_md()));
    assert!(
        said[3].starts_with(&format!("saved {} (", h.continue_md().display())),
        "{said:?}"
    );
    assert_eq!(std::fs::read_to_string(h.rules()).unwrap(), mine);
    assert_eq!(std::fs::read_to_string(h.review_md()).unwrap(), my_review);
}

#[test]
fn b1042_edit_of_a_file_that_is_there_runs_no_init_and_prints_the_saved_line_alone() {
    let h = Home::new("b1042-edit-there");
    assert_eq!(code(&h.run(&["rules", "init", "--pack", "none"], &[])), 0);
    // An earlier default beside the file that is edited stays as it is: no init runs, so nothing is brought up to date and nothing is said.
    std::fs::write(h.review_md(), review_of_release_5_44()).unwrap();
    let cases: [(&[&str], PathBuf); 3] = [
        (&[], h.rules()),
        (&["continue"], h.continue_md()),
        (&["review"], h.review_md()),
    ];
    for (which, file) in cases {
        let o = h.edit(which);
        assert_eq!(code(&o), 0, "{which:?}: {}{}", out(&o), err(&o));
        let said = lines(&o);
        assert_eq!(said.len(), 1, "{which:?}: {said:?}");
        assert!(
            said[0].starts_with(&format!("saved {} (", file.display())),
            "{which:?}: {said:?}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(h.review_md()).unwrap(),
        review_of_release_5_44(),
        "an edit of a file that is there replaces nothing"
    );
}

// ---- issue 1062: the default rules file named in full is the default rules file ----------------------------------------------------------

/// `ham rules edit 00-my-rules.md` of a missing file is the bare `ham rules edit`: it starts from init, prints its lines and opens the default
/// text, as `continue.md` and `review.md` named in full already did. It made an empty file and ran no init.
#[test]
fn i1062_edit_of_the_default_rules_file_named_in_full_starts_from_init_like_the_bare_form() {
    let h = Home::new("i1062-edit-full-name");
    let o = h.edit(&["00-my-rules.md"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert_eq!(
        std::fs::read_to_string(h.rules()).unwrap(),
        DEFAULT_RULES,
        "the default text, not an empty file"
    );
    let said = lines(&o);
    let (last, before) = said.split_last().expect("the saved line at least");
    let init = init_lines_of_a_twin(&h, "i1062-edit-full-name-twin", &|_| {});
    assert_eq!(before, &init[..], "the lines of init, as init prints them");
    assert!(
        last.starts_with(&format!("saved {} (", h.rules().display())),
        "the saved line is last: {said:?}"
    );
    assert!(h.continue_md().is_file() && h.review_md().is_file());
}

#[test]
fn i1062_edit_of_an_earlier_default_named_in_full_brings_the_review_file_up_to_date_and_says_so() {
    let h = Home::new("i1062-edit-full-name-review");
    std::fs::create_dir_all(h.config_dir()).unwrap();
    std::fs::write(h.review_md(), review_of_release_5_44()).unwrap();
    let o = h.edit(&["00-my-rules.md"]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert_eq!(
        std::fs::read_to_string(h.review_md()).unwrap(),
        default_review_file()
    );
    assert!(
        lines(&o).contains(&updated(&h.review_md())),
        "{:?}",
        lines(&o)
    );
}

#[test]
fn b1042_edit_of_a_new_named_rule_runs_no_init_and_prints_the_saved_line_alone() {
    let h = Home::new("b1042-edit-named");
    let editor = h.script("write.sh", r#"printf 'Named rule.\n' > "$1""#);
    let o = h.run(&["rules", "edit", "team.md"], &[("EDITOR", &editor)]);
    assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    let said = lines(&o);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("saved "), "{said:?}");
    assert!(!h.rules().exists() && !h.continue_md().exists() && !h.review_md().exists());
}

#[test]
fn b1042_edit_beside_rules_of_your_own_says_the_update_of_the_review_file_and_ends_as_before() {
    // The rules folder holds a file of the person's own and no default: init adds none, the editor has nothing to open and leaves nothing,
    // and the command ends with exit 1 as it did before. What init did on the way is said now.
    let h = Home::new("b1042-edit-own");
    std::fs::create_dir_all(h.rules_dir()).unwrap();
    std::fs::write(h.rules_dir().join("team.md"), "# Team rules\n").unwrap();
    std::fs::write(h.review_md(), review_of_release_5_44()).unwrap();
    let o = h.edit(&[]);
    assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));
    assert!(
        err(&o).contains("00-my-rules.md"),
        "the failure of before: {}",
        err(&o)
    );
    let said = lines(&o);
    assert_eq!(
        said.len(),
        3,
        "the lines of init and no saved line: {said:?}"
    );
    assert_eq!(
        said[0],
        format!(
            "kept {} (the rules directory already holds your own files; the default is not added)",
            h.rules().display()
        )
    );
    assert!(
        said[1].starts_with(&format!("created {}: ", h.continue_md().display())),
        "{said:?}"
    );
    assert_eq!(said[2], updated(&h.review_md()));
    assert_eq!(
        std::fs::read_to_string(h.review_md()).unwrap(),
        default_review_file()
    );
}

#[test]
fn b1042_edit_ends_as_init_ends_when_init_fails_and_the_editor_does_not_open() {
    let h = Home::new("b1042-edit-init-fails");
    std::fs::create_dir_all(h.config_dir()).unwrap();
    std::fs::write(h.review_md(), review_of_release_5_44()).unwrap();
    std::fs::set_permissions(h.review_md(), std::fs::Permissions::from_mode(0o000)).unwrap();
    let marker = h.root.join("editor-ran");
    let editor = h.script("mark.sh", &format!("mkdir {}", marker.display()));
    // A user who may read a file without the permission (root) cannot show the failure; the check is skipped for them.
    if std::fs::read(h.review_md()).is_err() {
        let o = h.run(&["rules", "edit"], &[("EDITOR", &editor)]);
        assert_eq!(code(&o), 1, "{}{}", out(&o), err(&o));
        assert!(
            err(&o).starts_with(&format!("ham: {}: ", h.review_md().display())),
            "{}",
            err(&o)
        );
        assert!(!marker.exists(), "the editor does not open");
        let said = lines(&o);
        assert_eq!(said.len(), 2, "what init did before it failed: {said:?}");
        assert!(
            said[0].starts_with(&format!("created {} (", h.rules().display())),
            "{said:?}"
        );
        assert!(
            said[1].starts_with(&format!("created {}: ", h.continue_md().display())),
            "{said:?}"
        );
    }
    std::fs::set_permissions(h.review_md(), std::fs::Permissions::from_mode(0o644)).unwrap();
}
