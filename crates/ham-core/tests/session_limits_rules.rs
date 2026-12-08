//! Issue 848: the default rules state what a session cannot reach and what to use instead. The review of a run found 171 s of commands
//! that probed the session's limits: ten `curl` requests that all timed out and two installs of an x86-64 Chromium on an aarch64 host,
//! with 372,656,218 bytes of package traffic in two minutes. Nothing in the engine's instructions said that the network ends at the
//! package proxy and the search tool, that page fetch is off on a stage without a search key, which architecture the host has, or that
//! the session has no browser. The section `## Environment of the cloud session` now says each limit in plain words and names the
//! alternatives: the package proxy, the search tool and tests with stand-ins.
#![allow(clippy::unwrap_used)]

use ham_core::rules::DEFAULT_RULES;

/// The lines of the section `heading`, up to the next `## ` heading.
fn section(heading: &str) -> String {
    DEFAULT_RULES
        .lines()
        .skip_while(|l| l.trim() != heading)
        .skip(1)
        .take_while(|l| !l.starts_with("## "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The one rule (bullet line) of the environment section that starts with `start`.
fn rule(start: &str) -> String {
    let env = section("## Environment of the cloud session");
    let found: Vec<&str> = env.lines().filter(|l| l.starts_with(start)).collect();
    assert_eq!(found.len(), 1, "one rule starts with {start:?} in:\n{env}");
    found[0].to_string()
}

fn assert_has(text: &str, needles: &[&str]) {
    for needle in needles {
        assert!(text.contains(needle), "{needle:?} in:\n{text}");
    }
}

#[test]
fn issue848_the_network_rule_says_outbound_access_ends_at_the_package_proxy_and_the_search_tool() {
    let r = rule("- Outbound network access");
    assert_has(
        &r,
        &[
            "- Outbound network access is limited to the package proxy and the search tool",
            "`curl`",
            "time out",
            "do not probe",
            "`ham-research search",
        ],
    );
}

#[test]
fn issue848_the_network_rule_says_page_fetch_is_off_on_a_stage_without_a_search_key() {
    let r = rule("- Outbound network access");
    assert_has(
        &r,
        &[
            "Page fetch (`ham-research fetch`) is off on a stage without a search key",
            "`disabled`",
            "`no_key`",
        ],
    );
}

#[test]
fn issue848_the_host_rule_names_the_architecture_and_that_x86_64_binaries_do_not_run() {
    let r = rule("- The host is aarch64");
    assert_has(
        &r,
        &[
            "- The host is aarch64, a 64-bit ARM architecture:",
            "an x86-64 binary does not run here",
            "aarch64 or architecture-neutral",
        ],
    );
}

#[test]
fn issue848_the_browser_rule_says_there_is_none_and_names_tests_with_stand_ins() {
    let r = rule("- The session has no browser");
    assert_has(
        &r,
        &[
            "- The session has no browser",
            "do not install Chromium",
            "tests with stand-ins",
            "NOT RUN",
        ],
    );
}

#[test]
fn issue848_each_limit_rule_is_one_short_line_like_every_rule_of_the_file() {
    for start in [
        "- Outbound network access",
        "- The host is aarch64",
        "- The session has no browser",
    ] {
        let r = rule(start);
        assert!(
            r.chars().count() <= 600,
            "{} characters: {r}",
            r.chars().count()
        );
    }
}
