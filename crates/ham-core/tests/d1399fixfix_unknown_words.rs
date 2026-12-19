//! Issue 1399, the second review of the continue carry: a source whose summary names a compute mode or a `--read` repository this client
//! cannot read (a later stage's word, such as compute mode `gpu` or a repository `xx:name`) carries what it can read, leaves the rest out
//! and says in one sentence what it left out. The line's own `--read` and `--compute` replace the source's, so nothing of them is left out.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse};
use ham_core::continue_inputs::carry;
use harness_protocol::start_inputs::StartInputs;
use serde_json::json;

const RUN: &str = "01M9ZA0000000000000000Q502";

fn line(extra: &[&str]) -> DirectArgs {
    let mut argv = vec!["continue", RUN, "Fix the failing cases"];
    argv.extend_from_slice(extra);
    match parse(&argv).unwrap().command {
        Command::Continue(d, _) => d,
        other => panic!("not a follow-up: {other:?}"),
    }
}

fn later() -> StartInputs {
    serde_json::from_value(json!({
        "readRepos": [{"repo": "xx:name", "ref": "eval"}, {"repo": "cc:hamh-e2e-data"}],
        "compute": {"mode": "gpu", "containerSignals": ["default"]}
    }))
    .unwrap_or_else(|e| panic!("the start inputs of a later stage: {e}"))
}

#[test]
fn d1399fixfix_carry_skips_a_mode_and_a_repository_it_cannot_read_and_says_so() {
    let mut args = line(&[]);
    let said = carry(&mut args, RUN, Some(&later()));
    assert_eq!(
        args.read
            .iter()
            .map(|r| r.repo.to_string())
            .collect::<Vec<_>>(),
        ["cc:hamh-e2e-data"],
        "the repository it can read is carried"
    );
    assert_eq!(args.compute, None, "no mode it cannot read is carried");
    assert_eq!(
        args.container_signals, None,
        "the compute entry it cannot read is left out whole"
    );
    assert_eq!(
        said,
        [
            format!(
                "the new run keeps what run {RUN} was started with: --read cc:hamh-e2e-data (add --no-carry to keep none of it)"
            ),
            format!(
                "run {RUN} was started with --read xx:name@eval and --compute gpu, which this version of ham cannot read, so the new run starts without them; give them on this line if it needs them"
            ),
        ]
    );
}

#[test]
fn d1399fixfix_the_line_s_own_read_and_compute_leave_nothing_out() {
    let mut args = line(&[
        "--read",
        "cc:hamh-e2e-other",
        "--compute",
        "microvm",
        "--container-signals",
        "none",
    ]);
    let said = carry(&mut args, RUN, Some(&later()));
    assert_eq!(said, Vec::<String>::new());
    assert_eq!(
        args.read
            .iter()
            .map(|r| r.repo.to_string())
            .collect::<Vec<_>>(),
        ["cc:hamh-e2e-other"]
    );
}

#[test]
fn d1399fixfix_carry_names_a_mode_it_cannot_read_alone() {
    let source: StartInputs = serde_json::from_value(json!({"compute": {"mode": "gpu"}}))
        .unwrap_or_else(|e| panic!("the start inputs of a later stage: {e}"));
    let mut args = line(&[]);
    let said = carry(&mut args, RUN, Some(&source));
    assert_eq!(args.compute, None);
    assert_eq!(
        said,
        [format!(
            "run {RUN} was started with --compute gpu, which this version of ham cannot read, so the new run starts without it; give it on this line if it needs it"
        )]
    );
}
#[test]
fn d1399fixfix_a_line_s_own_compute_names_only_the_signals_it_cannot_read() {
    // The line's --compute replaces the source's mode, so the mode is not left out; the signals of the entry it cannot read are.
    let mut args = line(&["--compute", "microvm"]);
    let said = carry(&mut args, RUN, Some(&later()));
    assert_eq!(
        args.compute,
        Some(harness_protocol::direct::ComputeMode::Microvm)
    );
    assert_eq!(args.container_signals, None);
    assert_eq!(
        said,
        [
            format!(
                "the new run keeps what run {RUN} was started with: --read cc:hamh-e2e-data (add --no-carry to keep none of it)"
            ),
            format!(
                "run {RUN} was started with --read xx:name@eval and --container-signals default, which this version of ham cannot read, so the new run starts without them; give them on this line if it needs them"
            ),
        ]
    );
    // With no signals in that entry, a line that gives --compute leaves nothing of it out.
    let source: StartInputs = serde_json::from_value(json!({"compute": {"mode": "gpu"}}))
        .unwrap_or_else(|e| panic!("the start inputs of a later stage: {e}"));
    let said = carry(&mut line(&["--compute", "microvm"]), RUN, Some(&source));
    assert_eq!(said, Vec::<String>::new());
}
