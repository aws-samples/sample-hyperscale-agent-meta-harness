//! What `ham continue <runId>` keeps of the run it continues (issue 1399, protocol 1.90.0).
//!
//! The summary of a run names the inputs its start request named (`RunSummary.startInputs`): its `--read` repositories, the names of the
//! files it was started with and its compute choice. [`carry`] is the one pure function the command calls after its one read of the source
//! run: it fills the fields of the parsed line the line left empty and returns the sentences `ham` writes to standard error. A field the
//! line gives wins whole: a `--read` on the line replaces the source's list and is not merged with it. A file is never sent again (the rule
//! behind `uploads-not-carried` in `crate::attachments`): the sentence names the files and the `--attach` that sends them. `--no-carry`
//! ([`DirectArgs::no_carry`]) keeps nothing and writes nothing.
//!
//! The review of issue 1399 added three rules. A mode of `auto` is the stage's own choice (the request sends it only to carry container
//! signals), so it is not carried and `run.compute` of config.toml still decides; the signals are. A list the stage cut (`omitted`) is named:
//! the files with "and <n> more", and the `--read` repositories and container signals it did not keep in one sentence. The terminal app's
//! follow-up ([`carry_for_app`]) carries the same and words the sentences for its follow-up box, which takes text only. A `--read`
//! repository or a compute mode this version cannot read (a word a later stage stored) is left out, and one sentence names it.

use crate::command::DirectArgs;
use harness_protocol::direct::ComputeMode;
use harness_protocol::start_inputs::StartInputs;

/// Issue 1399: the refusal of `--no-carry` on a new run.
pub const NO_CARRY_NEW_RUN_REFUSAL: &str = "--no-carry is an option of ham continue <runId>: a new run continues no run whose inputs it could keep";

/// Where the sentences point a person who wants another choice.
#[derive(Clone, Copy)]
enum Words {
    /// The command line: the same line takes `--no-carry`, `--attach`, `--read` and `--compute`.
    Line,
    /// The terminal app's follow-up box, which takes text only: the sentences name `ham continue <runId>` with the options.
    App,
}

/// Issue 1399: fills `args` (the parsed `ham continue` line) with what the run `source_run` was started with and the line does not give,
/// and returns the sentences to write to standard error, in order: what was carried, then what the stage did not keep, then the entries
/// this version cannot read (a `--read` repository or a compute mode a later stage stored; they are left out), then the source's files.
/// `inputs` is the source's `startInputs`; `None` (a run stored before 1.90.0, or a stage that predates it) carries nothing and
/// returns the one sentence that says so. Under `--no-carry` nothing changes and nothing is returned.
pub fn carry(args: &mut DirectArgs, source_run: &str, inputs: Option<&StartInputs>) -> Vec<String> {
    carry_in(args, source_run, inputs, Words::Line)
}

/// Issue 1399: [`carry`] for the terminal app's own follow-up: the same fields are filled, and the sentences (for its confirmation panel)
/// name `ham continue <runId>` where [`carry`] says "on this line", because the follow-up box takes text and no option.
pub fn carry_for_app(
    args: &mut DirectArgs,
    source_run: &str,
    inputs: Option<&StartInputs>,
) -> Vec<String> {
    carry_in(args, source_run, inputs, Words::App)
}

fn carry_in(
    args: &mut DirectArgs,
    source_run: &str,
    inputs: Option<&StartInputs>,
    words: Words,
) -> Vec<String> {
    if args.no_carry {
        return Vec::new();
    }
    let source = crate::sanitize::sanitize_line(source_run);
    let here = match words {
        Words::Line => "on this line".to_string(),
        Words::App => format!("to ham continue {source}"),
    };
    let Some(inputs) = inputs else {
        return vec![format!(
            "ham cannot read the --read, --attach and --compute of run {source}: the run was started before its stage kept them, or the stage predates that, so the new run carries none of them; give them {here} if it needs them"
        )];
    };
    let omitted = inputs.omitted.unwrap_or_default();
    let mut carried: Vec<String> = Vec::new();
    // The entries whose repository or mode this version cannot read (a later stage's word): left out, and named in one sentence.
    let mut unread: Vec<String> = Vec::new();
    let mut read_missing = 0;
    if args.read.is_empty() {
        for entry in &inputs.read_repos {
            match entry.read_repo() {
                Some(read) => {
                    args.read.push(read);
                    carried.push(format!("--read {}", entry.word()));
                }
                None => unread.push(format!("--read {}", entry.word())),
            }
        }
        read_missing = omitted.read_repos;
    }
    let mut signals_missing = 0;
    let readable = inputs
        .compute
        .as_ref()
        .and_then(|c| c.compute_mode().map(|mode| (c, mode)));
    if let Some(compute) = &inputs.compute
        && readable.is_none()
    {
        // The line's own --compute and --container-signals replace the entry's mode and signals: only what the line left to it is named.
        // With no --compute on the line the entry is named by its mode, which stands for its signals too.
        if args.compute.is_none() {
            unread.push(format!("--compute {}", compute.mode));
        } else if args.container_signals.is_none()
            && let Some(signals) = &compute.container_signals
        {
            unread.push(format!(
                "--container-signals {}",
                crate::container_signals::setting_text(signals)
            ));
        }
    }
    if let Some((compute, mode)) = readable {
        // `auto` is the stage's own choice: the request sends it only to carry the signals, so `run.compute` of the file still decides.
        if args.compute.is_none() && mode != ComputeMode::Auto {
            args.compute = Some(mode);
            carried.push(format!("--compute {}", mode.word()));
        }
        if args.container_signals.is_none() {
            match crate::rust_machine::without_switch(compute.container_signals.clone()) {
                Some(signals) => {
                    args.container_signals = Some(signals.clone());
                    carried.push(format!(
                        "--container-signals {}",
                        crate::container_signals::setting_text(&signals)
                    ));
                }
                None => signals_missing = omitted.container_signals,
            }
        }
    }
    let mut said = Vec::new();
    if !carried.is_empty() {
        let keep_none = match words {
            Words::Line => "add --no-carry to keep none of it".to_string(),
            Words::App => format!("ham continue {source} --no-carry keeps none of it"),
        };
        said.push(format!(
            "the new run keeps what run {source} was started with: {} ({keep_none})",
            crate::sanitize::sanitize_line(&carried.join(" "))
        ));
    }
    let mut lost: Vec<String> = Vec::new();
    if read_missing > 0 {
        let what = if read_missing == 1 {
            "repository"
        } else {
            "repositories"
        };
        lost.push(if inputs.read_repos.is_empty() {
            format!("its {read_missing} --read {what}")
        } else {
            format!("{read_missing} more --read {what}")
        });
    }
    if signals_missing > 0 {
        lost.push(format!(
            "its {}",
            plural(signals_missing, "container signal", "container signals")
        ));
    }
    if !lost.is_empty() {
        said.push(format!(
            "run {source} was started with {}, which its stage did not keep, so the new run starts without them; give them {here} if it needs them",
            lost.join(" and ")
        ));
    }
    if !unread.is_empty() {
        let them = if unread.len() == 1 { "it" } else { "them" };
        said.push(format!(
            "run {source} was started with {}, which this version of ham cannot read, so the new run starts without {them}; give {them} {here} if it needs {them}",
            crate::sanitize::sanitize_line(&joined(&unread))
        ));
    }
    if args.attach.is_empty()
        && let Some(names) = listed(&inputs.attachments, omitted.attachments)
    {
        let count = inputs.attachments.len() as u64 + omitted.attachments;
        let (files, them) = match (count, inputs.attachments.is_empty()) {
            (1, false) => ("the file ".to_string(), "it"),
            (1, true) => (String::new(), "it"),
            (_, false) => ("the files ".to_string(), "them"),
            (_, true) => (String::new(), "them"),
        };
        let sends = format!("the same --attach {here} sends {them}");
        said.push(format!(
            "run {source} was started with {files}{names}; ham continue does not send a file again, so the new run starts without {them}, and {sends}"
        ));
    }
    said
}

/// `a`, `a and b`, `a, b and c`.
fn joined(words: &[String]) -> String {
    match words.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => words.join(""),
    }
}

/// `<n> <one>` or `<n> <many>`.
fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// `a`, `a and b`, `a, b and c`, and `a, b, c and <n> more` when `more` names were not kept; `<n> files` when none was kept; `None` for no
/// file at all.
fn listed(names: &[String], more: u64) -> Option<String> {
    if names.is_empty() {
        return (more > 0).then(|| plural(more, "file", "files"));
    }
    let mut names: Vec<String> = names
        .iter()
        .map(|n| crate::sanitize::sanitize_line(n))
        .collect();
    if more > 0 {
        names.push(format!("{more} more"));
    }
    let (last, rest) = names.split_last()?;
    Some(if rest.is_empty() {
        last.clone()
    } else {
        format!("{} and {last}", rest.join(", "))
    })
}
