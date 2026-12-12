//! Issue 1301: the default nudge says where the harness keeps the run's request, and an installed `continue.md` is brought up to date the
//! way the default rules file and `review.md` are.
//!
//! A run that started with a long prompt lost the wording of its follow-ups to the engine's compactions, and the default nudge sent it to
//! "my request", which after a compaction is the part of the conversation the engine shortened. The default nudge now names the file
//! the harness keeps the request in (`$HAMH_TASK_FILE`, agentd's context directory) and says that a lost item is read again from there.
//!
//! `pack::refresh_default_continue` reads the embedded list of the earlier defaults of `continue.md`
//! (`assets/default-continue.history.json`, `pack::DEFAULT_CONTINUE_HISTORY`): a file that holds exactly one of them was never edited and
//! is replaced by the current default; the current text is the same; any other file is the user's and is kept byte for byte. Every text
//! the default has had is pinned below by the hash read from git, so a change of the default cannot forget the text it replaces.
#![allow(clippy::unwrap_used)]

use ham_core::pack::{self, History, Installed};
use ham_core::rules::{CONTINUE_NAME, DEFAULT_CONTINUE, parse_continue};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Every earlier text of the default `continue.md`, oldest first: the date it became the default, the commit that made it so, its bytes
/// (`git show <commit>:<path>`) and its SHA-256. NEVER REMOVE OR CHANGE A LINE: a machine may still hold that text. A new default ADDS
/// the text it replaces at the end, with its hash in `assets/default-continue.history.json`.
const EARLIER: &[(&str, &str, &str, &str)] = &[
    (
        "2026-10-13",
        "99e52e4a0",
        "---\nmax_nudges: 3\n---\nRe-read my request. If anything is unmet, continue. If it is all done and the full tests pass, reply DONE and a summary.\n",
        "d6ed66b0c061ff61c6e53e57fb745c0bedf411a7ba10fd9fdd5b50574acc45a6",
    ),
    (
        "2026-10-13",
        "d7f23b77e",
        "---\nmax_nudges: 0\n---\nRe-read my request. If anything is unmet, continue. If it is all done and the full tests pass, reply DONE and a summary.\n",
        "e2cace36fb08600f3b988f646a71ef8bbe412c99339334c860d1e11e5b2dde4a",
    ),
];

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(label: &str) -> Scratch {
    static N: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(std::env::temp_dir()).unwrap();
    loop {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "ham-continue-refresh-{label}-{}-{nanos}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Scratch(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => panic!("{}: {e}", dir.display()),
        }
    }
}

fn write(dir: &Path, text: &str) -> PathBuf {
    let p = dir.join(CONTINUE_NAME);
    std::fs::write(&p, text).unwrap();
    p
}

/// The default nudge names the file that keeps the request and says that a lost item is read from there; it keeps its frontmatter
/// (the nudge off) and its done word.
#[test]
fn i1301_the_default_nudge_names_the_file_that_keeps_the_request() {
    let c = parse_continue(DEFAULT_CONTINUE).unwrap();
    assert_eq!(c.max_nudges, 0);
    assert!(c.text.starts_with("Re-read my request"), "{}", c.text);
    assert!(c.text.contains("$HAMH_TASK_FILE"), "{}", c.text);
    assert!(c.text.contains("reply DONE"), "{}", c.text);
    assert!(
        c.text.contains("lost") || c.text.contains("no longer have"),
        "a lost item is read from the file: {}",
        c.text
    );
}

/// The list of the earlier defaults holds every text of `EARLIER` with its date and nothing else, and no text is the current default.
#[test]
fn i1301_the_history_lists_every_earlier_default_of_continue_md() {
    let history = History::parse_dated(pack::DEFAULT_CONTINUE_HISTORY).unwrap();
    let mut listed = history.hashes(CONTINUE_NAME);
    listed.sort_unstable();
    let mut want: Vec<(&str, &str)> = EARLIER.iter().map(|(d, _, _, h)| (*h, *d)).collect();
    want.sort_unstable();
    assert_eq!(listed, want);
    for (date, commit, text, hash) in EARLIER {
        assert_eq!(sha(text.as_bytes()), *hash, "{date} {commit}");
        assert_ne!(
            *text, DEFAULT_CONTINUE,
            "{date} {commit} is the current default"
        );
    }
}

/// An unedited earlier default is replaced by the current one; the current one is the same; an edited file is kept byte for byte.
#[test]
fn i1301_an_unedited_earlier_continue_md_is_replaced_and_an_edited_one_kept() {
    for (date, _, text, _) in EARLIER {
        let dir = scratch("earlier");
        let p = write(&dir.0, text);
        assert_eq!(
            pack::refresh_default_continue(&p).unwrap(),
            Installed::Updated {
                was: (*date).to_string()
            }
        );
        assert_eq!(std::fs::read_to_string(&p).unwrap(), DEFAULT_CONTINUE);
    }
    let dir = scratch("current");
    let p = write(&dir.0, DEFAULT_CONTINUE);
    assert_eq!(pack::refresh_default_continue(&p).unwrap(), Installed::Same);
    let edited = EARLIER[1].2.replace("reply DONE", "reply DONE.");
    let dir = scratch("edited");
    let p = write(&dir.0, &edited);
    assert_eq!(
        pack::refresh_default_continue(&p).unwrap(),
        Installed::KeptEdited
    );
    assert_eq!(std::fs::read_to_string(&p).unwrap(), edited);
}
