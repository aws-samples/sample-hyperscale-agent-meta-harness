//! Issue 600: the default rules name the harness tool `code_search`. With the tool layer on, six release-gate runs made no call to it: the
//! engine used its own search, because no rule names the tool. One bullet of the environment section, right before the ripgrep bullet, says to
//! use the tool for searches of file contents when it is listed, and to search with the shell (the ripgrep bullet) when it is not, when the
//! pattern spans lines, when the search must include files over the tool's size limit, or when the tool cut its results short. The bullet names
//! the tool as the engines show it (`<server>__<tool>` and `<server>_<tool>`), no engine and no argument of the tool: the tool's own schema and
//! description carry those. A stage with the layer off lists no such tool, so the condition is false and the ripgrep bullet applies.
#![allow(clippy::unwrap_used)]

use ham_core::rules::DEFAULT_RULES;
use harness_protocol::tools::{SERVER_NAME, ToolName};
use std::path::PathBuf;

/// The bullet, word for word.
const CODE_SEARCH_BULLET: &str = "- If `ham__code_search` or `ham_code_search` is listed, use that tool to search file contents. Search with the shell as the next bullet says if neither is listed, the pattern spans lines (add `-U`), the search must include files over 2 MiB, or the tool cut its results short and you need more matches.";

/// The ripgrep bullet stays the last bullet of the section, word for word (`tests/rules.rs` pins it too).
const RG_BULLET_START: &str = "- Search the repository with `rg` (ripgrep 14.1.1 is installed)";

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The bullets of the environment section, in order.
fn environment_bullets() -> Vec<&'static str> {
    let (_, section) = DEFAULT_RULES
        .split_once("\n## Environment of the cloud session\n")
        .expect("the default rules have an Environment of the cloud session section");
    section.lines().filter(|l| l.starts_with("- ")).collect()
}

#[test]
fn i600_the_default_rules_hold_the_code_search_bullet_once_and_word_for_word() {
    let bullets = environment_bullets();
    let found: Vec<&&str> = bullets
        .iter()
        .filter(|b| b.contains("code_search"))
        .collect();
    assert_eq!(
        found.len(),
        1,
        "one bullet of the environment section names code_search:\n{bullets:#?}"
    );
    assert_eq!(*found[0], CODE_SEARCH_BULLET, "the bullet, word for word");
    assert_eq!(
        DEFAULT_RULES.matches(CODE_SEARCH_BULLET).count(),
        1,
        "said once in the whole file"
    );
    assert_eq!(
        DEFAULT_RULES.matches("code_search").count(),
        2,
        "the two names of the tool, in that bullet only"
    );
}

#[test]
fn i600_the_code_search_bullet_comes_right_before_the_ripgrep_bullet_which_stays_last() {
    let bullets = environment_bullets();
    assert!(bullets.len() >= 2, "{bullets:#?}");
    let last_two = &bullets[bullets.len() - 2..];
    assert_eq!(
        last_two[0], CODE_SEARCH_BULLET,
        "the code_search bullet is the second to last bullet:\n{bullets:#?}"
    );
    assert!(
        last_two[1].starts_with(RG_BULLET_START),
        "the ripgrep bullet stays last: {}",
        last_two[1]
    );
}

/// The bullet of the file that names the tool (the one the first test holds equal to `CODE_SEARCH_BULLET`).
fn the_bullet() -> &'static str {
    environment_bullets()
        .into_iter()
        .find(|b| b.contains("code_search"))
        .expect("the environment section has a bullet that names code_search")
}

#[test]
fn i600_the_code_search_bullet_is_short_plain_and_names_no_engine() {
    let bullet = the_bullet();
    assert_eq!(bullet.len() + 1, 302, "302 bytes with its newline");
    assert!(bullet.is_ascii(), "plain ASCII");
    for engine_word in ["Cline", "OpenCode", "Pi ", "Kiro", "search_codebase"] {
        assert!(!bullet.contains(engine_word), "names {engine_word:?}");
    }
    // The ripgrep bullet says ripgrep once for the whole section (`the_default_rules_name_rg_for_repository_search`).
    assert!(!bullet.contains("`rg`"), "no `rg`");
    assert!(!bullet.contains("ripgrep"), "no ripgrep");
    assert_eq!(harness_protocol::direct::banned_claim_word(bullet), None);
    // No argument of the tool: the tool's schema and description carry them.
    for argument in [
        "includeHidden",
        "includeIgnored",
        "`paths`",
        "`glob`",
        "`mode`",
    ] {
        assert!(
            !bullet.contains(argument),
            "names the argument {argument:?}"
        );
    }
    // The same for every member of the schema the server publishes, so a member added later is held too.
    let spec = harness_protocol::tools::TOOLS
        .iter()
        .find(|t| t.name == ToolName::CodeSearch)
        .expect("the code_search row of the tool table");
    let schema = (spec.input_schema)();
    let members: Vec<String> = schema["properties"]
        .as_object()
        .expect("the input schema lists its members")
        .keys()
        .cloned()
        .collect();
    assert!(
        members.iter().any(|m| m == "pattern"),
        "the schema of code_search: {members:?}"
    );
    // A member is named when it stands as code, or, for a camelCase name, anywhere; a plain word such as "pattern" is prose.
    for member in &members {
        assert!(
            !bullet.contains(&format!("`{member}`")),
            "names the argument {member:?}"
        );
        if member.chars().any(|c| c.is_ascii_uppercase()) {
            assert!(
                !bullet.contains(member.as_str()),
                "names the argument {member:?}"
            );
        }
    }
    // The condition, the fallback to the shell (the bullet after it) and the four cases.
    for needle in [
        "is listed, use that tool to search file contents.",
        "Search with the shell as the next bullet says",
        "if neither is listed",
        "the pattern spans lines (add `-U`)",
        "the search must include files over 2 MiB",
        "the tool cut its results short and you need more matches.",
    ] {
        assert!(bullet.contains(needle), "the bullet lacks {needle:?}");
    }
}

#[test]
fn i600_the_bullet_names_the_tool_as_the_engines_show_it() {
    let tool = ToolName::CodeSearch.as_str();
    let double = format!("{SERVER_NAME}__{tool}");
    let single = format!("{SERVER_NAME}_{tool}");
    assert!(
        CODE_SEARCH_BULLET.starts_with(&format!("- If `{double}` or `{single}` is listed,")),
        "{CODE_SEARCH_BULLET}"
    );
    let bullet = the_bullet();
    assert!(
        bullet.starts_with(&format!("- If `{double}` or `{single}` is listed,")),
        "the bullet names the tool as Cline ({double}) and OpenCode ({single}) show it: {bullet}"
    );
}

/// "2 MiB" is the tool's file size limit: ripgrep's `--max-filesize=<n>M` in the worker's search, where M is 2^20 bytes. The number is read from
/// the code, and the user guide states the same limit in bytes (2,097,152 for 2M).
#[test]
fn i600_the_size_in_the_bullet_is_the_size_limit_of_the_tool() {
    let rg = std::fs::read_to_string(repo().join("crates/agentd/src/direct/tools/rg.rs")).unwrap();
    let flags: Vec<&str> = rg
        .match_indices("\"--max-filesize=")
        .map(|(at, _)| {
            let rest = &rg[at + "\"--max-filesize=".len()..];
            &rest[..rest.find('"').unwrap()]
        })
        .collect();
    assert_eq!(
        flags.len(),
        1,
        "one size flag in the tool's search: {flags:?}"
    );
    let mib: u64 = flags[0]
        .strip_suffix('M')
        .unwrap_or_else(|| panic!("the limit is given in M: {}", flags[0]))
        .parse()
        .unwrap();
    assert_eq!(mib, 2, "the tool skips files over 2M");
    let bytes = mib << 20;
    assert_eq!(bytes, 2_097_152, "ripgrep's M is 2^20 bytes");
    // The bytes as the guide writes a number: groups of three digits joined by commas.
    let digits = bytes.to_string();
    let mut grouped = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(d);
    }
    let guide = std::fs::read_to_string(repo().join("docs/user-guide.md")).unwrap();
    assert!(
        guide.contains(&format!("{grouped} bytes (`--max-filesize={}`)", flags[0])),
        "the user guide states the limit in bytes beside the flag: {grouped}"
    );
    let bullet = the_bullet();
    assert!(
        bullet.contains(&format!("files over {mib} MiB")),
        "the bullet states the same limit: {bullet}"
    );
}

/// The user guide's table of the default rules has one row per section; the row of the environment section names each harness tool the section
/// names, so a reader of the guide learns what the rules tell the engine to use.
#[test]
fn i600_the_guide_row_of_the_environment_section_names_the_tool() {
    let guide = std::fs::read_to_string(repo().join("docs/user-guide.md")).unwrap();
    let rows: Vec<&str> = guide
        .lines()
        .filter(|l| l.starts_with("| Environment of the cloud session | "))
        .collect();
    assert_eq!(rows.len(), 1, "one row of the environment section");
    let section = environment_bullets().join("\n");
    let named: Vec<&str> = ToolName::ALL
        .iter()
        .map(|t| t.as_str())
        .filter(|t| section.contains(&format!("{SERVER_NAME}__{t}")))
        .collect();
    assert!(!named.is_empty(), "the section names a harness tool");
    for tool in named {
        assert!(
            rows[0].contains(&format!("`{tool}`")),
            "the guide's row of the environment section does not name `{tool}`"
        );
    }
}
