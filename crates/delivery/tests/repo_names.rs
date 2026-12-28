//! The repository-name rule of a stage (`delivery::repo_names`) in the target check that applies it (`checks::codecommit_name_in`);
//! `crates/control-api/tests/repo_names.rs` runs the rule itself against the shared table. A repository the harness itself names (`hamh-e2e-new-<yyyymmdd>`,
//! `hamh-e2e-ntier-<kind>-<yyyymmdd>`, made by `--new-repo`) is covered whatever the rule says.
#![allow(clippy::unwrap_used)]

use delivery::checks::{codecommit_name, codecommit_name_in};
use delivery::error::DeliveryError;
use delivery::repo_names::{EARLIER_DEFAULT_PREFIX, RepoNames};
use harness_protocol::target::RepoTarget;

fn target(t: &str) -> RepoTarget {
    t.parse().unwrap()
}

fn refused<T: std::fmt::Debug>(r: Result<T, DeliveryError>) -> String {
    match r {
        Err(DeliveryError::Refused(m)) => m,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn the_default_rule_gives_the_answers_of_the_fixed_prefix_check() {
    let d = RepoNames::default();
    for name in ["hamh-e2e-python-calc-20260925", "hamh-e2e-new-20260925"] {
        let t = target(&format!("cc:{name}"));
        assert_eq!(codecommit_name_in(&t, &d).unwrap(), name);
        assert_eq!(codecommit_name(&t).unwrap(), name);
    }
    for name in ["python-calc", "xhamh-e2e-y", "ham-e2e", "HAM-E2E-x"] {
        let t = target(&format!("cc:{name}"));
        let want = format!(
            "refused: cc:{name} is outside the hamh-e2e- prefix; the stage owner can allow it with ./setup.sh --update --repo-name '{name},hamh-e2e-*'"
        );
        assert_eq!(refused(codecommit_name_in(&t, &d)), want);
        assert_eq!(refused(codecommit_name(&t)), want);
    }
}

#[test]
fn a_configured_rule_covers_its_names_and_refuses_the_rest_with_the_rule_in_the_text() {
    let rule = RepoNames::parse("my-app,team-*").unwrap();
    assert_eq!(
        codecommit_name_in(&target("cc:my-app"), &rule).unwrap(),
        "my-app"
    );
    assert_eq!(
        codecommit_name_in(&target("cc:team-b"), &rule).unwrap(),
        "team-b"
    );
    assert_eq!(
        refused(codecommit_name_in(
            &target("cc:hamh-e2e-python-calc"),
            &rule
        )),
        "refused: cc:hamh-e2e-python-calc is outside the repository names this stage allows (my-app, team-*); the stage owner can allow it with ./setup.sh --update --repo-name 'hamh-e2e-python-calc,my-app,team-*'"
    );
    assert_eq!(
        refused(codecommit_name_in(&target("cc:my-app-2"), &rule)),
        "refused: cc:my-app-2 is outside the repository names this stage allows (my-app, team-*); the stage owner can allow it with ./setup.sh --update --repo-name 'my-app-2,my-app,team-*'"
    );
}

#[test]
fn a_rule_never_widens_the_other_schemes() {
    let any = RepoNames::parse("*").unwrap();
    let gh = refused(codecommit_name_in(&target("gh:ex-sample1/app"), &any));
    assert!(gh.contains("tenant GitHub App"), "{gh}");
    let gl = refused(codecommit_name_in(&target("gl:group/app"), &any));
    assert!(gl.contains("GitLab target"), "{gl}");
}

#[test]
fn the_names_the_harness_gives_its_own_repositories_are_covered_whatever_the_rule_says() {
    let rule = RepoNames::parse("my-app").unwrap();
    for name in [
        "hamh-e2e-new-20260925",
        "hamh-e2e-ntier-web-20261001",
        "hamh-e2e-ntier-events-20261001",
    ] {
        assert_eq!(
            codecommit_name_in(&target(&format!("cc:{name}")), &rule).unwrap(),
            name
        );
    }
    // Only the exact forms: a look-alike is outside the rule.
    for name in [
        "hamh-e2e-new-20260925-x",
        "hamh-e2e-new-20261301",
        "hamh-e2e-ntier-web",
        "hamh-e2e-python-calc",
    ] {
        let reason = refused(codecommit_name_in(&target(&format!("cc:{name}")), &rule));
        assert!(
            reason.contains("outside the repository names this stage allows (my-app)"),
            "{name}: {reason}"
        );
    }
}

#[test]
fn the_earlier_default_prefix_is_the_one_the_earlier_release_used() {
    // COMPAT-CAH-DATA: repositories made under the earlier names keep that prefix for good.
    assert_eq!(EARLIER_DEFAULT_PREFIX, "cah-e2e-"); // COMPAT-CAH-DATA
    assert_ne!(EARLIER_DEFAULT_PREFIX, "hamh-e2e-");
}

#[test]
fn the_default_entry_serves_an_earlier_repository_and_a_rule_without_it_does_not() {
    let name = format!("{EARLIER_DEFAULT_PREFIX}python-calc-20260925");
    let t = target(&format!("cc:{name}"));
    assert_eq!(codecommit_name(&t).unwrap(), name);
    assert_eq!(codecommit_name_in(&t, &RepoNames::default()).unwrap(), name);
    // A rule that lists the default entry among others serves it too.
    let with_default = RepoNames::parse("my-app,hamh-e2e-*").unwrap();
    assert_eq!(codecommit_name_in(&t, &with_default).unwrap(), name);
    // A rule without the default entry covers what it lists.
    let rule = RepoNames::parse("my-app").unwrap();
    assert_eq!(
        refused(codecommit_name_in(&t, &rule)),
        format!(
            "refused: cc:{name} is outside the repository names this stage allows (my-app); the stage owner can allow it with ./setup.sh --update --repo-name '{name},my-app'"
        )
    );
    // The names of the other schemes stay refused whatever the repository name is.
    let gh = refused(codecommit_name(&target("gh:ex-sample1/app")));
    assert!(gh.contains("tenant GitHub App"), "{gh}");
}

#[test]
fn the_default_rule_keeps_its_text_for_an_earlier_prefix_look_alike() {
    // Only the exact earlier prefix at the start is an allowance; a name that merely contains it is outside the rule, with the text of the fixed prefix.
    for name in [
        format!("x{EARLIER_DEFAULT_PREFIX}y"),
        EARLIER_DEFAULT_PREFIX.trim_end_matches('-').to_string(),
    ] {
        let t = target(&format!("cc:{name}"));
        assert_eq!(
            refused(codecommit_name(&t)),
            format!(
                "refused: cc:{name} is outside the hamh-e2e- prefix; the stage owner can allow it with ./setup.sh --update --repo-name '{name},hamh-e2e-*'"
            )
        );
    }
}
