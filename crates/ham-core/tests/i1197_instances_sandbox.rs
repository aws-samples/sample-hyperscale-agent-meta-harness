//! Issue 1197: an Instances session cannot run bubblewrap. bubblewrap is installed in both kinds of session, but the engine of an
//! Instances session runs as the user nobody in a user namespace with no uid map, so it cannot make another one (`unshare -U true`
//! answers "Operation not permitted"), and its Landlock domain refuses mounts. A check that needs a sandbox of its own, such as bubblewrap, is
//! then a NOT RUN line and belongs on a machine that has one. The default rules' line about the 65534 session says so (the start
//! notice of `ham` is `crates/ham/tests/i1197_instances_notice.rs`).
#![allow(clippy::unwrap_used)]

use ham_core::rules::DEFAULT_RULES;

/// The one Checks bullet of the environment section.
fn checks_bullet() -> &'static str {
    let (_, section) = DEFAULT_RULES
        .split_once("\n## Environment of the cloud session\n")
        .unwrap();
    let found: Vec<&str> = section
        .lines()
        .filter(|l| l.starts_with("- Checks this session cannot run"))
        .collect();
    assert_eq!(found.len(), 1, "{section}");
    found[0]
}

#[test]
fn i1197_the_65534_line_names_bubblewrap_and_user_namespaces_as_not_run_checks() {
    let bullet = checks_bullet();
    let (_, large) = bullet
        .split_once("`id -u` 65534 is the large-disk session")
        .unwrap();
    for needle in ["bubblewrap", "`bwrap`", "user namespace", "NOT RUN"] {
        assert!(
            large.contains(needle),
            "the 65534 part lacks {needle:?}: {large}"
        );
    }
    // One short clause, before the sentence that ends the bullet; the bullet stays plain ASCII and engine-neutral.
    let at = |needle: &str| bullet.find(needle).unwrap();
    assert!(at("bubblewrap") < at("A test that already fails at the base"));
    assert!(bullet.ends_with("read every error that differs."));
    assert!(bullet.is_ascii());
    assert!(
        bullet.chars().count() <= 1_100,
        "{} characters",
        bullet.chars().count()
    );
    assert_eq!(DEFAULT_RULES.matches("bubblewrap").count(), 1, "said once");
    for engine_word in ["Cline", "OpenCode", "Kiro"] {
        assert!(!bullet.contains(engine_word));
    }
    assert_eq!(harness_protocol::direct::banned_claim_word(bullet), None);
}
