//! The setting `run.lifecycle_flow` and the three texts of the lifecycle contract.
//!
//! The contract is rendered from one source (`lifecycle/contract.src`, `lifecycle/contract.py`) into three texts: `full` (the eight steps), `quick` (the quick path
//! alone) and `auto` (a flow statement, then both). `ham rules init` installs one of them as the rule `10-lifecycle.md`, as `run.lifecycle_flow` says: `auto` unless
//! the file says `full` or `quick`. A rule file the user edited is never replaced; an unedited text of the pack, of this version or an earlier one, is.
//!
//! A text rule cannot make a model classify a task correctly. These tests pin the setting, the rendering and the installer; the release gate (new projects, full
//! flow, 6 of 6 runs) is the empirical check of the default.
#![allow(clippy::unwrap_used)]

use ham_core::config::{
    Config, KEYS, LifecycleFlow, get_key, lifecycle_flow, parse_config, read_config, render_config,
    set_key, unset_key,
};
use ham_core::config_write::plan_set;
use ham_core::pack::{self, History, Installed};
use ham_core::rules::validate_rule;
use ham_core::settings::{Applies, DefaultValue, Group, Key, Kind, Order, ROWS};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

const OLD_CONTRACT_1_2_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.2.0-AGENTS.md.txt");
const OLD_LOOP_1_2_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.2.0-lifecycle-loop-SKILL.md.txt");
const OLD_DELIVERY_1_2_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.2.0-lifecycle-delivery-SKILL.md.txt");
// The three texts of the contract in pack 1.3.0, before the Flow trailer: the pack lists `auto`, and `lock.py --earlier` listed the other two.
const OLD_AUTO_1_3_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.3.0-AGENTS.md.txt");
const OLD_FULL_1_3_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.3.0-AGENTS-full.md.txt");
const OLD_QUICK_1_3_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.3.0-AGENTS-quick.md.txt");
// The delivery skill of pack 1.3.0: its step 5 ends the body with the DOX line and says nothing of the Flow line.
const OLD_DELIVERY_1_3_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.3.0-lifecycle-delivery-SKILL.md.txt");

// The three texts of the contract in pack 1.7.0, before the outside paragraph stopped naming a service of one team's CI: the pack lists `auto`, and `lock.py --earlier` lists the other two.
const OLD_AUTO_1_7_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.7.0-AGENTS.md.txt");
const OLD_FULL_1_7_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.7.0-AGENTS-full.md.txt");
const OLD_QUICK_1_7_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.7.0-AGENTS-quick.md.txt");

// The three texts of the contract in pack 1.6.0, before the contract was reworded to name no script and no failure of one repository: the pack lists `auto`, and `lock.py --earlier` lists the other two.
const OLD_AUTO_1_6_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.6.0-AGENTS.md.txt");
const OLD_FULL_1_6_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.6.0-AGENTS-full.md.txt");
const OLD_QUICK_1_6_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.6.0-AGENTS-quick.md.txt");

// The three texts of the contract in pack 1.5.0, before the six verification bullets: the pack lists `auto`, and `lock.py --earlier` lists the other two.
const OLD_AUTO_1_5_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.5.0-AGENTS.md.txt");
const OLD_FULL_1_5_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.5.0-AGENTS-full.md.txt");
const OLD_QUICK_1_5_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.5.0-AGENTS-quick.md.txt");

// The three texts of the contract in pack 1.4.0, before the NOT RUN sentence for a missing tool: the pack lists `auto`, and `lock.py --earlier` lists the other two.
const OLD_AUTO_1_4_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.4.0-AGENTS.md.txt");
const OLD_FULL_1_4_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.4.0-AGENTS-full.md.txt");
const OLD_QUICK_1_4_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.4.0-AGENTS-quick.md.txt");
// The loop skill of pack 1.4.0: steps 5 and 7 wait for "every check" and say nothing of a check that a missing tool stops.
const OLD_LOOP_1_4_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.4.0-lifecycle-loop-SKILL.md.txt");

// The three texts of the contract in pack 1.12.0, before the order of the failing run was tightened: the pack lists `auto`, and `lock.py --earlier` listed the other two.
const OLD_AUTO_1_12_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.12.0-AGENTS.md.txt");
const OLD_FULL_1_12_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.12.0-AGENTS-full.md.txt");
const OLD_QUICK_1_12_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.12.0-AGENTS-quick.md.txt");

// The `full` text of the contract in packs 1.13.0 to 1.15.0, before step 5 said that `<command>` is the exact command: the pack lists `auto`, and `lock.py --earlier` lists this one.
const OLD_FULL_1_15_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.15.0-AGENTS-full.md.txt");

// The three texts of the contract in pack 1.16.0, before the wait on a background run became a wait for the end file the run writes: the pack lists `auto`, and
// `lock.py --earlier` lists `full` and `quick`.
const OLD_AUTO_1_16_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.16.0-AGENTS.md.txt");
const OLD_FULL_1_16_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.16.0-AGENTS-full.md.txt");
const OLD_QUICK_1_16_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.16.0-AGENTS-quick.md.txt");

// The three texts of the contract in pack 1.17.0, before a background run got a process group of its own and its exit code only after the command returned: the
// pack lists `auto`, and `lock.py --earlier` lists `full` and `quick`.
const OLD_AUTO_1_17_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.17.0-AGENTS.md.txt");
const OLD_FULL_1_17_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.17.0-AGENTS-full.md.txt");
const OLD_QUICK_1_17_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.17.0-AGENTS-quick.md.txt");
// The three texts of the contract in pack 1.18.0, before the eight steps asked for a forecast of the work and each message that ends a prompt for
// what the work took: the pack lists `auto`, and `lock.py --earlier` lists `full` and `quick`.
const OLD_AUTO_1_18_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.18.0-AGENTS.md.txt");
const OLD_FULL_1_18_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.18.0-AGENTS-full.md.txt");
const OLD_QUICK_1_18_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.18.0-AGENTS-quick.md.txt");
// The three texts of pack 1.20.0, before the `auto` text's quick-path sentence about the cycles named its path (issue 1093) and the base-commit
// worktree of every text got its place (issue 1106, pack 1.21.0): the pack lists `auto`, and `lock.py --earlier` lists `full` and `quick`.
const OLD_AUTO_1_20_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.20.0-AGENTS.md.txt");
const OLD_FULL_1_20_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.20.0-AGENTS-full.md.txt");
const OLD_QUICK_1_20_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.20.0-AGENTS-quick.md.txt");
// The `auto` and `full` texts of packs 1.21.0 to 1.23.0, before step 8 gave the one command of the placed self-check script in place of a search of
// `/`: the pack lists `auto`, and `lock.py --earlier` lists `full`. The `quick` text did not change.
const OLD_AUTO_1_23_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.23.0-AGENTS.md.txt");
const OLD_FULL_1_23_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.23.0-AGENTS-full.md.txt");
// The check skill of pack 1.23.0, before it named the run's skills through HAMH_ENGINE_CONFIG_ROOT in place of a path from the home folder.
const OLD_CHECK_SKILL_1_23_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.23.0-lifecycle-check-SKILL.md.txt");

const PINS: [(LifecycleFlow, usize, &str); 3] = [
    (
        LifecycleFlow::Full,
        10815,
        "d5a9444802802e7c2c654cf6bd72491704083d051e7d376a10524a2b3bb5042a",
    ),
    (
        LifecycleFlow::Quick,
        7481,
        "79675254de74286ba2f50a416516650e7db10500e498ec16a7894c4ef32ba101",
    ),
    (
        LifecycleFlow::Auto,
        13471,
        "96d6caf3370fcacb9faed75050491948c8cc615f4cf3ab0ec945141353581b7e",
    ),
];

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The counter in the names of this process's test folders.
static N: AtomicU64 = AtomicU64::new(0);

/// The name of a test folder: the label, the process id and a counter. The id is unique among the processes that run now, not over time:
/// the kernel hands an id out again and nextest starts one process for each test, so a later run can ask for a name that an earlier run used.
fn folder_name(label: &str, n: u64) -> String {
    format!("ham-lifecycle-flow-{label}-{}-{n}", std::process::id())
}

/// A new, empty folder for one test. `create_dir` refuses a folder that exists, so a folder that an earlier process with this process id
/// left behind (the other tests of this file remove nothing) is passed over and never handed to a test with its old content.
fn scratch(label: &str) -> PathBuf {
    std::fs::create_dir_all(std::env::temp_dir()).unwrap();
    loop {
        let dir = std::env::temp_dir().join(folder_name(label, N.fetch_add(1, Ordering::SeqCst)));
        let made = std::fs::create_dir(&dir);
        if made
            .as_ref()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::AlreadyExists)
        {
            continue;
        }
        made.unwrap();
        return dir;
    }
}

fn with(word: &str) -> Config {
    set_key(&Config::default(), "run.lifecycle_flow", word).unwrap()
}

// ---- the registry row ------------------------------------------------------------------------------------------------------------

#[test]
fn the_registry_has_one_row_for_it_after_the_final_message_row() {
    assert_eq!(Key::ALL.len(), 86);
    assert_eq!(ROWS.len(), 86);
    assert_eq!(KEYS.len(), 86);
    assert_eq!(Key::ALL[21], Key::RunFinalMessage);
    assert_eq!(Key::ALL[22], Key::RunLifecycleFlow);
    let row = Key::RunLifecycleFlow.row();
    assert_eq!(row.name, "run.lifecycle_flow");
    assert_eq!(row.file, ("run", "lifecycle_flow"));
    assert_eq!(row.kind, Kind::Flow);
    assert_eq!(row.default_text, "auto");
    assert_eq!(row.default, DefaultValue::Absent);
    assert_eq!(row.env, "");
    assert_eq!(row.flag, "");
    assert_eq!(row.order, Order::FileOnly);
    assert_eq!(row.group, Group::Run);
    assert_eq!(row.since, 1);
    assert_eq!(row.applies, Applies::NextRun);
    assert_eq!(
        row.wire, None,
        "the rule text is a user file, not a request member"
    );
    assert!(!row.security);
    assert!(KEYS.contains(&("run.lifecycle_flow", "run.lifecycle_flow")));
    assert_eq!(
        Key::lookup("run.lifecycle_flow"),
        Some(Key::RunLifecycleFlow)
    );
    let help = row.help;
    for word in ["auto", "full", "quick", "ham rules init"] {
        assert!(help.contains(word), "the help names {word}: {help}");
    }
}

#[test]
fn the_reference_table_lists_the_key_with_its_default_and_its_type() {
    let table = ham_core::settings::reference_markdown();
    let line = table
        .lines()
        .find(|l| l.starts_with("| `run.lifecycle_flow` |"))
        .unwrap_or_else(|| panic!("no row in {table}"));
    assert!(line.contains("auto, full or quick"), "{line}");
    assert!(line.contains("| auto |"), "{line}");
}

// ---- the three words -------------------------------------------------------------------------------------------------------------

#[test]
fn the_three_words_are_the_values_and_nothing_else_is() {
    for word in ["auto", "full", "quick"] {
        assert_eq!(
            get_key(&with(word), "run.lifecycle_flow")
                .unwrap()
                .as_deref(),
            Some(word)
        );
    }
    for (given, stored) in [("AUTO", "auto"), (" Full ", "full"), ("QuIcK", "quick")] {
        assert_eq!(
            get_key(&with(given), "run.lifecycle_flow")
                .unwrap()
                .as_deref(),
            Some(stored)
        );
    }
    for bad in [
        "",
        "fast",
        "slow",
        "none",
        "on",
        "true",
        "1",
        "full quick",
        "eight",
    ] {
        let e = set_key(&Config::default(), "run.lifecycle_flow", bad)
            .expect_err(&format!("{bad:?} is not a flow"))
            .to_string();
        assert!(
            e.contains("auto, full or quick"),
            "the refusal names the three values: {e}"
        );
    }
}

#[test]
fn the_default_is_auto_and_unset_goes_back_to_it() {
    assert_eq!(lifecycle_flow(&Config::default()), LifecycleFlow::Auto);
    assert_eq!(LifecycleFlow::default(), LifecycleFlow::Auto);
    assert_eq!(lifecycle_flow(&with("full")), LifecycleFlow::Full);
    assert_eq!(lifecycle_flow(&with("quick")), LifecycleFlow::Quick);
    assert_eq!(lifecycle_flow(&with("auto")), LifecycleFlow::Auto);
    let back = unset_key(&with("quick"), "run.lifecycle_flow").unwrap();
    assert_eq!(get_key(&back, "run.lifecycle_flow").unwrap(), None);
    assert_eq!(lifecycle_flow(&back), LifecycleFlow::Auto);
}

#[test]
fn the_words_round_trip_and_the_list_is_the_three_in_the_order_the_text_names_them() {
    assert_eq!(
        LifecycleFlow::ALL,
        [
            LifecycleFlow::Auto,
            LifecycleFlow::Full,
            LifecycleFlow::Quick
        ]
    );
    for flow in LifecycleFlow::ALL {
        assert_eq!(LifecycleFlow::parse(flow.word()), Some(flow));
    }
    assert_eq!(LifecycleFlow::parse("  FULL\n"), Some(LifecycleFlow::Full));
    assert_eq!(LifecycleFlow::parse("fast"), None);
    assert_eq!(LifecycleFlow::parse(""), None);
}

#[test]
fn the_file_reads_it_from_the_run_table_and_refuses_another_value() {
    let ok = read_config("configVersion = 1\n\n[run]\nlifecycle_flow = \"quick\"\n");
    assert!(!ok.findings.has_errors(), "{:?}", ok.findings);
    assert_eq!(lifecycle_flow(&ok.config), LifecycleFlow::Quick);
    // A value that is not one of the three words is a finding that names them, and the key is not read.
    let bad = read_config("configVersion = 1\n\n[run]\nlifecycle_flow = \"fast\"\n");
    assert!(bad.findings.has_errors());
    assert!(
        bad.render_errors().contains("auto"),
        "{}",
        bad.render_errors()
    );
    assert!(bad.render_errors().contains("full") && bad.render_errors().contains("quick"));
    assert_eq!(lifecycle_flow(&bad.config), LifecycleFlow::Auto);
    assert!(bad.run_blocked(), "a file with an error starts no run");
    let wrong_type = read_config("configVersion = 1\n\n[run]\nlifecycle_flow = true\n");
    assert!(wrong_type.findings.has_errors());
    // The key lives in [run]; at the top level of the file it is an unknown key.
    let top = read_config("configVersion = 1\nlifecycle_flow = \"full\"\n");
    assert!(!top.findings.is_empty());
    assert_eq!(lifecycle_flow(&top.config), LifecycleFlow::Auto);
}

#[test]
fn a_set_writes_the_word_under_run_and_a_file_with_it_reads_back_the_same() {
    let written = render_config(&with("full"));
    assert!(written.contains("configVersion = 1"), "{written}");
    assert!(written.contains("[run]"), "{written}");
    assert!(written.contains("lifecycle_flow = \"full\""), "{written}");
    assert_eq!(parse_config(&written).unwrap(), with("full"));
    // The comment-keeping patcher of `ham config set` writes the same line and keeps what the file has.
    let before = "# my settings\nconfigVersion = 1\n\n[run]\ngoal = true\n";
    let plan = plan_set(before, "run.lifecycle_flow", "quick").unwrap();
    let after = plan.text.unwrap();
    assert!(after.starts_with("# my settings\n"), "{after}");
    assert!(after.contains("goal = true"), "{after}");
    assert!(after.contains("lifecycle_flow = \"quick\""), "{after}");
    assert_eq!(
        lifecycle_flow(&parse_config(&after).unwrap()),
        LifecycleFlow::Quick
    );
}

// ---- the three texts -------------------------------------------------------------------------------------------------------------

#[test]
fn the_three_texts_are_the_rendered_files_and_each_is_the_pinned_text() {
    let files = [
        (LifecycleFlow::Auto, "lifecycle/pack/AGENTS.md"),
        (
            LifecycleFlow::Auto,
            "crates/ham-core/assets/lifecycle-rules.md",
        ),
        (
            LifecycleFlow::Full,
            "crates/ham-core/assets/lifecycle-rules-full.md",
        ),
        (
            LifecycleFlow::Quick,
            "crates/ham-core/assets/lifecycle-rules-quick.md",
        ),
    ];
    for (flow, rel) in files {
        let on_disk = std::fs::read_to_string(repo().join(rel)).unwrap();
        assert_eq!(pack::contract_text(flow), on_disk, "{rel}");
    }
    assert_eq!(pack::contract_text(LifecycleFlow::Auto), pack::CONTRACT);
    for (flow, bytes, digest) in PINS {
        let text = pack::contract_text(flow);
        assert_eq!(text.len(), bytes, "{}", flow.word());
        assert_eq!(sha(text.as_bytes()), digest, "{}", flow.word());
    }
}

#[test]
fn the_texts_differ_and_stay_inside_their_caps() {
    let (auto, full, quick) = (
        pack::contract_text(LifecycleFlow::Auto),
        pack::contract_text(LifecycleFlow::Full),
        pack::contract_text(LifecycleFlow::Quick),
    );
    assert!(auto != full && auto != quick && full != quick);
    // Pack 1.29.0 (issue 1348) raised each cap for the rule that a test a run adds passes without the .ham records and the git history;
    // pack 1.33.0 (issue 1442) raised the caps of `full` and `auto` for the sentence that a goal check that limits the changed paths leaves the records out.
    // Pack 1.34.0 (issues 1474 and 1476): the measured sizes rounded up to the next 100 bytes.
    assert!(full.len() <= 10900, "{}", full.len());
    assert!(quick.len() <= 7500, "{}", quick.len());
    assert!(auto.len() <= 13500, "{}", auto.len());
    // Rendering is a pure function of the setting: the same word, the same bytes.
    for flow in LifecycleFlow::ALL {
        assert_eq!(pack::contract_text(flow), pack::contract_text(flow));
    }
}

#[test]
fn full_holds_no_quick_text_and_quick_no_eight_steps() {
    let full = pack::contract_text(LifecycleFlow::Full);
    for gone in ["Quick path", "Flow: quick", "Q1 ", "quick"] {
        assert!(!full.contains(gone), "full holds {gone:?}");
    }
    assert!(
        full.starts_with(
            "# Development lifecycle\n\nFollow these eight steps in order on every task"
        )
    );
    let quick = pack::contract_text(LifecycleFlow::Quick);
    for gone in ["1. Goal card", "8. Self-check", "Records.", "VERIFY"] {
        assert!(!quick.contains(gone), "quick holds {gone:?}");
    }
    assert!(quick.contains("Q5 "));
    let auto = pack::contract_text(LifecycleFlow::Auto);
    for must in [
        "Flow. Use the quick path only for",
        "it had commits and an AGENTS.md or README before your first change",
        "When unsure, or if a quick task grows into one of those, take the eight steps.",
        "Flow: quick",
        "Flow: full",
        "1. Goal card",
        "Q1 ",
    ] {
        assert!(auto.contains(must), "auto lacks {must:?}");
    }
}

#[test]
fn every_text_is_a_valid_rule_of_the_shared_validator() {
    for flow in LifecycleFlow::ALL {
        let rule = pack::contract_rule_for(flow);
        assert_eq!(rule.path, "10-lifecycle.md");
        assert_eq!(rule.content, pack::contract_text(flow));
        assert_eq!(rule.sha256, sha(rule.content.as_bytes()));
        validate_rule(&rule.path, &rule.content).unwrap();
    }
    assert_eq!(
        pack::contract_rule(),
        pack::contract_rule_for(LifecycleFlow::Auto)
    );
}

// ---- the installer ---------------------------------------------------------------------------------------------------------------

#[test]
fn an_unedited_text_of_another_flow_is_replaced_and_an_edited_one_is_kept() {
    let dir = scratch("rule");
    let put = |flow: LifecycleFlow| {
        pack::install_rule(&dir, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap()
    };
    assert_eq!(put(LifecycleFlow::Auto), Installed::Created);
    assert_eq!(put(LifecycleFlow::Auto), Installed::Same);
    let version = pack::version();
    assert_eq!(
        put(LifecycleFlow::Full),
        Installed::Updated {
            was: format!("{version}, flow auto")
        }
    );
    assert_eq!(
        std::fs::read_to_string(dir.join(pack::CONTRACT_RULE)).unwrap(),
        pack::contract_text(LifecycleFlow::Full)
    );
    assert_eq!(
        put(LifecycleFlow::Quick),
        Installed::Updated {
            was: format!("{version}, flow full")
        }
    );
    assert_eq!(
        put(LifecycleFlow::Auto),
        Installed::Updated {
            was: format!("{version}, flow quick")
        }
    );
    // A file the user edited is never replaced, whichever flow is asked for.
    let mine = format!(
        "{}\nMy own rule.\n",
        pack::contract_text(LifecycleFlow::Full)
    );
    std::fs::write(dir.join(pack::CONTRACT_RULE), &mine).unwrap();
    for flow in LifecycleFlow::ALL {
        assert_eq!(put(flow), Installed::KeptEdited, "{}", flow.word());
        assert_eq!(
            std::fs::read_to_string(dir.join(pack::CONTRACT_RULE)).unwrap(),
            mine
        );
    }
}

#[test]
fn a_test_folder_is_new_even_when_an_earlier_process_with_this_id_left_one() {
    // What a reused process id finds: the installer test above leaves its folder with an edited contract rule in it, and a later
    // process that the kernel gives the same id asks for the same names. Such folders are planted under the names this process takes next,
    // with a label no other test uses, so no other test of this binary is handed one; the other tests take far fewer names while this runs.
    let label = "reused";
    let next = N.load(Ordering::SeqCst);
    let planted: Vec<PathBuf> = (next..next + 1024)
        .map(|n| std::env::temp_dir().join(folder_name(label, n)))
        .collect();
    let edited = format!(
        "{}\nMy own rule.\n",
        pack::contract_text(LifecycleFlow::Full)
    );
    for dir in &planted {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(pack::CONTRACT_RULE), &edited).unwrap();
    }
    let dir = scratch(label);
    let left: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    // The installer case of this file in the folder the test is handed: a new rule is created, never a leftover kept.
    let first = pack::install_rule(
        &dir,
        pack::CONTRACT_RULE,
        pack::contract_text(LifecycleFlow::Auto),
    )
    .unwrap();
    for planted in &planted {
        std::fs::remove_dir_all(planted).unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        left.is_empty(),
        "a test was handed a folder with an earlier run's content: {left:?}"
    );
    assert_eq!(first, Installed::Created);
}

#[test]
fn a_link_to_a_text_of_the_pack_is_the_users_and_is_kept() {
    let dir = scratch("link");
    let target = dir.join("elsewhere.md");
    std::fs::write(&target, pack::contract_text(LifecycleFlow::Quick)).unwrap();
    std::os::unix::fs::symlink(&target, dir.join(pack::CONTRACT_RULE)).unwrap();
    assert_eq!(
        pack::install_rule(
            &dir,
            pack::CONTRACT_RULE,
            pack::contract_text(LifecycleFlow::Full)
        )
        .unwrap(),
        Installed::KeptEdited
    );
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        pack::contract_text(LifecycleFlow::Quick)
    );
}

#[test]
fn the_text_of_another_file_name_is_not_replaced() {
    // Only the contract rule has other texts of the pack; a rule of the user's own with the same bytes under another name is theirs.
    let dir = scratch("name");
    std::fs::write(
        dir.join("20-mine.md"),
        pack::contract_text(LifecycleFlow::Quick),
    )
    .unwrap();
    assert_eq!(
        pack::install_rule(&dir, "20-mine.md", pack::contract_text(LifecycleFlow::Full)).unwrap(),
        Installed::KeptEdited
    );
}

#[test]
fn the_history_names_the_1_2_0_contract_and_an_install_of_any_flow_replaces_it() {
    assert_eq!(
        History::pack().earlier_version("AGENTS.md", OLD_CONTRACT_1_2_0.as_bytes()),
        Some("1.2.0")
    );
    for flow in LifecycleFlow::ALL {
        let rule = scratch(&format!("rule-1-2-0-{}", flow.word()));
        std::fs::write(rule.join(pack::CONTRACT_RULE), OLD_CONTRACT_1_2_0).unwrap();
        assert_eq!(
            pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
            Installed::Updated {
                was: "1.2.0".to_string()
            },
            "{}",
            flow.word()
        );
        assert_eq!(
            std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap(),
            pack::contract_text(flow)
        );
    }
}

#[test]
fn the_pack_is_version_1_27_0_and_its_contract_is_the_auto_text() {
    // Pack 1.27.0 adds the skill lifecycle-adr, the skip-marker rule of the scorer and LC-4 from the base level with the
    // guarded NOT RUN call (issue 1288); the contract texts are those of 1.26.0. Pack 1.28.0 (issue 1301) sends a lost item of the request to
    // the file the harness keeps it in. Pack 1.29.0 (issue 1348): a test a run adds passes without the .ham records and the git history. Pack 1.32.0
    // keeps the contract texts; pack 1.33.0 (issue 1442) ends the Records paragraph with the path-limit sentence; pack
    // 1.34.0 (issues 1474, 1476 and 1478) adds the bullet on temp folders in scripts.
    assert_eq!(pack::version(), "1.34.0");
    let lock: serde_json::Value = serde_json::from_str(pack::LOCK).unwrap();
    assert_eq!(
        lock["files"]["AGENTS.md"].as_str(),
        Some(sha(pack::contract_text(LifecycleFlow::Auto).as_bytes()).as_str())
    );
}

#[test]
fn the_history_names_the_1_2_0_loop_and_delivery_skills_and_an_install_replaces_them() {
    // Pack 1.3.0 changed the two skills that tell the story of BLOCKED (the outside-this-checkout rule); a machine that holds the 1.2.0 texts unedited
    // gets the new ones from `ham rules init`, and an edited copy is kept.
    for (skill, old) in [
        ("lifecycle-loop", OLD_LOOP_1_2_0),
        ("lifecycle-delivery", OLD_DELIVERY_1_2_0),
    ] {
        let path = format!(".agents/skills/{skill}/SKILL.md");
        assert_eq!(
            History::pack().earlier_version(&path, old.as_bytes()),
            Some("1.2.0"),
            "{skill}"
        );
        let current = pack::files().iter().find(|f| f.path == path).unwrap();
        let skills = scratch(&format!("skill-1-2-0-{skill}"));
        std::fs::create_dir_all(skills.join(skill)).unwrap();
        std::fs::write(skills.join(skill).join("SKILL.md"), old).unwrap();
        assert_eq!(
            pack::install_skill_file(&skills, skill, "SKILL.md", current.content).unwrap(),
            Installed::Updated {
                was: "1.2.0".to_string()
            },
            "{skill}"
        );
        assert_eq!(
            std::fs::read_to_string(skills.join(skill).join("SKILL.md")).unwrap(),
            current.content
        );
        let mine = scratch(&format!("skill-edited-{skill}"));
        std::fs::create_dir_all(mine.join(skill)).unwrap();
        std::fs::write(
            mine.join(skill).join("SKILL.md"),
            format!("{old}\nMy own line.\n"),
        )
        .unwrap();
        assert_eq!(
            pack::install_skill_file(&mine, skill, "SKILL.md", current.content).unwrap(),
            Installed::KeptEdited,
            "{skill}"
        );
    }
}

// ---- the Flow trailer ------------------------------------------------------------------------------------------

const S_FLOW: &str = "End the message of your final commit with a blank line and then, as its very last line, `Flow: quick` or `Flow: full`, naming the path you took (`Flow: full` if a quick task grew into the eight steps).";
const S_QUICK_OPEN: &str = "End the message of your final commit with a blank line and then, as its very last line, `Flow: quick`.";
const S_Q5: &str =
    "End the commit message with a blank line and then, as its very last line, `Flow: quick`.";
const S_STEP7: &str = "The final commit says what, why and the test evidence. End its message with a blank line and then, as its very last line, `Flow: full`.";

fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn every_text_asks_for_the_flow_trailer_where_it_names_a_commit_and_not_for_a_first_line() {
    for (flow, wants) in [
        (LifecycleFlow::Auto, vec![S_FLOW, S_Q5, S_STEP7]),
        (LifecycleFlow::Quick, vec![S_QUICK_OPEN, S_Q5]),
        (LifecycleFlow::Full, vec![S_STEP7]),
    ] {
        let text = flat(pack::contract_text(flow));
        for want in wants {
            assert!(text.contains(want), "{} lacks {want:?}", flow.word());
        }
        assert!(
            !text.contains("Your last message begins"),
            "{} still asks the last message to begin with the Flow line",
            flow.word()
        );
    }
    assert!(!flat(pack::contract_text(LifecycleFlow::Quick)).contains("Flow: full"));
    assert!(!flat(pack::contract_text(LifecycleFlow::Full)).contains("Flow: quick"));
}

#[test]
fn the_history_names_the_three_1_3_0_texts_and_an_install_of_any_flow_replaces_them() {
    // Pack 1.4.0 changed all three texts. A machine that holds an unedited 1.3.0 text of any flow gets the new one from `ham rules init`, and an edited copy is kept.
    for (label, old) in [
        ("auto", OLD_AUTO_1_3_0),
        ("full", OLD_FULL_1_3_0),
        ("quick", OLD_QUICK_1_3_0),
    ] {
        assert_eq!(
            History::pack().earlier_version("AGENTS.md", old.as_bytes()),
            Some("1.3.0"),
            "{label}"
        );
        for flow in LifecycleFlow::ALL {
            let rule = scratch(&format!("rule-1-3-0-{label}-{}", flow.word()));
            std::fs::write(rule.join(pack::CONTRACT_RULE), old).unwrap();
            assert_eq!(
                pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::Updated {
                    was: "1.3.0".to_string()
                },
                "{label} asked for {}",
                flow.word()
            );
            assert_eq!(
                std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap(),
                pack::contract_text(flow)
            );
            let mine = scratch(&format!("rule-edited-1-3-0-{label}-{}", flow.word()));
            let edited = format!("{old}\nMy own line.\n");
            std::fs::write(mine.join(pack::CONTRACT_RULE), &edited).unwrap();
            assert_eq!(
                pack::install_rule(&mine, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::KeptEdited,
                "{label} edited, asked for {}",
                flow.word()
            );
        }
    }
}

#[test]
fn the_history_names_the_1_3_0_delivery_skill_and_an_install_replaces_it_and_keeps_an_edited_one() {
    // Pack 1.4.0 added the order of the end of the final commit message to step 5 of the delivery skill (the DOX line, a blank line, the Flow line).
    let path = ".agents/skills/lifecycle-delivery/SKILL.md";
    assert_eq!(
        History::pack().earlier_version(path, OLD_DELIVERY_1_3_0.as_bytes()),
        Some("1.3.0")
    );
    let current = pack::files().iter().find(|f| f.path == path).unwrap();
    assert!(
        flat(current.content).contains("`Flow: full`"),
        "the current skill names the Flow line"
    );
    let skills = scratch("skill-1-3-0-delivery");
    std::fs::create_dir_all(skills.join("lifecycle-delivery")).unwrap();
    std::fs::write(
        skills.join("lifecycle-delivery").join("SKILL.md"),
        OLD_DELIVERY_1_3_0,
    )
    .unwrap();
    assert_eq!(
        pack::install_skill_file(&skills, "lifecycle-delivery", "SKILL.md", current.content)
            .unwrap(),
        Installed::Updated {
            was: "1.3.0".to_string()
        }
    );
    let mine = scratch("skill-edited-1-3-0-delivery");
    std::fs::create_dir_all(mine.join("lifecycle-delivery")).unwrap();
    std::fs::write(
        mine.join("lifecycle-delivery").join("SKILL.md"),
        format!("{OLD_DELIVERY_1_3_0}\nMy own line.\n"),
    )
    .unwrap();
    assert_eq!(
        pack::install_skill_file(&mine, "lifecycle-delivery", "SKILL.md", current.content).unwrap(),
        Installed::KeptEdited
    );
}

// ---- a missing tool is a NOT RUN line -------------------------------------------------------------------------

/// The 1.4.0 wording named "a missing tool that the checkout's own checks need" as a cause of BLOCKED without condition.
const S_TOOL_OK: &str = "A missing tool that stops only some checks, or a check this session cannot run, is no blocker and no failure: commit the change, run the checks that can run, write a NOT RUN line in your last message for each check it stops, and finish; the goal is complete for the part that can be done.";
const S_TOOL_BLOCKED: &str =
    "or a missing tool without which no part of the change can be made and proved.";
const OLD_TOOL: &str = "a missing tool that the checkout's own checks need";

#[test]
fn a_missing_tool_that_stops_only_some_checks_is_a_not_run_line_and_blocked_keeps_the_stall_and_the_password()
 {
    for (flow, stall, goal) in [
        (
            LifecycleFlow::Full,
            "the stall rule of step 6",
            "call it only when every check that can run passed in a VERIFY run made after your last edit",
        ),
        (
            LifecycleFlow::Quick,
            "three fixes on three different theories that leave one check failing",
            "call it only when every check of Q3 that can run passed after your last edit",
        ),
        (
            LifecycleFlow::Auto,
            "the stall rule of step 6 (in the quick path: three fixes on three theories that leave one check failing)",
            "call it only when every check that can run passed in such a run made after your last edit",
        ),
    ] {
        let text = flat(pack::contract_text(flow));
        let w = flow.word();
        assert!(text.contains(S_TOOL_OK), "{w} lacks the NOT RUN sentence");
        assert!(
            !text.contains(OLD_TOOL),
            "{w} still names a missing tool as a cause of BLOCKED"
        );
        let blocked = format!(
            "Use BLOCKED: only for work inside this checkout that cannot go on: {stall}, a needed persistent password, {S_TOOL_BLOCKED} Put it on the last line and name only that cause."
        );
        assert!(text.contains(&blocked), "{w} lacks the BLOCKED sentence");
        assert_eq!(text.matches("Use BLOCKED:").count(), 1, "{w}");
        assert!(
            text.find(S_TOOL_OK).unwrap() < text.find("Use BLOCKED:").unwrap(),
            "{w}: the NOT RUN sentence comes before the BLOCKED sentence"
        );
        assert!(text.contains(goal), "{w} lacks the goal-complete wording");
        assert!(
            !text.contains("every check passed") && !text.contains("every check of Q3 passed"),
            "{w}: no goal prompt waits for a check that a missing tool stops"
        );
        // The rule after BLOCKED: stays as it was.
        assert!(
            text.contains("After BLOCKED:, while the named blocker is unchanged, change no file")
        );
        assert!(text.contains("stop and end with BLOCKED:."));
    }
}

#[test]
fn the_history_names_the_three_1_4_0_texts_and_an_install_of_any_flow_replaces_them() {
    // Pack 1.5.0 changed all three texts again. A machine that holds an unedited 1.4.0 text of any flow gets the new one from `ham rules init`, and an edited copy is kept.
    for (label, old) in [
        ("auto", OLD_AUTO_1_4_0),
        ("full", OLD_FULL_1_4_0),
        ("quick", OLD_QUICK_1_4_0),
    ] {
        assert_eq!(
            History::pack().earlier_version("AGENTS.md", old.as_bytes()),
            Some("1.4.0"),
            "{label}"
        );
        for flow in LifecycleFlow::ALL {
            let rule = scratch(&format!("rule-1-4-0-{label}-{}", flow.word()));
            std::fs::write(rule.join(pack::CONTRACT_RULE), old).unwrap();
            assert_eq!(
                pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::Updated {
                    was: "1.4.0".to_string()
                },
                "{label} asked for {}",
                flow.word()
            );
            assert_eq!(
                std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap(),
                pack::contract_text(flow)
            );
            let mine = scratch(&format!("rule-edited-1-4-0-{label}-{}", flow.word()));
            let edited = format!("{old}\nMy own line.\n");
            std::fs::write(mine.join(pack::CONTRACT_RULE), &edited).unwrap();
            assert_eq!(
                pack::install_rule(&mine, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::KeptEdited,
                "{label} edited, asked for {}",
                flow.word()
            );
        }
    }
}

#[test]
fn b826_the_history_names_the_three_1_17_0_texts_and_an_install_of_any_flow_replaces_them() {
    // Pack 1.18.0 changed all three texts again: the job of a long run is in a process group of its own, its exit code is written only after the command returned, and the wait is
    // bounded by the session and ends as well when the job is gone. A machine that holds an unedited 1.17.0 text of any flow gets the new one from `ham rules init`, whichever flow it
    // asks for, and an edited copy is kept.
    for (label, old) in [
        ("auto", OLD_AUTO_1_17_0),
        ("full", OLD_FULL_1_17_0),
        ("quick", OLD_QUICK_1_17_0),
    ] {
        assert_eq!(
            History::pack().earlier_version("AGENTS.md", old.as_bytes()),
            Some("1.17.0"),
            "{label}"
        );
        assert!(
            old.contains("(trap 'echo $? >/tmp/run.end' EXIT; <command>)"),
            "{label}"
        );
        assert!(old.contains("# wait 1"), "{label}");
        for flow in LifecycleFlow::ALL {
            let rule = scratch(&format!("rule-1-17-0-{label}-{}", flow.word()));
            std::fs::write(rule.join(pack::CONTRACT_RULE), old).unwrap();
            assert_eq!(
                pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::Updated {
                    was: "1.17.0".to_string()
                },
                "an unedited 1.17.0 {label} text, asked for {}",
                flow.word()
            );
            let now = std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap();
            assert_eq!(now, pack::contract_text(flow));
            assert!(!now.contains("trap"), "{label}");
            assert!(!now.contains("# wait"), "{label}");
            assert!(
                now.contains("set -m; ( (<command>); echo $? >/tmp/run.end )"),
                "{label}"
            );
            assert!(now.contains("timeout ${HAMH_WAIT_S:-100} sh -c"), "{label}");
            assert!(now.contains("echo JOB-GONE"), "{label}");
            let mine = scratch(&format!("rule-edited-1-17-0-{label}-{}", flow.word()));
            let edited = format!("{old}\nMy own line.\n");
            std::fs::write(mine.join(pack::CONTRACT_RULE), &edited).unwrap();
            assert_eq!(
                pack::install_rule(&mine, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::KeptEdited,
                "an edited 1.17.0 {label} text, asked for {}",
                flow.word()
            );
            assert_eq!(
                std::fs::read_to_string(mine.join(pack::CONTRACT_RULE)).unwrap(),
                edited
            );
        }
    }
}

#[test]
fn b869_the_history_names_the_three_1_18_0_texts_and_an_install_of_any_flow_replaces_them() {
    // Pack 1.19.0 changed all three texts: the eight steps put a forecast of the work on the goal card and repeat it, in each message that
    // ends a prompt, with what the work took, and the quick path says what the work took and gives no forecast. A machine that holds an unedited 1.18.0
    // text of any flow gets the new one from `ham rules init`, whichever flow it asks for, and an edited copy is kept.
    for (label, old) in [
        ("auto", OLD_AUTO_1_18_0),
        ("full", OLD_FULL_1_18_0),
        ("quick", OLD_QUICK_1_18_0),
    ] {
        assert_eq!(
            History::pack().earlier_version("AGENTS.md", old.as_bytes()),
            Some("1.18.0"),
            "{label}"
        );
        assert!(!old.contains("Estimate"), "{label}");
        assert!(!old.contains("The work took"), "{label}");
        for flow in LifecycleFlow::ALL {
            let rule = scratch(&format!("rule-1-18-0-{label}-{}", flow.word()));
            std::fs::write(rule.join(pack::CONTRACT_RULE), old).unwrap();
            assert_eq!(
                pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::Updated {
                    was: "1.18.0".to_string()
                },
                "an unedited 1.18.0 {label} text, asked for {}",
                flow.word()
            );
            let now = std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap();
            assert_eq!(now, pack::contract_text(flow));
            // The eight steps carry the forecast; the quick path carries what the work took and no forecast.
            let eight_steps = flow != LifecycleFlow::Quick;
            let quick_path = flow != LifecycleFlow::Full;
            assert_eq!(
                now.contains("`Estimate: <N> cycles.` then the stop rule of step 6"),
                eight_steps,
                "{label} to {}",
                flow.word()
            );
            assert_eq!(
                now.contains("\"Estimate <N> cycles; the work took <M>.\""),
                eight_steps,
                "{label} to {}",
                flow.word()
            );
            assert_eq!(
                now.contains("\"The work took <M> cycles.\""),
                quick_path,
                "{label} to {}",
                flow.word()
            );
            let mine = scratch(&format!("rule-edited-1-18-0-{label}-{}", flow.word()));
            let edited = format!("{old}\nMy own line.\n");
            std::fs::write(mine.join(pack::CONTRACT_RULE), &edited).unwrap();
            assert_eq!(
                pack::install_rule(&mine, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::KeptEdited,
                "an edited 1.18.0 {label} text, asked for {}",
                flow.word()
            );
            assert_eq!(
                std::fs::read_to_string(mine.join(pack::CONTRACT_RULE)).unwrap(),
                edited
            );
        }
    }
}

#[test]
fn b826_the_history_names_the_three_1_16_0_texts_and_an_install_of_any_flow_replaces_them() {
    // Pack 1.17.0 changed all three texts: a long run is started so that it writes an end file, and the wait is for that file. A machine that holds an unedited 1.16.0 text of any flow gets
    // the new one from `ham rules init`, whichever flow it asks for, and an edited copy is kept.
    for (label, old) in [
        ("auto", OLD_AUTO_1_16_0),
        ("full", OLD_FULL_1_16_0),
        ("quick", OLD_QUICK_1_16_0),
    ] {
        assert_eq!(
            History::pack().earlier_version("AGENTS.md", old.as_bytes()),
            Some("1.16.0"),
            "{label}"
        );
        assert!(old.contains("tail --pid=<pid>"), "{label}");
        for flow in LifecycleFlow::ALL {
            let rule = scratch(&format!("rule-1-16-0-{label}-{}", flow.word()));
            std::fs::write(rule.join(pack::CONTRACT_RULE), old).unwrap();
            assert_eq!(
                pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::Updated {
                    was: "1.16.0".to_string()
                },
                "an unedited 1.16.0 {label} text, asked for {}",
                flow.word()
            );
            let now = std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap();
            assert_eq!(now, pack::contract_text(flow));
            assert!(!now.contains("--pid"), "{label}");
            assert!(now.contains("until test -s /tmp/run.end"), "{label}");
            let mine = scratch(&format!("rule-edited-1-16-0-{label}-{}", flow.word()));
            let edited = format!("{old}\nMy own line.\n");
            std::fs::write(mine.join(pack::CONTRACT_RULE), &edited).unwrap();
            assert_eq!(
                pack::install_rule(&mine, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::KeptEdited,
                "an edited 1.16.0 {label} text, asked for {}",
                flow.word()
            );
            assert_eq!(
                std::fs::read_to_string(mine.join(pack::CONTRACT_RULE)).unwrap(),
                edited
            );
        }
    }
}

#[test]
fn b834_the_history_names_the_1_15_0_full_text_and_an_install_of_any_flow_replaces_it() {
    // Pack 1.16.0 changed the `full` and `auto` texts. A machine that holds an unedited 1.15.0 `full` rule file gets the new text from `ham rules init`, whichever flow it asks for, and an
    // edited copy is kept. The history lists the old `auto` text through the pack and this one through `lock.py --earlier`; a lock step without `--earlier` left it out (review of q5-report).
    assert_eq!(
        History::pack().earlier_version("AGENTS.md", OLD_FULL_1_15_0.as_bytes()),
        Some("1.15.0")
    );
    for flow in LifecycleFlow::ALL {
        let rule = scratch(&format!("rule-1-15-0-full-{}", flow.word()));
        std::fs::write(rule.join(pack::CONTRACT_RULE), OLD_FULL_1_15_0).unwrap();
        assert_eq!(
            pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
            Installed::Updated {
                was: "1.15.0".to_string()
            },
            "an unedited 1.15.0 full text, asked for {}",
            flow.word()
        );
        assert_eq!(
            std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap(),
            pack::contract_text(flow)
        );
        let mine = scratch(&format!("rule-edited-1-15-0-full-{}", flow.word()));
        let edited = format!("{OLD_FULL_1_15_0}\nMy own line.\n");
        std::fs::write(mine.join(pack::CONTRACT_RULE), &edited).unwrap();
        assert_eq!(
            pack::install_rule(&mine, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
            Installed::KeptEdited,
            "an edited 1.15.0 full text, asked for {}",
            flow.word()
        );
        assert_eq!(
            std::fs::read_to_string(mine.join(pack::CONTRACT_RULE)).unwrap(),
            edited
        );
    }
}

#[test]
fn the_history_names_the_three_1_12_0_texts_and_an_install_of_any_flow_replaces_them() {
    // Pack 1.13.0 changed all three texts: the failing test is run with the repository's own test command before any other edit. A machine that holds an unedited 1.12.0 text of any flow
    // gets the new one from `ham rules init`, and an edited copy is kept.
    for (label, old) in [
        ("auto", OLD_AUTO_1_12_0),
        ("full", OLD_FULL_1_12_0),
        ("quick", OLD_QUICK_1_12_0),
    ] {
        assert_eq!(
            History::pack().earlier_version("AGENTS.md", old.as_bytes()),
            Some("1.12.0"),
            "{label}"
        );
        for flow in LifecycleFlow::ALL {
            let rule = scratch(&format!("rule-1-12-0-{label}-{}", flow.word()));
            std::fs::write(rule.join(pack::CONTRACT_RULE), old).unwrap();
            assert_eq!(
                pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::Updated {
                    was: "1.12.0".to_string()
                },
                "{label} asked for {}",
                flow.word()
            );
            assert_eq!(
                std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap(),
                pack::contract_text(flow)
            );
            let mine = scratch(&format!("rule-edited-1-12-0-{label}-{}", flow.word()));
            let edited = format!("{old}\nMy own line.\n");
            std::fs::write(mine.join(pack::CONTRACT_RULE), &edited).unwrap();
            assert_eq!(
                pack::install_rule(&mine, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::KeptEdited,
                "{label} edited, asked for {}",
                flow.word()
            );
        }
    }
}

#[test]
fn the_history_names_the_three_1_7_0_texts_and_an_install_of_any_flow_replaces_them() {
    // Pack 1.8.0 changed all three texts again. A machine that holds an unedited 1.7.0 text of any flow gets the new one from `ham rules init`, and an edited copy is kept.
    for (label, old) in [
        ("auto", OLD_AUTO_1_7_0),
        ("full", OLD_FULL_1_7_0),
        ("quick", OLD_QUICK_1_7_0),
    ] {
        assert_eq!(
            History::pack().earlier_version("AGENTS.md", old.as_bytes()),
            Some("1.7.0"),
            "{label}"
        );
        for flow in LifecycleFlow::ALL {
            let rule = scratch(&format!("rule-1-7-0-{label}-{}", flow.word()));
            std::fs::write(rule.join(pack::CONTRACT_RULE), old).unwrap();
            assert_eq!(
                pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::Updated {
                    was: "1.7.0".to_string()
                },
                "{label} asked for {}",
                flow.word()
            );
            assert_eq!(
                std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap(),
                pack::contract_text(flow)
            );
            let mine = scratch(&format!("rule-edited-1-7-0-{label}-{}", flow.word()));
            let edited = format!("{old}\nMy own line.\n");
            std::fs::write(mine.join(pack::CONTRACT_RULE), &edited).unwrap();
            assert_eq!(
                pack::install_rule(&mine, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::KeptEdited,
                "{label} edited, asked for {}",
                flow.word()
            );
        }
    }
}

#[test]
fn the_history_names_the_three_1_6_0_texts_and_an_install_of_any_flow_replaces_them() {
    // Pack 1.7.0 changed all three texts again. A machine that holds an unedited 1.6.0 text of any flow gets the new one from `ham rules init`, and an edited copy is kept.
    for (label, old) in [
        ("auto", OLD_AUTO_1_6_0),
        ("full", OLD_FULL_1_6_0),
        ("quick", OLD_QUICK_1_6_0),
    ] {
        assert_eq!(
            History::pack().earlier_version("AGENTS.md", old.as_bytes()),
            Some("1.6.0"),
            "{label}"
        );
        for flow in LifecycleFlow::ALL {
            let rule = scratch(&format!("rule-1-6-0-{label}-{}", flow.word()));
            std::fs::write(rule.join(pack::CONTRACT_RULE), old).unwrap();
            assert_eq!(
                pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::Updated {
                    was: "1.6.0".to_string()
                },
                "{label} asked for {}",
                flow.word()
            );
            assert_eq!(
                std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap(),
                pack::contract_text(flow)
            );
            let mine = scratch(&format!("rule-edited-1-6-0-{label}-{}", flow.word()));
            let edited = format!("{old}\nMy own line.\n");
            std::fs::write(mine.join(pack::CONTRACT_RULE), &edited).unwrap();
            assert_eq!(
                pack::install_rule(&mine, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::KeptEdited,
                "{label} edited, asked for {}",
                flow.word()
            );
        }
    }
}

#[test]
fn the_history_names_the_three_1_5_0_texts_and_an_install_of_any_flow_replaces_them() {
    // Pack 1.6.0 changed all three texts again. A machine that holds an unedited 1.5.0 text of any flow gets the new one from `ham rules init`, and an edited copy is kept.
    for (label, old) in [
        ("auto", OLD_AUTO_1_5_0),
        ("full", OLD_FULL_1_5_0),
        ("quick", OLD_QUICK_1_5_0),
    ] {
        assert_eq!(
            History::pack().earlier_version("AGENTS.md", old.as_bytes()),
            Some("1.5.0"),
            "{label}"
        );
        for flow in LifecycleFlow::ALL {
            let rule = scratch(&format!("rule-1-5-0-{label}-{}", flow.word()));
            std::fs::write(rule.join(pack::CONTRACT_RULE), old).unwrap();
            assert_eq!(
                pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::Updated {
                    was: "1.5.0".to_string()
                },
                "{label} asked for {}",
                flow.word()
            );
            assert_eq!(
                std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap(),
                pack::contract_text(flow)
            );
            let mine = scratch(&format!("rule-edited-1-5-0-{label}-{}", flow.word()));
            let edited = format!("{old}\nMy own line.\n");
            std::fs::write(mine.join(pack::CONTRACT_RULE), &edited).unwrap();
            assert_eq!(
                pack::install_rule(&mine, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::KeptEdited,
                "{label} edited, asked for {}",
                flow.word()
            );
        }
    }
}

#[test]
fn the_history_names_the_1_4_0_loop_skill_and_an_install_replaces_it_and_keeps_an_edited_one() {
    // Pack 1.5.0 named the checks that can run in steps 5 and 7 of the loop skill (the goal tool is called when every check that can run passed).
    let path = ".agents/skills/lifecycle-loop/SKILL.md";
    assert_eq!(
        History::pack().earlier_version(path, OLD_LOOP_1_4_0.as_bytes()),
        Some("1.4.0")
    );
    let current = pack::files().iter().find(|f| f.path == path).unwrap();
    let text = flat(current.content);
    assert!(
        text.contains("call it only after every check that can run passed in a VERIFY run"),
        "the current skill names the checks that can run"
    );
    assert!(!text.contains("every check passed"));
    let skills = scratch("skill-1-4-0-loop");
    std::fs::create_dir_all(skills.join("lifecycle-loop")).unwrap();
    std::fs::write(
        skills.join("lifecycle-loop").join("SKILL.md"),
        OLD_LOOP_1_4_0,
    )
    .unwrap();
    assert_eq!(
        pack::install_skill_file(&skills, "lifecycle-loop", "SKILL.md", current.content).unwrap(),
        Installed::Updated {
            was: "1.4.0".to_string()
        }
    );
    let mine = scratch("skill-edited-1-4-0-loop");
    std::fs::create_dir_all(mine.join("lifecycle-loop")).unwrap();
    std::fs::write(
        mine.join("lifecycle-loop").join("SKILL.md"),
        format!("{OLD_LOOP_1_4_0}\nMy own line.\n"),
    )
    .unwrap();
    assert_eq!(
        pack::install_skill_file(&mine, "lifecycle-loop", "SKILL.md", current.content).unwrap(),
        Installed::KeptEdited
    );
}

#[test]
fn i1106_the_history_names_the_three_1_20_0_texts_and_an_install_of_any_flow_replaces_them() {
    // Pack 1.21.0 scoped the quick path's sentence about the cycles in the `auto` text (issue 1093) and gave the base-commit worktree of every
    // text its place under the session's temp folder (issue 1106). A machine that holds an unedited 1.20.0 text of any flow gets the new one
    // from `ham rules init`, whichever flow it asks for.
    for (label, old) in [
        ("auto", OLD_AUTO_1_20_0),
        ("full", OLD_FULL_1_20_0),
        ("quick", OLD_QUICK_1_20_0),
    ] {
        assert_eq!(
            History::pack().earlier_version("AGENTS.md", old.as_bytes()),
            Some("1.20.0"),
            "{label}"
        );
        assert!(old.contains("(`git worktree add`)"), "{label}");
        for flow in LifecycleFlow::ALL {
            let rule = scratch(&format!("rule-1-20-0-{label}-{}", flow.word()));
            std::fs::write(rule.join(pack::CONTRACT_RULE), old).unwrap();
            assert_eq!(
                pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::Updated {
                    was: "1.20.0".to_string()
                },
                "{label} to {}",
                flow.word()
            );
            let now = std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap();
            assert_eq!(now, pack::contract_text(flow));
            assert!(
                now.contains("(mktemp -d)/base\" <base>`; as written)."),
                "{label} to {}",
                flow.word()
            );
        }
    }
    assert!(
        OLD_AUTO_1_20_0
            .contains("   Each message that ends a prompt also says \"The work took <M> cycles.\"")
    );
    assert!(
        pack::contract_text(LifecycleFlow::Auto)
            .contains("On the quick path only, each message that ends a prompt also says")
    );
}

#[test]
fn i700_the_history_names_the_1_23_0_texts_and_an_install_of_any_flow_replaces_them() {
    // Pack 1.24.0 gives step 8 one command, the exact path of the placed self-check script, because a session cannot list `/` and a search
    // found a copy inside the repository. A machine that holds an unedited 1.23.0 `auto` or `full` text gets the new one from `ham rules init`,
    // whichever flow it asks for, and an edited copy is kept.
    for (label, old) in [("auto", OLD_AUTO_1_23_0), ("full", OLD_FULL_1_23_0)] {
        assert_eq!(
            History::pack().earlier_version("AGENTS.md", old.as_bytes()),
            Some("1.23.0"),
            "{label}"
        );
        assert!(old.contains("find / -name lifecycle_check.py"), "{label}");
        for flow in LifecycleFlow::ALL {
            let rule = scratch(&format!("rule-1-23-0-{label}-{}", flow.word()));
            std::fs::write(rule.join(pack::CONTRACT_RULE), old).unwrap();
            assert_eq!(
                pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::Updated {
                    was: "1.23.0".to_string()
                },
                "{label} to {}",
                flow.word()
            );
            let now = std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap();
            assert_eq!(now, pack::contract_text(flow));
            assert!(!now.contains("find /"), "{label} to {}", flow.word());
            if flow != LifecycleFlow::Quick {
                assert!(
                    now.contains(
                        "8. Self-check. Run python3 \"${HAMH_ENGINE_CONFIG_ROOT:-.agents}/skills/lifecycle-check/scripts/lifecycle_check.py\" (never a copy found elsewhere)"
                    ),
                    "{label} to {}",
                    flow.word()
                );
                assert!(
                    !now.contains("if it holds it"),
                    "{label} to {}",
                    flow.word()
                );
            }
            let edited = format!("{old}\n- my own line\n");
            std::fs::write(rule.join(pack::CONTRACT_RULE), &edited).unwrap();
            assert_eq!(
                pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::KeptEdited,
                "{label} to {}",
                flow.word()
            );
        }
    }
}

// The `auto` and `full` texts of pack 1.25.0 and its delivery skill, before a decision only the user can make was raised ahead as a record
// (issue 1262, pack 1.26.0): the pack lists `auto` and the skill, and `lock.py --earlier` lists `full`. The `quick` text did not change.
const OLD_AUTO_1_25_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.25.0-AGENTS.md.txt");
const OLD_FULL_1_25_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.25.0-AGENTS-full.md.txt");
const OLD_DELIVERY_SKILL_1_25_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.25.0-lifecycle-delivery-SKILL.md.txt");

#[test]
fn i1262_rules_init_replaces_an_unedited_1_25_0_copy_and_keeps_an_edited_one() {
    // Pack 1.27.0 changes no contract text and no delivery skill of 1.26.0, so the 1.25.0 texts are still the earlier
    // texts this case reads; pack 1.28.0 (issue 1301) adds the 1.27.0 texts and keeps them, and 1.29.0 (issue 1348) the 1.28.0 texts; 1.32.0,
    // 1.33.0 and 1.34.0 (issues 1474, 1476 and 1478) keep them all.
    assert_eq!(pack::version(), "1.34.0");
    for (label, old) in [("auto", OLD_AUTO_1_25_0), ("full", OLD_FULL_1_25_0)] {
        assert_eq!(
            History::pack().earlier_version("AGENTS.md", old.as_bytes()),
            Some("1.25.0"),
            "{label}"
        );
        assert!(!old.contains(".ham/decisions"), "{label}");
        for flow in LifecycleFlow::ALL {
            let rule = scratch(&format!("rule-1-25-0-{label}-{}", flow.word()));
            std::fs::write(rule.join(pack::CONTRACT_RULE), old).unwrap();
            assert_eq!(
                pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::Updated {
                    was: "1.25.0".to_string()
                },
                "{label} to {}",
                flow.word()
            );
            let now = std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap();
            assert_eq!(now, pack::contract_text(flow));
            assert_eq!(
                now.contains(".ham/decisions/<slug>.md"),
                flow != LifecycleFlow::Quick,
                "{label} to {}",
                flow.word()
            );
            let edited = format!("{old}\n- my own line\n");
            std::fs::write(rule.join(pack::CONTRACT_RULE), &edited).unwrap();
            assert_eq!(
                pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::KeptEdited,
                "{label} to {}",
                flow.word()
            );
        }
    }
    let path = ".agents/skills/lifecycle-delivery/SKILL.md";
    let old = OLD_DELIVERY_SKILL_1_25_0;
    assert_eq!(
        History::pack().earlier_version(path, old.as_bytes()),
        Some("1.25.0")
    );
    let current = pack::files().iter().find(|f| f.path == path).unwrap();
    assert!(current.content.contains(".ham/decisions/"));
    let skills = scratch("i1262-delivery-skill");
    let file = skills.join("lifecycle-delivery").join("SKILL.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, old).unwrap();
    assert_eq!(
        pack::install_skill_file(&skills, "lifecycle-delivery", "SKILL.md", current.content)
            .unwrap(),
        Installed::Updated {
            was: "1.25.0".to_string()
        }
    );
    std::fs::write(&file, format!("{old}\n# my own line\n")).unwrap();
    assert_eq!(
        pack::install_skill_file(&skills, "lifecycle-delivery", "SKILL.md", current.content)
            .unwrap(),
        Installed::KeptEdited
    );
}

// The three texts of pack 1.27.0 (the 1.26.0 texts, which 1.27.0 did not change), before a lost item of the request was re-read from the
// kept file (issue 1301, pack 1.28.0): the pack lists `auto`, and `lock.py --earlier` lists `full` and `quick`. Taken with `git show` at the
// base of issue 1301 (the client copies `crates/ham-core/assets/lifecycle-rules*.md`).
const OLD_AUTO_1_27_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.27.0-AGENTS.md.txt");
const OLD_FULL_1_27_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.27.0-AGENTS-full.md.txt");
const OLD_QUICK_1_27_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.27.0-AGENTS-quick.md.txt");

#[test]
fn d1301fix_rules_init_replaces_an_unedited_1_27_0_copy_and_keeps_an_edited_one() {
    // Issue 1301: the 1.27.0 texts joined the history by hash only, and this case feeds them through it (packs 1.29.0 to 1.34.0 keep them).
    assert_eq!(pack::version(), "1.34.0");
    for (label, old, digest) in [
        (
            "auto",
            OLD_AUTO_1_27_0,
            "d2a78cadd906eafbc171d97a00f56bceb7a787cc7a34226b6f068742b05464e5",
        ),
        (
            "full",
            OLD_FULL_1_27_0,
            "1e1423fbd3fc837c69e2e31464c47d4161df3bec3be0981c7991c839f66b04f9",
        ),
        (
            "quick",
            OLD_QUICK_1_27_0,
            "3d88aab10dbf34ea6190470b34919fbe5a550b4c6475bde2b08c14882e971438",
        ),
    ] {
        assert_eq!(
            sha(old.as_bytes()),
            digest,
            "{label}: the fixture is the 1.27.0 text"
        );
        assert_eq!(
            History::pack().earlier_version("AGENTS.md", old.as_bytes()),
            Some("1.27.0"),
            "{label}"
        );
        assert!(!old.contains("HAMH_TASK_FILE"), "{label}");
        for flow in LifecycleFlow::ALL {
            let rule = scratch(&format!("rule-1-27-0-{label}-{}", flow.word()));
            std::fs::write(rule.join(pack::CONTRACT_RULE), old).unwrap();
            assert_eq!(
                pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::Updated {
                    was: "1.27.0".to_string()
                },
                "{label} to {}",
                flow.word()
            );
            let now = std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap();
            assert_eq!(now, pack::contract_text(flow));
            assert!(
                now.contains("$HAMH_TASK_FILE"),
                "{label} to {}",
                flow.word()
            );
            let edited = format!("{old}\n- my own line\n");
            std::fs::write(rule.join(pack::CONTRACT_RULE), &edited).unwrap();
            assert_eq!(
                pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::KeptEdited,
                "{label} to {}",
                flow.word()
            );
            assert_eq!(
                std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap(),
                edited
            );
        }
    }
}

#[test]
fn i700_the_history_names_the_1_23_0_check_skill_and_an_install_replaces_it() {
    let path = ".agents/skills/lifecycle-check/SKILL.md";
    let old = OLD_CHECK_SKILL_1_23_0;
    assert_eq!(
        History::pack().earlier_version(path, old.as_bytes()),
        Some("1.23.0")
    );
    assert!(old.contains("$HOME/../config/skills"));
    let current = pack::files().iter().find(|f| f.path == path).unwrap();
    for script in ["lifecycle_check.py", "scanner_kit.py"] {
        assert!(current.content.contains(&format!(
            "python3 \"${{HAMH_ENGINE_CONFIG_ROOT:-.agents}}/skills/lifecycle-check/scripts/{script}\""
        )));
        assert!(!current.content.contains(&format!(
            "python3 .agents/skills/lifecycle-check/scripts/{script}"
        )));
        assert!(!current.content.contains(&format!(
            "\"$HAMH_ENGINE_CONFIG_ROOT/skills/lifecycle-check/scripts/{script}\""
        )));
    }
    let skills = scratch("i700-check-skill");
    let file = skills.join("lifecycle-check").join("SKILL.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, old).unwrap();
    assert_eq!(
        pack::install_skill_file(&skills, "lifecycle-check", "SKILL.md", current.content).unwrap(),
        Installed::Updated {
            was: "1.23.0".to_string()
        }
    );
    std::fs::write(&file, format!("{old}\n# my own line\n")).unwrap();
    assert_eq!(
        pack::install_skill_file(&skills, "lifecycle-check", "SKILL.md", current.content).unwrap(),
        Installed::KeptEdited
    );
}

// The three texts of pack 1.28.0 and its test-first skill, before a test a run adds had to pass without the `.ham` records and the git history
// (issue 1348, pack 1.29.0): the pack lists `auto` and the skill, and `lock.py --earlier` lists `full` and `quick`. Taken with `git show` at the
// base of issue 1348; each fixture's SHA-256 is the 1.28.0 pin of its text in `PINS` before that change.
const OLD_AUTO_1_28_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.28.0-AGENTS.md.txt");
const OLD_FULL_1_28_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.28.0-AGENTS-full.md.txt");
const OLD_QUICK_1_28_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.28.0-AGENTS-quick.md.txt");
const OLD_TDD_SKILL_1_28_0: &str =
    include_str!("../../../fixtures/lifecycle/pack-earlier/1.28.0-lifecycle-tdd-SKILL.md.txt");

#[test]
fn i1348_rules_init_replaces_an_unedited_1_28_0_copy_and_keeps_an_edited_one() {
    // Pack 1.30.0 (issue 1372) changes the self-check and its skill only, pack 1.31.0 the skill lifecycle-adr only, pack 1.32.0
    // the self-check and the check and delivery skills, and pack 1.33.0 the contract, the
    // self-check and the check, delivery, research and loop skills, and pack 1.34.0 (issues 1474, 1476 and 1478) the contract, the self-check and the
    // check, build-and-test and research skills, so these texts are still the 1.28.0 ones.
    assert_eq!(pack::version(), "1.34.0");
    for (label, old) in [
        ("auto", OLD_AUTO_1_28_0),
        ("full", OLD_FULL_1_28_0),
        ("quick", OLD_QUICK_1_28_0),
    ] {
        assert_eq!(
            History::pack().earlier_version("AGENTS.md", old.as_bytes()),
            Some("1.28.0"),
            "{label}"
        );
        assert!(!old.contains("no git history"), "{label}");
        for flow in LifecycleFlow::ALL {
            let rule = scratch(&format!("rule-1-28-0-{label}-{}", flow.word()));
            std::fs::write(rule.join(pack::CONTRACT_RULE), old).unwrap();
            assert_eq!(
                pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::Updated {
                    was: "1.28.0".to_string()
                },
                "{label} to {}",
                flow.word()
            );
            let now = std::fs::read_to_string(rule.join(pack::CONTRACT_RULE)).unwrap();
            assert_eq!(now, pack::contract_text(flow));
            assert!(
                now.contains("no .ham records and no git history"),
                "{label} to {}",
                flow.word()
            );
            let edited = format!("{old}\n- my own line\n");
            std::fs::write(rule.join(pack::CONTRACT_RULE), &edited).unwrap();
            assert_eq!(
                pack::install_rule(&rule, pack::CONTRACT_RULE, pack::contract_text(flow)).unwrap(),
                Installed::KeptEdited,
                "{label} to {}",
                flow.word()
            );
        }
    }
    let path = ".agents/skills/lifecycle-tdd/SKILL.md";
    let old = OLD_TDD_SKILL_1_28_0;
    assert_eq!(
        History::pack().earlier_version(path, old.as_bytes()),
        Some("1.28.0")
    );
    let current = pack::files().iter().find(|f| f.path == path).unwrap();
    assert!(current.content.contains("never a test"));
    assert!(!old.contains("never a test"));
    let skills = scratch("i1348-tdd-skill");
    let file = skills.join("lifecycle-tdd").join("SKILL.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, old).unwrap();
    assert_eq!(
        pack::install_skill_file(&skills, "lifecycle-tdd", "SKILL.md", current.content).unwrap(),
        Installed::Updated {
            was: "1.28.0".to_string()
        }
    );
    std::fs::write(&file, format!("{old}\n# my own line\n")).unwrap();
    assert_eq!(
        pack::install_skill_file(&skills, "lifecycle-tdd", "SKILL.md", current.content).unwrap(),
        Installed::KeptEdited
    );
}
