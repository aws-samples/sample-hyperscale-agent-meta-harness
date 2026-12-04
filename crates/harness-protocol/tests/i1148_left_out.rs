//! Issue 1148 (protocol 1.72.0): the record of the files the end commit left out (`DirectLeftOut`) and the sentence run-session shows for it.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{
    DirectLeftOut, DirectObservation, DirectObservationKind, MAX_OBSERVATION_CHARS,
    banned_claim_word,
};

/// A made-up run id of the form of the service's ids.
const RUN: &str = "01K6A0000000000000000000S7";

fn left(files: u32, first: &str, rules: &[&str], copied: bool) -> DirectLeftOut {
    DirectLeftOut {
        files,
        first: first.to_string(),
        rules: rules.iter().map(|r| (*r).to_string()).collect(),
        copied,
    }
}

#[test]
fn i1148_the_sentence_names_the_count_the_rule_the_first_name_and_the_copy() {
    let o = DirectObservation::untracked_files_left_out(
        RUN,
        &left(
            26,
            "records/sessions/session-0001.json",
            &["generic-api-key"],
            true,
        ),
    );
    assert_eq!(o.kind, DirectObservationKind::UntrackedFilesLeftOut);
    assert_eq!(
        o.text,
        format!(
            "The harness did not commit 26 files that the engine never added to git, because the secret scan flags them as possible secrets (generic-api-key): records/sessions/session-0001.json and 25 more. The copy of the run's end holds them: `ham pull {RUN} --snapshot`."
        )
    );
    assert!(o.is_valid());
    assert_eq!(banned_claim_word(&o.text), None);
    assert_eq!(
        serde_json::to_value(&o).unwrap()["kind"],
        "untracked_files_left_out"
    );
}

#[test]
fn i1148_one_file_reads_in_the_singular() {
    let o = DirectObservation::untracked_files_left_out(
        RUN,
        &left(1, "a.json", &["generic-api-key", "aws-access-token"], true),
    );
    assert_eq!(
        o.text,
        format!(
            "The harness did not commit 1 file that the engine never added to git, because the secret scan flags it as a possible secret (generic-api-key, aws-access-token): a.json. The copy of the run's end holds it: `ham pull {RUN} --snapshot`."
        )
    );
}

#[test]
fn i1148_a_copy_that_was_not_saved_is_said() {
    let o = DirectObservation::untracked_files_left_out(
        RUN,
        &left(2, "a.json", &["generic-api-key"], false),
    );
    assert!(
        o.text.ends_with(&format!(
            " The copy of the run's end was not saved; `ham pull {RUN} --snapshot` downloads the newest copy there is."
        )),
        "{}",
        o.text
    );
}

#[test]
fn i1148_a_long_first_name_is_cut_and_the_sentence_fits() {
    let long = "d/".repeat(200);
    let o = DirectObservation::untracked_files_left_out(
        RUN,
        &left(3, &long, &["generic-api-key"], true),
    );
    assert!(
        o.text.chars().count() <= MAX_OBSERVATION_CHARS,
        "{}",
        o.text.len()
    );
    assert!(
        o.text.contains("...") && o.text.ends_with("--snapshot`."),
        "{}",
        o.text
    );
    assert!(o.is_valid());
}

#[test]
fn i1148_rules_that_do_not_fit_are_counted() {
    let many: Vec<String> = (0..40).map(|i| format!("rule-number-{i}")).collect();
    let refs: Vec<&str> = many.iter().map(String::as_str).collect();
    let o = DirectObservation::untracked_files_left_out(RUN, &left(5, "a.json", &refs, true));
    assert!(o.text.contains("(40 rules)"), "{}", o.text);
    assert!(o.text.chars().count() <= MAX_OBSERVATION_CHARS);
}

#[test]
fn i1148_the_record_keeps_its_rules() {
    assert!(left(1, "a.json", &["generic-api-key"], true).is_valid());
    assert!(!left(0, "a.json", &["generic-api-key"], true).is_valid());
    assert!(!left(1, "", &["generic-api-key"], true).is_valid());
    assert!(!left(1, "a.json", &["generic api key"], true).is_valid());
    assert!(!left(1, &"a".repeat(MAX_OBSERVATION_CHARS + 1), &[], true).is_valid());
    let v = serde_json::to_value(left(2, "a.json", &["generic-api-key"], true)).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"files": 2, "first": "a.json", "rules": ["generic-api-key"], "copied": true})
    );
}
