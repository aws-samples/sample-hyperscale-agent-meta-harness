//! Issue 1456: the `run.completed` sentence of a summary's `leftOut` whose rules hold `commit-ignore` (files that matched `.hamignore` at the
//! run's base) says that they matched `.hamignore`; a record without that id keeps the words of issue 1148 byte for byte. Every sentence is
//! a valid observation of at most 300 characters.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use harness_protocol::direct::{
    DirectLeftOut, DirectObservation, DirectObservationKind, DirectOutcome, MAX_OBSERVATION_CHARS,
};
use run_session::error::RunSessionError;
use run_session::ops::{Op, handle};
use run_session::plan_delivery::left_out_observation;
use serde_json::{Value, json};
use support::fakes::*;

const SCRATCH: &str = "suite-scratch-0001/run.log";

fn record(files: u32, rules: &[&str], copied: bool) -> DirectLeftOut {
    DirectLeftOut {
        files,
        first: SCRATCH.to_string(),
        rules: rules.iter().map(|r| (*r).to_string()).collect(),
        copied,
    }
}

fn plain(o: &DirectObservation) {
    assert_eq!(o.kind, DirectObservationKind::UntrackedFilesLeftOut);
    assert!(o.is_valid(), "{o:?}");
    assert!(
        o.text.chars().count() <= MAX_OBSERVATION_CHARS,
        "{}",
        o.text
    );
    assert_eq!(
        (
            &o.command,
            &o.exit,
            &o.failed,
            &o.message_id,
            &o.message_state,
            &o.message_reason
        ),
        (&None, &None, &None, &None, &None, &None)
    );
}

#[test]
fn i1456_one_file_that_matched_hamignore() {
    let o = left_out_observation(RUN, &record(1, &["commit-ignore"], true));
    plain(&o);
    assert_eq!(
        o.text,
        format!(
            "The harness did not commit 1 file that the engine never added to git, because it matched .hamignore: {SCRATCH}. The copy of the run's end holds it: `ham pull {RUN} --snapshot`."
        )
    );
}

#[test]
fn i1456_many_files_that_matched_hamignore() {
    let o = left_out_observation(RUN, &record(808, &["commit-ignore"], false));
    plain(&o);
    assert_eq!(
        o.text,
        format!(
            "The harness did not commit 808 files that the engine never added to git, because they matched .hamignore: {SCRATCH} and 807 more. The copy of the run's end was not saved; `ham pull {RUN} --snapshot` downloads the newest copy there is."
        )
    );
}

#[test]
fn i1456_files_that_matched_hamignore_and_files_the_scan_flags() {
    let o = left_out_observation(RUN, &record(2, &["commit-ignore", "generic-api-key"], true));
    plain(&o);
    assert_eq!(
        o.text,
        format!(
            "The harness did not commit 2 files that the engine never added to git, because they matched .hamignore or the secret scan flags them as possible secrets (generic-api-key): {SCRATCH} and 1 more. The copy of the run's end holds them: `ham pull {RUN} --snapshot`."
        )
    );
}

#[test]
fn i1456_scanner_rules_alone_keep_the_words_of_issue_1148() {
    for (files, copied) in [(1, true), (26, true), (26, false)] {
        let left = DirectLeftOut {
            files,
            first: "records/sessions/session-0001.json".to_string(),
            rules: vec![
                "generic-api-key".to_string(),
                "aws-access-token".to_string(),
            ],
            copied,
        };
        assert_eq!(
            left_out_observation(RUN, &left),
            DirectObservation::untracked_files_left_out(RUN, &left)
        );
    }
}

/// The worst cases: u32::MAX files, a 300-character first name, many long rules, copied and not.
#[test]
fn i1456_every_sentence_fits_its_300_characters() {
    let long_first: String = "s".repeat(MAX_OBSERVATION_CHARS);
    // Eight rules of 32 characters and `commit-ignore`: 285 characters joined, so the record is valid and the rules do not fit the text.
    let long_rules: Vec<String> = (0..8)
        .map(|i| format!("zz-a-long-rule-of-the-scanner-{i:02}"))
        .collect();
    let mut with_ignore = long_rules.clone();
    with_ignore.push("commit-ignore".to_string());
    with_ignore.sort();
    for files in [1, 2, u32::MAX] {
        for first in [SCRATCH.to_string(), long_first.clone()] {
            for rules in [
                vec!["commit-ignore".to_string()],
                vec!["commit-ignore".to_string(), "generic-api-key".to_string()],
                with_ignore.clone(),
                long_rules.clone(),
            ] {
                for copied in [true, false] {
                    let left = DirectLeftOut {
                        files,
                        first: first.clone(),
                        rules: rules.clone(),
                        copied,
                    };
                    assert!(left.is_valid(), "{left:?}");
                    let o = left_out_observation(RUN, &left);
                    plain(&o);
                    if rules.iter().any(|r| r == "commit-ignore") {
                        assert!(o.text.contains("matched .hamignore"), "{}", o.text);
                    }
                    if rules.len() > 1 && rules.iter().any(|r| r == "commit-ignore") {
                        assert!(o.text.contains("the secret scan flags"), "{}", o.text);
                        assert!(!o.text.contains("commit-ignore"), "{}", o.text);
                    }
                }
            }
        }
    }
    // Rules that do not fit are counted, and a long first name ends `...`.
    let o = left_out_observation(
        RUN,
        &DirectLeftOut {
            files: u32::MAX,
            first: long_first,
            rules: with_ignore,
            copied: false,
        },
    );
    assert!(o.text.contains("(8 rules)"), "{}", o.text);
    assert!(o.text.contains("..."), "{}", o.text);
}

async fn call(mem: &Mem, v: Value) -> Result<Value, RunSessionError> {
    let op: Op = serde_json::from_value(v).unwrap();
    handle(&mem.deps(), &op).await
}

/// `run.completed` of a run whose summary's `leftOut` holds only `commit-ignore`: the first observation is the `.hamignore` sentence.
#[tokio::test]
async fn i1456_run_completed_says_the_files_matched_hamignore() {
    let mem = Mem::default();
    mem.seed(repo_target(), "p", MODEL);
    mem.put_bundle();
    let mut s = summary(DirectOutcome::StoppedTimeout, Some("m"), true);
    let left = record(13_702, &["commit-ignore"], true);
    s.left_out = Some(left.clone());
    mem.put_summary(&s);
    call(
        &mem,
        json!({"op": "start-session", "runId": RUN, "taskToken": "t", "staged": staged()}),
    )
    .await
    .unwrap();
    let p = call(
        &mem,
        json!({"op": "plan-delivery", "runId": RUN, "staged": staged(),
            "session": {"turn": turn_output(true), "failure": {}}}),
    )
    .await
    .unwrap();
    mem.clear_events();
    call(
        &mem,
        json!({"op": "finalize", "runId": RUN, "plan": p, "validated": {"pass": true},
            "packaged": {"artifactId": "zip-0123456789abcdef0123", "sha256": "ab".repeat(32), "sizeBytes": 4096},
            "prLink": {}, "prFailure": {}}),
    )
    .await
    .unwrap();
    let completed = mem
        .events()
        .into_iter()
        .find(|(t, _)| t == "run.completed")
        .unwrap()
        .1;
    let want = left_out_observation(RUN, &left).text;
    assert!(want.contains("matched .hamignore"), "{want}");
    assert_eq!(p["observations"][0]["text"], want.as_str());
    assert_eq!(
        completed["observations"][0]["kind"],
        "untracked_files_left_out"
    );
    assert_eq!(completed["observations"][0]["text"], want.as_str());
}
