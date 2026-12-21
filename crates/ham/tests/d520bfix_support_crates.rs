//! Issue 520, the crates shared test support may name: `crates/ham/tests/support/mod.rs` is compiled by every crate whose test program includes
//! it by its path (`#[path = "../../ham/tests/support/mod.rs"]`, today `ham-admin` and `ham-e2e`). This test reads the manifests and names each
//! such line, so a helper that needs such a crate goes to a module only `crates/ham/tests` compiles.
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The path a test program of another crate gives the shared support module.
const INCLUDE: &str = "../../ham/tests/support/mod.rs";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The crate names (with `_` for `-`) of the `[dependencies]` and `[dev-dependencies]` tables of a manifest's text.
fn deps(manifest: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut inside = false;
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            inside = line == "[dependencies]" || line == "[dev-dependencies]";
            continue;
        }
        if !inside || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let name: String = line
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        if !name.is_empty() {
            out.insert(name.replace('-', "_"));
        }
    }
    out
}

/// The crate folders under `crates/` other than `ham` whose test program includes the shared support module by its path.
fn includers() -> Vec<String> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(root().join("crates")).unwrap() {
        let dir = entry.unwrap().path();
        let program = dir.join("tests/all.rs");
        if dir.file_name().unwrap() != "ham"
            && program.is_file()
            && std::fs::read_to_string(&program)
                .unwrap()
                .contains(&format!("#[path = \"{INCLUDE}\"]"))
        {
            out.push(dir.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
    out.sort();
    out
}

/// Every `.rs` file under `dir`: its path below `dir` and its text.
fn rust_files(dir: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            for (rel, text) in rust_files(&path) {
                out.push((format!("{name}/{rel}"), text));
            }
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push((name, std::fs::read_to_string(&path).unwrap()));
        }
    }
    out
}

/// Whether `line` names `krate` as the first segment of a path (`krate::`), outside a comment.
fn names_crate(line: &str, krate: &str) -> bool {
    let code = line.split("//").next().unwrap_or("");
    let needle = format!("{krate}::");
    code.match_indices(&needle).any(|(at, _)| {
        code[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_' || c == ':'))
    })
}

/// One sentence for each code line of `files` that names a crate of `missing`.
fn lines_naming(
    files: &[(String, String)],
    missing: &BTreeSet<String>,
    includer: &str,
) -> Vec<String> {
    let mut out = Vec::new();
    for (file, text) in files {
        for (n, line) in text.lines().enumerate() {
            for krate in missing {
                if names_crate(line, krate) {
                    out.push(format!(
                        "support/{file}:{}: names `{krate}`, which crates/{includer} does not depend on: {}",
                        n + 1,
                        line.trim()
                    ));
                }
            }
        }
    }
    out
}

#[test]
fn d520bfix_the_shared_support_names_no_crate_an_including_crate_lacks() {
    let read = |p: &str| std::fs::read_to_string(root().join(p)).unwrap();
    let ours = deps(&read("crates/ham/Cargo.toml"));
    let files = rust_files(&root().join("crates/ham/tests/support"));
    let found_includers = includers();
    assert!(
        found_includers.iter().any(|c| c == "ham-admin"),
        "ham-admin's test program includes {INCLUDE}: {found_includers:?}"
    );
    let mut found = Vec::new();
    for includer in &found_includers {
        let theirs = deps(&read(&format!("crates/{includer}/Cargo.toml")));
        found.extend(lines_naming(
            &files,
            &ours.difference(&theirs).cloned().collect(),
            includer,
        ));
    }
    assert!(
        found.is_empty(),
        "{} lines of crates/ham/tests/support name a crate that a crate including it lacks; move them to a module only \
         crates/ham/tests compiles:\n{}",
        found.len(),
        found.join("\n")
    );
}

/// The reader itself: a path that starts with the crate is found; a longer name, a nested path and a comment are not.
#[test]
fn d520bfix_the_reader_finds_a_crate_path_and_passes_over_comments() {
    assert!(names_crate("    app.f(ham_core::config::X);", "ham_core"));
    assert!(names_crate("use ham_core::config;", "ham_core"));
    assert!(!names_crate("    my_ham_core::x();", "ham_core"));
    assert!(!names_crate("    a::ham_core::x();", "ham_core"));
    assert!(!names_crate(
        "    // `ham_core::runsearch::SearchItem`",
        "ham_core"
    ));
    assert!(!names_crate(
        "/// each the JSON of a `ham_core::x`",
        "ham_core"
    ));
    let manifest = "[package]\nname = \"x\"\n[dependencies]\nham.workspace = true\nham-core = { workspace = true }\n# c::\n\
                    [dev-dependencies]\naxum.workspace = true\n[[test]]\nname = \"all\"\n";
    assert_eq!(
        deps(manifest).into_iter().collect::<Vec<_>>(),
        ["axum", "ham", "ham_core"]
    );
}
