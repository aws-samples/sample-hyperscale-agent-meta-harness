//! The pack's history of earlier texts: `lifecycle/pack.history.json` lists, for each pack path, the SHA-256 of every
//! earlier text and the last pack version that held it. The installers that write into the user's own folders (`install_rule`,
//! `install_skill_file`) replace an installed file that equals one of those texts, because nobody edited it, and keep every other file. The
//! installer that writes into a repository (`install_repo`) never replaces anything. The earlier texts used here are the files of
//! `fixtures/lifecycle/pack-earlier/`, taken from git; their hashes are the ones the history lists.
#![allow(clippy::unwrap_used)]

use ham_core::config::LifecycleFlow;
use ham_core::pack::{self, History, Installed};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const DELIVERY: &str = ".agents/skills/lifecycle-delivery/SKILL.md";
const CHECK_SCRIPT: &str = ".agents/skills/lifecycle-check/scripts/lifecycle_check.py";
const CHECK_SKILL: &str = ".agents/skills/lifecycle-check/SKILL.md";
const KIT_SCRIPT: &str = ".agents/skills/lifecycle-check/scripts/scanner_kit.py";
const LOOP: &str = ".agents/skills/lifecycle-loop/SKILL.md";

const OLD_CONTRACT_1_0_6: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.0.6-AGENTS.md.txt");
const OLD_DELIVERY_1_0_7: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.0.7-lifecycle-delivery-SKILL.md.txt");
const OLD_SCRIPT_1_0_7: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.0.7-lifecycle_check.py.txt");
const OLD_CONTRACT_1_0_8: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.0.8-AGENTS.md.txt");
const OLD_DELIVERY_1_0_8: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.0.8-lifecycle-delivery-SKILL.md.txt");
const OLD_SCRIPT_1_0_8: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.0.8-lifecycle_check.py.txt");
const OLD_CONTRACT_1_0_9: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.0.9-AGENTS.md.txt");
const OLD_DELIVERY_1_0_9: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.0.9-lifecycle-delivery-SKILL.md.txt");
const OLD_LOOP_1_0_9: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.0.9-lifecycle-loop-SKILL.md.txt");
const OLD_SCRIPT_1_0_9: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.0.9-lifecycle_check.py.txt");
const OLD_CONTRACT_1_1_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.1.0-AGENTS.md.txt");
const OLD_DELIVERY_1_1_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.1.0-lifecycle-delivery-SKILL.md.txt");
const OLD_LOOP_1_1_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.1.0-lifecycle-loop-SKILL.md.txt");
const OLD_SCRIPT_1_1_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.1.0-lifecycle_check.py.txt");
const OLD_SCRIPT_1_8_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.8.0-lifecycle_check.py.txt");
const OLD_CHECK_SKILL_1_9_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.9.0-lifecycle-check-SKILL.md.txt");
const OLD_CHECK_SKILL_1_10_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.10.0-lifecycle-check-SKILL.md.txt");
const OLD_KIT_1_10_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.10.0-scanner_kit.py.txt");

const OLD_DELIVERY_1_13_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.13.0-lifecycle-delivery-SKILL.md.txt");
const OLD_STARTER_1_13_0: &str = include_str!(
    "../../../fixtures/lifecycle/pack-earlier/1.13.0-lifecycle-delivery-dox-root.md.txt"
);
const OLD_BUILD_TEST_1_13_0: &str = include_str!(
    "../../../fixtures/lifecycle/pack-earlier/1.13.0-lifecycle-build-test-SKILL.md.txt"
);

const OLD_TDD_1_12_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.12.0-lifecycle-tdd-SKILL.md.txt");

const OLD_CONTRACT_1_11_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.11.0-AGENTS.md.txt");
const OLD_CONTRACT_FULL_1_11_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.11.0-AGENTS-full.md.txt");
const OLD_CONTRACT_QUICK_1_11_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.11.0-AGENTS-quick.md.txt");
const OLD_BUILD_TEST_1_11_0: &str = include_str!(
    "../../../fixtures/lifecycle/pack-earlier/1.11.0-lifecycle-build-test-SKILL.md.txt"
);
const OLD_CHECK_SKILL_1_11_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.11.0-lifecycle-check-SKILL.md.txt");
const OLD_CONTEXT_1_11_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.11.0-lifecycle-context-SKILL.md.txt");
const OLD_DELIVERY_1_11_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.11.0-lifecycle-delivery-SKILL.md.txt");
const OLD_LOOP_1_11_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.11.0-lifecycle-loop-SKILL.md.txt");
const OLD_RESEARCH_1_11_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.11.0-lifecycle-research-SKILL.md.txt");
const OLD_TDD_1_11_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.11.0-lifecycle-tdd-SKILL.md.txt");
const OLD_CHECK_SCRIPT_1_11_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.11.0-lifecycle_check.py.txt");
const OLD_KIT_1_11_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.11.0-scanner_kit.py.txt");

const OLD_CHECK_1_14_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.14.0-lifecycle_check.py.txt");
const OLD_CHECK_1_19_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.19.0-lifecycle_check.py.txt");
const OLD_CHECK_1_20_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.20.0-lifecycle_check.py.txt");
const OLD_CHECK_SKILL_1_20_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.20.0-lifecycle-check-SKILL.md.txt");
const OLD_KIT_1_20_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.20.0-scanner_kit.py.txt");
const OLD_BUILD_TEST_SKILL_1_20_0: &str = include_str!(
    "../../../fixtures/lifecycle/pack-earlier/1.20.0-lifecycle-build-test-SKILL.md.txt"
);
const OLD_TDD_SKILL_1_20_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.20.0-lifecycle-tdd-SKILL.md.txt");
const OLD_KIT_1_21_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.21.0-scanner_kit.py.txt");
const OLD_CHECK_1_22_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.22.0-lifecycle_check.py.txt");
const OLD_CHECK_SKILL_1_22_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.22.0-lifecycle-check-SKILL.md.txt");
const OLD_CHECK_SKILL_1_23_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.23.0-lifecycle-check-SKILL.md.txt");
const OLD_CHECK_1_26_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.26.0-lifecycle_check.py.txt");
const OLD_CHECK_SKILL_1_26_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.26.0-lifecycle-check-SKILL.md.txt");
const OLD_TDD_SKILL_1_26_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.26.0-lifecycle-tdd-SKILL.md.txt");
const OLD_CHECK_1_29_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.29.0-lifecycle_check.py.txt");
const OLD_CHECK_SKILL_1_29_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.29.0-lifecycle-check-SKILL.md.txt");
const OLD_ADR_SKILL_1_30_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.30.0-lifecycle-adr-SKILL.md.txt");
const OLD_CHECK_1_30_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.30.0-lifecycle_check.py.txt");
const OLD_RESEARCH_1_31_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.31.0-lifecycle-research-SKILL.md.txt");
const OLD_LOOP_1_31_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.31.0-lifecycle-loop-SKILL.md.txt");
// The texts of pack 1.31.0 that pack 1.32.0 and pack 1.33.0 (issue 1442) changed: the `auto` and `full` contract texts
// (changed by 1.33.0; release 5.75's pack 1.32.0 shipped them unchanged), the self-check script and the delivery skill.
const OLD_AUTO_1_31_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.31.0-AGENTS.md.txt");
const OLD_FULL_1_31_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.31.0-AGENTS-full.md.txt");
const OLD_CHECK_1_31_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.31.0-lifecycle_check.py.txt");
const OLD_DELIVERY_1_31_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.31.0-lifecycle-delivery-SKILL.md.txt");
// The texts of release 5.75's pack 1.32.0 that pack 1.33.0 changed: the `auto` and `full` contract texts, the self-check
// script, the delivery, research and loop skills.
const OLD_AUTO_1_32_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.32.0-AGENTS.md.txt");
const OLD_FULL_1_32_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.32.0-AGENTS-full.md.txt");
const OLD_CHECK_1_32_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.32.0-lifecycle_check.py.txt");
const OLD_DELIVERY_1_32_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.32.0-lifecycle-delivery-SKILL.md.txt");
const OLD_RESEARCH_1_32_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.32.0-lifecycle-research-SKILL.md.txt");
const OLD_LOOP_1_32_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.32.0-lifecycle-loop-SKILL.md.txt");
const OLD_RESEARCH_1_33_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.33.0-lifecycle-research-SKILL.md.txt");

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A scratch folder of one test under the temp dir (set by the project's env.sh), removed when the value is dropped at the test's end. Its
/// name carries the clock's nanoseconds beside the process id and a counter, and `create_dir` makes it, which refuses a name that is there:
/// a folder that an earlier process left is never taken for a new one.
struct Scratch(PathBuf);

impl std::ops::Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // A test that failed between closing a folder for writing and opening it again leaves it closed: every folder is opened first. A
        // link is removed as a link and never followed.
        fn open(dir: &Path) {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    open(&entry.path());
                }
            }
        }
        open(&self.0);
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
            "ham-pack-history-{label}-{}-{nanos}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let made = std::fs::create_dir(&dir);
        if made
            .as_ref()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::AlreadyExists)
        {
            continue;
        }
        made.unwrap();
        return Scratch(dir);
    }
}

fn pack_text(path: &str) -> &'static str {
    pack::files()
        .iter()
        .find(|f| f.path == path)
        .unwrap()
        .content
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// The names in a folder, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    out.sort();
    out
}

fn lock() -> serde_json::Value {
    serde_json::from_str(pack::LOCK).unwrap()
}

// ---- the history file ---------------------------------------------------------------------------------------------------------

#[test]
fn the_history_lists_earlier_hashes_of_the_contract_and_never_the_current_one() {
    let history = History::pack();
    let contract = history.hashes("AGENTS.md");
    assert!(
        contract.len() >= 4,
        "the contract text changed several times before 1.0.8: {contract:?}"
    );
    for (digest, version) in &contract {
        assert_eq!(digest.len(), 64, "{digest}");
        assert!(version.split('.').count() == 3, "{version}");
    }
    // No listed hash is the current text of any path (the history lists earlier texts only).
    let lock = lock();
    let current: Vec<&str> = lock["files"]
        .as_object()
        .unwrap()
        .values()
        .map(|v| v.as_str().unwrap())
        .collect();
    for path in history.paths() {
        for (digest, version) in history.hashes(path) {
            assert!(
                !current.contains(&digest),
                "{path}: {digest} (pack {version}) is a current text"
            );
        }
    }
    for f in pack::FILES {
        assert_eq!(
            history.earlier_version(f.path, f.content.as_bytes()),
            None,
            "{}: the current text is not an earlier text",
            f.path
        );
    }
}

#[test]
fn the_embedded_history_is_the_history_on_disk_and_parses_whole() {
    let on_disk = std::fs::read_to_string(repo().join("lifecycle/pack.history.json")).unwrap();
    assert_eq!(pack::HISTORY, on_disk);
    let parsed = History::parse(pack::HISTORY).unwrap();
    assert_eq!(
        &parsed,
        History::pack(),
        "the pack's history is the parsed file"
    );
    assert!(
        parsed.paths().count() >= 9,
        "every file with a past is listed: {:?}",
        parsed.paths().collect::<Vec<_>>()
    );
}

#[test]
fn every_version_in_the_history_is_older_than_the_pack() {
    let now: Vec<u32> = pack::version()
        .split('.')
        .map(|n| n.parse().unwrap())
        .collect();
    let history = History::pack();
    for path in history.paths() {
        for (digest, version) in history.hashes(path) {
            let v: Vec<u32> = version.split('.').map(|n| n.parse().unwrap()).collect();
            assert!(
                v < now,
                "{path} {digest}: pack {version} is not older than {now:?}"
            );
        }
    }
}

#[test]
fn the_history_names_the_1_0_7_delivery_skill_and_script_and_the_1_0_6_contract() {
    let history = History::pack();
    assert_eq!(
        history.earlier_version(DELIVERY, OLD_DELIVERY_1_0_7.as_bytes()),
        Some("1.0.7")
    );
    assert_eq!(
        history.earlier_version(CHECK_SCRIPT, OLD_SCRIPT_1_0_7.as_bytes()),
        Some("1.0.7")
    );
    assert_eq!(
        history.earlier_version("AGENTS.md", OLD_CONTRACT_1_0_6.as_bytes()),
        Some("1.0.6")
    );
    // The history is kept per path: a text listed for one path says nothing about another.
    assert_eq!(
        history.earlier_version(DELIVERY, OLD_CONTRACT_1_0_6.as_bytes()),
        None
    );
    assert_eq!(
        history.earlier_version("AGENTS.md", OLD_DELIVERY_1_0_7.as_bytes()),
        None
    );
    assert_eq!(
        history.earlier_version("not/a/pack/file.md", OLD_DELIVERY_1_0_7.as_bytes()),
        None
    );
    assert_eq!(history.earlier_version(DELIVERY, b""), None);
}

// Pack 1.0.9 changed three files; a machine that holds their unedited 1.0.8 texts gets the new ones from `ham rules init`.

#[test]
fn the_history_names_the_1_0_8_self_check_script_and_an_install_replaces_it() {
    assert_eq!(
        History::pack().earlier_version(CHECK_SCRIPT, OLD_SCRIPT_1_0_8.as_bytes()),
        Some("1.0.8")
    );
    let skills = scratch("script-1-0-8");
    write(
        &skills.join("lifecycle-check/scripts/lifecycle_check.py"),
        OLD_SCRIPT_1_0_8,
    );
    assert_eq!(
        pack::install_skill_file(
            &skills,
            "lifecycle-check",
            "scripts/lifecycle_check.py",
            pack_text(CHECK_SCRIPT)
        )
        .unwrap(),
        Installed::Updated {
            was: "1.0.8".to_string()
        }
    );
}

#[test]
fn the_history_names_the_1_0_8_contract_and_an_install_replaces_it() {
    assert_eq!(
        History::pack().earlier_version("AGENTS.md", OLD_CONTRACT_1_0_8.as_bytes()),
        Some("1.0.8")
    );
    let rule = scratch("rule-1-0-8");
    write(&rule.join(pack::CONTRACT_RULE), OLD_CONTRACT_1_0_8);
    assert_eq!(
        pack::install_rule(&rule, pack::CONTRACT_RULE, pack::CONTRACT).unwrap(),
        Installed::Updated {
            was: "1.0.8".to_string()
        }
    );
    assert_eq!(
        std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap(),
        pack::CONTRACT
    );
}

#[test]
fn the_history_names_the_1_0_8_delivery_skill_and_an_install_replaces_it() {
    assert_eq!(
        History::pack().earlier_version(DELIVERY, OLD_DELIVERY_1_0_8.as_bytes()),
        Some("1.0.8")
    );
    let skills = scratch("delivery-1-0-8");
    write(
        &skills.join("lifecycle-delivery/SKILL.md"),
        OLD_DELIVERY_1_0_8,
    );
    assert_eq!(
        pack::install_skill_file(
            &skills,
            "lifecycle-delivery",
            "SKILL.md",
            pack_text(DELIVERY)
        )
        .unwrap(),
        Installed::Updated {
            was: "1.0.8".to_string()
        }
    );
}

// Pack 1.1.0 changed nine files; the four whose 1.0.9 texts are kept in `fixtures/lifecycle/pack-earlier/` show that a machine that holds them
// unedited gets the new ones from `ham rules init`.

#[test]
fn the_history_names_the_1_0_9_self_check_script_and_an_install_replaces_it() {
    assert_eq!(
        History::pack().earlier_version(CHECK_SCRIPT, OLD_SCRIPT_1_0_9.as_bytes()),
        Some("1.0.9")
    );
    let skills = scratch("script-1-0-9");
    write(
        &skills.join("lifecycle-check/scripts/lifecycle_check.py"),
        OLD_SCRIPT_1_0_9,
    );
    assert_eq!(
        pack::install_skill_file(
            &skills,
            "lifecycle-check",
            "scripts/lifecycle_check.py",
            pack_text(CHECK_SCRIPT)
        )
        .unwrap(),
        Installed::Updated {
            was: "1.0.9".to_string()
        }
    );
}

#[test]
fn the_history_names_the_1_0_9_contract_and_an_install_replaces_it() {
    assert_eq!(
        History::pack().earlier_version("AGENTS.md", OLD_CONTRACT_1_0_9.as_bytes()),
        Some("1.0.9")
    );
    let rule = scratch("rule-1-0-9");
    write(&rule.join(pack::CONTRACT_RULE), OLD_CONTRACT_1_0_9);
    assert_eq!(
        pack::install_rule(&rule, pack::CONTRACT_RULE, pack::CONTRACT).unwrap(),
        Installed::Updated {
            was: "1.0.9".to_string()
        }
    );
    assert_eq!(
        std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap(),
        pack::CONTRACT
    );
}

#[test]
fn the_history_names_the_1_0_9_delivery_skill_and_an_install_replaces_it() {
    assert_eq!(
        History::pack().earlier_version(DELIVERY, OLD_DELIVERY_1_0_9.as_bytes()),
        Some("1.0.9")
    );
    let skills = scratch("delivery-1-0-9");
    write(
        &skills.join("lifecycle-delivery/SKILL.md"),
        OLD_DELIVERY_1_0_9,
    );
    assert_eq!(
        pack::install_skill_file(
            &skills,
            "lifecycle-delivery",
            "SKILL.md",
            pack_text(DELIVERY)
        )
        .unwrap(),
        Installed::Updated {
            was: "1.0.9".to_string()
        }
    );
}

#[test]
fn the_history_names_the_1_0_9_loop_skill_and_an_install_replaces_it() {
    assert_eq!(
        History::pack().earlier_version(LOOP, OLD_LOOP_1_0_9.as_bytes()),
        Some("1.0.9")
    );
    let skills = scratch("loop-1-0-9");
    write(&skills.join("lifecycle-loop/SKILL.md"), OLD_LOOP_1_0_9);
    assert_eq!(
        pack::install_skill_file(&skills, "lifecycle-loop", "SKILL.md", pack_text(LOOP)).unwrap(),
        Installed::Updated {
            was: "1.0.9".to_string()
        }
    );
}

// Pack 1.2.0 put the records in the hidden folder `.ham` and changed nine files; the four whose 1.1.0 texts are kept in
// `fixtures/lifecycle/pack-earlier/` show that a machine that holds them unedited gets the new ones from `ham rules init`.

#[test]
fn the_history_names_the_1_1_0_self_check_script_and_an_install_replaces_it() {
    assert_eq!(
        History::pack().earlier_version(CHECK_SCRIPT, OLD_SCRIPT_1_1_0.as_bytes()),
        Some("1.1.0")
    );
    let skills = scratch("script-1-1-0");
    write(
        &skills.join("lifecycle-check/scripts/lifecycle_check.py"),
        OLD_SCRIPT_1_1_0,
    );
    assert_eq!(
        pack::install_skill_file(
            &skills,
            "lifecycle-check",
            "scripts/lifecycle_check.py",
            pack_text(CHECK_SCRIPT)
        )
        .unwrap(),
        Installed::Updated {
            was: "1.1.0".to_string()
        }
    );
}

#[test]
fn the_history_names_the_1_1_0_contract_and_an_install_replaces_it() {
    assert_eq!(
        History::pack().earlier_version("AGENTS.md", OLD_CONTRACT_1_1_0.as_bytes()),
        Some("1.1.0")
    );
    let rule = scratch("rule-1-1-0");
    write(&rule.join(pack::CONTRACT_RULE), OLD_CONTRACT_1_1_0);
    assert_eq!(
        pack::install_rule(&rule, pack::CONTRACT_RULE, pack::CONTRACT).unwrap(),
        Installed::Updated {
            was: "1.1.0".to_string()
        }
    );
    assert_eq!(
        std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap(),
        pack::CONTRACT
    );
}

#[test]
fn the_history_names_the_1_1_0_delivery_skill_and_an_install_replaces_it() {
    assert_eq!(
        History::pack().earlier_version(DELIVERY, OLD_DELIVERY_1_1_0.as_bytes()),
        Some("1.1.0")
    );
    let skills = scratch("delivery-1-1-0");
    write(
        &skills.join("lifecycle-delivery/SKILL.md"),
        OLD_DELIVERY_1_1_0,
    );
    assert_eq!(
        pack::install_skill_file(
            &skills,
            "lifecycle-delivery",
            "SKILL.md",
            pack_text(DELIVERY)
        )
        .unwrap(),
        Installed::Updated {
            was: "1.1.0".to_string()
        }
    );
}

#[test]
fn the_history_names_the_1_1_0_loop_skill_and_an_install_replaces_it() {
    assert_eq!(
        History::pack().earlier_version(LOOP, OLD_LOOP_1_1_0.as_bytes()),
        Some("1.1.0")
    );
    let skills = scratch("loop-1-1-0");
    write(&skills.join("lifecycle-loop/SKILL.md"), OLD_LOOP_1_1_0);
    assert_eq!(
        pack::install_skill_file(&skills, "lifecycle-loop", "SKILL.md", pack_text(LOOP)).unwrap(),
        Installed::Updated {
            was: "1.1.0".to_string()
        }
    );
}

// Pack 1.9.0 changed the comments of the self-check script and nothing else. A machine that holds the unedited 1.8.0
// script gets the new one from `ham rules init`, and an edited copy is kept.
#[test]
fn the_history_names_the_1_8_0_self_check_script_and_an_install_replaces_it() {
    assert_eq!(
        History::pack().earlier_version(CHECK_SCRIPT, OLD_SCRIPT_1_8_0.as_bytes()),
        Some("1.8.0")
    );
    let skills = scratch("script-1-8-0");
    write(
        &skills.join("lifecycle-check/scripts/lifecycle_check.py"),
        OLD_SCRIPT_1_8_0,
    );
    assert_eq!(
        pack::install_skill_file(
            &skills,
            "lifecycle-check",
            "scripts/lifecycle_check.py",
            pack_text(CHECK_SCRIPT)
        )
        .unwrap(),
        Installed::Updated {
            was: "1.8.0".to_string()
        }
    );
    write(
        &skills.join("lifecycle-check/scripts/lifecycle_check.py"),
        &format!("{OLD_SCRIPT_1_8_0}# edited by the user\n"),
    );
    assert_eq!(
        pack::install_skill_file(
            &skills,
            "lifecycle-check",
            "scripts/lifecycle_check.py",
            pack_text(CHECK_SCRIPT)
        )
        .unwrap(),
        Installed::KeptEdited
    );
}

// Pack 1.10.0 added scanner_kit.py to the lifecycle-check skill and rewrote the skill's text. A machine that holds the
// unedited 1.9.0 skill gets the new one from `ham rules init`, an edited copy is kept, and the new script is created beside the old one.
#[test]
fn the_history_names_the_1_9_0_check_skill_and_an_install_replaces_it() {
    assert_eq!(
        History::pack().earlier_version(CHECK_SKILL, OLD_CHECK_SKILL_1_9_0.as_bytes()),
        Some("1.9.0")
    );
    let skills = scratch("check-skill-1-9-0");
    write(
        &skills.join("lifecycle-check/SKILL.md"),
        OLD_CHECK_SKILL_1_9_0,
    );
    assert_eq!(
        pack::install_skill_file(
            &skills,
            "lifecycle-check",
            "SKILL.md",
            pack_text(CHECK_SKILL)
        )
        .unwrap(),
        Installed::Updated {
            was: "1.9.0".to_string()
        }
    );
    write(
        &skills.join("lifecycle-check/SKILL.md"),
        &format!("{OLD_CHECK_SKILL_1_9_0}\nmy own line\n"),
    );
    assert_eq!(
        pack::install_skill_file(
            &skills,
            "lifecycle-check",
            "SKILL.md",
            pack_text(CHECK_SKILL)
        )
        .unwrap(),
        Installed::KeptEdited
    );
}

// Pack 1.11.0 added bandit and a secret-shape check to the kit: the skill text and the script changed. A machine that holds the
// unedited 1.10.0 files gets the new ones from `ham rules init`, and an edited copy of either is kept.
#[test]
fn the_history_names_the_1_10_0_check_skill_and_kit_script_and_an_install_replaces_them() {
    for (path, rel, old, label) in [
        (
            CHECK_SKILL,
            "SKILL.md",
            OLD_CHECK_SKILL_1_10_0,
            "check-skill-1-10-0",
        ),
        (
            KIT_SCRIPT,
            "scripts/scanner_kit.py",
            OLD_KIT_1_10_0,
            "kit-script-1-10-0",
        ),
    ] {
        assert_eq!(
            History::pack().earlier_version(path, old.as_bytes()),
            Some("1.10.0"),
            "{path}"
        );
        let skills = scratch(label);
        write(&skills.join("lifecycle-check").join(rel), old);
        assert_eq!(
            pack::install_skill_file(&skills, "lifecycle-check", rel, pack_text(path)).unwrap(),
            Installed::Updated {
                was: "1.10.0".to_string()
            },
            "{path}"
        );
        assert_eq!(
            std::fs::read_to_string(skills.join("lifecycle-check").join(rel)).unwrap(),
            pack_text(path)
        );
        write(
            &skills.join("lifecycle-check").join(rel),
            &format!("{old}\n# my own line\n"),
        );
        assert_eq!(
            pack::install_skill_file(&skills, "lifecycle-check", rel, pack_text(path)).unwrap(),
            Installed::KeptEdited,
            "{path}"
        );
    }
}

// Pack 1.12.0 (the rename to ham) changed ten of the twelve files: the contract, the seven skills and the two scripts. A machine that holds the
// unedited 1.11.0 text of any of them gets the new one from `ham rules init`, and an edited copy is kept. The three contract texts of 1.11.0 (the
// `auto` text the pack lists, and the `full` and `quick` texts that the install of a flow looks up under the same path) are in the history too.
#[test]
fn the_history_names_the_1_11_0_texts_and_an_install_replaces_them() {
    for (label, old) in [
        ("auto", OLD_CONTRACT_1_11_0),
        ("full", OLD_CONTRACT_FULL_1_11_0),
        ("quick", OLD_CONTRACT_QUICK_1_11_0),
    ] {
        assert_eq!(
            History::pack().earlier_version("AGENTS.md", old.as_bytes()),
            Some("1.11.0"),
            "the {label} contract"
        );
        assert_ne!(
            old,
            pack::CONTRACT,
            "the {label} contract is an earlier text"
        );
    }
    for (skill, rel, old, label) in [
        (
            "lifecycle-build-test",
            "SKILL.md",
            OLD_BUILD_TEST_1_11_0,
            "build-test",
        ),
        (
            "lifecycle-check",
            "SKILL.md",
            OLD_CHECK_SKILL_1_11_0,
            "check-skill",
        ),
        (
            "lifecycle-context",
            "SKILL.md",
            OLD_CONTEXT_1_11_0,
            "context",
        ),
        (
            "lifecycle-delivery",
            "SKILL.md",
            OLD_DELIVERY_1_11_0,
            "delivery",
        ),
        ("lifecycle-loop", "SKILL.md", OLD_LOOP_1_11_0, "loop"),
        (
            "lifecycle-research",
            "SKILL.md",
            OLD_RESEARCH_1_11_0,
            "research",
        ),
        ("lifecycle-tdd", "SKILL.md", OLD_TDD_1_11_0, "tdd"),
        (
            "lifecycle-check",
            "scripts/lifecycle_check.py",
            OLD_CHECK_SCRIPT_1_11_0,
            "check-script",
        ),
        (
            "lifecycle-check",
            "scripts/scanner_kit.py",
            OLD_KIT_1_11_0,
            "kit-script",
        ),
    ] {
        let path = format!(".agents/skills/{skill}/{rel}");
        assert_eq!(
            History::pack().earlier_version(&path, old.as_bytes()),
            Some("1.11.0"),
            "{path}"
        );
        let skills = scratch(&format!("{label}-1-11-0"));
        write(&skills.join(skill).join(rel), old);
        assert_eq!(
            pack::install_skill_file(&skills, skill, rel, pack_text(&path)).unwrap(),
            Installed::Updated {
                was: "1.11.0".to_string()
            },
            "{path}"
        );
        assert_eq!(
            std::fs::read_to_string(skills.join(skill).join(rel)).unwrap(),
            pack_text(&path)
        );
        write(
            &skills.join(skill).join(rel),
            &format!("{old}\n# my own line\n"),
        );
        assert_eq!(
            pack::install_skill_file(&skills, skill, rel, pack_text(&path)).unwrap(),
            Installed::KeptEdited,
            "{path}"
        );
    }
}

#[test]
fn an_install_adds_the_kit_script_beside_the_self_check_of_an_earlier_pack() {
    let skills = scratch("kit-script");
    write(
        &skills.join("lifecycle-check/scripts/lifecycle_check.py"),
        pack_text(CHECK_SCRIPT),
    );
    assert_eq!(
        pack::install_skill_file(
            &skills,
            "lifecycle-check",
            "scripts/scanner_kit.py",
            pack_text(KIT_SCRIPT)
        )
        .unwrap(),
        Installed::Created
    );
    assert_eq!(
        names(&skills.join("lifecycle-check/scripts")),
        ["lifecycle_check.py", "scanner_kit.py"]
    );
    assert!(
        History::pack()
            .earlier_version(KIT_SCRIPT, pack_text(KIT_SCRIPT).as_bytes())
            .is_none()
    );
}

// Pack 1.13.0 changed the contract and the test-first skill. A machine that holds the unedited 1.12.0 text of the skill gets the new one from `ham rules init`, and an edited copy is kept.
#[test]
fn the_history_names_the_1_12_0_tdd_skill_and_an_install_replaces_it_and_keeps_an_edited_one() {
    let path = ".agents/skills/lifecycle-tdd/SKILL.md";
    assert_eq!(
        History::pack().earlier_version(path, OLD_TDD_1_12_0.as_bytes()),
        Some("1.12.0")
    );
    assert_ne!(
        OLD_TDD_1_12_0,
        pack_text(path),
        "the 1.12.0 skill is an earlier text"
    );
    let skills = scratch("tdd-1-12-0");
    write(&skills.join("lifecycle-tdd/SKILL.md"), OLD_TDD_1_12_0);
    assert_eq!(
        pack::install_skill_file(&skills, "lifecycle-tdd", "SKILL.md", pack_text(path)).unwrap(),
        Installed::Updated {
            was: "1.12.0".to_string()
        }
    );
    assert_eq!(
        std::fs::read_to_string(skills.join("lifecycle-tdd/SKILL.md")).unwrap(),
        pack_text(path)
    );
    write(
        &skills.join("lifecycle-tdd/SKILL.md"),
        &format!("{OLD_TDD_1_12_0}\n# my own line\n"),
    );
    assert_eq!(
        pack::install_skill_file(&skills, "lifecycle-tdd", "SKILL.md", pack_text(path)).unwrap(),
        Installed::KeptEdited
    );
}

// Pack 1.14.0 changed the delivery skill, the build-and-test skill and the DOX starter (the harness now writes the starter before the first prompt). The starter had no
// earlier text in the history before, because it had not changed since pack 1.0.8. A machine that holds the unedited 1.13.0 text of any of the three gets the new one from
// `ham rules init`, and an edited copy is kept.
#[test]
fn b766_the_history_names_the_1_13_0_delivery_skill_build_test_skill_and_starter_and_an_install_replaces_them()
 {
    for (skill, path, old) in [
        ("lifecycle-delivery", "SKILL.md", OLD_DELIVERY_1_13_0),
        (
            "lifecycle-delivery",
            "references/dox-root.md",
            OLD_STARTER_1_13_0,
        ),
        ("lifecycle-build-test", "SKILL.md", OLD_BUILD_TEST_1_13_0),
    ] {
        let pack_path = format!(".agents/skills/{skill}/{path}");
        assert_eq!(
            History::pack().earlier_version(&pack_path, old.as_bytes()),
            Some("1.13.0"),
            "{pack_path}"
        );
        assert_ne!(old, pack_text(&pack_path), "{pack_path}: an earlier text");
        let skills = scratch(&format!("b766-{skill}-{}", path.replace('/', "-")));
        write(&skills.join(skill).join(path), old);
        assert_eq!(
            pack::install_skill_file(&skills, skill, path, pack_text(&pack_path)).unwrap(),
            Installed::Updated {
                was: "1.13.0".to_string()
            },
            "{pack_path}"
        );
        assert_eq!(
            std::fs::read_to_string(skills.join(skill).join(path)).unwrap(),
            pack_text(&pack_path)
        );
        write(
            &skills.join(skill).join(path),
            &format!("{old}\n# my own line\n"),
        );
        assert_eq!(
            pack::install_skill_file(&skills, skill, path, pack_text(&pack_path)).unwrap(),
            Installed::KeptEdited,
            "{pack_path}"
        );
    }
}

#[test]
fn b766_the_starter_tells_when_to_fill_the_project_part_and_still_holds_no_build_or_test_word() {
    let starter = pack_text(".agents/skills/lifecycle-delivery/references/dox-root.md");
    assert!(starter.contains("as soon as you know how to make and check the project"));
    assert!(starter.contains("current as you work"));
    let lower = starter.to_ascii_lowercase();
    for word in ["build", "test"] {
        assert!(
            !lower
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|w| w == word || w == format!("{word}s")),
            "{word}"
        );
    }
    assert!(!starter.contains('`'));
}

#[test]
fn the_pack_is_version_1_27_0_and_its_contract_puts_the_records_in_the_hidden_folder() {
    // Pack 1.32.0: LC-7 and an own root, run.dox, the shipped DOX lint and the self-check line, LC-4 and fixture copies;
    // the contract is unchanged. Pack 1.33.0: the research and loop habits, a goal path limit in the Records paragraph and
    // LC-7, fenced code in LC-1; the records stay in the hidden folder. Pack 1.34.0 (issues 1474, 1476 and 1478): LC-8 and LC-3 over the run's own
    // first-parent commits, the cleanup-trap rule of LC-8, the contract's temp-folder bullet, the LC-8 order text and research item 8.
    assert_eq!(pack::version(), "1.37.0");
    assert!(pack::CONTRACT.contains(".ham/lifecycle/GOAL.md"));
    assert!(!pack::CONTRACT.contains("docs/lifecycle"));
}

#[test]
fn parse_refuses_a_bad_hash_a_bad_version_an_extra_key_and_text_that_is_not_json() {
    let good = format!(r#"{{"files": {{"a.md": {{"{}": "1.0.7"}}}}}}"#, sha(b"x"));
    let parsed = History::parse(&good).unwrap();
    assert_eq!(parsed.earlier_version("a.md", b"x"), Some("1.0.7"));
    assert_eq!(parsed.earlier_version("a.md", b"y"), None);
    assert_eq!(
        History::parse(r#"{"files": {}}"#).unwrap().paths().count(),
        0
    );
    for (label, text) in [
        (
            "short hash",
            r#"{"files": {"a.md": {"abc": "1.0.7"}}}"#.to_string(),
        ),
        (
            "upper case hash",
            format!(
                r#"{{"files": {{"a.md": {{"{}": "1.0.7"}}}}}}"#,
                sha(b"x").to_uppercase()
            ),
        ),
        (
            "version word",
            format!(r#"{{"files": {{"a.md": {{"{}": "latest"}}}}}}"#, sha(b"x")),
        ),
        (
            "two part version",
            format!(r#"{{"files": {{"a.md": {{"{}": "1.0"}}}}}}"#, sha(b"x")),
        ),
        (
            "extra key",
            r#"{"files": {}, "version": "1.0.7"}"#.to_string(),
        ),
        ("files is a list", r#"{"files": []}"#.to_string()),
        ("not json", "{nope".to_string()),
        ("empty", String::new()),
    ] {
        assert!(History::parse(&text).is_err(), "{label} is refused");
    }
}

// ---- the installers -----------------------------------------------------------------------------------------------------------

#[test]
fn place_file_updates_a_file_that_equals_an_earlier_pack_version() {
    let dir = scratch("update");
    write(&dir.join("lifecycle-delivery/SKILL.md"), OLD_DELIVERY_1_0_7);
    let current = pack_text(DELIVERY);
    let how = pack::install_skill_file(&dir, "lifecycle-delivery", "SKILL.md", current).unwrap();
    assert_eq!(
        how,
        Installed::Updated {
            was: "1.0.7".to_string()
        }
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("lifecycle-delivery/SKILL.md")).unwrap(),
        current
    );
    assert_eq!(
        names(&dir.join("lifecycle-delivery")),
        ["SKILL.md"],
        "no new file is left beside it"
    );
    // The next install finds the current text.
    assert_eq!(
        pack::install_skill_file(&dir, "lifecycle-delivery", "SKILL.md", current).unwrap(),
        Installed::Same
    );
}

#[test]
fn place_file_keeps_an_edited_file() {
    let dir = scratch("edited");
    let edited = format!("{OLD_DELIVERY_1_0_7}\nMy own line.\n");
    write(&dir.join("lifecycle-delivery/SKILL.md"), &edited);
    let how = pack::install_skill_file(&dir, "lifecycle-delivery", "SKILL.md", pack_text(DELIVERY))
        .unwrap();
    assert_eq!(how, Installed::KeptEdited);
    assert_eq!(
        std::fs::read_to_string(dir.join("lifecycle-delivery/SKILL.md")).unwrap(),
        edited
    );
    assert_eq!(names(&dir.join("lifecycle-delivery")), ["SKILL.md"]);
}

#[test]
fn place_file_keeps_a_file_equal_to_an_earlier_hash_of_another_path() {
    // The 1.0.6 contract is an earlier text of AGENTS.md. Under the delivery skill's name it is somebody's own file.
    let dir = scratch("other-path");
    write(&dir.join("lifecycle-delivery/SKILL.md"), OLD_CONTRACT_1_0_6);
    let how = pack::install_skill_file(&dir, "lifecycle-delivery", "SKILL.md", pack_text(DELIVERY))
        .unwrap();
    assert_eq!(how, Installed::KeptEdited);
    assert_eq!(
        std::fs::read_to_string(dir.join("lifecycle-delivery/SKILL.md")).unwrap(),
        OLD_CONTRACT_1_0_6
    );
    // And the 1.0.7 delivery skill under the name of another skill's file.
    let other = scratch("other-skill");
    write(&other.join("lifecycle-tdd/SKILL.md"), OLD_DELIVERY_1_0_7);
    let how = pack::install_skill_file(
        &other,
        "lifecycle-tdd",
        "SKILL.md",
        pack_text(".agents/skills/lifecycle-tdd/SKILL.md"),
    )
    .unwrap();
    assert_eq!(how, Installed::KeptEdited);
}

#[test]
fn an_update_is_atomic_and_keeps_the_executable_bit_of_a_script() {
    use std::os::unix::fs::PermissionsExt;
    // A history that lists the old script text, so the test needs no copy of the real script.
    let old = "#!/usr/bin/env python3\nprint('old')\n";
    let new = "#!/usr/bin/env python3\nprint('new')\n";
    let text = format!(
        r#"{{"files": {{"{CHECK_SCRIPT}": {{"{}": "1.0.7"}}}}}}"#,
        sha(old.as_bytes())
    );
    let history = History::parse(&text).unwrap();
    let dir = scratch("atomic");
    let script = dir.join("lifecycle-check/scripts/lifecycle_check.py");
    write(&script, old);
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o750)).unwrap();
    // A second name for the old inode: a write into the file would change what this name reads, a rename over it does not.
    let hold = dir.join("hold-old-inode");
    std::fs::hard_link(&script, &hold).unwrap();
    let how = pack::install_skill_file_with(
        &history,
        &dir,
        "lifecycle-check",
        "scripts/lifecycle_check.py",
        new,
    )
    .unwrap();
    assert_eq!(
        how,
        Installed::Updated {
            was: "1.0.7".to_string()
        }
    );
    assert_eq!(std::fs::read_to_string(&script).unwrap(), new);
    assert_eq!(
        std::fs::read_to_string(&hold).unwrap(),
        old,
        "the old file was replaced, not written into"
    );
    assert_eq!(
        std::fs::metadata(&script).unwrap().permissions().mode() & 0o777,
        0o750,
        "the mode of the old file is kept"
    );
    assert_eq!(
        names(&dir.join("lifecycle-check/scripts")),
        ["lifecycle_check.py"],
        "no temporary file is left"
    );
}

#[test]
fn an_update_that_cannot_be_written_leaves_the_old_file_and_no_new_one() {
    use std::os::unix::fs::PermissionsExt;
    let text = format!(
        r#"{{"files": {{"{DELIVERY}": {{"{}": "1.0.7"}}}}}}"#,
        sha(OLD_DELIVERY_1_0_7.as_bytes())
    );
    let history = History::parse(&text).unwrap();
    let dir = scratch("readonly");
    let skill = dir.join("lifecycle-delivery");
    write(&skill.join("SKILL.md"), OLD_DELIVERY_1_0_7);
    std::fs::set_permissions(&skill, std::fs::Permissions::from_mode(0o555)).unwrap();
    // A user who may write into a read-only folder (root) cannot show the failure; the check is skipped for them.
    let probe = skill.join(".probe");
    let can_write = std::fs::write(&probe, b"x").is_ok();
    if can_write {
        std::fs::remove_file(&probe).unwrap();
    } else {
        let result = pack::install_skill_file_with(
            &history,
            &dir,
            "lifecycle-delivery",
            "SKILL.md",
            pack_text(DELIVERY),
        );
        assert!(result.is_err(), "{result:?}");
        assert_eq!(
            std::fs::read_to_string(skill.join("SKILL.md")).unwrap(),
            OLD_DELIVERY_1_0_7,
            "the old file is as it was"
        );
        assert_eq!(names(&skill), ["SKILL.md"]);
    }
    std::fs::set_permissions(&skill, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_leftover_new_file_from_a_killed_run_is_skipped_not_reused() {
    let dir = scratch("leftover");
    let skill = dir.join("lifecycle-delivery");
    write(&skill.join("SKILL.md"), OLD_DELIVERY_1_0_7);
    // The name the first attempt would use, left by an earlier run that was killed.
    let stale_name = format!(".SKILL.md.ham-new-{}-0", std::process::id());
    write(&skill.join(&stale_name), "stale\n");
    let how = pack::install_skill_file(&dir, "lifecycle-delivery", "SKILL.md", pack_text(DELIVERY))
        .unwrap();
    assert!(matches!(how, Installed::Updated { .. }), "{how:?}");
    assert_eq!(
        std::fs::read_to_string(skill.join("SKILL.md")).unwrap(),
        pack_text(DELIVERY)
    );
    assert_eq!(
        std::fs::read_to_string(skill.join(&stale_name)).unwrap(),
        "stale\n",
        "the stale file is left as it was"
    );
}

#[test]
fn an_update_with_no_free_new_file_name_fails_and_leaves_the_old_file() {
    let dir = scratch("no-free-name");
    let skill = dir.join("lifecycle-delivery");
    write(&skill.join("SKILL.md"), OLD_DELIVERY_1_0_7);
    for attempt in 0..16 {
        write(
            &skill.join(format!(
                ".SKILL.md.ham-new-{}-{attempt}",
                std::process::id()
            )),
            "stale\n",
        );
    }
    let err = pack::install_skill_file(&dir, "lifecycle-delivery", "SKILL.md", pack_text(DELIVERY))
        .unwrap_err();
    assert!(err.contains("no free name"), "{err}");
    assert_eq!(
        std::fs::read_to_string(skill.join("SKILL.md")).unwrap(),
        OLD_DELIVERY_1_0_7,
        "the old file is as it was"
    );
}

#[test]
fn a_link_where_the_file_belongs_is_still_refused() {
    let dir = scratch("link");
    let elsewhere = scratch("link-target");
    write(&elsewhere.join("real.md"), OLD_DELIVERY_1_0_7);
    std::fs::create_dir_all(dir.join("lifecycle-delivery")).unwrap();
    std::os::unix::fs::symlink(
        elsewhere.join("real.md"),
        dir.join("lifecycle-delivery/SKILL.md"),
    )
    .unwrap();
    let err = pack::install_skill_file(&dir, "lifecycle-delivery", "SKILL.md", pack_text(DELIVERY))
        .unwrap_err();
    assert!(err.contains("symbolic link"), "{err}");
    assert_eq!(
        std::fs::read_to_string(elsewhere.join("real.md")).unwrap(),
        OLD_DELIVERY_1_0_7,
        "nothing was written through the link"
    );
}

#[test]
fn install_repo_never_updates() {
    let repo = scratch("repo");
    write(&repo.join(DELIVERY), OLD_DELIVERY_1_0_7);
    let done = pack::install_repo(&repo, false).unwrap();
    let how = &done.files.iter().find(|(p, _)| p == DELIVERY).unwrap().1;
    assert_eq!(*how, Installed::KeptEdited);
    assert_eq!(
        std::fs::read_to_string(repo.join(DELIVERY)).unwrap(),
        OLD_DELIVERY_1_0_7,
        "a file of a repository is the repository's"
    );
    assert!(
        done.files
            .iter()
            .all(|(_, how)| !matches!(how, Installed::Updated { .. })),
        "{:?}",
        done.files
    );
}

#[test]
fn install_rule_updates_an_unedited_earlier_contract_and_keeps_an_edited_one() {
    let dir = scratch("rule");
    write(&dir.join(pack::CONTRACT_RULE), OLD_CONTRACT_1_0_6);
    let how = pack::install_rule(&dir, pack::CONTRACT_RULE, pack::CONTRACT).unwrap();
    assert_eq!(
        how,
        Installed::Updated {
            was: "1.0.6".to_string()
        }
    );
    assert_eq!(
        std::fs::read_to_string(dir.join(pack::CONTRACT_RULE)).unwrap(),
        pack::CONTRACT
    );
    assert_eq!(names(&dir), ["10-lifecycle.md"], "no new file is left");
    assert_eq!(
        pack::install_rule(&dir, pack::CONTRACT_RULE, pack::CONTRACT).unwrap(),
        Installed::Same
    );

    let edited = scratch("rule-edited");
    let mine = format!("{OLD_CONTRACT_1_0_6}\nMy own rule.\n");
    write(&edited.join(pack::CONTRACT_RULE), &mine);
    assert_eq!(
        pack::install_rule(&edited, pack::CONTRACT_RULE, pack::CONTRACT).unwrap(),
        Installed::KeptEdited
    );
    assert_eq!(
        std::fs::read_to_string(edited.join(pack::CONTRACT_RULE)).unwrap(),
        mine
    );
}

#[test]
fn only_the_contract_rule_has_a_history() {
    // A rule file that is not the contract is the user's, whatever it holds. The text of the old contract in a file of another name stays.
    let dir = scratch("rule-other");
    write(&dir.join("11-mine.md"), OLD_CONTRACT_1_0_6);
    assert_eq!(
        pack::install_rule(&dir, "11-mine.md", pack::CONTRACT).unwrap(),
        Installed::KeptEdited
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("11-mine.md")).unwrap(),
        OLD_CONTRACT_1_0_6
    );
    // The rendered skill rules (`--skills-as-rules`) have no history either.
    let rendered = pack::skills_as_rules();
    let first = rendered.first().unwrap();
    write(&dir.join(&first.path), OLD_DELIVERY_1_0_7);
    assert_eq!(
        pack::install_rule(&dir, &first.path, &first.content).unwrap(),
        Installed::KeptEdited
    );
}

#[test]
fn install_rule_never_replaces_a_link() {
    let dir = scratch("rule-link");
    let elsewhere = scratch("rule-link-target");
    write(&elsewhere.join("dotfile.md"), OLD_CONTRACT_1_0_6);
    std::os::unix::fs::symlink(elsewhere.join("dotfile.md"), dir.join(pack::CONTRACT_RULE))
        .unwrap();
    // A rule that is a link to a file under the user's dotfile manager is the user's: nothing changes, link and target alike.
    assert_eq!(
        pack::install_rule(&dir, pack::CONTRACT_RULE, pack::CONTRACT).unwrap(),
        Installed::KeptEdited
    );
    assert!(
        std::fs::symlink_metadata(dir.join(pack::CONTRACT_RULE))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        std::fs::read_to_string(elsewhere.join("dotfile.md")).unwrap(),
        OLD_CONTRACT_1_0_6
    );
}

// Pack 1.15.0 changed the self-check script alone: it names the flow it checks and passes a correct quick-path delivery. A machine that holds the
// unedited 1.14.0 script gets the new one from `ham rules init`, and an edited copy is kept.
#[test]
fn b696_the_history_names_the_1_14_0_self_check_script_and_an_install_replaces_it() {
    let (skill, path) = ("lifecycle-check", "scripts/lifecycle_check.py");
    let pack_path = format!(".agents/skills/{skill}/{path}");
    assert_eq!(
        History::pack().earlier_version(&pack_path, OLD_CHECK_1_14_0.as_bytes()),
        Some("1.14.0")
    );
    assert_ne!(OLD_CHECK_1_14_0, pack_text(&pack_path));
    assert!(pack_text(&pack_path).contains("FLOW %s (%s)"));
    let skills = scratch("b696-check");
    write(&skills.join(skill).join(path), OLD_CHECK_1_14_0);
    assert_eq!(
        pack::install_skill_file(&skills, skill, path, pack_text(&pack_path)).unwrap(),
        Installed::Updated {
            was: "1.14.0".to_string()
        }
    );
    write(
        &skills.join(skill).join(path),
        &format!("{OLD_CHECK_1_14_0}\n# my own line\n"),
    );
    assert_eq!(
        pack::install_skill_file(&skills, skill, path, pack_text(&pack_path)).unwrap(),
        Installed::KeptEdited
    );
}

// ----: the scratch folders of this file -----------------------------------------------------------------------------------------

/// Before a scratch folder was named by its label, the process id and a counter and was taken when it was there: a folder that an
/// earlier process with the same process id had left was handed to a test with everything in it, and nothing was ever removed.
#[test]
fn b1042_a_scratch_folder_is_new_beside_a_kept_one_and_is_removed_at_the_end() {
    use std::os::unix::fs::PermissionsExt;
    // What an earlier process with this process id left: a folder under each name the first 256 calls of before would have taken.
    let kept: Vec<PathBuf> = (0..256)
        .map(|n| {
            std::env::temp_dir().join(format!("ham-pack-history-b1042-{}-{n}", std::process::id()))
        })
        .collect();
    for k in &kept {
        std::fs::create_dir_all(k).unwrap();
        std::fs::write(k.join("left-by-an-earlier-process"), b"kept").unwrap();
    }
    let dir = scratch("b1042");
    let path = dir.to_path_buf();
    let second = scratch("b1042");
    let second_path = second.to_path_buf();
    let is_new = path.is_dir() && names(&path).is_empty() && !kept.contains(&path);
    if is_new {
        // A file, a link to a kept file and a folder that is closed for writing: all of it goes at the end, and the link is not followed.
        std::fs::write(path.join("a-file"), b"x").unwrap();
        std::os::unix::fs::symlink(
            kept[0].join("left-by-an-earlier-process"),
            path.join("a-link"),
        )
        .unwrap();
        std::fs::create_dir(path.join("closed")).unwrap();
        std::fs::write(path.join("closed/inside"), b"x").unwrap();
        std::fs::set_permissions(path.join("closed"), std::fs::Permissions::from_mode(0o555))
            .unwrap();
    }
    drop(dir);
    drop(second);
    let gone = !path.exists() && !second_path.exists();
    let untouched = kept
        .iter()
        .all(|k| std::fs::read(k.join("left-by-an-earlier-process")).is_ok_and(|b| b == b"kept"));
    // The temp dir is put back as it was before anything is asserted.
    for k in &kept {
        let _ = std::fs::remove_dir_all(k);
    }
    for p in [&path, &second_path] {
        let _ = std::fs::set_permissions(p.join("closed"), std::fs::Permissions::from_mode(0o755));
        let _ = std::fs::remove_dir_all(p);
    }
    assert!(
        is_new,
        "a scratch folder is new: it is there, holds nothing and is no folder an earlier process left: {}",
        path.display()
    );
    assert_ne!(path, second_path, "two calls give two folders");
    assert!(gone, "both folders are removed at the end");
    assert!(untouched, "what an earlier process left is not touched");
}

// ----: the sentence of a replacement that cannot be written ---------------------------------------------------------------------

#[test]
fn b1042_an_update_that_cannot_be_written_names_the_pack_file_and_not_the_hidden_new_file() {
    use std::os::unix::fs::PermissionsExt;
    let text = format!(
        r#"{{"files": {{"{DELIVERY}": {{"{}": "1.0.7"}}}}}}"#,
        sha(OLD_DELIVERY_1_0_7.as_bytes())
    );
    let history = History::parse(&text).unwrap();
    let dir = scratch("b1042-sentence");
    let skill = dir.join("lifecycle-delivery");
    let file = skill.join("SKILL.md");
    write(&file, OLD_DELIVERY_1_0_7);
    std::fs::set_permissions(&skill, std::fs::Permissions::from_mode(0o555)).unwrap();
    // A user who may write into a read-only folder (root) cannot show the failure; the check is skipped for them.
    let probe = skill.join(".probe");
    let can_write = std::fs::write(&probe, b"x").is_ok();
    if can_write {
        std::fs::remove_file(&probe).unwrap();
    } else {
        let said = pack::install_skill_file_with(
            &history,
            &dir,
            "lifecycle-delivery",
            "SKILL.md",
            pack_text(DELIVERY),
        )
        .unwrap_err();
        assert!(
            said.starts_with(&format!("{}: ", file.display())),
            "the sentence starts with the file a person knows: {said}"
        );
        assert!(
            !said.contains("ham-new"),
            "the hidden new file is not named: {said}"
        );
        assert!(
            said.contains("os error"),
            "the system's reason is in the sentence: {said}"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), OLD_DELIVERY_1_0_7);
    }
    std::fs::set_permissions(&skill, std::fs::Permissions::from_mode(0o755)).unwrap();
}

// Pack 1.20.0 changed the self-check script alone: it reads git's output as it comes, so a large file in the history does not raise the
// memory it needs. A machine that holds the unedited 1.19.0 script gets the new one from `ham rules init`, and an edited copy is kept.
#[test]
fn i1133_the_history_names_the_1_19_0_self_check_script_and_an_install_replaces_it() {
    let (skill, path) = ("lifecycle-check", "scripts/lifecycle_check.py");
    let pack_path = format!(".agents/skills/{skill}/{path}");
    assert_eq!(
        History::pack().earlier_version(&pack_path, OLD_CHECK_1_19_0.as_bytes()),
        Some("1.19.0")
    );
    assert_ne!(OLD_CHECK_1_19_0, pack_text(&pack_path));
    assert!(pack_text(&pack_path).contains("for raw in proc.stdout"));
    let skills = scratch("i1133-check");
    write(&skills.join(skill).join(path), OLD_CHECK_1_19_0);
    assert_eq!(
        pack::install_skill_file(&skills, skill, path, pack_text(&pack_path)).unwrap(),
        Installed::Updated {
            was: "1.19.0".to_string()
        }
    );
    write(
        &skills.join(skill).join(path),
        &format!("{OLD_CHECK_1_19_0}\n# my own line\n"),
    );
    assert_eq!(
        pack::install_skill_file(&skills, skill, path, pack_text(&pack_path)).unwrap(),
        Installed::KeptEdited
    );
}

// Pack 1.21.0 changed these files of the skills. A machine that holds
// an unedited 1.20.0 text gets the new one from `ham rules init`, and an edited copy is kept.
#[test]
fn i1127_the_history_names_the_1_20_0_texts_and_an_install_replaces_them() {
    for (skill, path, old) in [
        (
            "lifecycle-check",
            "scripts/lifecycle_check.py",
            OLD_CHECK_1_20_0,
        ),
        ("lifecycle-check", "SKILL.md", OLD_CHECK_SKILL_1_20_0),
        ("lifecycle-tdd", "SKILL.md", OLD_TDD_SKILL_1_20_0),
        (
            "lifecycle-build-test",
            "SKILL.md",
            OLD_BUILD_TEST_SKILL_1_20_0,
        ),
        ("lifecycle-check", "scripts/scanner_kit.py", OLD_KIT_1_20_0),
    ] {
        let pack_path = format!(".agents/skills/{skill}/{path}");
        assert_eq!(
            History::pack().earlier_version(&pack_path, old.as_bytes()),
            Some("1.20.0"),
            "{pack_path}"
        );
        assert_ne!(old, pack_text(&pack_path), "{pack_path}");
        let skills = scratch(&format!("i1127-{skill}-{}", path.replace('/', "-")));
        write(&skills.join(skill).join(path), old);
        assert_eq!(
            pack::install_skill_file(&skills, skill, path, pack_text(&pack_path)).unwrap(),
            Installed::Updated {
                was: "1.20.0".to_string()
            },
            "{pack_path}"
        );
        write(
            &skills.join(skill).join(path),
            &format!("{old}\n# my own line\n"),
        );
        assert_eq!(
            pack::install_skill_file(&skills, skill, path, pack_text(&pack_path)).unwrap(),
            Installed::KeptEdited,
            "{pack_path}"
        );
    }
}

// Pack 1.22.0 (issue 1154) changed the scanner kit alone: a file whose clean filter git config defines counts whole. A machine that holds an
// unedited 1.21.0 text of the kit gets the new one from `ham rules init`, and an edited copy is kept.
#[test]
fn b1055_the_history_names_the_1_21_0_kit_and_an_install_replaces_it() {
    let pack_path = ".agents/skills/lifecycle-check/scripts/scanner_kit.py";
    assert_eq!(
        History::pack().earlier_version(pack_path, OLD_KIT_1_21_0.as_bytes()),
        Some("1.21.0")
    );
    assert_ne!(OLD_KIT_1_21_0, pack_text(pack_path));
    let skills = scratch("b1055-lifecycle-check-scanner-kit");
    let file = skills
        .join("lifecycle-check")
        .join("scripts/scanner_kit.py");
    write(&file, OLD_KIT_1_21_0);
    assert_eq!(
        pack::install_skill_file(
            &skills,
            "lifecycle-check",
            "scripts/scanner_kit.py",
            pack_text(pack_path)
        )
        .unwrap(),
        Installed::Updated {
            was: "1.21.0".to_string()
        }
    );
    write(&file, &format!("{OLD_KIT_1_21_0}\n# my own line\n"));
    assert_eq!(
        pack::install_skill_file(
            &skills,
            "lifecycle-check",
            "scripts/scanner_kit.py",
            pack_text(pack_path)
        )
        .unwrap(),
        Installed::KeptEdited
    );
}

// Pack 1.23.0 (issue 1171) changed the self-check and its skill: on the quick path LC-4 judges only the run's commits. A machine that holds an
// unedited 1.22.0 text of either file gets the new one from `ham rules init`, and an edited copy is kept.
#[test]
fn i1171_the_history_names_the_1_22_0_check_texts_and_an_install_replaces_them() {
    for (path, old) in [
        ("scripts/lifecycle_check.py", OLD_CHECK_1_22_0),
        ("SKILL.md", OLD_CHECK_SKILL_1_22_0),
    ] {
        let pack_path = format!(".agents/skills/lifecycle-check/{path}");
        assert_eq!(
            History::pack().earlier_version(&pack_path, old.as_bytes()),
            Some("1.22.0"),
            "{pack_path}"
        );
        assert_ne!(old, pack_text(&pack_path), "{pack_path}");
        let skills = scratch(&format!("i1171-lifecycle-check-{}", path.replace('/', "-")));
        let file = skills.join("lifecycle-check").join(path);
        write(&file, old);
        assert_eq!(
            pack::install_skill_file(&skills, "lifecycle-check", path, pack_text(&pack_path))
                .unwrap(),
            Installed::Updated {
                was: "1.22.0".to_string()
            },
            "{pack_path}"
        );
        write(&file, &format!("{old}\n# my own line\n"));
        assert_eq!(
            pack::install_skill_file(&skills, "lifecycle-check", path, pack_text(&pack_path))
                .unwrap(),
            Installed::KeptEdited,
            "{pack_path}"
        );
    }
}

// Pack 1.24.0 changed the check skill: it runs the self-check and the scanner kit by the exact path of the placed scripts. A machine that
// holds an unedited 1.23.0 text gets the new one from `ham rules init`, and an edited copy is kept.
#[test]
fn issue_619_the_history_names_the_1_23_0_check_skill_and_an_install_replaces_it() {
    let pack_path = ".agents/skills/lifecycle-check/SKILL.md";
    assert_eq!(
        History::pack().earlier_version(pack_path, OLD_CHECK_SKILL_1_23_0.as_bytes()),
        Some("1.23.0")
    );
    assert_ne!(OLD_CHECK_SKILL_1_23_0, pack_text(pack_path));
    assert!(pack_text(pack_path).contains(
        "python3 \"${HAMH_ENGINE_CONFIG_ROOT:-.agents}/skills/lifecycle-check/scripts/lifecycle_check.py\""
    ));
    let skills = scratch("issue-619-lifecycle-check-skill");
    let file = skills.join("lifecycle-check").join("SKILL.md");
    write(&file, OLD_CHECK_SKILL_1_23_0);
    assert_eq!(
        pack::install_skill_file(&skills, "lifecycle-check", "SKILL.md", pack_text(pack_path))
            .unwrap(),
        Installed::Updated {
            was: "1.23.0".to_string()
        }
    );
    write(&file, &format!("{OLD_CHECK_SKILL_1_23_0}\n# my own line\n"));
    assert_eq!(
        pack::install_skill_file(&skills, "lifecycle-check", "SKILL.md", pack_text(pack_path))
            .unwrap(),
        Installed::KeptEdited
    );
}

// Pack 1.27.0 (issue 1288) changed the self-check, its skill and the test-first skill: with a known base LC-4 compares the count with the level at the
// base, and a skip call whose message starts NOT RUN:, after a line that finds the tool missing, is named. A machine that holds an unedited 1.26.0 text of any of them gets the new one from `ham rules init`,
// and an edited copy is kept.
#[test]
fn i1288_the_history_names_the_1_26_0_check_and_tdd_texts_and_an_install_replaces_them() {
    for (skill, path, old) in [
        (
            "lifecycle-check",
            "scripts/lifecycle_check.py",
            OLD_CHECK_1_26_0,
        ),
        ("lifecycle-check", "SKILL.md", OLD_CHECK_SKILL_1_26_0),
        ("lifecycle-tdd", "SKILL.md", OLD_TDD_SKILL_1_26_0),
    ] {
        let pack_path = format!(".agents/skills/{skill}/{path}");
        assert_eq!(
            History::pack().earlier_version(&pack_path, old.as_bytes()),
            Some("1.26.0"),
            "{pack_path}"
        );
        assert_ne!(old, pack_text(&pack_path), "{pack_path}");
        let skills = scratch(&format!("i1288-{skill}-{}", path.replace('/', "-")));
        let file = skills.join(skill).join(path);
        write(&file, old);
        assert_eq!(
            pack::install_skill_file(&skills, skill, path, pack_text(&pack_path)).unwrap(),
            Installed::Updated {
                was: "1.26.0".to_string()
            },
            "{pack_path}"
        );
        write(&file, &format!("{old}\n# my own line\n"));
        assert_eq!(
            pack::install_skill_file(&skills, skill, path, pack_text(&pack_path)).unwrap(),
            Installed::KeptEdited,
            "{pack_path}"
        );
    }
}

// Pack 1.30.0 (issue 1372) changed the self-check and its skill: LC-2 judges the context-index rows the run added or changed, skips a header equal to
// the first and names another header by its line. A machine that holds an unedited text of either from pack 1.28.0 or 1.29.0 (the same texts; the
// history names 1.29.0, the last lock that held them) gets the new one from `ham rules init`, and an edited copy is kept.
#[test]
fn i1372_the_history_names_the_1_29_0_check_texts_and_an_install_replaces_them() {
    for (path, old) in [
        ("scripts/lifecycle_check.py", OLD_CHECK_1_29_0),
        ("SKILL.md", OLD_CHECK_SKILL_1_29_0),
    ] {
        let pack_path = format!(".agents/skills/lifecycle-check/{path}");
        assert_eq!(
            History::pack().earlier_version(&pack_path, old.as_bytes()),
            Some("1.29.0"),
            "{pack_path}"
        );
        assert_ne!(old, pack_text(&pack_path), "{pack_path}");
        let skills = scratch(&format!("i1372-{}", path.replace('/', "-")));
        let file = skills.join("lifecycle-check").join(path);
        write(&file, old);
        assert_eq!(
            pack::install_skill_file(&skills, "lifecycle-check", path, pack_text(&pack_path))
                .unwrap(),
            Installed::Updated {
                was: "1.29.0".to_string()
            },
            "{pack_path}"
        );
        write(&file, &format!("{old}\n# my own line\n"));
        assert_eq!(
            pack::install_skill_file(&skills, "lifecycle-check", path, pack_text(&pack_path))
                .unwrap(),
            Installed::KeptEdited,
            "{pack_path}"
        );
    }
}

// Pack 1.31.0 changed the skill lifecycle-adr for the first time since pack 1.27.0: the section keeps the exact
// heading `ADRs consulted` whatever the request calls the records, and every closing message repeats it. A machine that holds the unedited text of packs
// 1.27.0 to 1.30.0 (the history names 1.30.0, the last lock that held it) gets the new one from `ham rules init`, and an edited copy is kept.
#[test]
fn i759r_the_history_names_the_1_30_0_adr_skill_and_an_install_replaces_it() {
    let pack_path = ".agents/skills/lifecycle-adr/SKILL.md";
    let old = OLD_ADR_SKILL_1_30_0;
    assert_eq!(
        History::pack().earlier_version(pack_path, old.as_bytes()),
        Some("1.30.0")
    );
    assert_ne!(old, pack_text(pack_path));
    assert!(
        pack_text(pack_path)
            .contains("heading line is exactly one of `## ADRs consulted` or `ADRs consulted:`")
    );
    let skills = scratch("i759r-adr");
    let file = skills.join("lifecycle-adr").join("SKILL.md");
    write(&file, old);
    assert_eq!(
        pack::install_skill_file(&skills, "lifecycle-adr", "SKILL.md", pack_text(pack_path))
            .unwrap(),
        Installed::Updated {
            was: "1.30.0".to_string()
        }
    );
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        pack_text(pack_path)
    );
    write(&file, &format!("{old}\n# my own line\n"));
    assert_eq!(
        pack::install_skill_file(&skills, "lifecycle-adr", "SKILL.md", pack_text(pack_path))
            .unwrap(),
        Installed::KeptEdited
    );
}

// Pack 1.32.0 changed the self-check: LC-7 asks no build or test command of a root AGENTS.md that is the user's own text and that the run did
// not change. A machine that holds an unedited copy of the script packs 1.30.0 and 1.31.0 shipped (the history names 1.31.0, the last lock that held it)
// gets the new one from `ham rules init`, and an edited copy is kept.
#[test]
fn i507_the_history_names_the_1_30_0_script_and_an_install_replaces_it() {
    let pack_path = ".agents/skills/lifecycle-check/scripts/lifecycle_check.py";
    assert_eq!(
        History::pack().earlier_version(pack_path, OLD_CHECK_1_30_0.as_bytes()),
        Some("1.31.0")
    );
    assert_ne!(OLD_CHECK_1_30_0, pack_text(pack_path));
    let skills = scratch("i507-scripts-lifecycle_check.py");
    let file = skills
        .join("lifecycle-check")
        .join("scripts/lifecycle_check.py");
    write(&file, OLD_CHECK_1_30_0);
    assert_eq!(
        pack::install_skill_file(
            &skills,
            "lifecycle-check",
            "scripts/lifecycle_check.py",
            pack_text(pack_path)
        )
        .unwrap(),
        Installed::Updated {
            was: "1.31.0".to_string()
        }
    );
    write(&file, &format!("{OLD_CHECK_1_30_0}\n# my own line\n"));
    assert_eq!(
        pack::install_skill_file(
            &skills,
            "lifecycle-check",
            "scripts/lifecycle_check.py",
            pack_text(pack_path)
        )
        .unwrap(),
        Installed::KeptEdited
    );
}

// Pack 1.32.0 adds rules to the skills lifecycle-research (comparable projects, a challenge to the chosen option, a run-time probe) and
// lifecycle-loop (the thinnest working path first, a component only when a check needs it, ideas named in the last message). A machine that holds
// the unedited 1.31.0 text of either gets the new one from `ham rules init`, a second install leaves it as it is, and an edited copy is kept byte for byte.
// Release 5.75's own pack 1.32.0 shipped both texts unchanged, so since the pack 1.33.0 fold the history names 1.32.0, the last lock that held them.
#[test]
fn i504_the_history_names_the_1_31_0_research_and_loop_skills_and_an_install_replaces_them_and_keeps_an_edited_one()
 {
    for (skill, old) in [
        ("lifecycle-research", OLD_RESEARCH_1_31_0),
        ("lifecycle-loop", OLD_LOOP_1_31_0),
    ] {
        let pack_path = format!(".agents/skills/{skill}/SKILL.md");
        assert_eq!(
            History::pack().earlier_version(&pack_path, old.as_bytes()),
            Some("1.32.0"),
            "{pack_path}"
        );
        let new = pack_text(&pack_path);
        assert_ne!(old, new, "{pack_path}");
        let skills = scratch(&format!("i504-{skill}"));
        let file = skills.join(skill).join("SKILL.md");
        write(&file, old);
        assert_eq!(
            pack::install_skill_file(&skills, skill, "SKILL.md", new).unwrap(),
            Installed::Updated {
                was: "1.32.0".to_string()
            },
            "{pack_path}"
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), new, "{pack_path}");
        assert_eq!(
            pack::install_skill_file(&skills, skill, "SKILL.md", new).unwrap(),
            Installed::Same,
            "{pack_path}: a second install is stable"
        );
        let edited = format!("{old}\n# my own line\n");
        write(&file, &edited);
        assert_eq!(
            pack::install_skill_file(&skills, skill, "SKILL.md", new).unwrap(),
            Installed::KeptEdited,
            "{pack_path}"
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            edited,
            "{pack_path}: the edited copy is kept byte for byte"
        );
        assert_eq!(
            pack::install_skill_file(&skills, skill, "SKILL.md", new).unwrap(),
            Installed::KeptEdited,
            "{pack_path}: a second install keeps it too"
        );
    }
}

// Pack 1.33.0 (issue 1442) changed the `auto` and `full` contract texts (the Records paragraph says a goal check that limits the changed paths leaves the
// records out), the self-check script (LC-7 notes a README.md outside such a limit) and the delivery skill (step 4). A machine that holds an unedited
// 1.31.0 text of any of them gets the new one from `ham rules init`, and an edited copy is kept.
#[test]
fn i1442_the_history_names_the_1_31_0_texts_and_an_install_replaces_them() {
    // At least 1.32.0: a later version keeps the 1.31.0 entries of the history.
    let version: Vec<u32> = pack::version()
        .split('.')
        .map(|n| n.parse().unwrap())
        .collect();
    assert!(version >= vec![1, 32, 0], "{version:?}");
    // Release 5.75's own pack 1.32.0 shipped the 1.31.0 contract texts unchanged, so since the pack 1.33.0 fold the history names 1.32.0 for them; the
    // script and the skill changed in 1.32.0 and keep 1.31.0.
    for (label, old) in [("auto", OLD_AUTO_1_31_0), ("full", OLD_FULL_1_31_0)] {
        assert_eq!(
            History::pack().earlier_version("AGENTS.md", old.as_bytes()),
            Some("1.32.0"),
            "{label}"
        );
        assert!(
            !old.contains("The records are the harness's own"),
            "{label}"
        );
    }
    let rule = scratch("i1442-contract");
    write(&rule.join(pack::CONTRACT_RULE), OLD_AUTO_1_31_0);
    assert_eq!(
        pack::install_rule(&rule, pack::CONTRACT_RULE, pack::CONTRACT).unwrap(),
        Installed::Updated {
            was: "1.32.0".to_string()
        }
    );
    assert_eq!(
        std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap(),
        pack::CONTRACT
    );
    write(
        &rule.join(pack::CONTRACT_RULE),
        &format!("{OLD_AUTO_1_31_0}\n- my own line\n"),
    );
    assert_eq!(
        pack::install_rule(&rule, pack::CONTRACT_RULE, pack::CONTRACT).unwrap(),
        Installed::KeptEdited
    );
    for (skill, path, old) in [
        (
            "lifecycle-check",
            "scripts/lifecycle_check.py",
            OLD_CHECK_1_31_0,
        ),
        ("lifecycle-delivery", "SKILL.md", OLD_DELIVERY_1_31_0),
    ] {
        let pack_path = format!(".agents/skills/{skill}/{path}");
        assert_eq!(
            History::pack().earlier_version(&pack_path, old.as_bytes()),
            Some("1.31.0"),
            "{pack_path}"
        );
        assert_ne!(old, pack_text(&pack_path), "{pack_path}");
        let skills = scratch(&format!("i1442-{skill}"));
        let file = skills.join(skill).join(path);
        write(&file, old);
        assert_eq!(
            pack::install_skill_file(&skills, skill, path, pack_text(&pack_path)).unwrap(),
            Installed::Updated {
                was: "1.31.0".to_string()
            },
            "{pack_path}"
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            pack_text(&pack_path)
        );
        write(&file, &format!("{old}\n# my own line\n"));
        assert_eq!(
            pack::install_skill_file(&skills, skill, path, pack_text(&pack_path)).unwrap(),
            Installed::KeptEdited,
            "{pack_path}"
        );
    }
}

// Pack 1.33.0 changed the research and loop skills, the `auto` and `full`
// contract texts and the delivery skill (issue 1442), and the self-check script (issues 1442 and 1447: the path-limit note of LC-7 and fenced code in
// LC-1). A machine that holds an unedited 1.32.0 text of any of them gets the new one from `ham rules init`, and an edited copy is kept.
#[test]
fn i1447_the_history_names_the_1_32_0_texts_and_an_install_replaces_them() {
    // Pack 1.34.0 (issues 1474 and 1476) keeps the 1.32.0 entries.
    assert_eq!(pack::version(), "1.37.0");
    for (label, old) in [("auto", OLD_AUTO_1_32_0), ("full", OLD_FULL_1_32_0)] {
        assert_eq!(
            History::pack().earlier_version("AGENTS.md", old.as_bytes()),
            Some("1.32.0"),
            "{label}"
        );
    }
    let rule = scratch("i1447-contract");
    write(&rule.join(pack::CONTRACT_RULE), OLD_AUTO_1_32_0);
    assert_eq!(
        pack::install_rule(&rule, pack::CONTRACT_RULE, pack::CONTRACT).unwrap(),
        Installed::Updated {
            was: "1.32.0".to_string()
        }
    );
    write(
        &rule.join(pack::CONTRACT_RULE),
        &format!("{OLD_AUTO_1_32_0}\n- my own line\n"),
    );
    assert_eq!(
        pack::install_rule(&rule, pack::CONTRACT_RULE, pack::CONTRACT).unwrap(),
        Installed::KeptEdited
    );
    assert!(!OLD_CHECK_1_32_0.contains("def unfenced"));
    for (skill, path, old) in [
        (
            "lifecycle-check",
            "scripts/lifecycle_check.py",
            OLD_CHECK_1_32_0,
        ),
        ("lifecycle-delivery", "SKILL.md", OLD_DELIVERY_1_32_0),
        ("lifecycle-research", "SKILL.md", OLD_RESEARCH_1_32_0),
        ("lifecycle-loop", "SKILL.md", OLD_LOOP_1_32_0),
    ] {
        let pack_path = format!(".agents/skills/{skill}/{path}");
        assert_eq!(
            History::pack().earlier_version(&pack_path, old.as_bytes()),
            Some("1.32.0"),
            "{pack_path}"
        );
        assert_ne!(old, pack_text(&pack_path), "{pack_path}");
        let skills = scratch(&format!("i1447-{skill}"));
        let file = skills.join(skill).join(path);
        write(&file, old);
        assert_eq!(
            pack::install_skill_file(&skills, skill, path, pack_text(&pack_path)).unwrap(),
            Installed::Updated {
                was: "1.32.0".to_string()
            },
            "{pack_path}"
        );
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            pack_text(&pack_path)
        );
        write(&file, &format!("{old}\n# my own line\n"));
        assert_eq!(
            pack::install_skill_file(&skills, skill, path, pack_text(&pack_path)).unwrap(),
            Installed::KeptEdited,
            "{pack_path}"
        );
    }
}

// Pack 1.34.0 (issues 1474 and 1476, folded once over release 5.76's 1.33.0) changed the self-check (LC-8 and LC-3 judge commit order over the
// run's own first-parent commits; LC-8 fails an unsafe cleanup trap of the run's own scripts), the check skill and the contract texts. A machine that
// holds an unedited copy of the script pack 1.33.0 shipped (the history names 1.33.0) gets the new one from `ham rules init`, and an edited copy is kept.
const OLD_CHECK_1_33_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.33.0-lifecycle_check.py.txt");

#[test]
fn i1474_the_history_names_the_1_33_0_script_and_an_install_replaces_it() {
    let pack_path = ".agents/skills/lifecycle-check/scripts/lifecycle_check.py";
    assert_eq!(
        History::pack().earlier_version(pack_path, OLD_CHECK_1_33_0.as_bytes()),
        Some("1.33.0")
    );
    assert_ne!(OLD_CHECK_1_33_0, pack_text(pack_path));
    assert!(!OLD_CHECK_1_33_0.contains("def own_commits"));
    assert!(pack_text(pack_path).contains("def own_commits"));
    let skills = scratch("i1474-scripts-lifecycle_check.py");
    let file = skills
        .join("lifecycle-check")
        .join("scripts/lifecycle_check.py");
    write(&file, OLD_CHECK_1_33_0);
    assert_eq!(
        pack::install_skill_file(
            &skills,
            "lifecycle-check",
            "scripts/lifecycle_check.py",
            pack_text(pack_path)
        )
        .unwrap(),
        Installed::Updated {
            was: "1.33.0".to_string()
        }
    );
    write(&file, &format!("{OLD_CHECK_1_33_0}\n# my own line\n"));
    assert_eq!(
        pack::install_skill_file(
            &skills,
            "lifecycle-check",
            "scripts/lifecycle_check.py",
            pack_text(pack_path)
        )
        .unwrap(),
        Installed::KeptEdited
    );
}

// Pack 1.34.0 (issue 1476 in the fold of issues 1474 and 1476): the contract gains a bullet on temp folders in scripts, the build-and-test skill an
// item on them, and LC-8 of the self-check (with its skill line) fails a cleanup trap that removes more than a checked temp folder. An unedited
// 1.33.0 text of each changed file is replaced by `ham rules init`, and an edited one is kept.
const OLD_AUTO_1_33_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.33.0-AGENTS.md.txt");
const OLD_FULL_1_33_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.33.0-AGENTS-full.md.txt");
const OLD_QUICK_1_33_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.33.0-AGENTS-quick.md.txt");
const OLD_BUILD_TEST_1_33_0: &str = include_str!(
    "../../../fixtures/lifecycle/pack-earlier/1.33.0-lifecycle-build-test-SKILL.md.txt"
);
const OLD_CHECK_SKILL_1_33_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.33.0-lifecycle-check-SKILL.md.txt");

#[test]
fn i1476_an_install_replaces_an_unedited_1_33_0_text_of_each_changed_file() {
    assert_eq!(pack::version(), "1.37.0");
    for (label, old) in [
        ("auto", OLD_AUTO_1_33_0),
        ("full", OLD_FULL_1_33_0),
        ("quick", OLD_QUICK_1_33_0),
    ] {
        assert_eq!(
            History::pack().earlier_version("AGENTS.md", old.as_bytes()),
            Some("1.33.0"),
            "{label}"
        );
        assert!(!old.contains("mktemp -d) || exit 1"), "{label}");
        let dir = scratch(&format!("i1476-rule-{label}"));
        write(&dir.join(pack::CONTRACT_RULE), old);
        assert_eq!(
            pack::install_rule(&dir, pack::CONTRACT_RULE, pack::CONTRACT).unwrap(),
            Installed::Updated {
                was: "1.33.0".to_string()
            },
            "{label}"
        );
        assert!(
            std::fs::read_to_string(dir.join(pack::CONTRACT_RULE))
                .unwrap()
                .contains("t=$(mktemp -d) || exit 1")
        );
        write(
            &dir.join(pack::CONTRACT_RULE),
            &format!("{old}\n- my own line\n"),
        );
        assert_eq!(
            pack::install_rule(&dir, pack::CONTRACT_RULE, pack::CONTRACT).unwrap(),
            Installed::KeptEdited,
            "{label}"
        );
    }
    for (skill, path, old) in [
        ("lifecycle-build-test", "SKILL.md", OLD_BUILD_TEST_1_33_0),
        ("lifecycle-check", "SKILL.md", OLD_CHECK_SKILL_1_33_0),
        (
            "lifecycle-check",
            "scripts/lifecycle_check.py",
            OLD_CHECK_1_33_0,
        ),
    ] {
        let pack_path = format!(".agents/skills/{skill}/{path}");
        assert_eq!(
            History::pack().earlier_version(&pack_path, old.as_bytes()),
            Some("1.33.0"),
            "{pack_path}"
        );
        assert_ne!(old, pack_text(&pack_path), "{pack_path}");
        let skills = scratch(&format!("i1476-{skill}-{}", path.replace('/', "-")));
        let file = skills.join(skill).join(path);
        write(&file, old);
        assert_eq!(
            pack::install_skill_file(&skills, skill, path, pack_text(&pack_path)).unwrap(),
            Installed::Updated {
                was: "1.33.0".to_string()
            },
            "{pack_path}"
        );
        write(&file, &format!("{old}\n# my own line\n"));
        assert_eq!(
            pack::install_skill_file(&skills, skill, path, pack_text(&pack_path)).unwrap(),
            Installed::KeptEdited,
            "{pack_path}"
        );
    }
}

// Pack 1.34.0 (issue 1478, folded with issues 1474 and 1476) changed the self-check (LC-8's out-of-order problem says what to do) and the
// research skill (item 8: a request that already decides the design still gets one note before the first code commit). A machine that holds an
// unedited copy of either text of release 5.76's pack 1.33.0 (the history names 1.33.0) gets the new one from `ham rules init`, and an edited
// copy is kept.
#[test]
fn i1478_the_history_names_the_1_33_0_texts_and_an_install_replaces_them() {
    let new_line = "a missed order is named in your last message";
    let item_8 = "8. On the eight steps, a request that already decides the design";
    for (skill, file, old, new) in [
        (
            "lifecycle-check",
            "scripts/lifecycle_check.py",
            OLD_CHECK_1_33_0,
            new_line,
        ),
        (
            "lifecycle-research",
            "SKILL.md",
            OLD_RESEARCH_1_33_0,
            item_8,
        ),
    ] {
        let pack_path = format!(".agents/skills/{skill}/{file}");
        assert_eq!(
            History::pack().earlier_version(&pack_path, old.as_bytes()),
            Some("1.33.0"),
            "{pack_path}"
        );
        assert_ne!(old, pack_text(&pack_path));
        assert!(!old.contains(new), "{pack_path}");
        assert!(pack_text(&pack_path).contains(new), "{pack_path}");
        let skills = scratch(&format!("i1478-{skill}"));
        let target = skills.join(skill).join(file);
        write(&target, old);
        assert_eq!(
            pack::install_skill_file(&skills, skill, file, pack_text(&pack_path)).unwrap(),
            Installed::Updated {
                was: "1.33.0".to_string()
            },
            "{pack_path}"
        );
        write(&target, &format!("{old}\n# my own line\n"));
        assert_eq!(
            pack::install_skill_file(&skills, skill, file, pack_text(&pack_path)).unwrap(),
            Installed::KeptEdited,
            "{pack_path}"
        );
    }
}

const OLD_AUTO_1_36_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.36.0-AGENTS.md.txt");
const OLD_FULL_1_36_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.36.0-AGENTS-full.md.txt");
const OLD_RESEARCH_1_36_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.36.0-lifecycle-research-SKILL.md.txt");

// Pack 1.35.0 (issue 1442, the open part) changed one sentence of the `auto` and `full` texts and one line of the delivery skill. Each 1.34.0 text is that of 1.36.0 (the skill: the new one) with those words put back, and its SHA-256 shows it. A machine that holds an unedited copy gets the
// new text from `ham rules init`, and an edited copy is kept.
#[test]
fn i1442_an_install_replaces_an_unedited_1_34_0_text() {
    let back = |text: &str, words: &[(&str, &str)]| {
        words.iter().fold(text.to_string(), |text, (new, old)| {
            assert_eq!(text.matches(new).count(), 1, "{new}");
            text.replace(new, old)
        })
    };
    let limit = [(
        "and a root file outside its limit",
        "and a README.md outside its limit",
    )];
    for (flow, words, want) in [
        (
            LifecycleFlow::Auto,
            &limit[..],
            "96d6caf3370fcacb9faed75050491948c8cc615f4cf3ab0ec945141353581b7e",
        ),
        (
            LifecycleFlow::Full,
            &limit[..],
            "d5a9444802802e7c2c654cf6bd72491704083d051e7d376a10524a2b3bb5042a",
        ),
    ] {
        let new = pack::contract_text(flow);
        let last = if flow == LifecycleFlow::Auto {
            OLD_AUTO_1_36_0
        } else {
            OLD_FULL_1_36_0
        };
        let old = back(last, words);
        assert_eq!(sha(old.as_bytes()), want, "{}", flow.word());
        let dir = scratch(&format!("i1442-rule-{}", flow.word()));
        let rule = dir.join(pack::CONTRACT_RULE);
        write(&rule, &old);
        let was = "1.34.0".to_string();
        assert_eq!(
            pack::install_rule(&dir, pack::CONTRACT_RULE, new).unwrap(),
            Installed::Updated { was }
        );
        assert_eq!(std::fs::read_to_string(&rule).unwrap(), new);
        write(&rule, &format!("{old}\n- my own line\n"));
        assert_eq!(
            pack::install_rule(&dir, pack::CONTRACT_RULE, new).unwrap(),
            Installed::KeptEdited
        );
    }
    let skill = "lifecycle-delivery";
    let words = ("leaves this file or AGENTS.md out", "leaves README.md out");
    let want = "60c64efd1f3944dfd66cc88567141b222a6ae1268f5239b81bc77035344b6aef";

    let new = pack_text(&format!(".agents/skills/{skill}/SKILL.md"));
    let old = back(new, &[words]);
    assert_eq!(sha(old.as_bytes()), want, "{skill}");
    let skills = scratch(&format!("i1442-{skill}"));
    write(&skills.join(skill).join("SKILL.md"), &old);
    let was = "1.34.0".to_string();
    assert_eq!(
        pack::install_skill_file(&skills, skill, "SKILL.md", new).unwrap(),
        Installed::Updated { was }
    );
}

// Pack 1.37.0 (issue 1552) says in the contract and the research skill that a missed order is no blocker. An unedited 1.36.0 text is replaced by
// `ham rules init`, and an edited one is kept.
#[test]
fn i1552_an_install_replaces_an_unedited_1_36_0_text_and_keeps_an_edited_one() {
    let cases = |old: &str| {
        let was = "1.36.0".to_string();
        [
            (old.to_string(), Installed::Updated { was }),
            (format!("{old}\n- mine\n"), Installed::KeptEdited),
        ]
    };
    for (flow, old) in [
        (LifecycleFlow::Auto, OLD_AUTO_1_36_0),
        (LifecycleFlow::Full, OLD_FULL_1_36_0),
    ] {
        let dir = scratch(&format!("i1552-rule-{}", flow.word()));
        for (text, want) in cases(old) {
            write(&dir.join(pack::CONTRACT_RULE), &text);
            let got = pack::install_rule(&dir, pack::CONTRACT_RULE, pack::contract_text(flow));
            assert_eq!(got.unwrap(), want, "{}", flow.word());
        }
    }
    let skill = "lifecycle-research";
    let new = pack_text(".agents/skills/lifecycle-research/SKILL.md");
    let skills = scratch("i1552-research");
    for (text, want) in cases(OLD_RESEARCH_1_36_0) {
        write(&skills.join(skill).join("SKILL.md"), &text);
        let got = pack::install_skill_file(&skills, skill, "SKILL.md", new);
        assert_eq!(got.unwrap(), want);
    }
}
