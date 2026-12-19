//! Issue 1399, the review of the continue carry. A source whose stored file names were cut to the first fifty (`omitted.attachments`) is
//! named with "and <n> more". A source whose stored compute is `auto` (the stage's own choice, sent only to carry container signals) carries
//! its signals and leaves the mode to the line and `run.compute`. A source whose `--read` repositories or container signals were not all
//! kept says so in one sentence and carries what was kept.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse};
use ham_core::continue_inputs::carry;
use harness_protocol::start_inputs::StartInputs;
use serde_json::json;

const RUN: &str = "01M9ZA0000000000000000Q402";

fn line(extra: &[&str]) -> DirectArgs {
    let mut argv = vec!["continue", RUN, "Fix the failing cases"];
    argv.extend_from_slice(extra);
    match parse(&argv).unwrap().command {
        Command::Continue(d, _) => d,
        other => panic!("not a follow-up: {other:?}"),
    }
}

fn inputs(v: serde_json::Value) -> StartInputs {
    serde_json::from_value(v).unwrap()
}

#[test]
fn d1399fix_the_files_of_a_cut_list_are_named_with_and_n_more() {
    let source =
        inputs(json!({"attachments": ["a.md", "b.md", "c.md"], "omitted": {"attachments": 7}}));
    let mut args = line(&[]);
    let said = carry(&mut args, RUN, Some(&source));
    assert_eq!(
        said,
        [format!(
            "run {RUN} was started with the files a.md, b.md, c.md and 7 more; ham continue does not send a file again, so the new run starts without them, and the same --attach on this line sends them"
        )]
    );
    let one = inputs(json!({"attachments": ["a.md"], "omitted": {"attachments": 1}}));
    let said = carry(&mut line(&[]), RUN, Some(&one));
    assert_eq!(
        said,
        [format!(
            "run {RUN} was started with the files a.md and 1 more; ham continue does not send a file again, so the new run starts without them, and the same --attach on this line sends them"
        )]
    );
}

#[test]
fn d1399fix_an_auto_compute_carries_its_signals_and_not_the_mode() {
    let source = inputs(json!({"compute": {"mode": "auto", "containerSignals": ["default"]}}));
    let mut args = line(&[]);
    let said = carry(&mut args, RUN, Some(&source));
    assert_eq!(
        args.compute, None,
        "run.compute of config.toml still decides"
    );
    assert_eq!(args.container_signals, Some(vec!["default".to_string()]));
    assert_eq!(
        said,
        [format!(
            "the new run keeps what run {RUN} was started with: --container-signals default (add --no-carry to keep none of it)"
        )]
    );
    // A mode the user chose is still carried.
    let chosen = inputs(json!({"compute": {"mode": "microvm"}}));
    let mut args = line(&[]);
    carry(&mut args, RUN, Some(&chosen));
    assert_eq!(
        args.compute,
        Some(harness_protocol::direct::ComputeMode::Microvm)
    );
}

#[test]
fn d1399fix_reads_and_signals_the_stage_did_not_keep_are_named() {
    let source = inputs(json!({
        "readRepos": [{"repo": "cc:hamh-e2e-data"}],
        "compute": {"mode": "instances"},
        "omitted": {"readRepos": 3, "containerSignals": 120}
    }));
    let mut args = line(&[]);
    let said = carry(&mut args, RUN, Some(&source));
    assert_eq!(args.read.len(), 1, "what was kept is carried");
    assert_eq!(
        said,
        [
            format!(
                "the new run keeps what run {RUN} was started with: --read cc:hamh-e2e-data --compute instances (add --no-carry to keep none of it)"
            ),
            format!(
                "run {RUN} was started with 3 more --read repositories and its 120 container signals, which its stage did not keep, so the new run starts without them; give them on this line if it needs them"
            ),
        ]
    );
    // The line's own --read and --container-signals replace the lists, so nothing of them is missing.
    let mut args = line(&["--read", "cc:hamh-e2e-other", "--container-signals", "none"]);
    let said = carry(&mut args, RUN, Some(&source));
    assert_eq!(
        said,
        [format!(
            "the new run keeps what run {RUN} was started with: --compute instances (add --no-carry to keep none of it)"
        )]
    );
}

#[test]
fn d1399fix_a_count_without_a_kept_name_reads_as_files() {
    // A summary may count files it names none of (a later stage, a hand-built item): the sentence names the count, never "the files 3 more".
    let source = inputs(json!({"omitted": {"attachments": 3}}));
    let said = carry(&mut line(&[]), RUN, Some(&source));
    assert_eq!(
        said,
        [format!(
            "run {RUN} was started with 3 files; ham continue does not send a file again, so the new run starts without them, and the same --attach on this line sends them"
        )]
    );
    let one = inputs(json!({"omitted": {"attachments": 1}}));
    let said = carry(&mut line(&[]), RUN, Some(&one));
    assert_eq!(
        said,
        [format!(
            "run {RUN} was started with 1 file; ham continue does not send a file again, so the new run starts without it, and the same --attach on this line sends it"
        )]
    );
}
