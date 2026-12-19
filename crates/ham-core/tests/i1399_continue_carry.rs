//! Issue 1399: what `ham continue <runId>` keeps of the run it continues. The run's summary names the inputs of its start
//! (`startInputs`, protocol 1.90.0) and `ham_core::continue_inputs::carry` fills the parsed line from them: the source's `--read`
//! repositories when the line gives no `--read` (a `--read` on the line replaces the list), its compute mode when the line gives no
//! `--compute`, its container signals when the line gives no `--container-signals`. It names what it carried in one sentence, names the
//! source's files in one sentence when the line gives no `--attach` (ham continue does not send a file again), and says in one sentence that
//! it cannot read the inputs of a run whose summary has none. `--no-carry`, an option of `ham continue` alone, carries nothing and writes
//! nothing. `ham help continue` says all of it.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse};
use ham_core::continue_inputs::carry;
use harness_protocol::direct::{ComputeMode, ReadRepo};
use harness_protocol::start_inputs::StartInputs;
use serde_json::json;

const RUN: &str = "01M9ZA0000000000000000Q399";

fn line(extra: &[&str]) -> DirectArgs {
    let mut argv = vec!["continue", RUN, "Fix the failing cases"];
    argv.extend_from_slice(extra);
    match parse(&argv)
        .unwrap_or_else(|e| panic!("{argv:?}: {e}"))
        .command
    {
        Command::Continue(d, _) => d,
        other => panic!("not a follow-up: {other:?}"),
    }
}

fn source() -> StartInputs {
    serde_json::from_value(json!({
        "readRepos": [{"repo": "cc:hamh-e2e-harness", "ref": "eval"}, {"repo": "cc:hamh-e2e-data"}],
        "attachments": ["notes.md", "dataset.tar"],
        "compute": {"mode": "instances", "containerSignals": ["default"]}
    }))
    .unwrap()
}

fn reads(words: &[&str]) -> Vec<ReadRepo> {
    words
        .iter()
        .map(|w| {
            let (repo, branch) = match w.split_once('@') {
                Some((r, b)) => (r, Some(b.to_string())),
                None => (*w, None),
            };
            ReadRepo {
                repo: repo.parse().unwrap(),
                branch,
            }
        })
        .collect()
}

const CARRIED: &str = "the new run keeps what run 01M9ZA0000000000000000Q399 was started with: --read cc:hamh-e2e-harness@eval --read cc:hamh-e2e-data --compute instances --container-signals default (add --no-carry to keep none of it)";
const FILES: &str = "run 01M9ZA0000000000000000Q399 was started with the files notes.md and dataset.tar; ham continue does not send a file again, so the new run starts without them, and the same --attach on this line sends them";
const OLD: &str = "ham cannot read the --read, --attach and --compute of run 01M9ZA0000000000000000Q399: the run was started before its stage kept them, or the stage predates that, so the new run carries none of them; give them on this line if it needs them";

#[test]
fn i1399_a_line_without_them_carries_the_reads_the_compute_and_the_signals() {
    let mut args = line(&[]);
    let said = carry(&mut args, RUN, Some(&source()));
    assert_eq!(
        args.read,
        reads(&["cc:hamh-e2e-harness@eval", "cc:hamh-e2e-data"])
    );
    assert_eq!(args.compute, Some(ComputeMode::Instances));
    assert_eq!(args.container_signals, Some(vec!["default".to_string()]));
    assert!(args.attach.is_empty(), "no file is sent again");
    assert_eq!(said, [CARRIED, FILES], "{said:#?}");
}

#[test]
fn i1399_the_line_s_read_and_compute_win_and_are_not_merged() {
    let mut args = line(&[
        "--read",
        "cc:hamh-e2e-other",
        "--compute",
        "microvm",
        "--container-signals",
        "none",
    ]);
    let said = carry(&mut args, RUN, Some(&source()));
    assert_eq!(args.read, reads(&["cc:hamh-e2e-other"]));
    assert_eq!(args.compute, Some(ComputeMode::Microvm));
    assert_eq!(args.container_signals, Some(Vec::new()));
    // Nothing was carried, so the carried sentence is not written; the files are still named.
    assert_eq!(said, [FILES], "{said:#?}");
    // The line's --compute alone wins over the mode; the signals still come from the source.
    let mut args = line(&["--compute", "microvm"]);
    let said = carry(&mut args, RUN, Some(&source()));
    assert_eq!(args.compute, Some(ComputeMode::Microvm));
    assert_eq!(args.container_signals, Some(vec!["default".to_string()]));
    assert_eq!(
        said[0],
        "the new run keeps what run 01M9ZA0000000000000000Q399 was started with: --read cc:hamh-e2e-harness@eval --read cc:hamh-e2e-data --container-signals default (add --no-carry to keep none of it)"
    );
}

#[test]
fn i1399_no_carry_carries_nothing_and_writes_nothing() {
    let mut args = line(&["--no-carry"]);
    assert!(args.no_carry);
    let before = args.clone();
    assert!(carry(&mut args, RUN, Some(&source())).is_empty());
    assert_eq!(args, before);
    assert!(
        carry(&mut args, RUN, None).is_empty(),
        "no old-source sentence either"
    );
    assert_eq!(args, before);
}

#[test]
fn i1399_the_files_are_named_without_attach_and_not_with_it() {
    let mut args = line(&["--attach", "notes.md"]);
    let said = carry(&mut args, RUN, Some(&source()));
    assert_eq!(said, [CARRIED], "{said:#?}");
    assert_eq!(args.attach, ["notes.md"]);
    let only: StartInputs = serde_json::from_value(json!({"attachments": ["brief.md"]})).unwrap();
    let mut args = line(&[]);
    let said = carry(&mut args, RUN, Some(&only));
    assert_eq!(
        said,
        [
            "run 01M9ZA0000000000000000Q399 was started with the file brief.md; ham continue does not send a file again, so the new run starts without it, and the same --attach on this line sends it"
        ]
    );
    assert!(args.read.is_empty() && args.compute.is_none());
}

#[test]
fn i1399_a_source_without_the_member_is_named_and_nothing_is_carried() {
    let mut args = line(&[]);
    let before = args.clone();
    let said = carry(&mut args, RUN, None);
    assert_eq!(said, [OLD], "{said:#?}");
    assert_eq!(args, before);
    // A source started without any inputs carries nothing and says nothing.
    let mut args = line(&[]);
    assert!(carry(&mut args, RUN, Some(&StartInputs::default())).is_empty());
    assert_eq!(args, before);
}

#[test]
fn i1399_the_switch_is_an_option_of_continue_alone_and_reads_back() {
    let e = parse(&["Add the report", "--s3-only", "--direct", "--no-carry"]).unwrap_err();
    assert_eq!(
        e.to_string(),
        "usage: --no-carry is an option of ham continue <runId>: a new run continues no run whose inputs it could keep"
    );
    let e = parse(&["continue", RUN, "--no-carry", "--no-carry"]).unwrap_err();
    assert_eq!(e.to_string(), "usage: --no-carry is given twice");
    let inv = parse(&["continue", RUN, "Fix it", "--s3-only", "--no-carry"]).unwrap();
    let back = inv.to_argv();
    assert!(back.iter().any(|w| w == "--no-carry"), "{back:?}");
    assert_eq!(parse(&back).unwrap(), inv);
    let plain = parse(&["continue", RUN, "Fix it"]).unwrap().to_argv();
    assert!(!plain.iter().any(|w| w == "--no-carry"), "{plain:?}");
}

#[test]
fn i1399_help_continue_names_the_switch_and_says_what_is_carried() {
    let text = ham_core::help::command_text("continue")
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for words in [
        "--no-carry",
        "keeps the --read repositories and the compute choice (--compute, --container-signals) of the run it continues",
        "does not send a file again",
        "the same --attach",
        "cannot read",
    ] {
        assert!(text.contains(words), "{words:?} is not in: {text}");
    }
}
