//! The list of the earlier texts of the default review file is held true. `assets/default-review.history.json` lists, for
//! `review.md`, the SHA-256 of every text `ham rules init` wrote as the review file before the current one (the frontmatter and the review
//! prompt of that commit) and the date that text became the default. `ham rules init` reads it: an installed `review.md` equal to one of
//! those texts was never edited and is replaced by the current default (`tests/b1041_review_refresh.rs`). The list has the form of the
//! default rules' list (`assets/default-rules.history.json`, `tests/rules_history.rs`) and is read here by the same parser.
//!
//! The recorded copies are the entries of `fixtures/rules/review-defaults.json`, taken from git: every text the review file has had, the
//! current one last. A change of the default cannot forget the text it replaces: the new text must be ADDED there (the first test), every
//! copy that is not the current one must be in the list (the second), and no copy may leave or change (`RECORDED`, the third).
#![allow(clippy::unwrap_used)]

use ham_core::pack::History;
use ham_core::rules::{REVIEW_NAME, default_review_file, parse_review};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

/// Every text the review file has had, oldest first: the date it became the default, the commit that made it so, the SHA-256 of the file
/// `ham rules init` wrote (107 bytes of frontmatter, then the review prompt) and the SHA-256 of the review prompt alone, both read from git
/// at that commit. NEVER REMOVE OR CHANGE A LINE: a machine may still hold that text. A new default ADDS a line at the end.
const RECORDED: &[(&str, &str, &str, &str)] = &[
    (
        "2026-10-25",
        "707e5eb1f",
        "a923f9d71b5850b7ed0e3b58ec90d2b8770f8bba531c199a85f004afc19c9318",
        "97b4a8b95b8aa9db18dfc49e82d69f57e47b9ccdf8bb405483d32892741b5ffb",
    ),
    (
        "2026-10-25",
        "92125cb6f",
        "bb2c2b8ea10f416d16569a1566ce360e11396525f8f045fcfc296f1f55c29a7f",
        "c2029fd03ff48a1a9e0eee85f1afd0e05a96aabadf1e551af63757887fc01a64",
    ),
    (
        "2026-10-27",
        "4ea41ce00",
        "2446967ced4d41aff9f3ce2b8ede23ed59c7be4aa992403ef99dc1cbe0bf098e",
        "2cb14d80e667c0694658313f1d2f4d79c1d24fbbac512e67ebe1a9720be1a0ea",
    ),
    (
        "2026-10-31",
        "a7fa791de",
        "380ccced05db874a3c860841453f912a287d326a9c3fd5c69167041d1e2c4361",
        "0d0277be9432dc8e235f179f098488eff0d772d349bce04f612848781d338f4b",
    ),
    (
        "2026-12-01",
        "1129b1fb3",
        "a58ac962b02eeccad19f35bc32d66ff492e34fefcf85595cfdaf61ac82b0c197",
        "91c4c7f466dc3f21cb08565202925d9f2e64dd0f24708ddf0f710001c386320a",
    ),
    (
        "2026-12-04",
        "0cedaaed6",
        "f62db484fc18d7a2aedba22ffed4e7ac66587aa893f1306e40265e62e23660d8",
        "00a94a7ed38c2b8f347397c6113b29431d0ce7e6bb70a13312e93901cf35c825",
    ),
    (
        "2026-12-04",
        "7e114a04b",
        "8956d5ed8fef5ff0424a3963ee4c1b7d0e37a9d00247ba972c874d6979411257",
        "08968f7131c218559a9243bedaf302fc1936df03e6f2c2dc6c239032705ba0d1",
    ),
    (
        "2026-12-10",
        "6ffee0d45",
        "4eed378c9166f25aafde2fe70408c936f7533c4bcce8b9d5e103a040cfd3c281",
        "70cd27b12f9cdb42cf377f6b5852b242d004362035037b274bc28eecdd4dc275",
    ),
    (
        "2026-12-10",
        "0fd10c1ce",
        "ce8c7221f5bdc48aac1e14f88b2eb76232c35632d5fbe895dec9cd4429c97991",
        "8ce13e83ff6ccc0f7b52f7c7575b99de51e7c136f61c599122ed4745fd277bf9",
    ),
    (
        "2026-12-11",
        "cb04bcdbd",
        "81f0707e4fec648ae972197d617778d0b7901b65e28107dc53d16459ab506106",
        "03e524c849de91f9bec7ae36e8029d17374fe98a6ff9be9b64c2d522fa144f45",
    ),
    (
        "2026-12-12",
        "ecc4e1f02",
        "99fe848a34c1b65b1f5c18bb98561d5463f5cd5b2561f7915fd77aa5f646462e",
        "70241f41e188acd42414a44d4f7ab0423160df81f28370890b9805737ceaf12d",
    ),
];

/// What to do when the default review file changes; every failure of the three keeper tests ends with it.
const WHAT_TO_DO: &str = "The default review file changed (the review prompt DEFAULT_REVIEW_PROMPT of crates/harness-protocol/src/direct_review.rs, or the \
     frontmatter of ham_core::rules::default_review_file). Do three things, and remove nothing: (1) ADD the new file text as a new last entry of \
     `files` in fixtures/rules/review-defaults.json (date, commit, releases, sha256, text) and leave every entry that is there; (2) add the \
     SHA-256 of the text it replaces, with the date that text became the default, to crates/ham-core/assets/default-review.history.json; \
     (3) add a line for the new text at the end of RECORDED in crates/ham-core/tests/b1041_review_history.rs. Without that, `ham rules init` \
     leaves the old review prompt on every machine that has it.";

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// One recorded copy of `fixtures/rules/review-defaults.json`.
struct Copy {
    date: String,
    commit: String,
    sha256: String,
    text: String,
}

/// The recorded copies, in the file's order (oldest first, the current default last).
fn copies() -> Vec<Copy> {
    let path = repo().join("fixtures/rules/review-defaults.json");
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "{}: {e}. The recorded copies of the review file are missing.",
            path.display()
        )
    });
    let doc: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(doc["name"], REVIEW_NAME, "the file the copies belong to");
    let field = |f: &serde_json::Value, key: &str| {
        f[key]
            .as_str()
            .unwrap_or_else(|| panic!("an entry without {key}"))
            .to_string()
    };
    doc["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| Copy {
            date: field(f, "date"),
            commit: field(f, "commit"),
            sha256: field(f, "sha256"),
            text: field(f, "text"),
        })
        .collect()
}

/// The frontmatter of the file release 5.44 wrote in front of its review prompt (107 bytes; a fact of that release).
const FRONT_OF_5_44: &str = "---\n# guard_minutes: 20   (1 to 480) the least time a run must have left for the review round to start\n---\n";

/// The list as it stands on disk.
fn list_on_disk() -> String {
    let path = repo().join("crates/ham-core/assets/default-review.history.json");
    std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "{}: {e}. There is no list of the earlier defaults of review.md, so `ham rules init` cannot tell an unedited earlier default from a \
             file a person wrote.",
            path.display()
        )
    })
}

#[test]
fn b1041_the_current_review_file_is_recorded_as_the_last_copy() {
    let files = copies();
    let current = default_review_file();
    let last = files.last().unwrap();
    assert!(
        last.text == current,
        "the last recorded copy (commit {}, {} bytes) is not the file `ham rules init` writes now ({} bytes, sha256 {}). {WHAT_TO_DO}",
        last.commit,
        last.text.len(),
        current.len(),
        sha(current.as_bytes())
    );
    assert_eq!(
        files.iter().filter(|c| c.text == current).count(),
        1,
        "the current text is recorded once"
    );
}

#[test]
fn b1041_every_copy_but_the_current_one_is_in_the_list_with_its_date_and_nothing_else_is() {
    let files = copies();
    let current = default_review_file();
    let text = list_on_disk();
    let history = History::parse_dated(&text).unwrap();
    for c in &files {
        assert_eq!(
            sha(c.text.as_bytes()),
            c.sha256,
            "{}: the copy's own sha256 field",
            c.commit
        );
        let listed = history.earlier_version(REVIEW_NAME, c.text.as_bytes());
        if c.text == current {
            assert_eq!(
                listed, None,
                "the current text is not listed as an earlier one"
            );
        } else {
            assert!(
                listed == Some(c.date.as_str()),
                "the text of {} ({}) was the default review file and is not in crates/ham-core/assets/default-review.history.json with its \
                 date (found {listed:?}). {WHAT_TO_DO}",
                c.commit,
                c.date
            );
        }
    }
    assert_eq!(
        history.hashes(REVIEW_NAME).len(),
        files.len() - 1,
        "a listed hash with no recorded copy, or a copy listed twice: {:?}",
        history.hashes(REVIEW_NAME)
    );
    assert_eq!(
        history.paths().collect::<Vec<_>>(),
        vec![REVIEW_NAME],
        "this list is the review file's alone"
    );
    assert!(files.len() >= 5, "four earlier texts and the current one");
}

#[test]
fn b1041_no_recorded_copy_leaves_and_each_is_the_text_of_its_commit() {
    let files = copies();
    assert!(
        files.len() >= RECORDED.len(),
        "{} copies are recorded and RECORDED names {}: a copy was removed. {WHAT_TO_DO}",
        files.len(),
        RECORDED.len()
    );
    for (c, (date, commit, file_sha, prompt_sha)) in files.iter().zip(RECORDED) {
        assert!(
            c.commit == *commit && c.date == *date && c.sha256 == *file_sha,
            "a copy is {} {} {}, and RECORDED names {date} {commit} {file_sha} in its place: a recorded copy was changed, moved or removed. \
             {WHAT_TO_DO}",
            c.date,
            c.commit,
            c.sha256
        );
        assert_eq!(
            sha(c.text.as_bytes()),
            *file_sha,
            "{commit}: the file as `ham rules init` wrote it"
        );
        // What a client of that commit wrote is a valid review file, and the body a run would send from it is the review prompt of
        // that commit, byte for byte.
        let body = parse_review(&c.text).unwrap().text.unwrap();
        assert_eq!(
            sha(body.as_bytes()),
            *prompt_sha,
            "{commit}: the review prompt of that commit"
        );
        assert!(
            c.text.ends_with(body.as_str()) && c.text.len() > body.len(),
            "{commit}: frontmatter, then the review prompt"
        );
    }
    assert!(
        files.len() == RECORDED.len(),
        "{} copies are recorded and RECORDED names {}. {WHAT_TO_DO}",
        files.len(),
        RECORDED.len()
    );
}

#[test]
fn b1041_the_copy_of_release_5_44_is_the_frontmatter_and_the_text_before_b1037() {
    // The text release 5.44 carried is the fixture (the review prompt before its change), which the protocol crate pins by hash.
    let before = std::fs::read_to_string(
        repo().join("crates/harness-protocol/tests/fixtures/review-default-before-b1037.txt"),
    )
    .unwrap();
    let file = format!("{FRONT_OF_5_44}{before}");
    let files = copies();
    let copy = files.iter().find(|c| c.commit == "a7fa791de").unwrap();
    assert_eq!(copy.text, file, "the copy of a7fa791de");
    assert_eq!((FRONT_OF_5_44.len(), file.len()), (107, 2224));
    let list = list_on_disk();
    let history = History::parse_dated(&list).unwrap();
    assert_eq!(
        history.earlier_version(REVIEW_NAME, file.as_bytes()),
        Some("2026-10-31"),
        "the file release 5.44 wrote is an earlier default"
    );
}
