//! The help of the command line: `ham --help`, `ham -h`, `ham help`, `ham help <command>` and `ham <command> --help`.
//!
//! [`request`] decides from the argv alone whether a line asks for help and for which text. It runs before the parser and before anything
//! is read from the config file, the credentials or the network, so a person with no setup at all gets the usage. A help flag that stands
//! as the value of an option (`--prompt --help`) is the value (`crate::command::value_positions`), and `help` followed by anything but one
//! command word is a new run with the prompt `help`. The usage forms of `rules`, `lifecycle`, `config` and `engine` are the constants the
//! parser's own errors print (`crate::command::RULES_FORMS` and the others); the one-line summary of each command is the registry's.
//! The option rows of a text are checked against the parser by `tests/help.rs`.

use crate::command::{
    CONFIG_FORMS, ENGINE_FORMS, LIFECYCLE_FORMS, RULES_FORMS, SUBCOMMANDS, value_positions,
};
use crate::exit::{ERROR, USAGE, exit_code};
use crate::registry::{self, Entry, Kind, subcommand};
use crate::{engines, models, render};
use harness_protocol::goal::GoalStatus;
use std::sync::OnceLock;

/// The flags that ask for help.
pub const HELP_FLAGS: [&str; 2] = ["--help", "-h"];

/// What a help request asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HelpRequest {
    /// The usage screen: the forms, the options of a run, the commands, the settings and the exit codes.
    Top,
    /// One command, by its name in `command::SUBCOMMANDS`.
    Command(&'static str),
    /// `ham help <word>` for a word that is no command: a usage error ([`unknown_text`]).
    Unknown(String),
}

/// Whether `args` (without the program name) ask for help, and for what. `None` means the line is not a help request and goes to the parser.
pub fn request<S: AsRef<str>>(args: &[S]) -> Option<HelpRequest> {
    let all: Vec<&str> = args.iter().map(AsRef::as_ref).collect();
    // The words without the `--json` flags, each with whether it stands as the value of the option before it.
    let words: Vec<(&str, bool)> = all
        .iter()
        .copied()
        .zip(value_positions(&all))
        .filter(|(w, value)| !(*w == "--json" && !*value))
        .collect();
    let (first, _) = *words.first()?;
    if first == "help" && words.len() <= 2 {
        return match words.get(1).map(|(w, _)| *w) {
            None | Some("help") => Some(HelpRequest::Top),
            Some(w) if HELP_FLAGS.contains(&w) => Some(HelpRequest::Top),
            Some(w) if w.starts_with('-') => None,
            Some(w) => Some(match subcommand(w) {
                Some(e) => HelpRequest::Command(e.name),
                None => HelpRequest::Unknown(w.to_string()),
            }),
        };
    }
    if !words
        .iter()
        .any(|(w, value)| !*value && HELP_FLAGS.contains(w))
    {
        return None;
    }
    Some(match subcommand(first) {
        Some(e) => HelpRequest::Command(e.name),
        None => HelpRequest::Top,
    })
}

/// The refusal for `ham help <word>` when the word is no command: `no command "word"`, the nearest commands when there are any, and where the list is.
pub fn unknown_text(word: &str) -> String {
    let table: Vec<Entry> = registry::entries()
        .iter()
        .filter(|e| e.kind == Kind::Subcommand)
        .copied()
        .collect();
    format!(
        "{}. ham help lists the commands.",
        registry::no_command_text(&table, word)
    )
}

// ---- the layout ---------------------------------------------------------------------------------------------------------------

/// The width the text is wrapped to.
const WIDTH: usize = 78;
/// The longest option label that keeps its description on its row; a longer label stands alone and the description follows indented.
const LABEL_MAX: usize = 34;

/// `text` with the words the client takes from its own tables put in: `{engine}` and `{engine_id}` (the engine this release runs, as
/// `engines::say` does), `{aliases}` (the short names of the shipped model list), `{default_model}` (the name of the built-in default), `{review_model}` (the default of a run that agrees to AWS data review) and
/// `{request_limit}` (the limit of a start request in bytes, issue 1331).
fn fill(text: &str) -> String {
    if !text.contains('{') {
        return text.to_string();
    }
    static ALIASES: OnceLock<String> = OnceLock::new();
    let aliases = ALIASES.get_or_init(|| {
        models::builtin()
            .models()
            .iter()
            .filter_map(|m| m.alias.as_deref())
            .collect::<Vec<_>>()
            .join(", ")
    });
    engines::say(text)
        .replace("{engine_id}", engines::default_engine().id)
        .replace("{engines}", &engines::choices_text())
        .replace("{aliases}", aliases)
        .replace(
            "{default_model}",
            &render::model_name(models::DEFAULT_MODEL_ID),
        )
        .replace(
            "{review_model}",
            models::builtin()
                .models()
                .iter()
                .find(|m| m.default_with_review)
                .map_or("", |m| m.name.as_str()),
        )
        .replace(
            "{request_limit}",
            &crate::tables::group_digits(harness_protocol::direct::MAX_REQUEST_BYTES as u64),
        )
}

/// `text` broken at spaces into lines of at most `width` characters (a longer word stands alone).
fn wrap(text: &str, width: usize) -> Vec<String> {
    let text = fill(text);
    let mut lines: Vec<String> = Vec::new();
    for paragraph in text.lines() {
        let mut line = String::new();
        for word in paragraph.split_whitespace() {
            if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        lines.push(line);
    }
    lines
}

/// A paragraph, wrapped, every line indented by `indent` spaces.
fn paragraph(out: &mut String, indent: usize, text: &str) {
    for line in wrap(text, WIDTH - indent) {
        out.push_str(&" ".repeat(indent));
        out.push_str(&line);
        out.push('\n');
    }
}

/// Rows of a label and a description: the labels are padded to the longest one that fits, the descriptions wrap under each other.
fn rows(out: &mut String, indent: usize, items: &[(String, &str)]) {
    let lw = items
        .iter()
        .map(|(l, _)| l.chars().count())
        .filter(|n| *n <= LABEL_MAX)
        .max()
        .unwrap_or(0);
    for (label, text) in items {
        let n = label.chars().count();
        if n > LABEL_MAX {
            out.push_str(&format!("{}{label}\n", " ".repeat(indent)));
            paragraph(out, indent + lw + 2, text);
            continue;
        }
        let hang = indent + lw + 2;
        let lines = wrap(text, WIDTH.saturating_sub(hang).max(20));
        for (i, line) in lines.iter().enumerate() {
            if i == 0 {
                out.push_str(&format!("{}{label:<lw$}  {line}\n", " ".repeat(indent)));
            } else {
                out.push_str(&format!("{}{line}\n", " ".repeat(hang)));
            }
        }
    }
}

fn labelled(items: &[(&str, &'static str)]) -> Vec<(String, &'static str)> {
    items.iter().map(|(l, t)| ((*l).to_string(), *t)).collect()
}

// ---- the words ----------------------------------------------------------------------------------------------------------------

const INTRO: &str = "Use ham to run an AI coding agent in your AWS account while your laptop is closed. Your prompt's result returns as a zip, a local git repository, or an AWS CodeCommit pull request.";
const TARGET_REPO: &str =
    "Deliver the run's code as a pull request in the CodeCommit repository <name>.";
const TARGET_NEW_REPO: &str = "Create the CodeCommit repository <name> first, then deliver the run's code there as a pull request.";
const TARGET_S3_ONLY: &str = "Receive code only as a zip in your AWS account, without a repository. Fetch it with ham pull <runId> or ham clone <runId>.";
const OPT_DIRECT: &str =
    "Start the run with the coding agent directly; --direct is required on every start line.";
const OPT_PROMPT: &str = "Give your prompt here when it starts with a dash or equals a command name. --prompt - reads the prompt from standard input, to its end.";
const OPT_PROMPT_FILE: &str = "Read the prompt from this file, for a prompt longer than one command-line argument can be (131,072 bytes on Linux). The limit is the request's: {request_limit} bytes, quotes, backslashes and line breaks counting twice. Not with a prompt word, --prompt or --text.";
const OPT_BASE: &str = "Start --repo from this repository branch instead of its default branch. <branch>@<commit> with the full 40-character commit also requires the branch tip to be that commit when the run starts; a tip that moved stops the run before it starts.";
const OPT_MODEL: &str = "Choose an id or alias ({aliases}) listed by ham models. The default is default_model when set, then the stage's own default model for a run on the default engine, otherwise {default_model}; a run that agrees to AWS data review uses {review_model} where the stage offers it.";
const OPT_RULES: &str = "Send a rule folder or one .md file instead of ~/.config/ham/rules/.";
const OPT_NO_RULES: &str = "Send no rules; starting without rules requires this option.";
const OPT_SKILLS: &str = "Send a folder of skill folders instead of ~/.config/ham/skills/.";
const OPT_NO_SKILLS: &str = "Send no skills.";
const OPT_CONTINUE: &str = "Send this nudge file, text that keeps the coding agent going, instead of ~/.config/ham/continue.md.";
const OPT_TEST_COMMAND: &str = "Run the lines of this file, in the form of .ham/test-command, as the clean-checkout test report's commands.";
const OPT_INPUT_WAIT: &str =
    "Wait 0 to 43200 whole minutes for your answer to the coding agent; 0 skips waiting.";
const OPT_GOAL: &str = "Keep the coding agent working until it reports completion with on (default); use off for a plain run.";
const OPT_RESEARCH: &str = "Request web searches and public page or repository downloads; enabled wherever your service supports search.";
const OPT_NO_RESEARCH: &str = "Turn off web research for this run.";
const OPT_ALLOW_THIRD_PARTY: &str = "Allow identical downloaded third-party files, reported as findings; otherwise, matching files prevent zip delivery.";
const OPT_READ: &str = "Give the coding agent a read-only copy of another CodeCommit repository of this stage, at its default branch or the \
     one after @; repeat --read for more. The copy sits beside the run's own repository and is never delivered; for a few files of your own use --attach.";
const OPT_FETCH_BRANCH: &str = "Give the run's clone the history of another branch of its own repository (--repo cc:<name>) as origin/<branch>, so \
     the coding agent can merge it; repeat it for up to 8 branches. Only what the agent merges into its own branch is delivered.";
const OPT_ATTACH: &str = "Send your own files for the coding agent: text, or any other file such as a data file a test needs; repeat --attach for more. A file goes in the request while it fits there beside the prompt, the rules, the skills and the files before it; the request carries about 6 MiB (a file that is not text counts about a third more), and a larger file is uploaded before the run starts, up to 5 GiB each.";
const OPT_ALLOW_ATTACHED_SECRETS: &str = "Let the run go on when the scan of the files of --attach finds a line the delivery's secret scan would flag; the findings are recorded. Without it such a line stops the run before the coding agent starts, with the file, the line and the rule.";
const OPT_TEST_ACCOUNT: &str = "Ask for the stage's test-account access for this run, which a later release uses to start test machines and builders in the stage's own account. The stage gives it only to an operator principal of a stage set up with it; a series cannot ask, and ham resume and /retry do not carry it.";
const OPT_NO_TEST_ACCOUNT: &str =
    "Ask for no test-account access for this run, whatever run.test_account says.";
const OPT_KEEP_UPLOADS: &str = "Keep the files --attach uploaded for this run in the stage's bucket after the run ends; without it they are deleted when the run ends. A retry or a resume still cannot bring them to a new run: ham continue with the same --attach uploads them again.";
const OPT_COMPUTE: &str = "Choose auto for service selection (Rust work gets an instances machine unless run.rust_on_instances is off), microvm for the standard session (2 vCPU, up to 8 where the stage sets a V2 runtime size), or instances for EC2. The instances option uses one larger machine where your AWS service offers it.";
const OPT_CONTAINER_SIGNALS: &str = "Set the container signals of this run in the form of run.container_signals: entries separated by semicolons, default for the built-in list, or none for no signals. It wins over that setting for this run and changes no other run; none lets a repository whose build files only mention containers run on instances.";
const OPT_ENGINE: &str = "Choose the coding engine for this run: one of {engines}. The default is default_engine when set, otherwise {engine_id}. A run on the default engine sends no engine member.";
const OPT_MAX_RUN_HOURS: &str = "Set the most hours this run may take in all, from 1 to 720; the default is 24. A run that is not finished when its 8-hour session ends continues in a new session until this time is used up, then stops as paused and ham resume continues it. A run started with files that ham uploaded is the exception: ham continue <runId> with the same --attach continues it and uploads the files again.";
const OPT_PROVIDER_SHARING: &str = concat!(
    "Agree with on, or refuse with off, to AWS data review for a model that needs it: ",
    crate::sharing::meaning_text!(),
    ". With on, ham also switches the account's Bedrock data retention mode from default or inherit to aws_review. The default is off."
);
const OPT_START_AT: &str = "Let the stage hold the run and start it at this time, with no call of this client then: a time like 2027-01-05T09:00:00Z or 2027-01-05T02:00-07:00. ham runs shows what the run waits for until it starts, and ham cancel ends it while it waits.";
const OPT_AFTER: &str = "Let the stage hold the run and start it when the named run of yours has delivered with the outcome that its engine reported done. If that run ends with another outcome or without delivering, this run does not start, and ham runs says why.";
const OPT_EVERY: &str = "Repeat the run on a clock: day, week, or a whole number of hours from 1 to 720 such as 12h. The stage starts the first run at --start-at, else one interval from now, and each time it starts a run of the series it holds the next one. ham runs shows the waiting run as repeating; ham cancel on it stops the series. It cannot be given with --after.";
const OPT_UNTIL: &str =
    "With --every: the time after which the series starts no run, in the forms of --start-at.";
const OPT_CHECK: &str = "Check this start and start nothing: the stage says what the start would be told about its repository, every reason with what to do; exit 0 when it would start, 1 when it would be refused. A real start asks again.";
const OPT_NO_FOLLOW: &str = "Print the start line and return at once with the exit code of the run's state, without following the run or downloading its zip. Follow it later with ham watch <runId>.";
const OPT_SESSION: &str = "Register the run in a watch session of yours on the stage: ham watch --session <name> then reports its holds, pauses, blocks, stops and results until you acknowledge them. A name is 1 to 64 lower-case letters, digits, '.', '_' or '-', starting with a letter or a digit. Without it, the run joins the session that run.watch_session of config.toml names, if any.";
const OPT_TAG: &str = "Give the run a tag from its start, repeatable: kind:value with the kind project, topic or tech, such as topic:csv-export. The run shows it as tags you added, as if you had added it with /tag or ham tag, and the same rules apply: at most 12, and a tag that breaks a rule stops the start before anything is sent, with the rule. A stage that predates tags at start refuses the start and nothing starts: start without --tag and add the tags with ham tag <runId> <tag>..., or update the stage.";
const OPT_WATCH_SESSION: &str = "Watch every run started with --session <name> instead of one run: one line per transition nobody acknowledged (with its id, its reason, the zip's artifact id and SHA-256, the next command, its key and a notice: ready, not ready or a blocker), a heartbeat line, and a stale line and exit 1 when the stage cannot be read. It only reads: it downloads, resumes and accepts nothing. A run started in the last seconds shows on the next read. With --once it reads the session once, prints the outstanding transitions and a line with the counts, and exits 0 only when the session has a run and every read succeeded.";
const OPT_WATCH_HEARTBEAT: &str =
    "With --session: the seconds between two heartbeat lines, 1 to 86400; the default is 60.";
const OPT_WATCH_STALE_AFTER: &str = "With --session: the seconds without a complete read after which the watch says it is stale and exits 1, 1 to 86400; the default is 300.";
const OPT_WATCH_OLDEST: &str = "With --session: wait until the session holds a transition nobody acknowledged, print the oldest one as one line and exit 0; until then heartbeat lines, and the stale line and exit 1 as a watch does. The next call prints the same transition until you acknowledge it with --ack, then the next one. It only reads.";
const OPT_WATCH_UNTIL: &str = "With --session: wait like --oldest for the oldest transition nobody acknowledged whose kind you name (one or more of held, waiting, lost, paused, stalled, blocked, usage_limited, budget_limited, complete, cleared, stopped, artifact_ready, no_progress, separated by commas) or whose notice is a blocker, print it as one line and exit 0 for a named kind and 3 for a blocker you did not name; a stale watch exits 1. artifact_ready says the head the run delivers is stored, before its delivery: it is no delivery, and the run's own checks still decide. complete is a kind like the others, so name artifact_ready,complete for a stage that predates artifact_ready. It never acknowledges: act, then --ack the transition, and the next call prints the next one.";
const OPT_WATCH_NO_PROGRESS: &str = "With --session: also report a run whose session recorded no event for at least this many minutes (1 to 1440) as a no_progress transition, a blocker, beside the stage's word that the session is silent; quiet is no loss, and a long command records nothing while it runs. The setting run.watch_no_progress_after_minutes gives the threshold when this is not given, and this wins over it. Without either no no_progress transition is made, and --until no_progress is refused.";
const OPT_WATCH_ACK: &str = "With --session: record on the stage that you read the transition with this id, so later watches of the session leave it out; the same id twice is recorded once.";
const OPT_WATCH_NO_DOWNLOAD: &str = "Follow the run in lines until it ends and download nothing; the exit code is still the run's. ham pull <runId> downloads the zip later.";
const OPT_WATCH_ONCE: &str = "Read the run once, print the line a follow prints first and return with the exit code of the run's state; nothing is downloaded. With --json the line is the run's state as JSON, with the time and number of its newest saved copy and the turns of each agent.";
const OPT_WATCH_EVENTS: &str = "Read the run once and print the events of its progress feed recorded so far, oldest first: one line per event that starts with its role word (you, the engine's name, tool or notice), its further lines indented, a tool call as its title and status. With --json each event is one JSON line whose one member \"event\" holds id, role, kind, head, body, and toolKind, status and truncated when it has them. Then it prints what --once prints and returns with the exit code of the run's state, without following the run or downloading anything; the progress-feed label goes to standard error.";
const OPT_WATCH_TAIL: &str = "With --events: print only the newest n events, n a whole number of 1 or more; a number larger than the count prints them all.";
const OPT_STALL_WINDOW: &str = "Set the minutes with no changed file in the checkout after which the stall rule ends this run, from 1 to 240; the default is run.stall_window_minutes, then the stage's own value (20 minutes unless an operator changed it). Needs the goal loop.";
const OPT_COMMAND_GRACE: &str = "Set the minutes a running command may hold this run with no changed file in the checkout, from 0 to 1440, counted from the later of the last changed file and the start of the newest command; twice this from the last changed file ends the run whatever runs, and 0 looks for no running command. The default is run.command_grace_minutes, then the stage's own value (120 minutes unless an operator changed it). The stall window stays as it is. Needs the goal loop.";
const OPT_MODEL_REGION: &str = "Call the run's model in this AWS Region, one of those ham models lists for it; the choice holds for the whole run. Without it: run.model_region, else the model's first Region. It wins over run.model_region.";
const OPT_SILENCE: &str = "Set the minutes the engine may go without any output in this run before the harness cancels the prompt, from 1 to 60; the engine's own limit on one silent model request is this less 120 seconds, never below 60 seconds. The default is run.silence_minutes, then the stage's own value (15 minutes unless an operator changed it). A stage that predates it refuses the start.";
const OPT_CHECK_WAIT: &str = "Set the minutes this run waits, when it is about to deliver, for one check result from you on the head it names, from 0 to the longest run; it saves a copy of that head first. Send the result with ham say <runId> \"<text>\" --check-result <file>: a pass for that head lets the run deliver it, a fail sends the run back to work. The default is run.check_wait_minutes; 0 or unset holds for none. ham runs no check itself.";
const OPT_CONTEXT: &str = "Set the context window of this run: a positive whole number of tokens, or max for the model's own window. The form <model>=<n|max> names the run's model. It sets context.window_tokens of the engine file for this run only, and ham refuses a number above the model's context window (the context column of ham models) before anything is sent. An engine without that setting refuses it.";
const OPT_JSON: &str =
    "Print one JSON object per line instead of text; accepted with every command.";
const SETTINGS: &str = "List settings and values with ham config, and trace their sources with ham config show. Change one with ham config set <key> <value>, or open ~/.config/ham/config.toml with ham config edit. Read the reference with ham config docs, and view the settings of a coding engine with ham engine <name> show.";
const EXIT_0: &str = "The command completes its job; a run completes.";
const EXIT_1: &str = "An error occurs before a run state is known.";
const EXIT_2: &str = "The command line is invalid, and nothing starts.";
const EXIT_ACTIVE: &str = "The run is still active.";
const EXIT_PAUSED: &str = "The run is paused: it used the total time it was given and its work was delivered. ham resume continues it. A run started with files that ham uploaded is the exception: ham continue <runId> with the same --attach continues it and uploads the files again.";
const EXIT_BLOCKED: &str = "The run is blocked: it ended without a delivery, and ham pull <runId> --snapshot downloads the latest saved copy of its work. Or the stage refused the start because it has not allowed the repository, so no run exists and the start line reads blocked: <reason>.";
const EXIT_USAGE_LIMITED: &str = "The run stops at a usage limit.";
const EXIT_BUDGET_LIMITED: &str = "The run stops at a budget limit.";
const EXIT_CLEARED: &str = "The run is cleared.";
const EXIT_STALLED: &str = "The run is stalled: it lost its progress (the session stopped answering, several sessions changed nothing, the goal loop stopped it for no progress, or the model provider stopped it) and its work was delivered. ham resume continues it. A run started with files that ham uploaded is the exception: ham continue <runId> with the same --attach continues it and uploads the files again.";
const EXIT_NOTE: &str =
    "Exit codes 10 to 16 describe the run states returned by ham watch and a start line.";
const MORE: &str = "Read command help with ham help <command> or ham <command> --help.\nPrint the ham version with ham --version.\nOpen the terminal app with ham and no arguments.";
const ABOUT_RUNS: &str = "Each row shows the run id, state and phase, target, start time, and any run name and tags. Runs started by automated checks are hidden unless you request them. A line on standard error after the list shows the runway: the hours until the queued and working runs are expected to end, and when. Each run is counted at the measured median time of your last delivered runs (at most 20), or at the 24-hour limit of a run when none has delivered; it is an estimate, not a promise. With run.runway_ask_hours (24 by default, 0 off), ham runs also asks for more work when the runway is below that many hours: one more line names what to type to queue it.";
const OPT_RUNS_PROBES: &str = "Include runs started by automated checks.";
const OPT_RUNS_NO_RUNWAY: &str = "Leave out the runway line and the runway member of --json.";
const OPT_RUNS_REF: &str = "List only the runs of one ticket, oldest first, whatever their state: a key such as PROJ-123, or the tracker and the key such as jira:PROJ-123. The key must match exactly, so PROJ-12 does not list PROJ-123. Each line names the ticket and the commit the run started from when the stage knows it.";
const OPT_RUNS_Q: &str = "List only the runs whose prompt, name, tags, ticket, model, repository, state, outcome label or run id hold every word of the text, newest first, from every backend unless --backend names one; the service searches the first 2,000 characters of each prompt. Write a key on the first line of a prompt to find that run again from any machine: --json gives each run its title, the first line of its prompt. At most 8 words and 200 characters. No runway is printed.";
const OPT_REF: &str = "Name the ticket the run is for, as the tracker and the key: jira:PROJ-123. The run carries it, ham runs --ref finds it, and before the start ham lists your runs of the ticket: one that is active makes run.same_ticket warn (the default), refuse or allow the start, and earlier runs ride along as the file earlier-runs.md. ham reads no tracker.";
const OPT_REF_URL: &str =
    "The ticket's address, with --ref: an https address without a user part, query or fragment.";
const OPT_CONTINUE_REF: &str = "In place of the run id: continue the newest delivered run of this ticket (a key such as PROJ-123, or jira:PROJ-123), passing over review runs. With none delivered nothing starts, and ham names the runs it found.";
const OPT_RESUME_ALL: &str =
    "Resume every paused and stalled run in your list that has not been resumed already.";
const ABOUT_REVIEW: &str = "A review group reads the change a delivered run made: one review run per lane of a spec, each of which writes its findings and changes nothing. The built-in spec has four lanes: fixture-reachability, effects-on-existing, behaviour-and-mutation and goals-and-scope. Each run is a zip-only run of its own, started without being followed. Run the same line again once a lane has delivered: it starts that lane's skeptic, which checks the lane's findings against the source, and starts nothing twice. A group was started with other rules, skills or settings when its key is refused; nothing more starts then. With --findings, ham downloads every lane's and skeptic's zip and prints one list of the findings with their quotations and verdicts, or INCOMPLETE with every reason; the list is evidence for your own review, not an approval. The command needs a ham of this release.";
const OPT_REVIEW_SPEC: &str = "Use the lanes of this Markdown file in place of the built-in spec: each line ## <name> opens a lane, the lines under it are its question, and a ## skeptic section replaces the skeptic's question. ham sends each question as written.";
const OPT_REVIEW_FINDINGS: &str = "Start nothing: download the zips of the group and print its findings with the skeptics' verdicts. Exit 0 when every lane and skeptic delivered a readable report, 1 when the list is INCOMPLETE.";
const OPT_RESUME_DRY_RUN: &str =
    "Print which runs would be resumed and which would be left, and start nothing.";
const ABOUT_WATCH: &str = "Omit the run id to follow your newest run. The command downloads the zip on completion and returns the run's exit code. In scripts, --no-download follows without the download, --once reads the run once and returns, and --events prints the run's events so far and returns.";
const ABOUT_CANCEL: &str = "Give the run id. The work so far is kept: the service records the cancel, starts no further session and delivers what exists.";
const OPT_CANCEL_DISCARD: &str = "Discard the run: stop it now and deliver nothing. The copies the run saved stay; ham pull <runId> --snapshot downloads the newest.";
const ABOUT_MODELS: &str =
    "The built-in model list works offline. The list marks the default model.";
const OPT_MODELS_SERVER: &str =
    "Ask the service in your AWS account for its model list instead of the built-in list.";
const ABOUT_DECISIONS: &str = "A run writes a choice only you can make to .ham/decisions/<slug>.md with a needed-by time and works on with its own pick. Each row names the run, the question, the pick, the time and what the run does without an answer. Answer a run that works with ham say <runId> '<text>'; answer a run that ended with ham continue <runId> '<text>'. The list holds the decisions of runs that work and of ended runs that no newer run follows and that ended in the last ui.decisions_days days (7); a question repeated along a chain of ended runs stands once, at the newest run; a run that works keeps its own; one line counts the rest.";
const OPTS_DECISIONS: [(&str, &str); 2] = [
    ("--all", "List every open decision of every run."),
    (
        "--download <file>",
        "Write the list to this one Markdown file and write nothing else.",
    ),
];
const ABOUT_COSTS: &str = "The stage prices the tokens your runs' turns reported with its pinned price table: one row per model, run or UTC day a run was created (its start submitted, also for a held start), with the part of the USD that prompt-cache writes and reads cost. Each request is priced at its own model and size. Requests known only as one total above a model's long-context threshold cost a range, <low> to <high>. With several backends every backend is read; --backend <alias> reads one. The Bedrock bill of your AWS account is the authority.";
const OPT_COSTS_BY: &str = "Group the totals by model (default), by run or by UTC day.";
const OPT_COSTS_SINCE: &str = "Count the runs created on this UTC day or later.";
const OPT_COSTS_UNTIL: &str = "Count the runs created on this UTC day or earlier.";
const ABOUT_PR: &str = "Use this for runs that target a CodeCommit repository. A repository holds at most 1,000 open pull requests, and a run opens none in a full one: ham pr close lists the open pull requests of the stage's ended runs (source branch harness/<runId>) that are older than the days you give, and closes them only with --yes. The branches stay. It calls CodeCommit with your own credentials. You reach your own runs, and as an operator of the stage every run.";
const OPTS_PR_CLOSE: [(&str, &str); 3] = [
    (
        "--older-than <days>",
        "Take the pull requests opened more than this many days ago.",
    ),
    (
        "--repo cc:<name>",
        "Look in this repository only; the default is every repository of the stage's allowlist.",
    ),
    ("--yes", "Close them; without it nothing changes."),
];
const ABOUT_PULL: &str = "The default download is the zip. Files go to download_dir when set, otherwise your current folder.";
const OPT_PULL_ARTIFACT: &str = "Choose zip (default), evidence (a zip without source), or partial. The partial option finds nothing for runs started with --direct.";
const OPT_PULL_FINDINGS: &str = "For a review run (ham continue <runId> --review): write its review/FINDINGS.md and a record beside it that names the reviewed run, its base and proposed head, the reviewer, its digests and what else the run changed. The record is evidence for your own review and no approval. It exits 0 only for a report with the four headings and no change outside review/ and .ham/; otherwise it says why and exits 1 for a report that is missing or short, a start commit that is not known, a change record that cannot be read or a zip that cannot be read, 2 for a run that is not a review run or a word that is no run id.";
const OPT_PULL_SNAPSHOT: &str = "Download the latest saved copy of the run's work, while the run works or after it ended; this option cannot accompany --artifact.";
const OPT_PULL_READ_BACK: &str = "Download the files the service read back from the storage of session n after that session ended, whether the run went on from them or not; this option stands alone.";
const OPT_PULL_BEFORE_REFUSAL: &str = "Download the last copy a session had saved before ham first saw the session's storage refuse a write; the id is the one the run's notice printed; this option stands alone.";
const ABOUT_CLONE: &str = "Use ham clone <runId> [dir], with ./<repository name> as the default directory. The local repository comes from repo.bundle inside the zip.";
const ABOUT_EMPTIED: &str = "Give two copies that ham pull downloaded, the older first. A copy that needs the repository the run started from reads <runId>-base.bundle beside it, or the file --base names. Nothing is sent and the files are not changed.";
const OPT_EMPTIED_BASE: &str =
    "Name the repository the run started from when it is not beside the copies.";
const ABOUT_PUSH: &str = "Use ham push <runId> <git-url> [--branch <name>] to rebuild the repository from the zip and push the run's branch with your git credentials. Give a URL without a password.";
const OPT_PUSH_BRANCH: &str =
    "Choose the destination branch; the default is the run's branch, harness/<runId>.";
const ABOUT_LINK: &str = "Anyone with the link can download the zip until the link expires.";
const ABOUT_DOCTOR: &str =
    "Each check prints a PASS, WARN or FAIL line. The exit code is 0 unless a check fails.";
const OPT_DOCTOR_CATALOG_MAX_AGE: &str =
    "Warn when the newest model test record exceeds this age in hours; use 1 or more.";
const ABOUT_RULES: &str = "Rules are text files in ~/.config/ham/rules/ that every run receives unless you override them. Use ham rules init to write default rules, the nudge file, and a development-lifecycle pack containing a rule file and eight skills, which are reusable agent instructions.";
const OPT_RULES_PACK: &str = "Choose lifecycle (default) for the development-lifecycle pack, or none to write only default rules.";
const OPT_RULES_SKILLS_AS_RULES: &str =
    "Write each pack skill as an always-on rule file instead of a skill.";
const OPT_RULES_SKILLS: &str = "Also install the pack's skills in the skills folder.";
const OPT_RULES_NO_SKILLS: &str = "Install the pack's rule file without its skills.";
const OPT_RULES_SHOW_RULES: &str =
    "Show rules from this folder or file instead of the default folder.";
const OPT_RULES_SHOW_CONTINUE: &str = "Show this nudge file instead of the default one.";
const OPT_RULES_SHOW_NO_RULES: &str = "Show what a run started with --no-rules sends: no rule file, and no skill unless --skills names a folder.";
const OPT_RULES_SHOW_SKILLS: &str =
    "Show the skills of this folder of skill folders instead of ~/.config/ham/skills/.";
const OPT_RULES_SHOW_NO_SKILLS: &str = "Show what a run started with --no-skills sends: no skill.";
const ABOUT_CONFIG: &str = "The settings file is ~/.config/ham/config.toml. Settings take effect at your next run unless the reference table says otherwise. Use ham config migrate to copy the files you made with the old command name into ~/.config/ham.";
const OPT_CONFIG_STRICT: &str = "Treat a warning as an error.";
const OPT_CONFIG_DRY_RUN: &str = "List the files that would be copied and write nothing.";
const ABOUT_ENGINE: &str = "Each coding engine keeps its settings in ~/.config/ham/engines/<name>.toml. Use ham engine <name> init for a template with every key commented out; ham engine <name> check validates the file without sending anything.";
const OPT_ENGINE_REPLACE: &str =
    "Replace an existing coding-agent settings file with the imported file.";
const ABOUT_RISK: &str = "Use ham risk record <runId> accept when you agree with the disposition of a run's advisory risk report, override when you go against it with authority, and revert when the delivered change was later reverted or hotfixed. An override and a revert need --reason, and a revert may name the later run that fixed it with --hotfix-run. The stage stores each decision beside the report with you as the caller and its own time, and ham watch <runId> lists them; the same command retried is recorded once. ham risk calibration counts your runs with a decision and how many of their newest decisions accept the report, and prints the activation gate of risk.gate_min_cases and risk.gate_min_agreement_percent: not set until both are set, then met or not met. The gate enforces nothing and changes no run.";
const OPTS_RISK: [(&str, &str); 2] = [
    (
        "--reason <text>",
        "Why you decided so; required for override and revert, at most 256 KiB.",
    ),
    (
        "--hotfix-run <runId>",
        "The later run of yours that reverted or hotfixed the change (record revert).",
    ),
];
const ABOUT_TAG: &str = "Use ham tag <runId> <tag>... to change the tags you added to one run from a shell, with the words and rules of /tag in the terminal app: kind:value or a bare word (a topic) adds a tag and a word that starts with one minus sign removes the tag after it. The kinds are project, topic and tech, and at most 12 words go in one edit. A word that breaks a rule is refused before anything is sent, and a tag that looks like a key, token or password is refused without being printed back. With several backends the edit goes to the backend that holds the run. It prints the run's tags after the edit; --json prints the result. It exits 0 when the edit is stored and 1 when the stage refuses it.";
const ABOUT_SAY: &str = "Use ham say <runId> <text>, or give - as the text to read standard input. The text is your answer to the coding agent's open question, and the command waits up to 20 seconds for the agent to take it. When no question is open on an active run, --next sends the text to the agent as a message after its current turn, and --now sends it as an interrupt of the turn. A run that waits to start (--after or --start-at) takes --next: the coding agent gets the text with its first prompt.";
const OPT_SAY_NEXT: &str = "With no open question on an active run, send the text to the coding agent as a message after its current turn. On a run that waits to start, it queues the text for the run's first prompt.";
const OPT_SAY_MODEL: &str = "Send the text as a message and run the coding agent's next turn on this model, an id or an alias of ham models; it goes after the current turn unless --now is given. The model must be one the run can switch to in its Region and, when the run has an approved list (run.allowed_models), a model on it: the stage refuses another in one sentence and sends nothing.";
const OPT_SAY_CHECK_RESULT: &str = "Send the text as a message that carries the check result in this file (JSON: roundId, headSha, outcome passed or failed, and the lists failingTests, uncoveredLines and logRefs); it goes after the current turn unless --now is given. A run started with --check-wait takes it at its hold; ham runs no check itself. A file that does not pass the checks of a check result sends nothing.";
const OPT_SAY_STATUS: &str = "Show each message you sent to the run with the state and the reason the control plane stored, and where each answer you gave to its questions is, also after the run has ended; it takes no text.";
const OPT_SAY_NOW: &str = "With no open question on an active run, send the text as a message that interrupts the coding agent's current turn. A run that waits to start has no turn to interrupt; use --next.";
const OPT_REQUEST: &str =
    "Choose the question id to answer; by default, ham finds the open question.";
const OPT_NO_WAIT: &str = "Return as soon as your answer is queued.";
const OPT_TEXT: &str = "Give your text here when it starts with a dash.";
const ABOUT_NEW_SESSION: &str = "Give optional text for the fresh session.";
const ABOUT_TRY_MODEL: &str = "Use ham try-model <runId> <model> [<text>]. Choose a model id or alias listed in the open question.";
const ABOUT_FINISH: &str = "Give only the run id.";
const ABOUT_RESUME: &str = "A run that used its total time is paused, and a run that lost its progress is stalled; both keep the code they delivered. ham resume starts a new billable run from that code for each of them, with the request the run was started with and a note that it continues, so it keeps the compute, model and settings of the run it resumes; ham continue <runId> --compute instances starts a follow-up run on the other kind of compute. A run that was started with files ham uploaded before it started cannot be resumed, because a resume cannot bring them to a new run: ham continue <runId> with the same --attach continues it and uploads the files again, and ham resume --all leaves such a run, and says why, when the stage's run list counts those files. Pressing it twice never starts a second run for the same run. The terminal app does the same with R.";
const ABOUT_CONTINUE: &str = "Use ham continue <runId> [<text>] [options] to start a billable run, or ham continue --ref <key> to continue the newest delivered run of a ticket; omitting text opens your editor. The run uses the original target unless you give --repo or --s3-only, and accepts run options except --new-repo, --base and --direct because it always runs the coding agent directly, and except --check, which checks a new start only. The new run keeps the --read repositories and the compute choice (--compute, --container-signals) of the run it continues: an option you give on the line wins, and a --read on the line replaces the run's list. ham continue does not send a file again: when the run was started with files and the line has no --attach, ham names them on standard error and the run starts without them, and the same --attach sends them. When ham cannot read what the run was started with (a run started before its stage kept it), it says so and carries nothing. --no-carry keeps none of it and says nothing.";
const OPT_NO_CARRY: &str = "Keep nothing of the run it continues: neither its --read repositories nor its compute choice, and write none of the sentences about them.";
const OPT_REVIEW: &str = "Start a review run of the run: a zip alone, bound to the base and the head the run delivered, with the review round off and a fixed text before yours that has the coding agent write review/FINDINGS.md and change nothing else. It takes --s3-only or no target, never --repo. Fetch the report with ham pull <reviewRunId> --artifact findings; accepting the change stays your decision.";
const OPT_REVIEW_HEAD: &str = "With --review: review this later commit of the run's own repository in place of the head the run delivered, such as the merge a pipeline made on the run's branch. The base stays the run's. It takes the full 40-character commit id, which must be the newest commit of the run's branch harness/<runId> when the review starts, with the delivered head among its ancestors. A run that delivered a zip alone has no repository, so the option is refused.";
const ABOUT_UPDATE: &str = "ham update reads the newest version from the main branch of the update source, the setting update_source; the word off turns ham update off, and it then makes no network call. With --check it shows your ham and backend versions, the newest version with its commit, and the changes between, and leaves nothing behind: it reads that commit in a folder of its own under the temporary folder (TMPDIR) and removes it again, or reads an earlier update's copy of the same commit in the download folder and writes nothing there, so the check works from any folder, also one you cannot write. The update asks once, then runs the setup.sh --update of that commit. An update that goes ahead clones the commit into the download folder (download_dir or HAMH_DOWNLOAD_DIR, else the folder you run ham in) and runs setup there; when that folder cannot be written, it stops before any change and says how to choose another, unless an earlier update's copy of the same commit is already there and the config has no [[backend]] tables. An update that deploys nothing on the stage waits for no run: when one of your runs is active, ham first asks that setup for its plan, which reads your AWS account and changes nothing. Before an update that deploys, ham waits until your active runs end and hands setup the rest of the same wait limit. Setup takes the stage's deploy lock, waits for the runs of everyone on the stage, then updates the backend and then ham. While setup waits for runs and while the update deploys, the stage starts no new runs. It never cancels a run. With --no-wait, ham passes no wait and setup stops with exit 7 at once while any run on the stage is active; an update that deploys nothing goes ahead. The first update that installs this behaviour can still let a new run start, because the stage's earlier service does not read the lock yet. Afterwards ham and the backend must report the new version; a new ham that reports another version is replaced by the one it replaced. It runs from a shell, not from the chat box.";
const OPT_UPDATE_CHECK: &str = "Show the versions and the changes, and change nothing.";
const OPT_UPDATE_YES: &str = "Do not ask before the update.";
const OPT_UPDATE_NO_WAIT: &str = "Wait for no run: an update that deploys stops while a run is active. When the run is yours, ham update first asks setup for its plan (about 20 seconds).";
const OPT_UPDATE_WAIT: &str = "Before an update that deploys, wait at most this many minutes for your active runs to end: 1 to 1440, 60 by default.";
const ABOUT_LIFECYCLE: &str = "Use ham lifecycle init <dir> to write AGENTS.md and .agents/skills/ into <dir>. Use ham lifecycle story <file> to see which parts of a story for a run are missing: goal, acceptance criteria, test criteria, edge cases and what must not change. The check is advice: it exits 0 whatever the story lacks, sends nothing and never blocks a start.";
const OPT_LIFECYCLE_KIRO: &str = "Also link .kiro/skills to .agents/skills.";

const ENV_NONCE: &str = "A value of your own, 1 to 64 visible ASCII characters, in place of the random one of each start, so the same start gets the same Idempotency-Key. A new start takes a new value: only a resend of the same start uses the same one.";

/// The targets of a start line, as option rows.
const TARGETS: [(&str, &str); 3] = [
    ("--repo cc:<name>", TARGET_REPO),
    ("--new-repo cc:<name>", TARGET_NEW_REPO),
    ("--s3-only", TARGET_S3_ONLY),
];

/// The options of a run, as option rows. `ham continue` takes them except `--new-repo`, `--base`, `--direct` and `--check`.
const RUN_OPTIONS: [(&str, &str); 44] = [
    ("--direct", OPT_DIRECT),
    ("--prompt <text>", OPT_PROMPT),
    ("--prompt-file <path>", OPT_PROMPT_FILE),
    ("--base <ref>", OPT_BASE),
    ("--model <id|alias>", OPT_MODEL),
    ("--model-region <region>", OPT_MODEL_REGION),
    ("--rules <path>", OPT_RULES),
    ("--no-rules", OPT_NO_RULES),
    ("--skills <dir>", OPT_SKILLS),
    ("--no-skills", OPT_NO_SKILLS),
    ("--continue <file>", OPT_CONTINUE),
    ("--test-command <file>", OPT_TEST_COMMAND),
    ("--input-wait <minutes>", OPT_INPUT_WAIT),
    ("--goal on|off", OPT_GOAL),
    ("--research", OPT_RESEARCH),
    ("--no-research", OPT_NO_RESEARCH),
    ("--allow-third-party", OPT_ALLOW_THIRD_PARTY),
    ("--attach <file>", OPT_ATTACH),
    ("--allow-attached-secrets", OPT_ALLOW_ATTACHED_SECRETS),
    ("--keep-uploads", OPT_KEEP_UPLOADS),
    ("--test-account", OPT_TEST_ACCOUNT),
    ("--no-test-account", OPT_NO_TEST_ACCOUNT),
    ("--read cc:<name>[@<branch>]", OPT_READ),
    ("--fetch-branch <branch>", OPT_FETCH_BRANCH),
    ("--compute auto|microvm|instances", OPT_COMPUTE),
    ("--container-signals <signals>", OPT_CONTAINER_SIGNALS),
    ("--max-run-hours <hours>", OPT_MAX_RUN_HOURS),
    ("--stall-window-minutes <minutes>", OPT_STALL_WINDOW),
    ("--command-grace-minutes <minutes>", OPT_COMMAND_GRACE),
    ("--silence-minutes <minutes>", OPT_SILENCE),
    ("--context <n|max>", OPT_CONTEXT),
    ("--engine <name>", OPT_ENGINE),
    ("--provider-sharing on|off", OPT_PROVIDER_SHARING),
    ("--start-at <time>", OPT_START_AT),
    ("--after <runId>", OPT_AFTER),
    ("--every day|week|<N>h", OPT_EVERY),
    ("--until <time>", OPT_UNTIL),
    ("--no-follow", OPT_NO_FOLLOW),
    ("--check", OPT_CHECK),
    ("--check-wait <minutes>", OPT_CHECK_WAIT),
    ("--session <name>", OPT_SESSION),
    ("--tag <kind:value>", OPT_TAG),
    ("--ref <tracker>:<key>", OPT_REF),
    ("--ref-url <address>", OPT_REF_URL),
];

const JSON_OPTION: (&str, &str) = ("--json", OPT_JSON);
const REQUEST_OPTIONS: [(&str, &str); 2] =
    [("--request <id>", OPT_REQUEST), ("--no-wait", OPT_NO_WAIT)];

/// The exit codes: the two of the client and the run states, in the numbers `exit::exit_code` returns.
fn exit_rows() -> Vec<(String, &'static str)> {
    let status = |s: GoalStatus| exit_code(Some(s)).to_string();
    vec![
        (exit_code(Some(GoalStatus::Complete)).to_string(), EXIT_0),
        (ERROR.to_string(), EXIT_1),
        (USAGE.to_string(), EXIT_2),
        (status(GoalStatus::Active), EXIT_ACTIVE),
        (status(GoalStatus::Paused), EXIT_PAUSED),
        (status(GoalStatus::Blocked), EXIT_BLOCKED),
        (status(GoalStatus::UsageLimited), EXIT_USAGE_LIMITED),
        (status(GoalStatus::BudgetLimited), EXIT_BUDGET_LIMITED),
        (status(GoalStatus::Cleared), EXIT_CLEARED),
        (status(GoalStatus::Stalled), EXIT_STALLED),
    ]
}

/// The variables of the environment the top help lists (issue 1370): the nonce of a start, with the sentence of a safe resend.
fn environment_rows() -> Vec<(String, String)> {
    vec![(
        "HAMH_IDEMPOTENCY_NONCE".to_string(),
        format!(
            "{ENV_NONCE} {} {}",
            crate::request::resend_safe_sentence(),
            crate::request::RESEND_LIMIT
        ),
    )]
}

/// The usage screen of `ham --help`.
pub fn top_text() -> String {
    let mut o = String::from("Usage:\n");
    o.push_str("  ham\n");
    o.push_str("  ham \"<prompt>\" <target> --direct [options]\n");
    o.push_str("  ham <command> [options]\n");
    o.push_str("  ham help [<command>]\n\n");
    paragraph(&mut o, 0, INTRO);
    o.push_str("\nTargets of a run (give one):\n");
    rows(&mut o, 2, &labelled(&TARGETS));
    o.push_str("\nOptions of a run:\n");
    let mut run = labelled(&RUN_OPTIONS);
    run.push((JSON_OPTION.0.to_string(), JSON_OPTION.1));
    rows(&mut o, 2, &run);
    o.push_str("\nCommands:\n");
    let commands: Vec<(String, String)> = SUBCOMMANDS
        .iter()
        .filter_map(|n| subcommand(n))
        .map(|e| (e.name.to_string(), format!("{}.", e.help)))
        .collect();
    let lw = commands.iter().map(|(n, _)| n.len()).max().unwrap_or(0);
    for (name, help) in &commands {
        let hang = 2 + lw + 2;
        for (i, line) in wrap(help, WIDTH - hang).iter().enumerate() {
            if i == 0 {
                o.push_str(&format!("  {name:<lw$}  {line}\n"));
            } else {
                o.push_str(&format!("{}{line}\n", " ".repeat(hang)));
            }
        }
    }
    o.push_str("\nSettings:\n");
    paragraph(&mut o, 2, SETTINGS);
    o.push_str("\nEnvironment:\n");
    let env = environment_rows();
    let env: Vec<(String, &str)> = env.iter().map(|(l, t)| (l.clone(), t.as_str())).collect();
    rows(&mut o, 2, &env);
    o.push_str("\nExit codes:\n");
    rows(&mut o, 2, &exit_rows());
    paragraph(&mut o, 2, EXIT_NOTE);
    o.push_str("\nMore help:\n");
    for line in MORE.lines() {
        paragraph(&mut o, 2, line);
    }
    o
}

/// The forms of a command, one per line, each starting with `ham `.
fn forms(name: &str) -> Vec<String> {
    let split = |forms: &str| forms.split(" | ").map(str::to_string).collect::<Vec<_>>();
    let fixed = |forms: &[&str]| forms.iter().map(|f| (*f).to_string()).collect::<Vec<_>>();
    match name {
        "rules" => split(RULES_FORMS),
        "lifecycle" => split(LIFECYCLE_FORMS),
        "config" => split(CONFIG_FORMS),
        "engine" => split(ENGINE_FORMS),
        "runs" => fixed(&[
            "ham runs [--probes] [--no-runway]",
            "ham runs --ref <key> [--probes]",
            "ham runs --q <text> [--probes]",
        ]),
        "decisions" => fixed(&["ham decisions [--all] [--json] [--download <file>]"]),
        "costs" => {
            fixed(&["ham costs [--by run|model|day] [--since <day>] [--until <day>] [--json]"])
        }
        "watch" => {
            let mut all = fixed(&["ham watch [<runId>] [--no-download] [--once]"]);
            all.push(crate::command::WATCH_EVENTS_FORM.to_string());
            all.extend(fixed(&crate::command::WATCH_SESSION_FORMS));
            all
        }
        "cancel" => fixed(&["ham cancel <runId> [--discard]"]),
        "models" => fixed(&["ham models [--server]"]),
        "pr" => fixed(&[
            "ham pr <runId>",
            "ham pr close --older-than <days> [--repo cc:<name>] [--yes]",
        ]),
        "pull" => fixed(&[
            "ham pull <runId> [--artifact zip|partial|evidence | --snapshot | --read-back <n> | --before-refusal <notice id>]",
            "ham pull <runId> --artifact findings",
        ]),
        "clone" => fixed(&["ham clone <runId> [dir]"]),
        "emptied" => fixed(&["ham emptied <older copy> <newer copy> [--base <file>]"]),
        "push" => fixed(&["ham push <runId> <git-url> [--branch <name>]"]),
        "link" => fixed(&["ham link <runId>"]),
        "tag" => fixed(&["ham tag <runId> <tag>..."]),
        "risk" => fixed(&[
            "ham risk record <runId> <accept|override|revert> [--reason <text>] [--hotfix-run <runId>] [--json]",
            "ham risk calibration [--json]",
        ]),
        "doctor" => fixed(&["ham doctor [--catalog-max-age <hours>]"]),
        "say" => fixed(&[
            "ham say <runId> <text> [--request <id>] [--no-wait]",
            "ham say <runId> --text <text> [--request <id>] [--no-wait]",
            "ham say <runId> <text> --next",
            "ham say <runId> <text> --now",
            "ham say <runId> --text <text> --next",
            "ham say <runId> --text <text> --now",
            "ham say <runId> <text> --model <id|alias> [--now]",
            "ham say <runId> <text> --fetch-branch <branch> [--now]",
            "ham say <runId> <text> --check-result <file> [--now]",
            "ham say <runId> --status",
        ]),
        "new-session" => fixed(&["ham new-session <runId> [<text>] [--request <id>] [--no-wait]"]),
        "try-model" => {
            fixed(&["ham try-model <runId> <model> [<text>] [--request <id>] [--no-wait]"])
        }
        "finish" => fixed(&["ham finish <runId> [--request <id>] [--no-wait]"]),
        "continue" => fixed(&[
            "ham continue <runId> [<text>] [--repo cc:<name> | --s3-only] [options]",
            "ham continue <runId> --review [<text>] [options]",
            "ham continue <runId> --review --head <commit> [<text>] [options]",
            "ham continue --ref <key> [<text>] [--repo cc:<name> | --s3-only] [options]",
        ]),
        "resume" => fixed(&[
            "ham resume <runId> [--dry-run]",
            "ham resume --all [--dry-run]",
        ]),
        "review" => fixed(&[
            "ham review <runId> [--spec FILE]",
            "ham review <runId> --findings [--spec FILE]",
        ]),
        "update" => fixed(&[
            "ham update --check [--json]",
            "ham update [--yes] [--no-wait | --wait <minutes>]",
        ]),
        _ => Vec::new(),
    }
}

/// What a command says besides its summary.
fn about(name: &str) -> &'static str {
    match name {
        "runs" => ABOUT_RUNS,
        "decisions" => ABOUT_DECISIONS,
        "costs" => ABOUT_COSTS,
        "watch" => ABOUT_WATCH,
        "cancel" => ABOUT_CANCEL,
        "models" => ABOUT_MODELS,
        "pr" => ABOUT_PR,
        "pull" => ABOUT_PULL,
        "clone" => ABOUT_CLONE,
        "emptied" => ABOUT_EMPTIED,
        "push" => ABOUT_PUSH,
        "link" => ABOUT_LINK,
        "tag" => ABOUT_TAG,
        "risk" => ABOUT_RISK,
        "doctor" => ABOUT_DOCTOR,
        "rules" => ABOUT_RULES,
        "config" => ABOUT_CONFIG,
        "engine" => ABOUT_ENGINE,
        "say" => ABOUT_SAY,
        "new-session" => ABOUT_NEW_SESSION,
        "try-model" => ABOUT_TRY_MODEL,
        "finish" => ABOUT_FINISH,
        "continue" => ABOUT_CONTINUE,
        "resume" => ABOUT_RESUME,
        "review" => ABOUT_REVIEW,
        "lifecycle" => ABOUT_LIFECYCLE,
        "update" => ABOUT_UPDATE,
        _ => "",
    }
}

type Section = (String, Vec<(String, &'static str)>);

/// The option sections of a command: its own options, and `--json` last.
fn sections(name: &str) -> Vec<Section> {
    let one = |heading: &str, items: &[(&str, &'static str)]| -> Section {
        (heading.to_string(), labelled(items))
    };
    let json = || one("Options of every command:", &[JSON_OPTION]);
    let with_json = |items: &[(&str, &'static str)]| -> Vec<Section> {
        let mut all = labelled(items);
        all.push((JSON_OPTION.0.to_string(), JSON_OPTION.1));
        vec![("Options:".to_string(), all)]
    };
    match name {
        "runs" => with_json(&[
            ("--probes", OPT_RUNS_PROBES),
            ("--no-runway", OPT_RUNS_NO_RUNWAY),
            ("--ref <key>", OPT_RUNS_REF),
            ("--q <text>", OPT_RUNS_Q),
        ]),
        "watch" => with_json(&[
            ("--no-download", OPT_WATCH_NO_DOWNLOAD),
            ("--once", OPT_WATCH_ONCE),
            ("--events", OPT_WATCH_EVENTS),
            ("--tail <n>", OPT_WATCH_TAIL),
            ("--session <name>", OPT_WATCH_SESSION),
            ("--oldest", OPT_WATCH_OLDEST),
            ("--until <kind>[,<kind>...]", OPT_WATCH_UNTIL),
            ("--no-progress-after <minutes>", OPT_WATCH_NO_PROGRESS),
            ("--heartbeat <seconds>", OPT_WATCH_HEARTBEAT),
            ("--stale-after <seconds>", OPT_WATCH_STALE_AFTER),
            ("--ack <runId>:<transitionId>", OPT_WATCH_ACK),
        ]),
        "resume" => with_json(&[("--all", OPT_RESUME_ALL), ("--dry-run", OPT_RESUME_DRY_RUN)]),
        "review" => with_json(&[
            ("--spec FILE", OPT_REVIEW_SPEC),
            ("--findings", OPT_REVIEW_FINDINGS),
        ]),
        "update" => with_json(&[
            ("--check", OPT_UPDATE_CHECK),
            ("--yes, -y", OPT_UPDATE_YES),
            ("--no-wait", OPT_UPDATE_NO_WAIT),
            ("--wait <minutes>", OPT_UPDATE_WAIT),
        ]),
        "cancel" => with_json(&[("--discard", OPT_CANCEL_DISCARD)]),
        "decisions" => with_json(&OPTS_DECISIONS),
        "pr" => with_json(&OPTS_PR_CLOSE),
        "risk" => with_json(&OPTS_RISK),
        "costs" => with_json(&[
            ("--by run|model|day", OPT_COSTS_BY),
            ("--since <day>", OPT_COSTS_SINCE),
            ("--until <day>", OPT_COSTS_UNTIL),
        ]),
        "models" => with_json(&[("--server", OPT_MODELS_SERVER)]),
        "pull" => with_json(&[
            ("--artifact zip|partial|evidence", OPT_PULL_ARTIFACT),
            ("--artifact findings", OPT_PULL_FINDINGS),
            ("--snapshot", OPT_PULL_SNAPSHOT),
            ("--read-back <n>", OPT_PULL_READ_BACK),
            ("--before-refusal <notice id>", OPT_PULL_BEFORE_REFUSAL),
        ]),
        "push" => with_json(&[("--branch <name>", OPT_PUSH_BRANCH)]),
        "emptied" => with_json(&[("--base <file>", OPT_EMPTIED_BASE)]),
        "doctor" => with_json(&[("--catalog-max-age <hours>", OPT_DOCTOR_CATALOG_MAX_AGE)]),
        "say" | "new-session" | "try-model" => {
            let mut items: Vec<(&str, &'static str)> = REQUEST_OPTIONS.to_vec();
            items.push(("--text <text>", OPT_TEXT));
            if name == "say" {
                items.push(("--next", OPT_SAY_NEXT));
                items.push(("--now", OPT_SAY_NOW));
                items.push(("--model <id|alias>", OPT_SAY_MODEL));
                items.push(("--check-result <file>", OPT_SAY_CHECK_RESULT));
                items.push(("--status", OPT_SAY_STATUS));
            }
            with_json(&items)
        }
        "finish" => with_json(&REQUEST_OPTIONS),
        "continue" => {
            let mut items: Vec<(&str, &'static str)> = vec![
                ("--repo cc:<name>", TARGET_REPO),
                ("--s3-only", TARGET_S3_ONLY),
                ("--text <text>", OPT_TEXT),
                ("--review", OPT_REVIEW),
                ("--head <commit>", OPT_REVIEW_HEAD),
                ("--ref <key>", OPT_CONTINUE_REF),
                ("--no-carry", OPT_NO_CARRY),
            ];
            items.extend(RUN_OPTIONS.iter().filter(|(l, _)| {
                ![
                    "--direct",
                    "--base <ref>",
                    "--check",
                    // Issue 1354: a follow-up takes --check-wait; its row is the start's, and the continue list leaves out every row that
                    // reads --check so that the start's --check is never read as an option of continue.
                    "--check-wait <minutes>",
                    "--ref <tracker>:<key>",
                ]
                .contains(l)
            }));
            with_json(&items)
        }
        "rules" => vec![
            one(
                "Options of ham rules init:",
                &[
                    ("--pack lifecycle|none", OPT_RULES_PACK),
                    ("--skills-as-rules", OPT_RULES_SKILLS_AS_RULES),
                    ("--skills", OPT_RULES_SKILLS),
                    ("--no-skills", OPT_RULES_NO_SKILLS),
                ],
            ),
            one(
                "Options of ham rules show:",
                &[
                    ("--rules <path>", OPT_RULES_SHOW_RULES),
                    ("--no-rules", OPT_RULES_SHOW_NO_RULES),
                    ("--continue <file>", OPT_RULES_SHOW_CONTINUE),
                    ("--skills <dir>", OPT_RULES_SHOW_SKILLS),
                    ("--no-skills", OPT_RULES_SHOW_NO_SKILLS),
                ],
            ),
            json(),
        ],
        "config" => vec![
            one(
                "Options of ham config check:",
                &[("--strict", OPT_CONFIG_STRICT)],
            ),
            one(
                "Options of ham config migrate:",
                &[("--dry-run", OPT_CONFIG_DRY_RUN)],
            ),
            json(),
        ],
        "engine" => vec![
            one(
                "Options of ham engine <name> import:",
                &[("--replace", OPT_ENGINE_REPLACE)],
            ),
            json(),
        ],
        "lifecycle" => vec![
            one(
                "Options of ham lifecycle init:",
                &[("--kiro", OPT_LIFECYCLE_KIRO)],
            ),
            json(),
        ],
        _ => with_json(&[]),
    }
}

/// The help of one command: its forms, what it does and its options. `None` for a word that is no subcommand.
pub fn command_text(name: &str) -> Option<String> {
    let entry = subcommand(name)?;
    let mut o = String::from("Usage:\n");
    for form in forms(entry.name) {
        o.push_str(&format!("  {form}\n"));
    }
    o.push('\n');
    let summary = format!("{}. {}", entry.help, about(entry.name));
    paragraph(&mut o, 0, summary.trim());
    for (heading, items) in sections(entry.name) {
        o.push_str(&format!("\n{heading}\n"));
        rows(&mut o, 2, &items);
    }
    Some(o)
}
