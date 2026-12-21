//! Issue 470 review: the opening of the repair slice's first prompt (`secret_repair_prompt`). A flagged place is never quoted: not in a
//! message, a commit message or a file. A value is never split, encoded or assembled at run time to pass the scan, and a place the engine
//! is unsure of is treated as real and removed. The prompt names the count of findings past the 50 it lists, and the task that follows it
//! is context only.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    DirectSlice, MAX_SECRET_FINDINGS, SecretFinding, secret_repair_prompt,
};

fn finding(n: u64) -> SecretFinding {
    SecretFinding {
        rule_id: "generic-api-key".into(),
        path: format!("docs/f{n}.md"),
        line: n,
        commit: "2".repeat(40),
    }
}

#[test]
fn b458_repair_prompt_forbids_quoting_hiding_and_keeping_a_flagged_value() {
    let p = secret_repair_prompt(&[finding(3)], 0);
    for sentence in [
        "Never write what a flagged place holds in a message, a commit message or a file.",
        "Never split, encode or assemble a value at run time so that the scan no longer finds it.",
        "When you are unsure whether a place holds a real credential, treat it as real and remove it.",
    ] {
        assert!(p.contains(sentence), "missing {sentence:?} in:\n{p}");
    }
    assert!(
        !p.contains("reword or restructure"),
        "the prompt invites no hiding of a value: {p}"
    );
    assert!(
        p.contains("- rule generic-api-key at docs/f3.md line 3"),
        "{p}"
    );
}

#[test]
fn b458_repair_prompt_names_the_findings_left_out_past_fifty() {
    let all: Vec<SecretFinding> = (1..=MAX_SECRET_FINDINGS as u64).map(finding).collect();
    let p = secret_repair_prompt(&all, 7);
    assert_eq!(
        p.matches("- rule generic-api-key").count(),
        MAX_SECRET_FINDINGS
    );
    assert!(
        p.contains(
            "The scan flagged 7 more places that this list leaves out; find them by the same rules."
        ),
        "{p}"
    );
    let none = secret_repair_prompt(&all, 0);
    assert!(!none.contains("more places"), "{none}");
}

/// The count of the findings past the list travels in the slice (protocol 1.81.0, `DirectSlice.secretFindingsLeftOut`), left off the wire
/// when it is zero.
#[test]
fn b458_repair_prompt_count_travels_in_the_slice() {
    let s: DirectSlice = serde_json::from_value(serde_json::json!({
        "last": true,
        "secretFindings": [{"ruleId": "generic-api-key", "path": "a", "line": 1, "commit": "2".repeat(40)}],
        "secretFindingsLeftOut": 12,
    }))
    .expect("the slice carries the count of the findings left out");
    let wire = serde_json::to_value(&s).unwrap();
    assert_eq!(wire["secretFindingsLeftOut"], 12, "{wire}");
    let zero: DirectSlice = serde_json::from_value(serde_json::json!({
        "last": true,
        "secretFindings": [{"ruleId": "generic-api-key", "path": "a", "line": 1, "commit": "2".repeat(40)}],
    }))
    .unwrap();
    let wire = serde_json::to_value(&zero).unwrap();
    assert!(wire.get("secretFindingsLeftOut").is_none(), "{wire}");
}

/// Review finding 7: the run's task and the facts of the restart follow the repair opening; the opening says they are context only, so
/// the repair session does not take the task up again.
#[test]
fn b458_repair_prompt_marks_the_task_after_it_as_context_only() {
    let p = secret_repair_prompt(&[finding(3)], 0);
    assert!(
        p.trim_end().ends_with(
            "The run's task and the facts of the restart follow as context only: do not take up the task again, and change only the places listed above."
        ),
        "{p}"
    );
}

/// Issue 470, second review, N3: a false positive in code (a parameter named `tokens`, a model id in a test) cannot be removed without
/// breaking the code. The prompt allows renaming an identifier and moving a non-secret literal into a named constant, and keeps the ban on
/// splitting, encoding and assembling a value at run time and the rule that an unsure place is treated as real.
#[test]
fn b458_repair_prompt_allows_a_rename_and_a_named_constant_for_a_false_positive_in_code() {
    let p = secret_repair_prompt(&[finding(3)], 0);
    for sentence in [
        "In code, you may rename an identifier (a parameter named tokens, a field named apiKey) to a name the rule does not match, and move a non-secret literal (a model id, a digest, a fixture name) into a named constant that the code and its tests use; keep the tests passing.",
        "Never split, encode or assemble a value at run time so that the scan no longer finds it.",
        "When you are unsure whether a place holds a real credential, treat it as real and remove it.",
    ] {
        assert!(p.contains(sentence), "missing {sentence:?} in:\n{p}");
    }
    assert!(
        !p.contains("remove it or replace it with a plain description of what it is."),
        "the old sentence that left no fix for code is gone: {p}"
    );
}

/// Issue 1340: the prompt says what the delivery after the repair does: it replaces each flagged string in the earlier commits and
/// delivers the run's commits in order, scanned again, or, when it cannot, the final tree as one new commit; what a flagged place held
/// does not leave, and a credential still in the tree keeps the delivery refused.
#[test]
fn i1340_repair_prompt_says_the_runs_commits_are_kept_with_each_flagged_string_replaced() {
    let p = secret_repair_prompt(&[finding(3)], 0);
    let sentence = "When you are done, the harness replaces each flagged string in the earlier commits with REDACTED and delivers the run's commits in order, scanned again; when it cannot, it delivers the final tree as one new commit, scanned again. Either way what a flagged place held does not leave, and a credential still in the tree keeps the delivery refused.";
    assert!(p.contains(sentence), "missing {sentence:?} in:\n{p}");
    assert!(
        !p.contains("the harness delivers the final tree as one new commit and scans it again"),
        "the sentence of the flattened export alone is gone: {p}"
    );
}
