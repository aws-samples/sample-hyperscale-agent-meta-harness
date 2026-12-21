//! Issue 1340: the client's words on a secret repair name both ways the harness can deliver after it, because the client shows them before
//! the harness knows which way it delivers: the run's commits in order, each flagged string replaced, scanned again, or, when the harness
//! cannot keep them, the final tree as one new commit, scanned again. The help of `run.secret_repair` says the same.
#![allow(clippy::unwrap_used)]

use ham_core::settings::Key;

#[test]
fn i1340_the_help_of_run_secret_repair_names_the_kept_commits_and_the_one_commit() {
    let help = Key::RunSecretRepair.row().help;
    for words in [
        "After it the harness replaces each flagged string in the earlier commits and delivers the run's commits in order, scanned again, or, when it cannot, the final tree as one new commit, scanned again",
        "a credential still in the tree keeps the delivery refused",
        "Off, such a run ends blocked at once.",
    ] {
        assert!(help.contains(words), "{words:?} is not in: {help}");
    }
}

#[test]
fn i1340_the_repair_notice_names_both_ways_of_delivering() {
    let r = ham_core::secret_repair::SecretRepair {
        session: 2,
        findings: Vec::new(),
        left_out: 0,
        not_started: false,
    };
    let s = r.sentence();
    assert!(
        s.ends_with(
            "Its outcome is the repair session's. The harness then delivers the run's commits with each flagged string replaced, or the final tree as one new commit, scanned again."
        ),
        "{s}"
    );
}
