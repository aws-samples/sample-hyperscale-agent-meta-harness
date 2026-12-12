//! Issue 1299: `ham runs --q <text>` passes the text to the run list's `q` filter. The parser takes it, writes it back to its words, refuses
//! a value the service would refuse (by the service's own rule, `RunFilter::from_params`) and refuses it beside `--ref`; the help of `runs`
//! lists it.

use ham_core::command::parse;

#[test]
fn i1299_runs_takes_q_and_writes_it_back_to_its_words() {
    let inv = parse(&["runs", "--q", "dogfood-key-7f3a"]).unwrap();
    assert_eq!(inv.to_argv(), ["runs", "--q", "dogfood-key-7f3a"]);
    let all = parse(&["runs", "--probes", "--q", "two words", "--json"]).unwrap();
    assert_eq!(parse(&all.to_argv()).unwrap(), all);
    assert!(all.json);
}

#[test]
fn i1299_q_is_refused_empty_beside_ref_and_where_the_service_refuses_it() {
    for bad in [
        &["runs", "--q", ""][..],
        &["runs", "--q", "   "],
        &["runs", "--q", "a\u{7}b"],
        &["runs", "--q", "a b c d e f g h i"],
        &["runs", "--q", "PROJ-1", "--ref", "PROJ-1"],
        &["runs", "--q", "PROJ-1", "--no-runway"],
    ] {
        let e = parse(bad).unwrap_err();
        assert!(
            e.to_string().contains("--q") && !e.to_string().contains("unknown option"),
            "{bad:?}: the refusal names the option and says what is wrong with it: {}",
            e
        );
    }
    let long = "x".repeat(ham_core::run_index::MAX_QUERY_CHARS + 1);
    assert!(parse(&["runs", "--q", long.as_str()]).is_err());
}

#[test]
fn i1299_the_help_of_runs_lists_q() {
    let text = ham_core::help::command_text("runs").unwrap();
    assert!(text.contains("ham runs --q <text> [--probes]"), "{text}");
    assert!(text.contains("--q <text>"), "{text}");
}

/// A follow-up of issue 1299: `--q` takes the next word as its value wherever it stands, as `--ref` does (`VALUE_OPTIONS`), so
/// `ham runs --q --json` searches for "--json" and prints no JSON; a `--json` after the value is still the flag.
#[test]
fn i1299_the_word_after_q_is_its_value_so_a_json_there_is_no_flag() {
    use ham_core::command::{Command, value_positions};
    assert_eq!(
        value_positions(&["runs", "--q", "--json", "--json"]),
        [false, false, true, false]
    );
    let inv = parse(&["runs", "--q", "--json"]).unwrap();
    assert!(!inv.json, "the --json after --q is the text to search for");
    assert_eq!(
        inv.command,
        Command::RunsMatching {
            q: "--json".to_string(),
            probes: false
        }
    );
    let both = parse(&["runs", "--q", "--json", "--json"]).unwrap();
    assert!(both.json);
    assert_eq!(
        both.command,
        Command::RunsMatching {
            q: "--json".to_string(),
            probes: false
        }
    );
}

/// What the user guide says of `--q`: the service's filter matches each word as a part of the text, ignoring case, so `--q PROJ-12` also
/// finds a prompt that holds `PROJ-123`, and every word must be found.
#[test]
fn i1299_q_matches_words_as_parts_ignoring_case_and_needs_every_word() {
    use ham_core::run_index::{RunFilter, RunRow};
    let row: RunRow = serde_json::from_value(serde_json::json!({"runId": "01K6A0000000000000000000Q1", "status": "complete",
        "phase": "green", "target": {"mode": "s3-only"}, "createdAt": "2026-12-10T10:00:09Z",
        "ownerPrincipalArn": "arn:aws:sts::1:assumed-role/A/b", "title": "PROJ-123: fix the login redirect"}))
    .unwrap();
    let q = |text: &str| RunFilter {
        q: Some(text.to_string()),
        ..RunFilter::default()
    };
    assert!(q("PROJ-12").matches(&row));
    assert!(q("proj-123 LOGIN").matches(&row));
    assert!(!q("proj-123 logout").matches(&row));
}

/// Review of issue 1299: the help row and the user guide say the search also matches the run's outcome label (`RunFilter::matches`).
#[test]
fn i1299_q_matches_the_outcome_label() {
    use ham_core::run_index::{RunFilter, RunRow};
    let row: RunRow = serde_json::from_value(serde_json::json!({"runId": "01K6A0000000000000000000Q1", "status": "complete",
        "phase": "green", "target": {"mode": "s3-only"}, "createdAt": "2026-12-10T10:00:09Z",
        "ownerPrincipalArn": "arn:aws:sts::1:assumed-role/A/b", "title": "fix the redirect", "outcome": "Cline reported done"}))
    .unwrap();
    let q = |text: &str| RunFilter {
        q: Some(text.to_string()),
        ..RunFilter::default()
    };
    assert!(q("reported done").matches(&row));
    assert!(!q("did not start").matches(&row));
}
