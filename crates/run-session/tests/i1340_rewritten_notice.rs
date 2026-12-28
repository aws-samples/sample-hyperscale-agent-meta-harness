//! Issue 1340: the run card of a delivery after a secret repair. When the bundle validator kept the run's commits (`export.kind` is
//! `rewritten`) the card says how many commits were kept, how many strings were replaced in how many commits, the base, the new tip and
//! the head whose tree it is.
#![allow(clippy::unwrap_used, non_snake_case)]

use run_session::finalize::delivery_notice;
use serde_json::json;

/// Stand-in commit ids and a digest, built at run time.
fn ids() -> (String, String, String, String) {
    (
        "1".repeat(40),
        "2".repeat(40),
        "3".repeat(40),
        "4".repeat(64),
    )
}

fn commits(n: usize) -> Vec<serde_json::Value> {
    (0..n)
        .map(|i| json!({"from": format!("{i:040}"), "to": format!("{:040}", i + 100)}))
        .collect()
}

#[test]
fn i1340_the_run_card_says_the_runs_commits_were_kept_with_the_strings_replaced() {
    let (BASE, HEAD, TIP, DIGEST) = ids();
    let validated = json!({"export": {
        "kind": "rewritten", "baseSha": BASE, "judgedBaseSha": BASE, "sourceHeadSha": HEAD, "headSha": TIP,
        "bundleSha256": DIGEST, "commits": commits(14), "replaced": 1, "changedCommits": 3,
    }});
    assert_eq!(
        delivery_notice(&validated).unwrap(),
        format!(
            "The harness kept the run's 14 commits: it replaced 1 string the secret scan flagged in 3 earlier commits with REDACTED and delivered them in order on {BASE} as {TIP}, scanned again; their tree is the tree of {HEAD}."
        )
    );
    // Plural counts, and a run without a base.
    let validated = json!({"export": {
        "kind": "rewritten", "sourceHeadSha": HEAD, "headSha": TIP, "bundleSha256": DIGEST,
        "commits": commits(2), "replaced": 2, "changedCommits": 1,
    }});
    assert_eq!(
        delivery_notice(&validated).unwrap(),
        format!(
            "The harness kept the run's 2 commits: it replaced 2 strings the secret scan flagged in 1 earlier commit with REDACTED and delivered them in order from the empty tree as {TIP}, scanned again; their tree is the tree of {HEAD}."
        )
    );
}

#[test]
fn i1340_the_flattened_sentence_names_why_the_commits_were_not_kept() {
    let (BASE, HEAD, TIP, DIGEST) = ids();
    let validated = json!({"export": {
        "kind": "flattened", "baseSha": BASE, "sourceHeadSha": HEAD, "headSha": TIP, "bundleSha256": DIGEST,
        "historyNotKept": "merges",
    }});
    let before = format!(
        "The harness flattened the run's history: it delivered the final tree of {HEAD} as one commit {TIP} whose only parent is the verified base {BASE} (bundle SHA-256 {DIGEST}), scanned again; the earlier commits stay in the run's snapshot."
    );
    assert_eq!(
        delivery_notice(&validated).unwrap(),
        format!(
            "{before} The harness did not keep the run's commits because the run's commits hold a merge commit."
        )
    );
    // Each reason word gets the sentence that EVIDENCE.md of the zip gives too, whole.
    for (word, why) in [
        (
            "setting",
            "the stage's setting HAMH_SECRET_REPAIR_HISTORY is flatten",
        ),
        (
            "no-record",
            "it had no record of where the scan found the flagged strings in this run's commits",
        ),
        ("merges", "the run's commits hold a merge commit"),
        (
            "spans",
            "it could not find the exact bytes of every flagged string",
        ),
        (
            "time",
            "too little time was left to rewrite the commits and scan them again",
        ),
        (
            "message",
            "a commit message or author line holds a flagged string or a trailer line that the harness writes",
        ),
        (
            "tree-differs",
            "replacing the flagged strings would change the final tree the run tested, or a flagged string is in a path",
        ),
        (
            "scan",
            "the rewritten commits did not pass the delivery checks again",
        ),
    ] {
        let sentence = format!("The harness did not keep the run's commits because {why}.");
        assert_eq!(ham_core::delivery_words::reason_sentence(word), sentence);
        let validated = json!({"export": {
            "kind": "flattened", "baseSha": BASE, "sourceHeadSha": HEAD, "headSha": TIP, "bundleSha256": DIGEST,
            "historyNotKept": word,
        }});
        assert_eq!(
            delivery_notice(&validated).unwrap(),
            format!("{before} {sentence}")
        );
    }
    // A record without the new members reads as before.
    let validated = json!({"export": {
        "kind": "flattened", "baseSha": BASE, "sourceHeadSha": HEAD, "headSha": TIP, "bundleSha256": DIGEST,
    }});
    assert_eq!(delivery_notice(&validated).unwrap(), before);
    assert!(delivery_notice(&json!({})).is_none());
}

/// Review of issue 1340: the three reason words of a keep attempt that could not finish (an error, a rewritten bundle over the limit, an
/// earlier attempt that did not end) get a sentence of their own, the same on the run card and in the zip's EVIDENCE.md.
#[test]
fn d1340qfix_the_reasons_error_bundle_size_and_interrupted_get_their_own_sentences() {
    let (BASE, HEAD, TIP, DIGEST) = ids();
    for (word, why) in [
        ("error", "an error stopped the rewrite of the commits"),
        (
            "bundle-size",
            "the rewritten commits made a bundle over the size limit",
        ),
        (
            "interrupted",
            "an earlier attempt to rewrite the commits did not finish",
        ),
    ] {
        let sentence = format!("The harness did not keep the run's commits because {why}.");
        assert_eq!(ham_core::delivery_words::reason_sentence(word), sentence);
        let validated = json!({"export": {
            "kind": "flattened", "baseSha": BASE, "sourceHeadSha": HEAD, "headSha": TIP, "bundleSha256": DIGEST,
            "historyNotKept": word,
        }});
        let notice = delivery_notice(&validated).unwrap();
        assert!(
            notice.ends_with(&format!(" {sentence}")),
            "{word}: {notice}"
        );
    }
}
