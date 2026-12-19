//! Issue 579: OpenCode reads the DOX starter from its first request, as Cline and Codex do. The launch keeps a repository's own OpenCode
//! configuration out (`OPENCODE_DISABLE_PROJECT_CONFIG=1`), so the engine looks for no project `AGENTS.md` itself; the inline configuration
//! names the placed rules and then the work tree's root `AGENTS.md` by its absolute path, which the engine reads as a configured
//! instruction file whatever that switch says. With no work tree known the rules are named alone.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::b790_support;

use agentd::engine::layout::config_layout;
use agentd::engine::opencode::{self, Line};
use b790_support::{MODEL, ctx, read_json};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The rules glob of the context's layout, as the inline configuration names it.
fn rules_glob(c: &agentd::emit::EmitContext) -> String {
    format!(
        "{}/*.md",
        config_layout("opencode", &c.config_dir).rules.display()
    )
}

/// The document of `line` in the environment and in the file, and the launch's switch of the project configuration.
fn emitted(c: &agentd::emit::EmitContext, line: Line) -> (Value, Value, Option<String>) {
    let out = opencode::emit(c, line).unwrap();
    let inline: Value = serde_json::from_str(&out.env["OPENCODE_CONFIG_CONTENT"]).unwrap();
    let file = read_json(
        &config_layout("opencode", &c.config_dir)
            .root
            .join("opencode.json"),
    );
    (
        inline,
        file,
        out.env.get("OPENCODE_DISABLE_PROJECT_CONFIG").cloned(),
    )
}

fn with_tree(tree: &Path) -> agentd::emit::EmitContext {
    let mut c = ctx(MODEL);
    c.workspace = Some(tree.to_path_buf());
    c
}

/// A work tree in a fresh scratch folder whose root `AGENTS.md` is what `make` leaves at the path it is given.
fn tree_with(label: &str, make: impl FnOnce(&Path)) -> PathBuf {
    let tree = b790_support::scratch(label).join("repo");
    std::fs::create_dir_all(&tree).unwrap();
    make(&tree.join("AGENTS.md"));
    tree
}

/// A tree whose root `AGENTS.md` is a plain file, as the DOX starter commit leaves it.
fn plain_tree(label: &str) -> PathBuf {
    tree_with(label, |f| std::fs::write(f, "# Project\n").unwrap())
}

#[test]
fn i579_with_the_work_tree_known_opencode_reads_the_rules_then_the_tree_s_agents_md() {
    let tree = plain_tree("i579-plain");
    for line in [Line::V1, Line::V2] {
        let c = with_tree(&tree);
        let (inline, file, switch) = emitted(&c, line);
        let want = json!([rules_glob(&c), tree.join("AGENTS.md").display().to_string()]);
        assert_eq!(
            inline["instructions"], want,
            "{line:?}: OPENCODE_CONFIG_CONTENT"
        );
        assert_eq!(file["instructions"], want, "{line:?}: opencode.json");
        // A repository's own OpenCode configuration stays out: the switch is still set.
        assert_eq!(switch.as_deref(), Some("1"), "{line:?}");
    }
}

#[test]
fn i579_the_tree_s_agents_md_is_named_only_when_a_work_tree_is_known() {
    for line in [Line::V1, Line::V2] {
        let none = ctx(MODEL);
        let (inline, file, switch) = emitted(&none, line);
        assert_eq!(
            inline["instructions"],
            json!([rules_glob(&none)]),
            "{line:?}"
        );
        assert_eq!(file["instructions"], inline["instructions"], "{line:?}");
        assert_eq!(switch.as_deref(), Some("1"), "{line:?}");
        // The same context with a tree adds exactly that tree's root file, after the rules, never a glob of the repository.
        let tree = plain_tree("i579-tree");
        let known = with_tree(&tree);
        let (inline, _, _) = emitted(&known, line);
        let entries = inline["instructions"].as_array().unwrap();
        assert_eq!(entries.len(), 2, "{line:?}: {entries:?}");
        assert_eq!(entries[0], json!(rules_glob(&known)), "{line:?}");
        assert_eq!(
            entries[1],
            json!(tree.join("AGENTS.md").display().to_string()),
            "{line:?}"
        );
        assert!(!entries[1].as_str().unwrap().contains('*'), "{line:?}");
    }
}

#[test]
fn i579_the_starter_reaches_opencode_from_its_first_request() {
    crate::i524h_codex_skills_dox::starter_reaches("opencode")
        .unwrap_or_else(|e| panic!("opencode: {e}"));
}

/// A case of the test below: its name and what it leaves at the path of the root `AGENTS.md`.
type Case<'a> = (&'a str, Box<dyn FnOnce(&Path) + 'a>);

/// The pinned OpenCode reads every file its `instructions` name when the session starts: a FIFO at that path made `session/new` fail after
/// 10 s, and a link to an endless device filled its memory. So the tree's root `AGENTS.md` is named only when it is a plain file itself; a
/// missing file, a link (to a file or a device), a FIFO and a folder leave the rules alone, and the session starts as it did before.
#[test]
fn i579_a_root_agents_md_that_is_no_plain_file_is_not_named() {
    let elsewhere = b790_support::scratch("i579-elsewhere").join("starter.md");
    std::fs::write(&elsewhere, "# Project\n").unwrap();
    let cases: [Case; 5] = [
        ("missing", Box::new(|_| {})),
        (
            "link to a file",
            Box::new(|f| std::os::unix::fs::symlink(&elsewhere, f).unwrap()),
        ),
        (
            "link to a device",
            Box::new(|f| std::os::unix::fs::symlink("/dev/zero", f).unwrap()),
        ),
        (
            "fifo",
            Box::new(|f| {
                let made = std::process::Command::new("mkfifo")
                    .arg(f)
                    .status()
                    .unwrap();
                assert!(made.success(), "mkfifo {}", f.display());
            }),
        ),
        ("folder", Box::new(|f| std::fs::create_dir(f).unwrap())),
    ];
    for (what, make) in cases {
        let tree = tree_with("i579-odd", make);
        for line in [Line::V1, Line::V2] {
            let c = with_tree(&tree);
            let (inline, file, switch) = emitted(&c, line);
            assert_eq!(
                inline["instructions"],
                json!([rules_glob(&c)]),
                "{what} ({line:?}): OPENCODE_CONFIG_CONTENT"
            );
            assert_eq!(
                file["instructions"], inline["instructions"],
                "{what} ({line:?}): opencode.json"
            );
            assert_eq!(switch.as_deref(), Some("1"), "{what} ({line:?})");
        }
    }
}

#[test]
fn i579_the_parity_table_asserts_the_starter_for_every_engine_and_names_no_exception_for_it() {
    let table =
        std::fs::read_to_string(crate::common::repo_root().join("engine/PARITY.md")).unwrap();
    let row = "DOX starter reaches the engine";
    let line = table
        .lines()
        .find(|l| l.starts_with(&format!("| {row} |")))
        .unwrap_or_else(|| panic!("engine/PARITY.md has no row {row:?}"));
    let cells: Vec<&str> = line
        .trim_matches('|')
        .split('|')
        .map(str::trim)
        .skip(2)
        .collect();
    assert_eq!(cells.len(), crate::engine_parity::ENGINES.len(), "{line}");
    for (engine, cell) in crate::engine_parity::ENGINES.iter().zip(&cells) {
        assert_eq!(*cell, "asserted", "{row} ({engine}): {line}");
    }
    assert!(
        !table.lines().any(|l| l.starts_with(&format!("- {row} ("))),
        "engine/PARITY.md still lists an exception of {row:?}"
    );
}
