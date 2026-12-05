//! Issue 1109: a run whose session's storage was nearly full said "A new run with --compute instances ... keeps the workspace folder on
//! the machine's own disk", and the person ran `ham resume <runId> --compute instances`, which failed as an unknown option. A resume sends
//! the stopped run's own request again, so it keeps that run's compute, model and settings. The refusal, the help of `ham resume` and the
//! storage words now say so and name `ham continue <runId> --compute instances`, the follow-up that takes another compute.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::help::command_text;
use ham_core::lost_session::STORAGE_FULL_COMPUTE;

const RUN: &str = "01K6A0000000000000000000S7";
const KEEPS: &str = "ham resume keeps the compute, model and settings of the run it resumes";

fn usage(args: &[&str]) -> String {
    parse(args).expect_err("must fail").to_string()
}

#[test]
fn i1109_resume_with_compute_says_it_keeps_the_compute_and_names_continue() {
    for (args, continue_line) in [
        (
            vec!["resume", RUN, "--compute", "instances"],
            format!("ham continue {RUN} --compute instances"),
        ),
        (
            vec!["resume", "--compute", "microvm", RUN],
            format!("ham continue {RUN} --compute microvm"),
        ),
        (
            vec!["resume", "--all", "--compute", "instances"],
            "ham continue <runId> --compute instances".to_string(),
        ),
    ] {
        let m = usage(&args);
        assert!(m.starts_with("usage: "), "{args:?}: {m}");
        assert!(m.contains(KEEPS), "{args:?}: {m}");
        assert!(m.contains(&continue_line), "{args:?}: {m}");
        assert!(!m.contains("unknown option"), "{args:?}: {m}");
    }
}

#[test]
fn i1109_the_help_of_resume_says_it_keeps_the_compute() {
    let help = command_text("resume")
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        help.contains("keeps the compute, model and settings of the run it resumes"),
        "{help}"
    );
    assert!(
        help.contains("ham continue <runId> --compute instances"),
        "{help}"
    );
}

#[test]
fn i1109_the_storage_words_name_the_command_that_changes_the_compute() {
    assert!(
        STORAGE_FULL_COMPUTE.contains("ham continue <runId> --compute instances"),
        "{STORAGE_FULL_COMPUTE}"
    );
    assert!(
        STORAGE_FULL_COMPUTE.contains("ham resume keeps this run's compute"),
        "{STORAGE_FULL_COMPUTE}"
    );
}

#[test]
fn i1109_resume_keeps_its_own_forms_and_refuses_other_options_as_before() {
    for args in [vec!["resume", RUN], vec!["resume", "--all", "--dry-run"]] {
        assert!(
            matches!(parse(&args).unwrap().command, Command::Resume { .. }),
            "{args:?}"
        );
    }
    assert!(usage(&["resume", RUN, "--model", "opus"]).contains("unknown option"));
}
