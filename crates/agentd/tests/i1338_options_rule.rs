//! Issue 1338: the rule that a `BLOCKED:` line names options (`goal::rounds::names_options`, pure). A line names options when it names a
//! regular file that is in the run's decisions folder at the stop (backticks, quotes and trailing punctuation stripped, no link followed),
//! two distinct option labels (`option A` and `option B`, `option 1` and `option 2`, any case), or `either` followed later by ` or `.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::goal::rounds::names_options;
use std::path::Path;

/// The issue's three lines and lines that name no options, with the folder's records.
#[test]
fn i1338_the_options_rule_table() {
    let repo = common::scratch("i1338-options");
    let folder = repo.join(".ham/decisions");
    std::fs::create_dir_all(&folder).unwrap();
    for name in ["dante-handler-edits.md", "unit3-pending-file.md"] {
        std::fs::write(folder.join(name), "Question: which?\n").unwrap();
    }
    std::fs::write(
        folder.join("gate-self-test-pins-unit-4.patch"),
        "--- a\n+++ b\n",
    )
    .unwrap();
    // a link in the folder is not followed, and a folder is no record
    std::fs::write(repo.join("outside.md"), "Question: outside?\n").unwrap();
    std::os::unix::fs::symlink(repo.join("outside.md"), folder.join("linked.md")).unwrap();
    std::fs::create_dir_all(folder.join("sub")).unwrap();
    let base = Some(".ham");
    let table: &[(&str, bool)] = &[
        // the issue's three lines
        (
            "BLOCKED: goal check 4 (no change under dante/) contradicts S3/T1 (@metrics.initialize must be on the handlers in dante/*/main.py); the owner must choose option A (revert ad24206 and ef97b79) or option B (keep them and drop check 4), see .ham/decisions/dante-handler-edits.md",
            true,
        ),
        (
            "BLOCKED: check 4 needs your pick in .ham/decisions/unit3-pending-file.md: either allow the two-line change to the shared test/standards/gate.test.js here, or have a shared-layer run make it; then test/standards/pending/unit-3.json can be deleted.",
            true,
        ),
        (
            "BLOCKED: checks 2 and 4 need the owner to approve the change to the shared `test/standards/gate.test.js` (patch in `.ham/decisions/gate-self-test-pins-unit-4.patch`); this unit's scope forbids editing it.",
            true,
        ),
        // each part of the rule alone
        ("BLOCKED: see .ham/decisions/dante-handler-edits.md.", true),
        (
            "BLOCKED: see \".ham/decisions/unit3-pending-file.md\";",
            true,
        ),
        ("BLOCKED: pick Option 1 or option 2 for the cache", true),
        ("BLOCKED: OPTION A keeps it, option b drops it", true),
        ("BLOCKED: either keep the schema or drop it", true),
        // lines that name no options
        ("BLOCKED: need the API key", false),
        (
            "BLOCKED: should percent_change return a fraction or a percent?",
            false,
        ),
        ("BLOCKED: option A is the only way", false),
        ("BLOCKED: option A, then option A again", false),
        ("BLOCKED: either way it fails", false),
        ("BLOCKED: neither works or helps", false),
        ("BLOCKED: or either", false),
        ("BLOCKED: optional A or B", false),
        // a record that is not there, outside the folder, a link, a folder, or a path that leaves the folder
        ("BLOCKED: see .ham/decisions/missing.md", false),
        ("BLOCKED: see .ham/research/dante-handler-edits.md", false),
        ("BLOCKED: see .ham/decisions/linked.md", false),
        ("BLOCKED: see .ham/decisions/sub", false),
        ("BLOCKED: see .ham/decisions/../../outside.md", false),
    ];
    for (line, want) in table {
        assert_eq!(names_options(line, &repo, base), *want, "{line}");
    }
    // the records off: only the words decide
    assert!(!names_options(
        "BLOCKED: see .ham/decisions/dante-handler-edits.md",
        &repo,
        None
    ));
    assert!(names_options("BLOCKED: option A or option B", &repo, None));
    // a records folder that `records` names: the folder is read there
    let moved = repo.join("docs/decisions");
    std::fs::create_dir_all(&moved).unwrap();
    std::fs::write(moved.join("market.md"), "Question: which market?\n").unwrap();
    assert!(names_options(
        "BLOCKED: see docs/decisions/market.md",
        &repo,
        Some("docs")
    ));
    assert!(!names_options(
        "BLOCKED: see docs/decisions/market.md",
        &repo,
        base
    ));
    assert!(!names_options(
        "BLOCKED: see .ham/decisions/dante-handler-edits.md",
        Path::new("/nonexistent-i1338"),
        base
    ));
}
