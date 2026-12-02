//! An installed review file is brought up to date the way the default rules file is. `pack::refresh_default_review` reads the embedded
//! list of the earlier defaults of `review.md` (`assets/default-review.history.json`, `pack::DEFAULT_REVIEW_HISTORY`): a file that holds
//! exactly one of them was never edited and is replaced by the current default (a new file renamed over the old name, with the old file's
//! mode); the current text is the same and is not written; any other file is the user's and is kept byte for byte; a link and a folder are
//! the user's whatever they hold. The compare is the default rules file's own (`pack::refresh_default_rules`, `tests/rules_history.rs`),
//! read under the review file's name. `tests/b1041_review_history.rs` holds the list true.
#![allow(clippy::unwrap_used)]

use ham_core::pack::{self, History, Installed};
use ham_core::rules::{DEFAULT_RULES_NAME, REVIEW_NAME, default_review_file};
use harness_protocol::direct::DEFAULT_REVIEW_PROMPT;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A scratch folder under the temp dir (set by the project's env.sh); like the other `ham` tests it is not removed by the test.
fn scratch(label: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "ham-review-refresh-{label}-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// (date, commit, text) of every recorded copy of `fixtures/rules/review-defaults.json`, oldest first and the current default last.
fn copies() -> Vec<(String, String, String)> {
    let raw = std::fs::read_to_string(repo().join("fixtures/rules/review-defaults.json")).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&raw).unwrap();
    doc["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["date"].as_str().unwrap().to_string(),
                f["commit"].as_str().unwrap().to_string(),
                f["text"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

/// The copies that are not the current default.
fn earlier() -> Vec<(String, String, String)> {
    let current = default_review_file();
    copies()
        .into_iter()
        .filter(|(_, _, text)| *text != current)
        .collect()
}

/// The file release 5.44 wrote.
fn release_5_44() -> String {
    copies()
        .into_iter()
        .find(|(_, commit, _)| commit == "a7fa791de")
        .unwrap()
        .2
}

/// The frontmatter `ham rules init` writes in front of the review prompt.
fn front() -> String {
    default_review_file()
        .strip_suffix(DEFAULT_REVIEW_PROMPT)
        .unwrap()
        .to_string()
}

fn history_naming(name: &str, old: &str, label: &str) -> String {
    format!(
        "{{\n  \"files\": {{\n    \"{name}\": {{\n      \"{}\": \"{label}\"\n    }}\n  }}\n}}\n",
        sha(old.as_bytes())
    )
}

fn names(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    out.sort();
    out
}

// ---- the embedded list ---------------------------------------------------------------------------------------------------------------

#[test]
fn b1041_the_embedded_list_is_the_file_on_disk_in_canonical_form() {
    let on_disk =
        std::fs::read_to_string(repo().join("crates/ham-core/assets/default-review.history.json"))
            .unwrap();
    assert_eq!(pack::DEFAULT_REVIEW_HISTORY, on_disk);
    let parsed = History::parse_dated(pack::DEFAULT_REVIEW_HISTORY).unwrap();
    assert_eq!(
        &parsed,
        History::default_review(),
        "the review file's history is the parsed file"
    );
    // Canonical: {"files": {"<path>": {"<sha256>": "<date>"}}}, keys sorted, two-space indent, one final newline.
    let mut files = serde_json::Map::new();
    for path in parsed.paths() {
        let mut hashes = serde_json::Map::new();
        for (digest, label) in parsed.hashes(path) {
            hashes.insert(digest.to_string(), label.into());
        }
        files.insert(path.to_string(), hashes.into());
    }
    let canonical =
        serde_json::to_string_pretty(&serde_json::json!({ "files": files })).unwrap() + "\n";
    assert_eq!(on_disk, canonical, "not in the canonical form");
    assert!(
        parsed.hashes(REVIEW_NAME).len() >= 4,
        "the four earlier texts of release 5.44 and before, and every later one"
    );
    for (digest, date) in parsed.hashes(REVIEW_NAME) {
        let parts: Vec<u32> = date.split('-').map(|n| n.parse().unwrap()).collect();
        assert!(
            parts.len() == 3
                && (2026..=2099).contains(&parts[0])
                && (1..=12).contains(&parts[1])
                && (1..=31).contains(&parts[2]),
            "{digest}: {date} is not a date"
        );
    }
}

#[test]
fn b1041_the_two_lists_stay_apart() {
    // Each list names its own file alone, and no review text is in the rules list: a review file never counts as an earlier rules file.
    assert_eq!(
        History::default_rules().paths().collect::<Vec<_>>(),
        vec![DEFAULT_RULES_NAME]
    );
    assert_eq!(
        History::default_review().paths().collect::<Vec<_>>(),
        vec![REVIEW_NAME]
    );
    for (_, commit, text) in copies() {
        assert_eq!(
            History::default_rules().earlier_version(DEFAULT_RULES_NAME, text.as_bytes()),
            None,
            "{commit}"
        );
        assert_eq!(
            History::default_review().earlier_version(DEFAULT_RULES_NAME, text.as_bytes()),
            None,
            "{commit}"
        );
    }
}

// ---- refreshing one installed file: the real list ------------------------------------------------------------------------------------

#[test]
fn b1041_an_unedited_copy_of_every_earlier_review_file_is_replaced_by_the_current_one() {
    let files = earlier();
    assert!(
        files.len() >= 4,
        "the four earlier texts of release 5.44 and before, and every later one"
    );
    for (date, commit, text) in files {
        let file = scratch("each").join(REVIEW_NAME);
        std::fs::write(&file, &text).unwrap();
        assert_eq!(
            pack::refresh_default_review(&file).unwrap(),
            Installed::Updated { was: date.clone() },
            "{commit}"
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            default_review_file(),
            "{commit}"
        );
        // The second call finds the current text and writes nothing.
        let before = std::fs::metadata(&file).unwrap().modified().unwrap();
        assert_eq!(
            pack::refresh_default_review(&file).unwrap(),
            Installed::Same
        );
        assert_eq!(
            std::fs::metadata(&file).unwrap().modified().unwrap(),
            before
        );
    }
}

#[test]
fn b1041_a_review_file_a_person_changed_is_kept_byte_for_byte() {
    let old = release_5_44();
    let front = front();
    let body = old.strip_prefix(front.as_str()).unwrap().to_string();
    let facts_line_end = old.find("\n1 Scope").unwrap();
    let edits: Vec<(&str, String)> = vec![
        ("a line of their own at the end", format!("{old}7 Mine.\n")),
        (
            "one blank at the end of a line",
            format!("{} {}", &old[..facts_line_end], &old[facts_line_end..]),
        ),
        (
            "no final line break",
            old.strip_suffix('\n').unwrap().to_string(),
        ),
        ("a second final line break", format!("{old}\n")),
        ("line ends of another system", old.replace('\n', "\r\n")),
        (
            "one line end of another system",
            old.replacen('\n', "\r\n", 1),
        ),
        ("a blank line in front", format!("\n{old}")),
        ("a byte order mark in front", format!("\u{feff}{old}")),
        ("a tab for one blank", old.replacen(' ', "\t", 1)),
        ("one letter changed", old.replacen("Scope", "scope", 1)),
        ("one point removed", {
            let start = old.find("\n5 ").unwrap();
            let end = old.find("\n6 ").unwrap();
            format!("{}{}", &old[..start], &old[end..])
        }),
        (
            "their own guard with the earlier default's body",
            format!("---\nguard_minutes: 45\n---\n{body}"),
        ),
        (
            "the key of the comment switched on",
            old.replacen("# guard_minutes", "guard_minutes", 1),
        ),
        (
            "the number of the comment changed",
            old.replacen("guard_minutes: 20", "guard_minutes: 30", 1),
        ),
        ("the frontmatter removed", body.clone()),
        ("an empty frontmatter", format!("---\n---\n{body}")),
        ("the frontmatter twice", format!("{front}{old}")),
        ("the text twice", format!("{old}{body}")),
        ("the frontmatter alone", front.clone()),
        ("the first half", old[..old.len() / 2].to_string()),
        ("an empty file", String::new()),
        ("blank lines only", "\n\n".to_string()),
        (
            "the current default with a line of their own",
            format!("{}Mine.\n", default_review_file()),
        ),
        (
            "an earlier default of the rules file",
            std::fs::read_to_string(
                repo().join("fixtures/lifecycle/baseline-rules/00-my-rules.md"),
            )
            .unwrap(),
        ),
    ];
    let dir = scratch("kept");
    let file = dir.join(REVIEW_NAME);
    for (what, text) in &edits {
        assert_ne!(text, &old, "{what}: the edit changes the text");
        std::fs::write(&file, text).unwrap();
        assert_eq!(
            pack::refresh_default_review(&file).unwrap(),
            Installed::KeptEdited,
            "{what}"
        );
        assert_eq!(
            std::fs::read(&file).unwrap(),
            text.as_bytes(),
            "{what}: byte for byte"
        );
        assert_eq!(names(&dir), [REVIEW_NAME], "{what}: no other file");
    }
}

// ---- refreshing one installed file: the compare itself, with a list made for the test ---------------------------------------------------

const OLD: &str = "---\n# guard_minutes: 20\n---\nReview it (an earlier default).\n";
const NEW: &str = "---\n# guard_minutes: 20\n---\nReview it (the current default).\n";

fn made_list() -> String {
    history_naming(REVIEW_NAME, OLD, "2026-10-31")
}

#[test]
fn b1041_a_file_equal_to_the_current_text_is_the_same_and_is_not_written() {
    let dir = scratch("same");
    let file = dir.join(REVIEW_NAME);
    std::fs::write(&file, NEW).unwrap();
    let before = std::fs::metadata(&file).unwrap().modified().unwrap();
    let list = made_list();
    let h = History::parse_dated(&list).unwrap();
    assert_eq!(
        pack::refresh_default_review_with(&h, &file, NEW).unwrap(),
        Installed::Same
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), NEW);
    assert_eq!(
        std::fs::metadata(&file).unwrap().modified().unwrap(),
        before
    );
}

#[test]
fn b1041_a_file_equal_to_an_earlier_text_is_replaced_with_its_mode_and_no_temporary_file() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("updated");
    let file = dir.join(REVIEW_NAME);
    std::fs::write(&file, OLD).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let list = made_list();
    let h = History::parse_dated(&list).unwrap();
    assert_eq!(
        pack::refresh_default_review_with(&h, &file, NEW).unwrap(),
        Installed::Updated {
            was: "2026-10-31".into()
        }
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), NEW);
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600,
        "the file keeps its mode"
    );
    assert_eq!(names(&dir), [REVIEW_NAME], "no temporary file is left");
    assert_eq!(
        pack::refresh_default_review_with(&h, &file, NEW).unwrap(),
        Installed::Same
    );
}

#[test]
fn b1041_the_replacement_is_a_new_file_under_the_old_name() {
    // The text goes to a new file that is renamed over the name. A second name of the old file (a hard link) keeps the old text, so the
    // old file was never written into: a stop in between leaves the old file or the new one whole.
    let dir = scratch("rename");
    let file = dir.join(REVIEW_NAME);
    std::fs::write(&file, OLD).unwrap();
    let second_name = dir.join("the-old-file");
    std::fs::hard_link(&file, &second_name).unwrap();
    let list = made_list();
    let h = History::parse_dated(&list).unwrap();
    assert_eq!(
        pack::refresh_default_review_with(&h, &file, NEW).unwrap(),
        Installed::Updated {
            was: "2026-10-31".into()
        }
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), NEW);
    assert_eq!(
        std::fs::read_to_string(&second_name).unwrap(),
        OLD,
        "the old file holds the old text: nothing was written into it"
    );
}

#[test]
fn b1041_an_edited_file_and_a_text_the_list_never_named_are_kept() {
    let list = made_list();
    let h = History::parse_dated(&list).unwrap();
    let dir = scratch("kept-made");
    let file = dir.join(REVIEW_NAME);
    for (what, text) in [
        ("edited", format!("{OLD}Mine.\n")),
        ("crlf", OLD.replace('\n', "\r\n")),
        ("trailing newline removed", OLD.trim_end().to_string()),
        (
            "a blank at a line's end",
            OLD.replacen("---\n", "--- \n", 1),
        ),
        ("unlisted", "Something else\n".to_string()),
        ("empty", String::new()),
    ] {
        std::fs::write(&file, &text).unwrap();
        assert_eq!(
            pack::refresh_default_review_with(&h, &file, NEW).unwrap(),
            Installed::KeptEdited,
            "{what}"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text, "{what}");
    }
}

#[test]
fn b1041_a_text_listed_under_another_file_name_is_not_an_earlier_review_file() {
    // The list is read under the review file's name: the same hash under the rules file's name replaces nothing.
    let list = history_naming(DEFAULT_RULES_NAME, OLD, "2026-10-31");
    let h = History::parse_dated(&list).unwrap();
    let file = scratch("other-name").join(REVIEW_NAME);
    std::fs::write(&file, OLD).unwrap();
    assert_eq!(
        pack::refresh_default_review_with(&h, &file, NEW).unwrap(),
        Installed::KeptEdited
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), OLD);
    // And the rules file's compare does not read the review file's name.
    let list = made_list();
    let h = History::parse_dated(&list).unwrap();
    let rules = scratch("other-name-rules").join(DEFAULT_RULES_NAME);
    std::fs::write(&rules, OLD).unwrap();
    assert_eq!(
        pack::refresh_default_rules_with(&h, &rules, NEW).unwrap(),
        Installed::KeptEdited
    );
    assert_eq!(std::fs::read_to_string(&rules).unwrap(), OLD);
}

#[test]
fn b1041_a_link_is_never_replaced_whatever_it_holds_and_a_folder_is_kept() {
    use std::os::unix::fs::symlink;
    let list = made_list();
    let h = History::parse_dated(&list).unwrap();
    let dir = scratch("link");
    let target = dir.join("dotfiles-review.md");
    std::fs::write(&target, OLD).unwrap();
    let link = dir.join(REVIEW_NAME);
    symlink(&target, &link).unwrap();
    assert_eq!(
        pack::refresh_default_review_with(&h, &link, NEW).unwrap(),
        Installed::KeptEdited,
        "a link of a dotfile manager is the user's"
    );
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), OLD);
    // A link whose target holds the current text is the same; a link to nothing is kept.
    std::fs::write(&target, NEW).unwrap();
    assert_eq!(
        pack::refresh_default_review_with(&h, &link, NEW).unwrap(),
        Installed::Same
    );
    let dangling = scratch("dangling").join(REVIEW_NAME);
    symlink(dir.join("not-there.md"), &dangling).unwrap();
    assert_eq!(
        pack::refresh_default_review_with(&h, &dangling, NEW).unwrap(),
        Installed::KeptEdited
    );
    let folder = scratch("folder").join(REVIEW_NAME);
    std::fs::create_dir(&folder).unwrap();
    assert_eq!(
        pack::refresh_default_review_with(&h, &folder, NEW).unwrap(),
        Installed::KeptEdited,
        "a folder where the file belongs is kept"
    );
}

#[test]
fn b1041_a_file_that_is_not_there_is_an_error_not_a_write() {
    let list = made_list();
    let h = History::parse_dated(&list).unwrap();
    let file = scratch("missing").join(REVIEW_NAME);
    assert!(pack::refresh_default_review_with(&h, &file, NEW).is_err());
    assert!(!file.exists(), "refreshing creates nothing");
}

#[test]
fn b1041_an_update_that_cannot_be_written_leaves_the_old_file_and_no_new_one() {
    use std::os::unix::fs::PermissionsExt;
    let list = made_list();
    let h = History::parse_dated(&list).unwrap();
    let dir = scratch("readonly");
    let file = dir.join(REVIEW_NAME);
    std::fs::write(&file, OLD).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    // A user who may write into a read-only folder (root) cannot show the failure; the check is skipped for them.
    let probe = dir.join(".probe");
    let can_write = std::fs::write(&probe, b"x").is_ok();
    if can_write {
        std::fs::remove_file(&probe).unwrap();
    } else {
        let said = pack::refresh_default_review_with(&h, &file, NEW).unwrap_err();
        assert!(
            said.contains(&dir.display().to_string()),
            "the sentence names the place: {said}"
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            OLD,
            "the old file is as it was"
        );
        assert_eq!(names(&dir), [REVIEW_NAME]);
    }
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
}
