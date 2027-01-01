//! The `ham` command surface.
//!
//! `ham "<prompt>" --repo cc:<name> --direct` (or `--new-repo cc:<name>`, or `--s3-only`) starts a run; every other form is a
//! subcommand. `--json` is accepted anywhere. [`Invocation::to_argv`] renders the canonical argv, which [`parse`] reads
//! back unchanged. Parse errors start with `usage:` and map to exit code 2.
//!
//! Where the documents leave a spelling open, this parser fixes it:
//! - `--prompt <text>` is an alternative to the positional prompt, for prompts that start with
//!   `-` or equal a subcommand name. Issue 1331: `--prompt-file <path>` and `--prompt -` (standard input) name where the client reads a
//!   prompt longer than one argument can be; the parser reads nothing and records the source in [`DirectArgs::prompt_from`].
//! - `clone <runId> [dir]` downloads the run's zip like `pull` and turns its `repo.bundle` into a local
//!   git repository in `dir` (default `./<repo name>`); the work is `ham::clone`.
//! - `push <runId> <git-url> [--branch <name>]` builds that repository in a temporary directory and pushes the run's
//!   branch to the URL with the user's own git. A URL that carries a credential is a usage error that never repeats it
//!   (`crate::push`).

use crate::push::{check_branch, check_git_url, mask_userinfo};
use harness_protocol::direct::{
    BasePin, ComputeMode, MAX_SLICES, ReadRepo, check_fetch_base, check_fetch_run,
    check_read_repos, clone_base, parse_base_pin,
};
use harness_protocol::target::RepoTarget;
use std::collections::BTreeMap;
use std::fmt;

/// Subcommand names; a first argument equal to one of these is never a prompt.
pub const SUBCOMMANDS: &[&str] = &[
    "runs",
    "decisions",
    "costs",
    "watch",
    "cancel",
    "models",
    "pr",
    "pull",
    "clone",
    "push",
    "link",
    "tag",
    "risk",
    "emptied",
    "doctor",
    "rules",
    "config",
    "engine",
    "say",
    "new-session",
    "try-model",
    "finish",
    "continue",
    "resume",
    "review",
    "lifecycle",
    "update",
];

/// Issue 1201: what the terminal app's chat box answers a `--check` line with: the check runs from a shell, and the box starts nothing for it.
pub const CHECK_IN_A_SHELL: &str = "--check runs from a shell: ham \"<prompt>\" <target> --direct --check asks the stage about the start and starts nothing";

/// Issue 567: the New run form does not take `--tag` yet, so a start line with tags typed in the chat box opens no form that would drop
/// them: it is refused with this sentence.
pub const TAG_IN_A_SHELL: &str = "--tag runs from a shell for now: the New run form does not take tags yet; start the run from a shell with ham \"<prompt>\" <target> --direct --tag kind:value, or open the form without --tag and add the tags with /tag once the run has started";

#[derive(Clone, Debug, PartialEq)]
pub struct Invocation {
    pub json: bool,
    pub command: Command,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// `ham "<prompt>" --repo ... --direct --model <id>`: the prompt, one model and the user's rules go to Cline.
    StartDirect(DirectArgs),
    /// `ham "<prompt>" <target> --direct --check` (issue 1201): the start's own arguments, sent to the stage's check of a start, which answers every
    /// repository refusal the start would get; nothing is started, uploaded or switched.
    CheckStart(DirectArgs),
    /// `ham rules init|edit|show`: the user's rules files.
    Rules(RulesCommand),
    /// `ham lifecycle init <dir>`: the lifecycle pack (`AGENTS.md` and its skills) copied into a repository.
    Lifecycle(LifecycleCommand),
    /// `ham continue <runId> [<text>] [--repo cc:<name> | --s3-only]`: a new run that starts from the code a finished run
    /// delivered. The `DirectArgs` carry `continue_from`; an empty `prompt` means the client opens the editor for the text. The second member is
    /// the target the person named: `Some` wins; `None` means the new run goes where the source run went (the client reads the source run's
    /// target before it starts anything), and `DirectArgs.target` is then only the zip-alone placeholder the client overwrites.
    Continue(DirectArgs, Option<TargetArg>),
    /// `ham resume <runId>` or `ham resume --all [--dry-run]`: runs that stopped delivered (`paused`, `stalled`) go on as new runs from the
    /// code they delivered, with the request they were started with. `--all` takes every such run of the list that was not resumed already;
    /// `--dry-run` prints the plan and starts nothing.
    Resume {
        run_id: Option<String>,
        all: bool,
        dry_run: bool,
    },
    /// `ham config [get [<key>]|set <key> <value>|unset <key>|show|check [--strict]|edit|docs]`: the one config file, including
    /// `default_model`, and the verbs that read and repair it.
    Config(ConfigCommand),
    /// `ham engine <name> init|show|check|edit|set <key> <value>|unset <key>|import <file> [--replace]`: the settings file of one engine,
    /// `~/.config/ham/engines/<name>.toml` (the configuration program). The engine name is an argument; the parser names no engine.
    Engine(EngineCommand),
    /// `ham runs [--probes] [--no-runway]`: `probes` also lists the runs a probe wrote
    /// (`kind: probe`), which are left out by default.
    Runs {
        probes: bool,
        /// Issue 1263: `--no-runway` leaves out the runway line of standard error and the `runway` member of `--json`.
        no_runway: bool,
    },
    /// `ham runs --ref <key> [--probes]`: only the runs of one ticket (`<key>` or `<tracker>:<key>`), oldest first, matched
    /// exactly on each row's `externalRef`. No runway: the list is one ticket's history.
    TicketRuns {
        ticket: crate::ticket::TicketRef,
        probes: bool,
    },
    /// `ham runs --q <text> [--probes]` (issue 1299): only the runs the list's server filter `q` passes, newest first, read from every
    /// backend with that filter. `q` is the text as the service reads it (blanks collapsed, checked by [`crate::run_index::RunFilter`]).
    /// No runway: the list is a search, not the deployment's queue.
    RunsMatching {
        q: String,
        probes: bool,
    },
    /// `ham watch [<runId>] [--no-download] [--once]`: follows the run (the newest when none is named) until it ends and downloads its zip.
    Watch {
        run_id: Option<String>,
        /// Issue 1068: `--no-download`: follow the run in lines until it ends and download nothing; the exit code is still the run's.
        no_download: bool,
        /// Issues 1079 and 1125: `--once`: read the run once, print the line a follow prints first, download nothing and return with the
        /// code of the run's status.
        once: bool,
    },
    /// `ham watch [<runId>] --events [--tail <n>]` ([`WATCH_EVENTS_FORM`], issue 1364): read the run (the newest when none is named)
    /// once, print the progress-feed events it recorded so far (the newest `tail` when given) and then what `--once` prints, and return
    /// with the code of the run's state. Nothing is followed and nothing is downloaded; `--once` and `--no-download` beside it change
    /// nothing.
    WatchEvents {
        run_id: Option<String>,
        /// `--tail <n>`: only the newest n events, n a whole number of 1 or more; more than the run has prints them all.
        tail: Option<usize>,
    },
    /// `ham watch --session <name> [--once] [--heartbeat <seconds>] [--stale-after <seconds>]` and `ham watch --session <name> --ack
    /// <runId>:<transitionId>` (issue 1245): every run of a coordinator's watch session, read from the stage alone, and the transitions no
    /// reader acknowledged; `--ack` records one on the stage. `ham watch [<runId>]` stays [`Command::Watch`].
    WatchSession(WatchSessionArgs),
    Cancel {
        run_id: String,
        /// `--discard`: stop the run now and deliver nothing (the service's `?discard=true`). Without it the cancel keeps the
        /// work: the service records it and the run delivers what exists.
        discard: bool,
    },
    /// `ham models`: the supported models (`engine/catalog/models.json`) with the default marked, offline.
    Models,
    /// `ham models --server`: the list the direct stage serves (`GET /v1/direct/models`), with its default marked.
    ModelsServer,
    Pr {
        run_id: String,
    },
    PrClose(PrClose),
    Pull {
        run_id: String,
        artifact: PullArtifact,
    },
    /// `ham clone <runId> [dir]`: the delivered zip's `repo.bundle` as a local git repository in `dir`.
    Clone {
        run_id: String,
        dir: Option<String>,
    },
    /// `ham emptied <older copy> <newer copy> [--base <file>]`: two copies of a run's work that `ham pull` downloaded, compared on this
    /// machine; the files that are empty in the newer one and were not in the older one are listed. `base` names the repository the run started
    /// from when it is not beside a copy as `<runId>-base.bundle`. The work is `ham::emptied`.
    Emptied {
        older: String,
        newer: String,
        base: Option<String>,
    },
    /// `ham decisions [--all] [--download <file>]` (issue 1262): the open decision records of the user's runs, needed-by time first, only
    /// those that can still be acted on unless `all` (issue 1542); `--download` writes the list to one Markdown file and writes nothing
    /// else. The global `--json` prints the list as JSON.
    Decisions {
        all: bool,
        download: Option<String>,
    },
    /// `ham costs [--by run|model|day] [--since <day>] [--until <day>]` (issue 21): the stage's cost totals of the user's runs, grouped by
    /// model unless `--by` says otherwise, for the runs created from `since` to `until` (UTC days, `YYYY-MM-DD`, both inclusive). The
    /// global `--json` prints the stage's answer.
    Costs {
        by: crate::costs::CostsBy,
        since: Option<String>,
        until: Option<String>,
    },
    /// `ham push <runId> <git-url> [--branch <name>]`: the run's branch, built from the delivered zip, pushed to `url` with the user's
    /// own git. `branch` is the remote branch name; `None` means the run's own branch (`harness/<runId>`).
    Push {
        run_id: String,
        url: String,
        branch: Option<String>,
    },
    Link {
        run_id: String,
    },
    /// `ham tag <runId> <tag>...` (issue 1315): one edit of the person's tags on one run, with the words and rules of `/tag`: `kind:value`,
    /// `+kind:value` or a bare word adds, `-kind:value` removes. `add` and `remove` hold the tags in their normal form, each once; the parser
    /// refuses a line that `/tag` would refuse ([`TAG_USAGE`] when it holds no tag).
    Tag {
        run_id: String,
        add: Vec<String>,
        remove: Vec<String>,
    },
    /// `ham risk record <runId> <accept|override|revert> [--reason <text>] [--hotfix-run <runId>]` and `ham risk calibration`: a
    /// reviewer's decision on a run's advisory risk report, recorded on the stage, and the count of the caller's decisions with the
    /// activation gate of the `[risk]` settings, which enforces nothing.
    Risk(RiskCommand),
    /// `ham doctor [--catalog-max-age <hours>]`: the setup checks. With the option, a newest model smoke record older than that many whole
    /// hours (1 or more) is a warning; without it the age is only stated.
    /// The registry's usage text for `doctor` stays empty on purpose, so that `/doctor` keeps running at once
    /// from the popup instead of waiting for arguments.
    Doctor {
        catalog_max_age_hours: Option<u64>,
    },
    /// `ham update [--check] [--yes] [--no-wait] [--wait <minutes>]`: the newest version on the main branch of the update source
    /// (`update_source`), the changes between, and the update of the backend and then the client through that commit's `setup.sh --update`,
    /// after the caller's active runs have ended. `check` only shows; `wait_minutes` is the limit of the wait (1 to 1440; `None` is 60).
    Update {
        check: bool,
        yes: bool,
        no_wait: bool,
        wait_minutes: Option<u32>,
    },
    /// `ham say <runId> '<text>'`: answer the run's open "Cline needs you" question with a message into the same Cline
    /// session. With `next` (`--next`) or `now` (`--now`) the text goes instead as a message to an active run with no open question,
    /// after the current turn or as an interrupt of it (issue 1123); never both, and never with `request_id`. `text` is `-` when the
    /// caller is to read standard input.
    Say {
        run_id: String,
        text: String,
        request_id: Option<String>,
        no_wait: bool,
        next: bool,
        now: bool,
        /// Issue 1281: `--model <id|alias>`: the run's next turn runs on this model (a message; `--next` unless `--now` is given).
        model: Option<String>,
        /// Issue 1393: `--fetch-branch <branch>`: the session gets this branch of the run's own repository as `origin/<branch>` before the
        /// message (a message; `--next` unless `--now` is given).
        fetch_branch: Option<String>,
        /// Issue 1354: `--check-result <file>`: the file holds the JSON of a check result (`CheckResult`), sent as the message's `check`
        /// member (a message; `--next` unless `--now` is given).
        check_result: Option<String>,
    },
    /// Issue 1233: `ham say <runId> --status`: the messages the user sent to the run, each with the state and the reason the control plane
    /// stored, also after the run has ended. It reads and sends nothing.
    MessageStatus {
        run_id: String,
    },
    /// `ham new-session <runId> ['<text>']`: answer with a fresh Cline session on the same files, the user's text optional.
    NewSession {
        run_id: String,
        text: Option<String>,
        request_id: Option<String>,
        no_wait: bool,
    },
    /// `ham try-model <runId> <model> ['<text>']`: answer by switching to another model the question offers (an id or an alias).
    TryModel {
        run_id: String,
        model: String,
        text: Option<String>,
        request_id: Option<String>,
        no_wait: bool,
    },
    /// `ham finish <runId>`: answer by finishing the run with what exists.
    Finish {
        run_id: String,
        request_id: Option<String>,
        no_wait: bool,
    },
    /// Issue 1349: `ham review <runId> [--spec FILE]` starts the review group of the run (`crate::review_group`): one read-only review run per
    /// lane of the spec and, on a repeat, the skeptic of each lane that delivered. With `findings` (`--findings`) it starts nothing and prints
    /// the group's findings with the skeptics' verdicts, or INCOMPLETE. `spec` is the path `--spec` names; the client reads it, the parser
    /// does not.
    Review {
        run_id: String,
        spec: Option<String>,
        findings: bool,
    },
}

/// The two forms of `ham risk`.
#[derive(Clone, Debug, PartialEq)]
pub enum RiskCommand {
    /// `record <runId> <accept|override|revert> [--reason <text>] [--hotfix-run <runId>]`: an `override` and a `revert` hold a reason with
    /// text, which the parser checked before any call.
    Record {
        run_id: String,
        decision: harness_protocol::risk_decision::RiskDecisionKind,
        reason: Option<String>,
        hotfix_run_id: Option<String>,
    },
    /// `calibration`: the counts of the caller's runs with a decision and the gate line.
    Calibration,
}

/// Issue 763: the forms of `ham risk`, the text of every refusal of its words.
pub const RISK_USAGE: &str = "ham risk record <runId> <accept|override|revert> [--reason <text>] [--hotfix-run <runId>] records a decision on a run's risk report; ham risk calibration counts your decisions";

/// Issue 1544: `ham pr close`: closes the open pull requests of ended runs, or lists them without `yes`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrClose {
    pub older_than_days: u64,
    /// The one CodeCommit repository to look in; `None` for every repository of the stage's allowlist.
    pub repo: Option<String>,
    pub yes: bool,
}

pub const PR_CLOSE_USAGE: &str = "ham pr close --older-than <days> [--repo cc:<name>] [--yes] takes whole days, 0 or more, and a CodeCommit repository";

impl PrClose {
    fn argv(&self) -> Vec<String> {
        let mut line = format!("pr close --older-than {}", self.older_than_days);
        if let Some(name) = &self.repo {
            line.push_str(&format!(" --repo cc:{name}"));
        }
        if self.yes {
            line.push_str(" --yes");
        }
        line.split(' ').map(str::to_string).collect()
    }
}

fn parse_pr_close(s: Sub) -> Result<Command, ParseError> {
    let days = s.opt("--older-than").and_then(|d| d.parse().ok());
    let repo = s.opt("--repo").map(|r| parse_target("--repo", &r));
    match (days, repo.transpose()) {
        (Some(older_than_days), Ok(repo @ (None | Some(RepoTarget::CodeCommit { .. }))))
            if s.positional.len() == 1 =>
        {
            Ok(Command::PrClose(PrClose {
                older_than_days,
                repo: repo.map(|r| r.to_string()["cc:".len()..].to_string()),
                yes: s.has("--yes"),
            }))
        }
        _ => err(PR_CLOSE_USAGE),
    }
}

/// Issue 763: `ham risk` read from its words after the name. A missing reason of an `override` or a `revert` is refused in the service's
/// words ([`harness_protocol::risk_decision::REASON_REQUIRED`]) before any call; a hotfix run is a run id other than the run's own.
fn parse_risk(s: Sub) -> Result<Command, ParseError> {
    use harness_protocol::common::is_ulid;
    use harness_protocol::risk_decision::{REASON_REQUIRED, RiskDecisionKind};
    match s.positional.first().map(String::as_str) {
        Some("calibration") => {
            if s.positional.len() > 1 || !s.flags.is_empty() {
                return err(RISK_USAGE);
            }
            Ok(Command::Risk(RiskCommand::Calibration))
        }
        Some("record") => {
            let (Some(run_id), Some(word)) = (s.positional.get(1), s.positional.get(2)) else {
                return err(RISK_USAGE);
            };
            if !is_ulid(run_id) {
                return err(
                    "ham risk record takes the run id first (the id ham runs prints), then accept, override or revert",
                );
            }
            let Some(decision) = RiskDecisionKind::parse(word) else {
                return err(RISK_USAGE);
            };
            let reason = s.opt("--reason");
            if decision.needs_reason() && reason.as_deref().is_none_or(|r| r.trim().is_empty()) {
                return err(REASON_REQUIRED);
            }
            let hotfix_run_id = s.opt("--hotfix-run");
            if hotfix_run_id
                .as_deref()
                .is_some_and(|h| !is_ulid(h) || h == run_id)
            {
                return err(
                    "--hotfix-run names a later run of yours: a run id other than this run's",
                );
            }
            Ok(Command::Risk(RiskCommand::Record {
                run_id: run_id.clone(),
                decision,
                reason,
                hotfix_run_id,
            }))
        }
        _ => err(RISK_USAGE),
    }
}

/// Target flag of a new run: exactly one of `--repo`, `--new-repo`, `--s3-only`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TargetArg {
    Repo(RepoTarget),
    NewRepo(RepoTarget),
    S3Only,
}

/// Issue 1331: where the client reads the prompt of a start that is longer than one argument may be (131,072 bytes on Linux).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptFrom {
    /// `--prompt-file <path>`: the text of this file.
    File(String),
    /// `--prompt -`: standard input, to its end.
    Stdin,
}

impl PromptFrom {
    /// The source in the words of a refusal: `--prompt-file <path>` or `standard input (--prompt -)`.
    pub fn words(&self) -> String {
        match self {
            PromptFrom::File(path) => format!("--prompt-file {path}"),
            PromptFrom::Stdin => "standard input (--prompt -)".to_string(),
        }
    }
}

/// Issue 1331: what the message box answers a start, a check or a follow-up with when its line reads the prompt from a file or from standard
/// input: the box has no standard input and its New run form has no place for a file.
pub const PROMPT_SOURCE_IN_A_SHELL: &str = "--prompt-file and --prompt - run from a shell: the message box has no standard input and opens no form for a file; start the run from a shell with ham --prompt-file <path> <target> --direct, or cat <path> | ham --prompt - <target> --direct";

/// Issue 1331 review: the refusal of a new run's or a `--check` start's prompt given as the text `-`. `--prompt -` reads standard input, so no
/// argv would give that text back (`to_argv` is canonical); the prompt word, the New run form and the message box refuse it with this sentence.
/// A follow-up keeps its text `-` (`--text -`).
pub const LONE_DASH_PROMPT: &str = "a prompt of a lone - is not sent as text: --prompt - reads the prompt from standard input and --prompt-file <path> reads it from a file";

/// Issue 1331: how a start line gave its prompt, for the refusal of a line that gives it twice.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Given {
    Word,
    Text,
    FollowUpText,
    File,
    Stdin,
}

impl Given {
    fn words(self) -> &'static str {
        match self {
            Given::Word => "a prompt as a word",
            Given::Text => "--prompt <text>",
            Given::FollowUpText => "--text",
            Given::File => "--prompt-file",
            Given::Stdin => "--prompt -",
        }
    }

    fn reads(self) -> bool {
        matches!(self, Given::File | Given::Stdin)
    }
}

/// Records that the line gives its prompt the way `new`, or refuses a line that gave it already. Two ways of giving it as text keep the
/// refusals they had before issue 1331; a file or standard input beside any other way names both.
fn give_prompt(slot: &mut Option<Given>, new: Given, mode: StartMode) -> Result<(), ParseError> {
    let Some(old) = slot.replace(new) else {
        return Ok(());
    };
    if !old.reads() && !new.reads() {
        return err(match (new, mode) {
            (Given::Word, StartMode::Continue) => {
                "ham continue takes one text for the coding agent; quote it"
            }
            (Given::Word, StartMode::New) => "a new run takes one prompt; quote it",
            _ => "the prompt is given twice",
        });
    }
    if old == new {
        return err(format!(
            "the prompt is given twice: {} twice; give it once",
            new.words()
        ));
    }
    err(format!(
        "the prompt is given twice: {} and {}; give it one way: the text itself, a file with --prompt-file <path>, or standard input with --prompt -",
        old.words(),
        new.words()
    ))
}

/// Options of a direct run. A path option holds a path; the caller reads the files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectArgs {
    /// The prompt as text: the positional word, `--prompt <text>` or `--text` of a follow-up. Empty while [`DirectArgs::prompt_from`] names
    /// where the client reads it (issue 1331), and for a follow-up that opens the editor.
    pub prompt: String,
    /// Issue 1331: `--prompt-file <path>` or `--prompt -` (standard input). The parser reads nothing; `crate::prompt_source::fill_invocation`
    /// reads the text into [`DirectArgs::prompt`] and clears this before the configuration, a credential or the network is read. `None` for a
    /// prompt given as text.
    pub prompt_from: Option<PromptFrom>,
    pub target: TargetArg,
    pub base: Option<String>,
    /// `--model <id|alias>` as typed; `None` means the user's default (`HAMH_MODEL`, then `config.toml`'s `default_model`, then
    /// Claude Opus 5.5). control-api refuses any id that is not a selectable `models.json` row.
    pub model: Option<String>,
    /// `--model-region <region>` (issue 1502): the inference Region of the run's model. `None` leaves `run.model_region` of the file, then the
    /// model's first Region; a follow-up keeps the Region of the run it continues.
    pub model_region: Option<String>,
    /// `--rules <path>`: a directory of rule files, or one `.md` file, instead of `~/.config/ham/rules/`.
    pub rules: Option<String>,
    /// `--no-rules`: start with no rules (without it, a missing or empty rules directory stops the run).
    pub no_rules: bool,
    /// `--continue <file>`: a nudge file instead of `~/.config/ham/continue.md`.
    pub continue_file: Option<String>,
    /// `--test-command <file>`: the run's own test command file for the clean-checkout test report, in the form of `.ham/test-command`; `ham`
    /// reads it, checks it and sends its text as the request's `testCommand`, which the worker runs in place of the tree's
    /// `.ham/test-command` and every other source for that run.
    pub test_command_file: Option<String>,
    /// `--input-wait <minutes>` (0 to 43200): how long the run waits for the user's answer when Cline needs input. `None` means the
    /// weaker layers decide (`HAMH_INPUT_WAIT`, `input_wait_minutes` in `config.toml`, then 30 minutes in the TUI and none elsewhere);
    /// `Some(0)` asks for no wait.
    pub input_wait: Option<u32>,
    /// `--skills <dir>`: a directory of skill folders instead of `~/.config/ham/skills/`.
    pub skills: Option<String>,
    /// `--no-skills`: send no skills (`--no-rules` without `--skills` also sends none).
    pub no_skills: bool,
    /// `ham continue <runId>`: the finished run whose delivered code the run starts from. Never set by a new run's options.
    pub continue_from: Option<String>,
    /// `--goal on|off`: the goal loop of the engine's goal plugin. `None` leaves the stage default, which is on;
    /// `Some(false)` sends `goal: {"enabled": false}` and agentd then places nothing for the plugin and starts no loop.
    pub goal: Option<bool>,
    /// `--research` (`Some(true)`) or `--no-research` (`Some(false)`): the research route. `None` leaves the stage default, which
    /// is on where the stage has the route and off where it has none.
    pub research: Option<bool>,
    /// `--allow-third-party`: a delivered copy of a stored third-party file passes with a finding instead of ending the run
    /// without a zip.
    pub allow_third_party: bool,
    /// `--allow-attached-secrets` (issue 1400): the run goes on when the scan of the files of `--attach` finds a line the delivery's secret
    /// scan would flag; the findings are kept as a notice. The request carries `allowAttachedSecrets: true` only when it is given.
    pub allow_attached_secrets: bool,
    /// `--attach <file>`, repeatable: files of the user's own that Cline reads as context. The caller reads them
    /// (`crate::attachments::read_files`).
    pub attach: Vec<String>,
    /// `--keep-uploads` (issue 1157): the files of `--attach` that `ham` uploads stay in the stage's bucket after the run ends; without it
    /// the stage deletes them at the run's end. The request carries `keepUploads: true` only when it is given.
    pub keep_uploads: bool,
    /// `--read cc:<name>[@<branch>]`, repeatable (issue 1082): repositories of the stage the run reads besides its own, in the order given and
    /// checked with `check_read_repos`. They become the request's `readRepos`; nothing of them is delivered.
    pub read: Vec<ReadRepo>,
    /// `--fetch-branch <branch>`, repeatable (issue 1193): branches of the run's own repository (`--repo cc:<name>`) whose history the
    /// session's clone gets as `origin/<branch>`, in the order given and checked with `check_fetch_run` (the target and the base branch). They become the request's
    /// `fetchBranches`; nothing of them is delivered except what the coding agent merges into its own branch.
    pub fetch_branches: Vec<String>,
    /// `--compute auto|microvm|instances`: the kind of machine the session runs on, for this run. `None` leaves `run.compute` of the file,
    /// then the stage: its own policy, and the rule for Rust work.
    pub compute: Option<ComputeMode>,
    /// `--container-signals <signals>` (issue 1165): the container signals of this run, as entries in their normal form (an empty list for `none`),
    /// checked with `container_signals::parse_setting` at the parse. `None` leaves `run.container_signals` of the file, then the stage's built-in
    /// list. The option never writes the file, so it changes no other run.
    pub container_signals: Option<Vec<String>>,
    /// `--max-run-hours <hours>`: the most hours this run may take in all, across the sessions it renews. `None` leaves `run.max_run_hours`
    /// of the file, then the stage's own 24 hours.
    pub max_run_hours: Option<u32>,
    /// `--stall-window-minutes <minutes>`: the window of the stall rule `round-no-progress` for this run, in whole minutes within the bounds of
    /// `run.stall_window_minutes`. `None` leaves the key of the file, then the stage's own 20 minutes. It needs the goal loop: `--goal off` with
    /// it is a usage error, and `run.goal = false` of the file with it is refused by `request::resolve_run_settings`.
    pub stall_window_minutes: Option<u32>,
    /// `--command-grace-minutes <minutes>` (issue 1234): the grace of a running command for this run, in whole minutes within the bounds of
    /// `run.command_grace_minutes` (0 to 1440; 0 looks for no command). `None` leaves the key of the file, then the stage's own 120 minutes.
    /// The stall window stays as it is. It needs the goal loop, as `--stall-window-minutes` does.
    pub command_grace_minutes: Option<u32>,
    /// `--silence-minutes <minutes>` (issue 1355): the run's own silence limit, in whole minutes within the bounds of `run.silence_minutes`
    /// (1 to 60). `None` leaves the key of the file, then the stage's value. It needs no goal loop.
    pub silence_minutes: Option<u32>,
    /// `--check-wait <minutes>` (issue 1354): the most minutes the run waits at its last seal for one check result from its owner, 0 (no hold)
    /// to [`MAX_INPUT_WAIT_MINUTES`]. `None` leaves `run.check_wait_minutes` of the file; unset there too, the run holds for none.
    pub check_wait: Option<u32>,
    /// `--context <n|max>` or `--context <model>=<n|max>` (issue 16): the context window of this run, which sets `context.window_tokens` of the
    /// engine settings over the key of the engine file for this run only. `None` leaves the file's key.
    pub context: Option<RunContext>,
    /// `--engine <name>`: the engine of this run, an id of `crate::engines` in lower case. `None` leaves `default_engine` of the file, then
    /// the default engine.
    pub engine: Option<String>,
    /// `--provider-sharing on|off`: agree, for this run, to AWS data review for a model that needs it (`sharing::MEANING`).
    /// `None` leaves `run.provider_sharing` of the file, then off.
    pub provider_sharing: Option<bool>,
    /// Issue 1145: `--start-at <time>` or `--after <runId>`: the stage holds the run and starts it at the time, or when the named run has
    /// delivered. `None` starts the run at once and sends the request an older client sends.
    pub start_when: Option<harness_protocol::api::v1::StartWhen>,
    /// Row R43: `--every <interval>` with `--start-at <time>` and `--until <time>`: the run repeats on a clock. The stage holds the first run
    /// until `firstAt` (the time of `--start-at`, else one interval from now) and, each time it starts a run of the series, holds the next.
    /// `None` sends no `schedule` member, the request an older client sends. `start_when` is `None` whenever this is `Some`.
    pub schedule: Option<harness_protocol::api::v1::Schedule>,
    /// Issue 1068: `--no-follow`: print the start line and return with the code of the run's status, without following the run or
    /// downloading its zip. Not a member of the request.
    pub no_follow: bool,
    /// `--session <name>` (issue 1245): the session of a coordinator's watch this run joins, checked with
    /// `harness_protocol::session_watch::check_watch_session` at the parse. It becomes the request's `watchSession`; `None` sends no member.
    pub watch_session: Option<String>,
    /// `--tag <kind:value>`, repeatable: the person's tags of the run from its first second, in the order given, each in its normal
    /// form and each once, checked at the parse with the rules of a tag edit ([`check_start_tags`]). They become the request's `tags`, which the
    /// service stores as the tags the person added; empty sends no member.
    pub tags: Vec<String>,
    /// Issue 757: `--ref <tracker>:<key>` (and `--ref-url <address>`): the ticket the run is for, the request's `externalRef`. A new run names
    /// the tracker; `ham continue --ref <key>` names a key in place of the run id, and the client continues the newest delivered run of it
    /// (`continue_from` is then `None` until the client has read the list). `None` sends no member.
    pub ticket: Option<crate::ticket::TicketRef>,
    /// Issue 1209: `--review` (only with `ham continue <runId>`): a review run of the run it continues. The client reads that run's head route,
    /// sends the zip-only target, the delivered head, the review round off and the contract of `crate::review` before the text. Not a member
    /// of the request.
    pub review: bool,
    /// Issue 1503: `--head <commit>` (only with `--review`): the later commit of the run's own repository that is reviewed, 40 lowercase hex
    /// characters (`crate::review::parse_head`). `None` reviews the head the run delivered. Not a member of the request: the client turns it
    /// into the run's own branch pinned to the commit.
    pub review_head: Option<String>,
    /// Issue 1399: `--no-carry` (only with `ham continue <runId>`): the new run keeps nothing of the run it continues, neither its `--read`
    /// repositories nor its compute choice, and `ham` writes none of the sentences of `crate::continue_inputs`. Not a member of the request.
    pub no_carry: bool,
    /// Issue 773: `--test-account` (`Some(true)`) or `--no-test-account` (`Some(false)`): ask, for this run, for the stage's test-account
    /// access, or do not ask whatever `run.test_account` says. `None` leaves the key of the file, then off. Only an ask sends the request's
    /// `testAccount: true`.
    pub test_account: Option<bool>,
}

/// `--context <n|max>` or `--context <model>=<n|max>` of one run (issue 16): the context window the run asks for and, in the second form, the
/// model the line names, which must be the run's model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunContext {
    /// The alias or id before `=`, as typed; `None` for the form without a model.
    pub model: Option<String>,
    /// The window, as the protocol's check of `context.window_tokens` read it.
    pub window: harness_protocol::direct::ContextWindow,
}

impl RunContext {
    /// The value as the option takes it: `200000`, `max`, `sonnet=200000`.
    pub fn word(&self) -> String {
        let window = match self.window {
            harness_protocol::direct::ContextWindow::Max => "max".to_string(),
            harness_protocol::direct::ContextWindow::Tokens(n) => n.to_string(),
        };
        match &self.model {
            Some(m) => format!("{m}={window}"),
            None => window,
        }
    }
}

/// The options of `ham watch --session` (issue 1245).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchSessionArgs {
    /// The session name, by the rule of `harness_protocol::session_watch::check_watch_session`.
    pub session: String,
    /// `--once`: one complete read, the outstanding transitions and a last line with the counts.
    pub once: bool,
    /// `--oldest` (issue 1251): read like a follow until the oldest outstanding transition of the session is settled, print it and
    /// return 0. Never with `--once` or `--ack`.
    pub oldest: bool,
    /// `--heartbeat <seconds>`: the seconds between two heartbeat lines of a follow (1 to 86,400); `None` is 60.
    pub heartbeat_s: Option<u32>,
    /// `--stale-after <seconds>`: the seconds without a complete read after which a follow says it is stale and exits 1 (1 to 86,400);
    /// `None` is 300.
    pub stale_after_s: Option<u32>,
    /// `--ack <runId>:<transitionId>`: record one acknowledgment on the stage and return.
    pub ack: Option<WatchAck>,
    /// `--until <kind>[,<kind>...]` (issue 1350): read like `--oldest` over the outstanding transitions of a named kind or whose notice is a
    /// blocker; print the oldest once it is settled and exit 0 for a named kind, 3 ([`crate::exit::TROUBLE`]) for an unnamed blocker. In
    /// the order given, each once; empty is no `--until`. Never with `--once`, `--oldest` or `--ack`.
    pub until: Vec<crate::session_watch::Kind>,
    /// `--no-progress-after <minutes>` (issue 1350), in seconds: the age of a run's newest session event (`progress` of its summary) from
    /// which the watch gives a `no_progress` transition; 1 to 1,440 minutes. `None` gives none.
    pub no_progress_after_s: Option<u32>,
}

/// One `--ack <runId>:<transitionId>` of `ham watch --session` (issue 1245): two ULIDs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchAck {
    pub run_id: String,
    pub transition_id: String,
}

/// The most seconds of `--heartbeat` and `--stale-after` (one day).
pub const MAX_WATCH_SECONDS: u32 = 86_400;

/// The form of the read of a run's events so far (issue 1364), for the help and the usage errors.
pub const WATCH_EVENTS_FORM: &str = "ham watch [<runId>] --events [--tail <n>]";

/// `ham `-relative form lines of the session watch (issues 1245, 1251, 1350), for the help and the usage errors.
pub const WATCH_SESSION_FORMS: [&str; 4] = [
    "ham watch --session <name> [--once] [--heartbeat <seconds>] [--stale-after <seconds>] [--no-progress-after <minutes>]",
    "ham watch --session <name> --oldest [--heartbeat <seconds>] [--stale-after <seconds>] [--no-progress-after <minutes>]",
    "ham watch --session <name> --until <kind>[,<kind>...] [--no-progress-after <minutes>] [--heartbeat <seconds>] [--stale-after <seconds>]",
    "ham watch --session <name> --ack <runId>:<transitionId>",
];

/// The most minutes of `--no-progress-after` (issue 1350): the bound of the session watch's seconds, in minutes.
pub const MAX_NO_PROGRESS_MINUTES: u32 = MAX_WATCH_SECONDS / 60;

/// The usage error of `--until no_progress` without a threshold (issue 1350): neither the switch nor `run.watch_no_progress_after_minutes`.
pub const NO_PROGRESS_NEEDS_THRESHOLD: &str = "no_progress needs a threshold: pass --no-progress-after <minutes> or set run.watch_no_progress_after_minutes";

/// `ham rules` subcommands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RulesCommand {
    /// Write the default rules file and `continue.md` where none exist, and install the lifecycle pack: its contract as the rule
    /// `10-lifecycle.md` and its eight skills in the skills directory. `ham rules init` and `ham rules init --pack lifecycle` parse to this and to
    /// `InitPack { Lifecycle, false, false }`, which install the same files.
    Init,
    /// `ham rules init --no-skills` (also `--pack lifecycle --no-skills`): the contract and the default rules without the skills, the
    /// install without the skills.
    InitNoSkills,
    /// `ham rules init --pack lifecycle [--skills-as-rules] [--skills]`: install a pack. The contract becomes the rule
    /// `10-lifecycle.md`; `skills_as_rules` also renders each skill body as a rule file (for measurement, and then no skills folder unless
    /// `skills` is also given); `skills` also installs the pack's skills in the skills directory, which later runs send (a bare
    /// `--pack lifecycle` installs them too).
    InitPack {
        pack: Pack,
        skills_as_rules: bool,
        skills: bool,
    },
    /// Open a rules file (`None`: `00-my-rules.md`; `continue`: the nudge file) in `$VISUAL`, `$EDITOR`, else `vi`.
    Edit { which: Option<String> },
    /// Print what the next run would send, with `--rules`/`--no-rules`, `--continue` and `--skills`/`--no-skills` read as a start line
    /// reads them (issue 1070).
    Show {
        rules: Option<String>,
        no_rules: bool,
        continue_file: Option<String>,
        skills: Option<String>,
        no_skills: bool,
    },
}

/// The packs `ham rules init --pack` installs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pack {
    /// The lifecycle pack v1 (`lifecycle/pack/` in this repository): the development flow as a contract and eight skills.
    Lifecycle,
    /// No pack: `ham rules init --pack none` writes the pointer-only default rules, the nudge file and the review file, and no file of a pack.
    None,
}

impl Pack {
    pub fn name(self) -> &'static str {
        match self {
            Pack::Lifecycle => "lifecycle",
            Pack::None => "none",
        }
    }
}

/// `ham lifecycle` subcommands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LifecycleCommand {
    /// Copy the pack into `dir`: `AGENTS.md` and `.agents/skills/`, and a `.kiro/skills` link with `kiro`.
    Init { dir: String, kiro: bool },
    /// `ham lifecycle story <file>`: the story check of `crate::story` on one file, advice that sends nothing and starts nothing.
    Story { file: String },
}

/// `ham config` subcommands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigCommand {
    /// Every key and its value.
    List,
    Get {
        key: String,
    },
    Set {
        key: String,
        value: String,
    },
    Unset {
        key: String,
    },
    /// Every key with the value in force, where it came from and when a change takes effect; then the settings the harness locks.
    Show,
    /// The checks of the file, nothing sent. `strict` makes a warning an error.
    Check {
        strict: bool,
    },
    /// Opens the user's editor on the file and checks what it left.
    Edit,
    /// The reference table of the keys.
    Docs,
    /// `ham config migrate [--dry-run]`: copies the files of the folder of the earlier command name into `~/.config/ham`; with `--dry-run` it
    /// only says what it would copy.
    Migrate {
        dry_run: bool,
    },
}

/// `ham engine <name> ...`: the settings file of one engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineCommand {
    /// The engine's id as the roadmap spells it. Only a plain word: it is a file name in `engines/`, never a path.
    pub engine: String,
    pub action: EngineAction,
}

/// The forms of `ham engine <name>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineAction {
    /// `ham engine <name>` with no action: says whether the engine can be chosen and how, and what its settings file offers. In the
    /// TUI, `/engine <name>` chooses the engine for the runs the session starts.
    Choose,
    /// Writes a template: `schema = 1` and every key commented out with what it takes.
    Init,
    /// The path, the size, the keys the next run would send, the SHA-256 of the file and the settings hash the card will show.
    Show,
    /// The checks of the file, nothing sent. Exit 2 when the file is refused.
    Check,
    /// Opens the user's editor on the file and checks what it left.
    Edit,
    Set {
        key: String,
        value: String,
    },
    Unset {
        key: String,
    },
    /// Validates `file` and copies it to the engine's file; refuses to replace an existing one without `replace`.
    Import {
        file: String,
        replace: bool,
    },
}

/// `ham pull --artifact` values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PullArtifact {
    Zip,
    Partial,
    Evidence,
    /// `--artifact findings` (issue 1209): the report of a review run (`ham continue <runId> --review`) out of its zip, and a record beside it
    /// that binds it to the reviewed run's base and delivered head. Read from the delivered zip, else the partial zip.
    Findings,
    /// `--snapshot`: the last snapshot bundle of a live run, saved by agentd about every 15 seconds while the files change. It is
    /// not an artifact of the run, so it is never chosen with `--artifact`.
    Snapshot,
    /// `--read-back <n>`: the files the service read back from the storage of session `n` after that session ended, whether
    /// the run went on from them or not. Like a snapshot they are no artifact of the run, and the option stands alone.
    ReadBack(u32),
    /// `--before-refusal <notice id>`: the last copy a session had saved before `ham` first saw the session's storage refuse
    /// a write, named by the id of the run's notice (an event id, as the notice printed it). The option stands alone.
    BeforeRefusal(String),
}

/// What `ham pull` says when `--before-refusal` comes with another option or without the id of a notice.
pub const BEFORE_REFUSAL_USAGE: &str =
    "ham pull takes --before-refusal <notice id> alone, as the run's notice printed it";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError(String);

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "usage: {}", self.0)
    }
}

impl std::error::Error for ParseError {}

/// Issue 1145: the time of `--start-at`: `YYYY-MM-DDTHH:MM` or `YYYY-MM-DDTHH:MM:SS`, then `Z` or an offset from UTC `+HH:MM` or `-HH:MM`.
/// The answer is the stage's form (UTC, whole seconds). A time that has passed by this machine's clock, or one further ahead than the stage
/// holds a run, is refused here, before anything is sent.
fn parse_start_at(text: &str) -> Result<String, ParseError> {
    let (utc, at) = parse_clock_time(text, "--start-at")?;
    let now = now_epoch_s();
    if utc <= now {
        return err(format!("--start-at {text} has passed; give a later time"));
    }
    let held = harness_protocol::api::v1::StartWhen {
        at: Some(at.clone()),
        after_run: None,
    };
    if let Some(why) = harness_protocol::direct::start_when_refusal(&held, now) {
        return err(format!("--start-at {text}: {why}"));
    }
    Ok(at)
}

/// The clock of the start options, in Unix seconds.
pub fn now_epoch_s() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

/// Issue 1145, row R43: a time of `--start-at` or `--until` (`flag`): `YYYY-MM-DDTHH:MM` or `YYYY-MM-DDTHH:MM:SS`, then `Z` or an offset from
/// UTC `+HH:MM` or `-HH:MM`. The answer is the time in Unix seconds and in the stage's form (UTC, whole seconds).
fn parse_clock_time(text: &str, flag: &str) -> Result<(i64, String), ParseError> {
    let bad = || {
        err(format!(
            "{flag} takes a time like 2027-01-05T09:00:00Z or 2027-01-05T02:00-07:00 (a date, T, a time, then Z or an offset from UTC), got {text:?}"
        ))
    };
    if !text.is_ascii() {
        return bad();
    }
    let (clock, offset_s) = if let Some(c) = text.strip_suffix('Z') {
        (c, 0_i64)
    } else if text.len() > 6 {
        let (c, off) = text.split_at(text.len() - 6);
        let b = off.as_bytes();
        let sign = match b[0] {
            b'+' => 1,
            b'-' => -1,
            _ => return bad(),
        };
        let digits = |r: std::ops::Range<usize>| off[r].bytes().all(|x| x.is_ascii_digit());
        if b[3] != b':' || !digits(1..3) || !digits(4..6) {
            return bad();
        }
        let (h, m) = (
            off[1..3].parse::<i64>().unwrap_or(99),
            off[4..6].parse::<i64>().unwrap_or(99),
        );
        if h > 23 || m > 59 {
            return bad();
        }
        (c, sign * (h * 3_600 + m * 60))
    } else {
        return bad();
    };
    let full = match clock.len() {
        16 => format!("{clock}:00Z"),
        19 => format!("{clock}Z"),
        _ => return bad(),
    };
    let Some(local) = harness_protocol::common::parse_utc_unix(&full).filter(|_| full.len() == 20)
    else {
        return bad();
    };
    let utc = local - offset_s;
    Ok((utc, harness_protocol::common::rfc3339_of_unix(utc)))
}

/// Row R43: the most hours of `--every <N>h`: 30 days, the longest interval the client offers (the protocol takes up to 364 days).
pub const MAX_EVERY_HOURS: u32 = 720;

/// Row R43: the interval of `--every`: `day`, `week`, or a whole number of hours from 1 to [`MAX_EVERY_HOURS`] written `<N>h` (`12h`, no
/// leading zero), as seconds.
pub fn parse_every(text: &str) -> Result<u32, ParseError> {
    let hours = match text {
        "day" => Some(24),
        "week" => Some(7 * 24),
        _ => text
            .strip_suffix('h')
            .filter(|n| {
                !n.is_empty() && !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit())
            })
            .and_then(|n| n.parse::<u32>().ok())
            .filter(|n| (1..=MAX_EVERY_HOURS).contains(n)),
    };
    match hours {
        Some(h) => Ok(h * 3_600),
        None => err(format!(
            "--every takes day, week or a whole number of hours from 1 to {MAX_EVERY_HOURS} such as 12h, got {text:?}"
        )),
    }
}

/// Row R43: the schedule of `--every` (`every_s`), with the time of `--start-at` (`first`, the stage's form) and of `--until` (`until`, as
/// typed). The first start is `first`, else one interval from now; the protocol's own check (`planned::schedule_refusal`) then holds the
/// whole member, so `ham` refuses before anything is sent what control-api would refuse.
fn schedule_of(
    every_s: u32,
    first: Option<String>,
    until: Option<&str>,
) -> Result<harness_protocol::api::v1::Schedule, ParseError> {
    let now = now_epoch_s();
    let first_at = first.unwrap_or_else(|| {
        harness_protocol::common::rfc3339_of_unix(now.saturating_add(i64::from(every_s)))
    });
    let until = match until {
        None => None,
        Some(text) => {
            let (utc, at) = parse_clock_time(text, "--until")?;
            if utc <= now {
                return err(format!("--until {text} has passed; give a later time"));
            }
            Some(at)
        }
    };
    let schedule = harness_protocol::api::v1::Schedule {
        first_at,
        every_s,
        until,
    };
    if let Some(why) = harness_protocol::planned::schedule_refusal(&schedule, false, now) {
        return err(format!("--every: {why}"));
    }
    Ok(schedule)
}

fn err<T>(msg: impl Into<String>) -> Result<T, ParseError> {
    Err(ParseError(msg.into()))
}

/// Tokens after the command name, with `--json` removed where it stands as a flag.
struct Args {
    tokens: Vec<String>,
    pos: usize,
    /// Issue 1350: `run.watch_no_progress_after_minutes` of the config file, in seconds ([`FileInputs`]); `None` for [`parse`].
    no_progress_after_s: Option<u32>,
}

impl Args {
    fn next(&mut self) -> Option<String> {
        let t = self.tokens.get(self.pos).cloned();
        self.pos += usize::from(t.is_some());
        t
    }

    fn value(&mut self, flag: &str) -> Result<String, ParseError> {
        self.next()
            .map_or_else(|| err(format!("{flag} needs a value")), Ok)
    }

    /// The value of `flag`, where a word that begins with `-` is the next option and not the value: the word is not taken and the parse
    /// stops with a usage error that names it, as the Options box of the terminal app refuses an option in place of a value.
    fn value_not_option(&mut self, flag: &str) -> Result<String, ParseError> {
        match self.tokens.get(self.pos) {
            Some(next) if next.starts_with('-') => err(format!(
                "{flag} needs a value before the next option, got {next}"
            )),
            _ => self.value(flag),
        }
    }
}

fn parse_target(flag: &str, v: &str) -> Result<RepoTarget, ParseError> {
    v.parse().map_err(|e| ParseError(format!("{flag}: {e}")))
}

/// `--read cc:<name>[@<branch>]` (issue 1082): a repository name holds no `@`, so the first one starts the branch. The list as a whole passes
/// `check_read_repos` after the parse.
fn parse_read(v: &str) -> Result<ReadRepo, ParseError> {
    let (repo, branch) = match v.split_once('@') {
        Some((repo, branch)) => (repo, Some(branch.to_string())),
        None => (v, None),
    };
    let repo = repo
        .parse()
        .map_err(|e| ParseError(format!("--read {v}: {e}")))?;
    Ok(ReadRepo { repo, branch })
}

/// The word of one `--read` as `ham` takes it: `cc:<name>`, then `@<branch>` when the item names one.
fn read_word(r: &ReadRepo) -> String {
    match &r.branch {
        Some(b) => format!("{}@{b}", r.repo),
        None => r.repo.to_string(),
    }
}

/// The longest `--input-wait` and `input_wait_minutes`: the longest wait the API accepts (`MAX_INPUT_WAIT_S`, the longest run), in minutes. The
/// agent cuts every window to the time its session has left.
pub const MAX_INPUT_WAIT_MINUTES: u32 = harness_protocol::direct::MAX_INPUT_WAIT_S / 60;

/// `--input-wait <minutes>`: a whole number from 0 (do not wait) to [`MAX_INPUT_WAIT_MINUTES`].
fn parse_input_wait(v: &str) -> Result<u32, ParseError> {
    match v.parse::<u32>() {
        Ok(m) if m <= MAX_INPUT_WAIT_MINUTES => Ok(m),
        _ => err(format!(
            "--input-wait takes whole minutes from 0 to {MAX_INPUT_WAIT_MINUTES}, got {v:?}"
        )),
    }
}

/// `--container-signals <signals>` (issue 1165): the text of the setting `run.container_signals`, read by the same reader, so the option and the
/// setting take the same lines and the error names the option.
fn parse_container_signals(v: &str) -> Result<Vec<String>, ParseError> {
    crate::container_signals::parse_setting(v)
        .map_err(|e| ParseError(format!("--container-signals {e}, got {v:?}")))
}

/// `--max-run-hours <hours>`: a whole number of hours from 1 to the protocol's longest total time (720).
fn parse_max_run_hours(v: &str) -> Result<u32, ParseError> {
    let max = harness_protocol::direct::MAX_MAX_RUN_S / 3600;
    match v.parse::<u32>() {
        Ok(h) if (1..=max).contains(&h) => Ok(h),
        _ => err(format!(
            "--max-run-hours takes whole hours from 1 to {max}, got {v:?}"
        )),
    }
}

/// `--stall-window-minutes <minutes>`: a whole number of minutes within the bounds of `run.stall_window_minutes` (the protocol's
/// `GOAL_ROUND_WINDOW_S` in minutes), so the flag and the key take the same numbers and the control plane's check passes for each.
fn parse_stall_window(v: &str) -> Result<u32, ParseError> {
    let min = harness_protocol::direct::GOAL_ROUND_WINDOW_S
        .min
        .div_ceil(60);
    let max = harness_protocol::direct::GOAL_ROUND_WINDOW_S.max / 60;
    match v.parse::<u32>() {
        Ok(m) if (min..=max).contains(&m) => Ok(m),
        _ => err(format!(
            "--stall-window-minutes takes whole minutes from {min} to {max}, got {v:?}"
        )),
    }
}

/// `--command-grace-minutes <minutes>` (issue 1234): a whole number of minutes within the bounds of `run.command_grace_minutes` (0, or the
/// protocol's `GOAL_COMMAND_GRACE_S` in minutes), so the flag and the key take the same numbers and the control plane's check passes for each.
fn parse_command_grace(v: &str) -> Result<u32, ParseError> {
    let max = harness_protocol::direct::GOAL_COMMAND_GRACE_S.max / 60;
    match v.parse::<u32>() {
        Ok(m) if m <= max => Ok(m),
        _ => err(format!(
            "--command-grace-minutes takes whole minutes from 0 to {max}, got {v:?}"
        )),
    }
}

/// `--check-wait <minutes>` (issue 1354): a whole number from 0 (no hold) to [`MAX_INPUT_WAIT_MINUTES`], the bounds of
/// `run.check_wait_minutes`.
fn parse_check_wait(v: &str) -> Result<u32, ParseError> {
    match v.parse::<u32>() {
        Ok(m) if m <= MAX_INPUT_WAIT_MINUTES => Ok(m),
        _ => err(format!(
            "--check-wait takes whole minutes from 0 to {MAX_INPUT_WAIT_MINUTES}, got {v:?}"
        )),
    }
}

/// `--silence-minutes <minutes>` (issue 1355): a whole number of minutes within the bounds of `run.silence_minutes` (the protocol's
/// `MIN_REQUEST_PROVIDER_SILENCE_S` to `MAX_PROVIDER_SILENCE_S` in minutes), so the flag and the key take the same numbers and the control
/// plane's check passes for each.
fn parse_silence_minutes(v: &str) -> Result<u32, ParseError> {
    let min = harness_protocol::direct::MIN_REQUEST_PROVIDER_SILENCE_S / 60;
    let max = harness_protocol::direct::MAX_PROVIDER_SILENCE_S / 60;
    match v.parse::<u32>() {
        Ok(m) if (min..=max).contains(&m) => Ok(m),
        _ => err(format!(
            "--silence-minutes takes whole minutes from {min} to {max}, got {v:?}"
        )),
    }
}

/// `--context <n|max>` or `--context <model>=<n|max>` (issue 16): the value is read by the protocol's own check of `context.window_tokens` (a
/// member of that one key goes through `check_engine_config`), so the option and the key take the same values. `<model>` is an alias or id,
/// checked against the run's model when the run's settings are resolved (`request::context_refusal`).
fn parse_context(v: &str) -> Result<RunContext, ParseError> {
    let rule = |why: &str| {
        ParseError(format!(
            "--context takes a positive whole number or max, or <model>=<n|max> for the run's model; {why}, got {v:?}"
        ))
    };
    let (model, value) = match v.split_once('=') {
        Some((m, _)) if m.trim().is_empty() => return Err(rule("the model before = is empty")),
        Some((m, value)) => (Some(m.trim().to_string()), value),
        None => (None, v),
    };
    let json = if value == "max" {
        serde_json::Value::from("max")
    } else {
        match value.parse::<i64>() {
            Ok(n) => serde_json::Value::from(n),
            Err(_) => return Err(rule("the window is not a whole number")),
        }
    };
    let member = harness_protocol::direct::EngineConfig {
        engine: harness_protocol::direct::DIRECT_ENGINE.to_string(),
        schema: harness_protocol::direct::ENGINE_CONFIG_SCHEMA,
        settings: context_settings(json),
    };
    match harness_protocol::direct::check_engine_config(&member)
        .ok()
        .and_then(|()| member.context_window())
    {
        Some(window) => Ok(RunContext { model, window }),
        None => Err(rule("the window is out of range")),
    }
}

/// The engine settings that hold `context.window_tokens = value` and nothing else.
pub(crate) fn context_settings(
    value: serde_json::Value,
) -> serde_json::Map<String, serde_json::Value> {
    let mut context = serde_json::Map::new();
    context.insert("window_tokens".to_string(), value);
    let mut settings = serde_json::Map::new();
    settings.insert("context".to_string(), serde_json::Value::Object(context));
    settings
}

/// `--engine <name>`: the id of an engine a person can choose, read in any case and stored in lower case. The table of
/// `crate::engines` decides, so a new engine needs no change here.
fn parse_engine(v: &str) -> Result<String, ParseError> {
    match crate::engines::choose(v) {
        Ok(e) => Ok(e.id.to_string()),
        Err(e) => err(format!("--engine: {e}")),
    }
}

/// `--catalog-max-age <hours>`: a whole number of hours, 1 or more. There is no upper bound; the client multiplies with saturation.
fn parse_catalog_max_age(v: &str) -> Result<u64, ParseError> {
    match v.parse::<u64>() {
        Ok(h) if h >= 1 && v.bytes().all(|b| b.is_ascii_digit()) => Ok(h),
        _ => err(format!(
            "--catalog-max-age takes whole hours, 1 or more, got {v:?}"
        )),
    }
}

/// `--tag <kind:value>`: the tags so far, checked as an edit that adds them to a run with no tags
/// (`runtag::edit::start_tags`, the rules of `/tag`): each in its normal form and each once, at most 12. The refusal names the option and the
/// rule's text.
fn check_start_tags(raw: &[String]) -> Result<Vec<String>, String> {
    use crate::runtag::edit::{TagState, start_tag_refusal, start_tags};
    start_tags(&TagState::default(), "", raw)
        .map(|s| s.user)
        .map_err(|e| format!("--tag: {}", start_tag_refusal(&e)))
}

/// Issue 1315: the form of `ham tag`, the text of the refusal of a line that holds no tag.
pub const TAG_USAGE: &str = "ham tag <runId> <tag>... adds kind:value (or a bare word, a topic) and removes -kind:value on one run; the kinds are project, topic and tech";

/// Issue 1315: the words of `ham tag` read as `/tag` reads its line ([`crate::runtag::edit::parse_tag_words`], whose refusal names no tag,
/// as `/tag` shows it) and checked as `/tag` checks them before it sends anything ([`crate::runtag::edit::apply_edit`] on a run with no tags).
/// A tag of that check shaped like a credential, or one with control or invisible characters, is never repeated
/// ([`crate::runtag::edit::start_tag_refusal`]).
fn tag_command(
    run_id: String,
    adds: &[String],
    removals: &[String],
) -> Result<Command, ParseError> {
    use crate::runtag::edit::{TagState, apply_edit, parse_tag_words, start_tag_refusal};
    if adds.is_empty() && removals.is_empty() {
        return err(TAG_USAGE);
    }
    let line = adds
        .iter()
        .chain(removals)
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    let words = parse_tag_words(&line)
        .map_err(|reason| ParseError(format!("ham tag: {}", reason.message())))?;
    apply_edit(&TagState::default(), "", &words.add, &words.remove)
        .map_err(|e| ParseError(format!("ham tag: {}", start_tag_refusal(&e))))?;
    Ok(Command::Tag {
        run_id,
        add: words.add,
        remove: words.remove,
    })
}

/// Whether a start is a new run or a follow-up (`ham continue`): the options are the same, the target and the base are not.
#[derive(Clone, Copy, PartialEq, Eq)]
enum StartMode {
    New,
    Continue,
}

fn parse_start(first: Option<String>, a: Args) -> Result<Command, ParseError> {
    parse_start_mode(first, a, StartMode::New, None, None)
}

/// `ham continue <runId> [<text>] [options]`: the run id first, then the options of a direct run except the base, `--new-repo` and
/// `--direct` (a follow-up is always a direct run). It takes `--repo cc:<name>` or `--s3-only` as the target, which wins; without either the
/// new run goes where the source run went. No text means the client opens the editor for the text.
fn parse_continue(mut a: Args) -> Result<Command, ParseError> {
    let Some(run_id) = a.next() else {
        return err(
            "ham continue needs <runId> (the id ham runs prints); then the text for the coding agent, or nothing to write it in your editor",
        );
    };
    // Issue 757: `ham continue --ref <key>` continues the newest delivered run of a ticket; the client finds it before anything is sent.
    if run_id == "--ref" {
        let ticket = crate::ticket::TicketRef::parse(&a.value("--ref")?).map_err(ParseError)?;
        return parse_start_mode(None, a, StartMode::Continue, None, Some(ticket));
    }
    if run_id.is_empty()
        || run_id.len() > 64
        || !run_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return err(
            "ham continue takes the run id first (the id ham runs prints), then the text for the coding agent",
        );
    }
    parse_start_mode(None, a, StartMode::Continue, Some(run_id), None)
}

/// The branch and the commit of `--base` (issue 1365), or the refusal of a pin that the start cannot hold.
fn pinned_base(
    base: Option<&str>,
    target: &TargetArg,
    series: bool,
) -> Result<Option<BasePin>, ParseError> {
    let base_pin = match base.map(parse_base_pin).transpose() {
        Ok(pin) => pin,
        Err(e) => return err(e.to_string()),
    };
    if let Some(BasePin {
        branch,
        required_sha: Some(_),
    }) = &base_pin
    {
        let shown = base.unwrap_or_default();
        if !matches!(target, TargetArg::Repo(_)) {
            return err(format!(
                "--base {shown} pins the tip of {branch} in an existing repository; use it with --repo cc:<name>"
            ));
        }
        if series {
            return err(format!(
                "--base {shown} pins one start commit and --every starts each later run from the branch as it is then; give one"
            ));
        }
    }
    Ok(base_pin)
}

fn parse_start_mode(
    first: Option<String>,
    mut a: Args,
    mode: StartMode,
    continue_from: Option<String>,
    ticket_first: Option<crate::ticket::TicketRef>,
) -> Result<Command, ParseError> {
    let ticket_named_first = ticket_first.is_some();
    let mut ticket = ticket_first;
    let mut ref_url: Option<String> = None;
    let mut prompt: Option<String> = None;
    let mut prompt_from: Option<PromptFrom> = None;
    let mut given: Option<Given> = None;
    let mut targets: Vec<TargetArg> = Vec::new();
    let mut direct = mode == StartMode::Continue;
    let mut base: Option<String> = None;
    let mut model: Option<String> = None;
    let mut rules: Option<String> = None;
    let mut no_rules = false;
    let mut skills: Option<String> = None;
    let mut no_skills = false;
    let mut continue_file: Option<String> = None;
    let mut test_command_file: Option<String> = None;
    let mut input_wait: Option<u32> = None;
    let mut goal: Option<bool> = None;
    let mut model_region: Option<String> = None;
    let mut research_on = false;
    let mut research_off = false;
    let mut allow_third_party = false;
    let mut allow_attached_secrets = false;
    let mut attach: Vec<String> = Vec::new();
    let mut keep_uploads = false;
    let mut test_account_on = false;
    let mut test_account_off = false;
    let mut read: Vec<ReadRepo> = Vec::new();
    let mut fetch_branches: Vec<String> = Vec::new();
    let mut compute: Option<ComputeMode> = None;
    let mut container_signals: Option<Vec<String>> = None;
    let mut max_run_hours: Option<u32> = None;
    let mut stall_window_minutes: Option<u32> = None;
    let mut command_grace_minutes: Option<u32> = None;
    let mut silence_minutes: Option<u32> = None;
    let mut check_wait: Option<u32> = None;
    let mut context: Option<RunContext> = None;
    let mut engine: Option<String> = None;
    let mut start_at: Option<String> = None;
    let mut after: Option<String> = None;
    let mut every: Option<u32> = None;
    let mut until: Option<String> = None;
    let mut provider_sharing: Option<bool> = None;
    let mut no_follow = false;
    let mut check = false;
    let mut watch_session: Option<String> = None;
    let mut tags: Vec<String> = Vec::new();
    let mut review = false;
    let mut review_head: Option<String> = None;
    let mut no_carry = false;
    let mut pending = first;
    while let Some(tok) = pending.take().or_else(|| a.next()) {
        if mode == StartMode::Continue && tok == "--new-repo" {
            return err(
                "ham continue cannot make a new repository: --new-repo is not an option of continue. A follow-up goes to the repository the run used (leave the target out, or name it with --repo cc:<name>) or to a zip alone (--s3-only)",
            );
        }
        if mode == StartMode::Continue && matches!(tok.as_str(), "--base" | "--direct" | "--check")
        {
            return err(format!(
                "ham continue starts a run from the code the run delivered; {tok} is not an option of continue"
            ));
        }
        match tok.as_str() {
            "--prompt" => {
                // Issue 1331: a lone dash reads the prompt from standard input; the client reads it, the parser records the source.
                let value = a.value("--prompt")?;
                if value == "-" {
                    give_prompt(&mut given, Given::Stdin, mode)?;
                    prompt_from = Some(PromptFrom::Stdin);
                } else {
                    give_prompt(&mut given, Given::Text, mode)?;
                    prompt = Some(value);
                }
            }
            // Issue 1331: the prompt is the text of a file, which the client reads; a prompt longer than one argument can be comes this way.
            "--prompt-file" => {
                let path = a.value("--prompt-file")?;
                if path.is_empty() {
                    return err("--prompt-file needs the path of a file");
                }
                give_prompt(&mut given, Given::File, mode)?;
                prompt_from = Some(PromptFrom::File(path));
            }
            // The chat box writes a payload that starts with a dash as `--text` (as for `say`); only a follow-up reads it.
            "--text" if mode == StartMode::Continue => {
                let value = a.value("--text")?;
                give_prompt(&mut given, Given::FollowUpText, mode)?;
                prompt = Some(value);
            }
            "--repo" => targets.push(TargetArg::Repo(parse_target(
                "--repo",
                &a.value("--repo")?,
            )?)),
            "--new-repo" => targets.push(TargetArg::NewRepo(parse_target(
                "--new-repo",
                &a.value("--new-repo")?,
            )?)),
            "--s3-only" => targets.push(TargetArg::S3Only),
            "--base" => base = Some(a.value("--base")?),
            "--direct" => direct = true,
            "--model" => {
                if model.replace(a.value("--model")?).is_some() {
                    return err("--model is given twice; a direct run uses one model");
                }
            }
            "--no-rules" => no_rules = true,
            "--no-skills" => no_skills = true,
            "--skills" => skills = Some(a.value("--skills")?),
            "--continue" => continue_file = Some(a.value("--continue")?),
            "--test-command" => {
                if test_command_file
                    .replace(a.value("--test-command")?)
                    .is_some()
                {
                    return err("--test-command is given twice");
                }
            }
            "--rules" => rules = Some(a.value("--rules")?),
            "--input-wait" => {
                let minutes = parse_input_wait(&a.value("--input-wait")?)?;
                if input_wait.replace(minutes).is_some() {
                    return err("--input-wait is given twice");
                }
            }
            "--goal" => {
                let on = match a.value("--goal")?.as_str() {
                    "on" => true,
                    "off" => false,
                    other => return err(format!("--goal takes on or off, got {other:?}")),
                };
                if goal.replace(on).is_some() {
                    return err("--goal is given twice");
                }
            }
            "--research" => research_on = true,
            "--no-research" => research_off = true,
            "--allow-third-party" => allow_third_party = true,
            "--allow-attached-secrets" => allow_attached_secrets = true,
            "--no-follow" => no_follow = true,
            "--check" => check = true,
            // Issue 1209: a review run of the run a follow-up continues. A new run has nothing to review.
            "--review" => {
                if mode != StartMode::Continue {
                    return err(crate::review::REVIEW_NEW_RUN_REFUSAL);
                }
                if review {
                    return err("--review is given twice");
                }
                review = true;
            }
            // Issue 1503: the later commit of the run's own repository that the review reads.
            "--head" => {
                if mode != StartMode::Continue {
                    return err(crate::review::HEAD_NEW_RUN_REFUSAL);
                }
                let head = crate::review::parse_head(&a.value("--head")?).map_err(ParseError)?;
                if review_head.replace(head).is_some() {
                    return err("--head is given twice; a review reads one commit");
                }
            }
            // Issue 1399: the follow-up keeps nothing of the run it continues. A new run continues no run.
            "--no-carry" => {
                if mode != StartMode::Continue {
                    return err(crate::continue_inputs::NO_CARRY_NEW_RUN_REFUSAL);
                }
                if no_carry {
                    return err("--no-carry is given twice");
                }
                no_carry = true;
            }
            "--model-region" => {
                if model_region.replace(a.value("--model-region")?).is_some() {
                    return err(
                        "--model-region is given twice; a run uses its model in one Region",
                    );
                }
            }
            "--attach" => attach.push(a.value("--attach")?),
            "--keep-uploads" => keep_uploads = true,
            "--test-account" => test_account_on = true,
            "--no-test-account" => test_account_off = true,
            "--read" => read.push(parse_read(&a.value("--read")?)?),
            "--fetch-branch" => fetch_branches.push(a.value("--fetch-branch")?),
            "--compute" => {
                let word = a.value("--compute")?;
                let Some(mode) = ComputeMode::parse(&word) else {
                    return err(format!(
                        "--compute takes auto, microvm or instances, got {word:?}"
                    ));
                };
                if compute.replace(mode).is_some() {
                    return err("--compute is given twice");
                }
            }
            "--container-signals" => {
                let list = parse_container_signals(&a.value_not_option("--container-signals")?)?;
                if container_signals.replace(list).is_some() {
                    return err("--container-signals is given twice");
                }
            }
            "--max-run-hours" => {
                let hours = parse_max_run_hours(&a.value("--max-run-hours")?)?;
                if max_run_hours.replace(hours).is_some() {
                    return err("--max-run-hours is given twice");
                }
            }
            "--stall-window-minutes" => {
                let minutes = parse_stall_window(&a.value("--stall-window-minutes")?)?;
                if stall_window_minutes.replace(minutes).is_some() {
                    return err("--stall-window-minutes is given twice");
                }
            }
            "--command-grace-minutes" => {
                let minutes = parse_command_grace(&a.value("--command-grace-minutes")?)?;
                if command_grace_minutes.replace(minutes).is_some() {
                    return err("--command-grace-minutes is given twice");
                }
            }
            "--silence-minutes" => {
                let minutes = parse_silence_minutes(&a.value("--silence-minutes")?)?;
                if silence_minutes.replace(minutes).is_some() {
                    return err("--silence-minutes is given twice");
                }
            }
            "--check-wait" => {
                let minutes = parse_check_wait(&a.value("--check-wait")?)?;
                if check_wait.replace(minutes).is_some() {
                    return err("--check-wait is given twice");
                }
            }
            // Issue 16: the context window of this run; a run has one model, so the option is given once.
            "--context" => {
                let value = parse_context(&a.value("--context")?)?;
                if context.replace(value).is_some() {
                    return err("--context is given twice");
                }
            }
            "--engine" => {
                let id = parse_engine(&a.value("--engine")?)?;
                if engine.replace(id).is_some() {
                    return err("--engine is given twice");
                }
            }
            "--provider-sharing" => {
                let on = match a.value("--provider-sharing")?.as_str() {
                    "on" => true,
                    "off" => false,
                    other => {
                        return err(format!("--provider-sharing takes on or off, got {other:?}"));
                    }
                };
                if provider_sharing.replace(on).is_some() {
                    return err("--provider-sharing is given twice");
                }
            }
            "--start-at" => {
                let at = parse_start_at(&a.value("--start-at")?)?;
                if start_at.replace(at).is_some() {
                    return err("--start-at is given twice");
                }
            }
            "--session" => {
                let name = a.value("--session")?;
                if let Err(rule) = harness_protocol::session_watch::check_watch_session(&name) {
                    return err(format!("--session {name:?}: {rule}"));
                }
                if watch_session.replace(name).is_some() {
                    return err("--session is given twice; a run joins one watch session");
                }
            }
            "--tag" => {
                tags.push(a.value("--tag")?);
                tags = check_start_tags(&tags).map_err(ParseError)?;
            }
            "--ref" => {
                let named =
                    crate::ticket::TicketRef::parse(&a.value("--ref")?).map_err(ParseError)?;
                if mode == StartMode::Continue && !ticket_named_first {
                    return err(
                        "ham continue takes a run id or --ref <key>, not both: --ref in place of the run id continues the newest delivered run of the ticket",
                    );
                }
                if ticket.replace(named).is_some() {
                    return err("--ref is given twice; a run is for one ticket");
                }
            }
            "--ref-url" => {
                if ref_url.replace(a.value("--ref-url")?).is_some() {
                    return err("--ref-url is given twice");
                }
            }
            "--after" => {
                let run = a.value("--after")?;
                if !harness_protocol::common::is_ulid(&run) {
                    return err(format!(
                        "--after takes the id of a run (26 characters, as ham runs shows it), got {run:?}"
                    ));
                }
                if after.replace(run).is_some() {
                    return err("--after is given twice");
                }
            }
            "--every" => {
                let every_s = parse_every(&a.value("--every")?)?;
                if every.replace(every_s).is_some() {
                    return err("--every is given twice");
                }
            }
            "--until" => {
                let at = a.value("--until")?;
                if until.replace(at).is_some() {
                    return err("--until is given twice");
                }
            }
            // Issue 1331 review: a lone dash is no prompt word of a new run; `--prompt -` is standard input.
            t if t == "-" && mode == StartMode::New => return err(LONE_DASH_PROMPT),
            t if t.starts_with('-') => return err(format!("unknown option {t:?} for a new run")),
            _ => {
                give_prompt(&mut given, Given::Word, mode)?;
                prompt = Some(tok);
            }
        }
    }
    let prompt = match (mode, prompt) {
        (_, Some(p)) if !p.is_empty() => p,
        // Issue 1331: the client reads the prompt from the file or standard input before anything else.
        _ if prompt_from.is_some() => String::new(),
        (StartMode::Continue, _) => String::new(),
        _ => return err("a prompt is required: ham \"<prompt>\" --repo cc:<name> --direct"),
    };
    let mut explicit_target: Option<TargetArg> = None;
    let target = if mode == StartMode::Continue {
        if targets.len() > 1 {
            return err(
                "ham continue takes one target: give --repo cc:<name> or --s3-only, not both and not twice",
            );
        }
        explicit_target = targets.pop();
        // Issue 1209: a review run is a zip alone; it never writes a branch of a repository.
        if review && matches!(explicit_target, Some(TargetArg::Repo(_))) {
            return err(crate::review::REVIEW_REPO_REFUSAL);
        }
        if review_head.is_some() && !review {
            return err(crate::review::HEAD_NEEDS_REVIEW);
        }
        if review_head.is_some() && every.is_some() {
            return err(crate::review::HEAD_WITH_EVERY);
        }
        explicit_target.clone().unwrap_or(TargetArg::S3Only)
    } else {
        if targets.len() != 1 {
            return err("exactly one of --repo, --new-repo, --s3-only is required");
        }
        targets.remove(0)
    };
    let attached = !attach.is_empty();
    // Issue 1201: `--check` is a mode of the start line, not an option of the request, so it is not in the table of request options below; a line
    // without `--direct` is refused with the same words.
    if check && !direct {
        return err("--check is an option of a direct run; add --direct");
    }
    if !direct {
        for (given, flag) in [
            (goal.is_some(), "--goal"),
            (research_on, "--research"),
            (research_off, "--no-research"),
            (allow_third_party, "--allow-third-party"),
            (attached, "--attach"),
            (allow_attached_secrets, "--allow-attached-secrets"),
            (keep_uploads, "--keep-uploads"),
            (test_account_on, "--test-account"),
            (test_account_off, "--no-test-account"),
            (!read.is_empty(), "--read"),
            (!fetch_branches.is_empty(), "--fetch-branch"),
            (model.is_some(), "--model"),
            (model_region.is_some(), "--model-region"),
            (no_rules, "--no-rules"),
            (skills.is_some(), "--skills"),
            (no_skills, "--no-skills"),
            (continue_file.is_some(), "--continue"),
            (test_command_file.is_some(), "--test-command"),
            (input_wait.is_some(), "--input-wait"),
            (check_wait.is_some(), "--check-wait"),
            (compute.is_some(), "--compute"),
            (container_signals.is_some(), "--container-signals"),
            (max_run_hours.is_some(), "--max-run-hours"),
            (stall_window_minutes.is_some(), "--stall-window-minutes"),
            (context.is_some(), "--context"),
            (engine.is_some(), "--engine"),
            (provider_sharing.is_some(), "--provider-sharing"),
            (start_at.is_some(), "--start-at"),
            (after.is_some(), "--after"),
            (no_follow, "--no-follow"),
            (watch_session.is_some(), "--session"),
            (!tags.is_empty(), "--tag"),
            (ticket.is_some(), "--ref"),
            (ref_url.is_some(), "--ref-url"),
        ] {
            if given {
                return err(format!("{flag} is an option of a direct run; add --direct"));
            }
        }
        return err("a new run needs --direct: ham \"<prompt>\" --repo cc:<name> --direct");
    }
    if no_rules && rules.is_some() {
        return err("--no-rules and --rules say opposite things; give one");
    }
    if no_skills && skills.is_some() {
        return err("--no-skills and --skills say opposite things; give one");
    }
    if research_on && research_off {
        return err("--research and --no-research say opposite things; give one");
    }
    if test_account_on && test_account_off {
        return err("--test-account and --no-test-account say opposite things; give one");
    }
    if start_at.is_some() && after.is_some() {
        return err("--start-at and --after say two different starts; give one");
    }
    // Row R43: a series repeats on a clock; a run that waits for another has no clock to repeat on.
    if every.is_some() && after.is_some() {
        return err("--every repeats a run on a clock and --after waits for another run; give one");
    }
    if until.is_some() && every.is_none() {
        return err("--until ends a series of runs; it needs --every");
    }
    let schedule = match every {
        Some(every_s) => Some(schedule_of(every_s, start_at.take(), until.as_deref())?),
        None => None,
    };
    // Issue 757: the ticket's address rides with the ticket, and a new run names its tracker (the start member needs it).
    let ticket = match (ticket, ref_url) {
        (None, Some(_)) => return err("--ref-url needs --ref <tracker>:<key>"),
        (Some(t), Some(url)) => Some(t.with_url(&url).map_err(ParseError)?),
        (t, None) => t,
    };
    if mode != StartMode::Continue
        && let Some(t) = &ticket
        && let Err(why) = t.member()
    {
        return err(why);
    }
    if goal == Some(false) && stall_window_minutes.is_some() {
        return err("--stall-window-minutes needs the goal loop; drop --goal off");
    }
    if goal == Some(false) && command_grace_minutes.is_some() {
        return err("--command-grace-minutes needs the goal loop; drop --goal off");
    }
    check_read_repos(&read).map_err(|e| ParseError(e.to_string()))?;
    // Issue 1365: `--base <branch>@<commit>` pins the commit the run starts from (the protocol's one parse). A short commit is refused here,
    // and a pinned base needs a run of an existing repository whose branch tip can be compared, as one run: each later run of a series
    // starts from the branch as it is then. The value stays as typed in the arguments; the request splits it.
    let base_pin = pinned_base(base.as_deref(), &target, schedule.is_some())?;
    // Issue 1193: the list's own check, and the target of a new run. A follow-up without a target flag takes its source run's target later,
    // so its target is checked when the request is built (`request::direct_run_request_in`), and control-api checks both again. Issue 1217: the
    // base branch the run names, `--base` for a new run and `main` for a follow-up; without `--base` the stage checks the default branch.
    let fetch_base = clone_base(
        base_pin.as_ref().map(|p| p.branch.as_str()),
        mode == StartMode::Continue,
    );
    if mode == StartMode::Continue && explicit_target.is_none() {
        harness_protocol::direct::check_fetch_branches(&fetch_branches)
            .and_then(|()| check_fetch_base(fetch_base, &fetch_branches))
    } else {
        check_fetch_run(
            &crate::request::run_target(&target),
            fetch_base,
            &fetch_branches,
        )
    }
    .map_err(|e| ParseError(e.to_string()))?;
    let args = DirectArgs {
        prompt,
        prompt_from,
        target,
        base,
        model,
        rules,
        no_rules,
        continue_file,
        test_command_file,
        input_wait,
        skills,
        no_skills,
        continue_from,
        goal,
        model_region,
        research: match (research_on, research_off) {
            (true, _) => Some(true),
            (_, true) => Some(false),
            _ => None,
        },
        allow_third_party,
        allow_attached_secrets,
        attach,
        keep_uploads,
        read,
        fetch_branches,
        compute,
        container_signals,
        max_run_hours,
        stall_window_minutes,
        command_grace_minutes,
        silence_minutes,
        check_wait,
        context,
        engine,
        provider_sharing,
        start_when: match (start_at, after) {
            (Some(at), None) => Some(harness_protocol::api::v1::StartWhen {
                at: Some(at),
                after_run: None,
            }),
            (None, Some(run)) => Some(harness_protocol::api::v1::StartWhen {
                at: None,
                after_run: Some(run),
            }),
            _ => None,
        },
        schedule,
        no_follow,
        watch_session,
        tags,
        ticket,
        review,
        review_head,
        no_carry,
        test_account: match (test_account_on, test_account_off) {
            (true, _) => Some(true),
            (_, true) => Some(false),
            _ => None,
        },
    };
    Ok(if mode == StartMode::Continue {
        Command::Continue(args, explicit_target)
    } else if check {
        Command::CheckStart(args)
    } else {
        Command::StartDirect(args)
    })
}

/// Issue 1299: the text of `ham runs --q` as the list's server filter reads it ([`crate::run_index::RunFilter::from_params`]): blanks
/// collapsed, refused when it is empty, holds a control character or is longer than the service searches, so a usage error says so before
/// any call.
fn runs_query(text: &str) -> Result<String, ParseError> {
    let params = BTreeMap::from([("q".to_string(), text.to_string())]);
    match crate::run_index::RunFilter::from_params(&params) {
        Ok(crate::run_index::RunFilter { q: Some(q), .. }) => Ok(q),
        Ok(_) => err("--q needs text to search for, such as a key on the first line of a prompt"),
        Err(e) => err(format!("--q: {}", e.0)),
    }
}

/// Parses the positional and option tokens of a subcommand against its flag table.
struct Sub {
    positional: Vec<String>,
    flags: BTreeMap<&'static str, Option<String>>,
}

fn scan(
    name: &str,
    mut a: Args,
    valued: &[&'static str],
    switches: &[&'static str],
    max_pos: usize,
) -> Result<Sub, ParseError> {
    let mut sub = Sub {
        positional: Vec::new(),
        flags: BTreeMap::new(),
    };
    while let Some(tok) = a.next() {
        if let Some(f) = valued.iter().find(|f| **f == tok) {
            let v = a.value(f)?;
            sub.flags.insert(f, Some(v));
        } else if let Some(f) = switches.iter().find(|f| **f == tok) {
            sub.flags.insert(f, None);
        } else if tok.starts_with('-') {
            return err(format!("unknown option {tok:?} for ham {name}"));
        } else if sub.positional.len() < max_pos {
            sub.positional.push(tok);
        } else {
            return err(format!("unexpected argument {tok:?} for ham {name}"));
        }
    }
    Ok(sub)
}

impl Sub {
    fn pos(&self, i: usize, name: &str, what: &str) -> Result<String, ParseError> {
        self.positional
            .get(i)
            .cloned()
            .map_or_else(|| err(format!("ham {name} needs <{what}>")), Ok)
    }
    fn opt(&self, f: &str) -> Option<String> {
        self.flags.get(f).cloned().flatten()
    }
    fn has(&self, f: &str) -> bool {
        self.flags.contains_key(f)
    }
}

/// What a resume keeps (issue 1109): it sends the stopped run's own request again. The refusal of `ham resume --compute` starts with it.
pub const RESUME_KEEPS: &str =
    "ham resume keeps the compute, model and settings of the run it resumes";

/// Issue 1262: the form of `ham decisions`, the text of every refusal of its arguments.
pub const DECISIONS_USAGE: &str = "ham decisions [--all] [--json] [--download <file>] lists the open decision records of your runs and takes no other word or option";

/// Issue 21: the form of `ham costs`, the text of every refusal of its arguments.
pub const COSTS_USAGE: &str = "ham costs [--by run|model|day] [--since YYYY-MM-DD] [--until YYYY-MM-DD] [--json] prints the cost totals of your runs; --since is not after --until and no other word or option is taken";

/// Issue 1349: the refusal of a `ham review` line that names no run id.
pub const REVIEW_USAGE: &str = "ham review takes the id of a delivered run (26 characters, as ham runs shows it): ham review <runId> [--spec FILE] [--findings]";

/// A UTC day as `ham costs` takes it: `YYYY-MM-DD` of a day the calendar has.
fn is_utc_day(value: &str) -> bool {
    let b = value.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let num = |r: std::ops::Range<usize>| value[r].parse::<u32>().ok();
    let (Some(y), Some(m), Some(d)) = (num(0..4), num(5..7), num(8..10)) else {
        return false;
    };
    if !value
        .bytes()
        .enumerate()
        .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    {
        return false;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&d)
}

/// Issue 923: the form of `ham emptied`, the text of its usage error and of `ham emptied --help`.
pub const EMPTIED_USAGE: &str = "ham emptied <older copy> <newer copy> [--base <file>] takes the files of two copies that ham pull downloaded";

/// The forms of `ham rules`, joined by ` | `: the text of the parser's errors and of `ham rules --help` (`crate::help`).
pub const RULES_FORMS: &str = "ham rules init [--pack lifecycle|none] [--skills-as-rules] [--skills|--no-skills] | ham rules edit [<file.md>|continue|review] | ham rules show [--rules <path>|--no-rules] [--continue <file>] [--skills <dir>|--no-skills]";
/// The forms of `ham lifecycle`: the text of the parser's errors and of `ham lifecycle --help`.
pub const LIFECYCLE_FORMS: &str = "ham lifecycle init <dir> [--kiro] | ham lifecycle story <file>";
/// The forms of `ham config`: the text of the parser's errors and of `ham config --help`.
pub const CONFIG_FORMS: &str = "ham config [get [<key>]] | ham config set <key> <value> | ham config unset <key> | ham config show | ham config check [--strict] | ham config edit | ham config docs | ham config migrate [--dry-run]";
/// The forms of `ham engine`: the text of the parser's errors and of `ham engine --help`.
pub const ENGINE_FORMS: &str = "ham engine <name> | ham engine <name> init | ham engine <name> show | ham engine <name> check | ham engine <name> edit | ham engine <name> set <key> <value> | ham engine <name> unset <key> | ham engine <name> import <file> [--replace]";

fn parse_rules(mut a: Args) -> Result<Command, ParseError> {
    const FORMS: &str = RULES_FORMS;
    let Some(sub) = a.next() else {
        return err(FORMS);
    };
    Ok(Command::Rules(match sub.as_str() {
        "init" => {
            let s = scan(
                "rules init",
                a,
                &["--pack"],
                &["--skills-as-rules", "--skills", "--no-skills"],
                0,
            )?;
            let (skills_as_rules, skills, no_skills) = (
                s.has("--skills-as-rules"),
                s.has("--skills"),
                s.has("--no-skills"),
            );
            if skills && no_skills {
                return err("--skills and --no-skills say opposite things; give one");
            }
            // The lifecycle pack is the default: its options need no `--pack`, and `--pack none` is the pointer-only install of before.
            // `--no-skills` is the contract alone; beside `--skills-as-rules` it only repeats that the skill bodies go in as rules and no
            // skills folder is written, and beside `--pack none` it repeats that nothing of the pack is installed.
            match s.opt("--pack").as_deref() {
                None | Some("lifecycle") if no_skills && !skills_as_rules => {
                    RulesCommand::InitNoSkills
                }
                None if !skills_as_rules && !skills => RulesCommand::Init,
                None | Some("lifecycle") => RulesCommand::InitPack {
                    pack: Pack::Lifecycle,
                    skills_as_rules,
                    skills,
                },
                Some("none") => {
                    for (given, flag) in
                        [(skills_as_rules, "--skills-as-rules"), (skills, "--skills")]
                    {
                        if given {
                            return err(format!(
                                "{flag} installs part of the lifecycle pack and does not go with --pack none"
                            ));
                        }
                    }
                    RulesCommand::InitPack {
                        pack: Pack::None,
                        skills_as_rules: false,
                        skills: false,
                    }
                }
                Some(other) => {
                    return err(format!(
                        "unknown pack {other:?}; the packs are lifecycle and none: ham rules init [--pack lifecycle|none]"
                    ));
                }
            }
        }
        "edit" => RulesCommand::Edit {
            which: scan("rules edit", a, &[], &[], 1)?
                .positional
                .first()
                .cloned(),
        },
        "show" => {
            let s = scan(
                "rules show",
                a,
                &["--rules", "--continue", "--skills"],
                &["--no-rules", "--no-skills"],
                0,
            )?;
            let (rules, no_rules) = (s.opt("--rules"), s.has("--no-rules"));
            let (skills, no_skills) = (s.opt("--skills"), s.has("--no-skills"));
            // The start line's rules for the same options (issue 1070).
            if no_rules && rules.is_some() {
                return err("--no-rules and --rules say opposite things; give one");
            }
            if no_skills && skills.is_some() {
                return err("--no-skills and --skills say opposite things; give one");
            }
            RulesCommand::Show {
                rules,
                no_rules,
                continue_file: s.opt("--continue"),
                skills,
                no_skills,
            }
        }
        other => return err(format!("unknown rules command {other:?}; {FORMS}")),
    }))
}

fn parse_lifecycle(mut a: Args) -> Result<Command, ParseError> {
    const FORMS: &str = LIFECYCLE_FORMS;
    let Some(sub) = a.next() else {
        return err(FORMS);
    };
    match sub.as_str() {
        "init" => {
            let s = scan("lifecycle init", a, &[], &["--kiro"], 1)?;
            let dir = s.pos(0, "lifecycle init", "dir")?;
            if dir.is_empty() {
                return err("ham lifecycle init <dir> must name a directory, got an empty string");
            }
            Ok(Command::Lifecycle(LifecycleCommand::Init {
                dir,
                kiro: s.has("--kiro"),
            }))
        }
        // Issue 540: the story check reads one file; what the story lacks is advice, never an error.
        "story" => {
            let s = scan("lifecycle story", a, &[], &[], 1)?;
            let file = s.pos(0, "lifecycle story", "file")?;
            if file.is_empty() {
                return err("ham lifecycle story <file> must name a file, got an empty string");
            }
            Ok(Command::Lifecycle(LifecycleCommand::Story { file }))
        }
        other => err(format!("unknown lifecycle command {other:?}; {FORMS}")),
    }
}

fn parse_config_cmd(mut a: Args) -> Result<Command, ParseError> {
    const FORMS: &str = CONFIG_FORMS;
    let Some(sub) = a.next() else {
        return Ok(Command::Config(ConfigCommand::List));
    };
    Ok(Command::Config(match sub.as_str() {
        "get" => {
            let s = scan("config get", a, &[], &[], 1)?;
            match s.positional.first() {
                Some(key) => ConfigCommand::Get { key: key.clone() },
                None => ConfigCommand::List,
            }
        }
        "set" => {
            let s = scan("config set", a, &[], &[], 2)?;
            ConfigCommand::Set {
                key: s.pos(0, "config set", "key")?,
                value: s.pos(1, "config set", "value")?,
            }
        }
        "unset" => {
            let s = scan("config unset", a, &[], &[], 1)?;
            ConfigCommand::Unset {
                key: s.pos(0, "config unset", "key")?,
            }
        }
        "show" => {
            scan("config show", a, &[], &[], 0)?;
            ConfigCommand::Show
        }
        "check" => {
            let s = scan("config check", a, &[], &["--strict"], 0)?;
            ConfigCommand::Check {
                strict: s.has("--strict"),
            }
        }
        "edit" => {
            scan("config edit", a, &[], &[], 0)?;
            ConfigCommand::Edit
        }
        "docs" => {
            scan("config docs", a, &[], &[], 0)?;
            ConfigCommand::Docs
        }
        "migrate" => {
            let s = scan("config migrate", a, &[], &["--dry-run"], 0)?;
            ConfigCommand::Migrate {
                dry_run: s.has("--dry-run"),
            }
        }
        other => return err(format!("unknown config command {other:?}; {FORMS}")),
    }))
}

/// An engine word of `ham engine`: lower-case letters, digits, `-` and `_`, starting with a letter or a digit, at most 32 characters. It becomes the
/// name of a file in `engines/`, so nothing that could be a path is a word.
fn is_engine_word(w: &str) -> bool {
    let mut chars = w.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && w.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_'))
}

fn parse_engine_cmd(mut a: Args) -> Result<Command, ParseError> {
    const FORMS: &str = ENGINE_FORMS;
    let Some(engine) = a.next() else {
        return err(FORMS);
    };
    if !is_engine_word(&engine) {
        return err(format!(
            "ham engine takes the name of an engine first (lower-case letters, digits, - and _), got {engine:?}; {FORMS}"
        ));
    }
    let Some(sub) = a.next() else {
        return Ok(Command::Engine(EngineCommand {
            engine,
            action: EngineAction::Choose,
        }));
    };
    let action = match sub.as_str() {
        "init" => {
            scan("engine init", a, &[], &[], 0)?;
            EngineAction::Init
        }
        "show" => {
            scan("engine show", a, &[], &[], 0)?;
            EngineAction::Show
        }
        "check" => {
            scan("engine check", a, &[], &[], 0)?;
            EngineAction::Check
        }
        "edit" => {
            scan("engine edit", a, &[], &[], 0)?;
            EngineAction::Edit
        }
        "set" => {
            let s = scan("engine set", a, &[], &[], 2)?;
            EngineAction::Set {
                key: s.pos(0, "engine set", "key")?,
                value: s.pos(1, "engine set", "value")?,
            }
        }
        "unset" => {
            let s = scan("engine unset", a, &[], &[], 1)?;
            EngineAction::Unset {
                key: s.pos(0, "engine unset", "key")?,
            }
        }
        "import" => {
            let s = scan("engine import", a, &[], &["--replace"], 1)?;
            EngineAction::Import {
                file: s.pos(0, "engine import", "file")?,
                replace: s.has("--replace"),
            }
        }
        other => return err(format!("unknown engine command {other:?}; {FORMS}")),
    };
    Ok(Command::Engine(EngineCommand { engine, action }))
}

/// The options and words of `say`, `new-session`, `try-model` and `finish`: up to `max_pos` positional words (the lone `-` is one:
/// it means standard input), `--text <text>` for words that start with `-`, `--request <id>` and `--no-wait`.
struct Answer {
    positional: Vec<String>,
    text_option: Option<String>,
    request_id: Option<String>,
    no_wait: bool,
    /// `--next`, which only `say` takes (issue 1123).
    next: bool,
    /// `--now`, which only `say` takes (issue 1123).
    now: bool,
    /// `--model <id|alias>`, which only `say` takes (issue 1281).
    model: Option<String>,
    /// `--fetch-branch <branch>`, which only `say` takes (issue 1393).
    fetch_branch: Option<String>,
    /// `--check-result <file>`, which only `say` takes (issue 1354).
    check_result: Option<String>,
}

fn scan_answer(
    name: &str,
    mut a: Args,
    max_pos: usize,
    text_option: bool,
) -> Result<Answer, ParseError> {
    let mut out = Answer {
        positional: Vec::new(),
        text_option: None,
        request_id: None,
        no_wait: false,
        next: false,
        now: false,
        model: None,
        fetch_branch: None,
        check_result: None,
    };
    while let Some(tok) = a.next() {
        match tok.as_str() {
            "--request" => {
                if out.request_id.replace(a.value("--request")?).is_some() {
                    return err(format!("--request is given twice for ham {name}"));
                }
            }
            "--no-wait" => out.no_wait = true,
            "--next" if name == "say" => out.next = true,
            "--now" if name == "say" => out.now = true,
            "--model" if name == "say" => {
                if out.model.replace(a.value("--model")?).is_some() {
                    return err("--model is given twice for ham say");
                }
            }
            "--fetch-branch" if name == "say" => {
                if out
                    .fetch_branch
                    .replace(a.value("--fetch-branch")?)
                    .is_some()
                {
                    return err("--fetch-branch is given twice for ham say");
                }
            }
            "--check-result" if name == "say" => {
                if out
                    .check_result
                    .replace(a.value("--check-result")?)
                    .is_some()
                {
                    return err("--check-result is given twice for ham say");
                }
            }
            "--text" if text_option => {
                if out.text_option.replace(a.value("--text")?).is_some() {
                    return err(format!("--text is given twice for ham {name}"));
                }
            }
            t if t.starts_with('-') && t != "-" => {
                return err(format!("unknown option {t:?} for ham {name}"));
            }
            _ if out.positional.len() < max_pos => out.positional.push(tok),
            _ => return err(format!("unexpected argument {tok:?} for ham {name}")),
        }
    }
    Ok(out)
}

impl Answer {
    fn run_id(&self, name: &str) -> Result<String, ParseError> {
        self.positional
            .first()
            .cloned()
            .map_or_else(|| err(format!("ham {name} needs <runId>")), Ok)
    }

    /// The text: the positional word at `index` or `--text`, not both.
    fn text(&self, name: &str, index: usize) -> Result<Option<String>, ParseError> {
        match (self.positional.get(index), &self.text_option) {
            (Some(_), Some(_)) => err(format!("the text of ham {name} is given twice")),
            (Some(t), None) | (None, Some(t)) => Ok(Some(t.clone())),
            (None, None) => Ok(None),
        }
    }
}

/// Issue 1233: the switch of `ham say <runId> --status`.
const STATUS_FLAG: &str = "--status";

/// Issue 1233: whether `--status` stands as the switch among the words of `ham say`: a word `--status` right after `--text` or `--request` is
/// that option's value (a text that begins with a dash goes through `--text`), never the switch.
fn status_switch(tokens: &[String]) -> bool {
    tokens.iter().enumerate().any(|(i, t)| {
        t == STATUS_FLAG && !(i > 0 && matches!(tokens[i - 1].as_str(), "--text" | "--request"))
    })
}

/// Issue 1233: `ham say <runId> --status`, the state of the run's messages as the control plane stored them. It reads and sends nothing,
/// so it takes the run id and the switch and nothing else (`--json` is taken off before).
fn parse_message_status(a: Args) -> Result<Command, ParseError> {
    match a.tokens.as_slice() {
        [run_id, flag] if flag == STATUS_FLAG && !run_id.starts_with('-') => {
            Ok(Command::MessageStatus {
                run_id: run_id.clone(),
            })
        }
        [] | [_] => err("ham say --status needs <runId>"),
        _ => err(
            "ham say <runId> --status reads the state of the run's messages: it takes no text and no other option",
        ),
    }
}

fn parse_answer(name: &str, a: Args) -> Result<Command, ParseError> {
    let (max_pos, text_option) = match name {
        "finish" => (1, false),
        "new-session" => (2, true),
        "try-model" => (3, true),
        _ => (2, true),
    };
    let s = scan_answer(name, a, max_pos, text_option)?;
    let run_id = s.run_id(name)?;
    let (request_id, no_wait) = (s.request_id.clone(), s.no_wait);
    Ok(match name {
        "say" => {
            let text = s.text(name, 1)?.filter(|t| !t.trim().is_empty());
            let Some(text) = text else {
                return err(
                    "ham say needs <text> (a message for the coding agent; - reads standard input)",
                );
            };
            if s.next && s.now {
                return err(
                    "ham say takes --next or --now, not both: --next sends the message after the current turn, --now interrupts it",
                );
            }
            if (s.next || s.now) && request_id.is_some() {
                return err(
                    "--request names a question to answer, and --next and --now send a message instead: use one or the other",
                );
            }
            // Issue 1281: a model goes with a message, never with an answer: `--next` unless `--now` is given.
            if s.model.is_some() && request_id.is_some() {
                return err(
                    "--request names a question to answer, and --model sends a message that switches the model: use one or the other",
                );
            }
            // Issue 1393: a branch goes with a message, never with an answer: `--next` unless `--now` is given.
            if s.fetch_branch.is_some() && request_id.is_some() {
                return err(
                    "--request names a question to answer, and --fetch-branch sends a message that brings in a branch: use one or the other",
                );
            }
            // Issue 1354: a check result goes with a message, never with an answer: `--next` unless `--now` is given.
            if s.check_result.is_some() && request_id.is_some() {
                return err(
                    "--request names a question to answer, and --check-result sends a message that carries a check result: use one or the other",
                );
            }
            let message = s.model.is_some() || s.fetch_branch.is_some() || s.check_result.is_some();
            Command::Say {
                run_id,
                text,
                request_id,
                no_wait,
                next: s.next || (message && !s.now),
                now: s.now,
                model: s.model.clone(),
                fetch_branch: s.fetch_branch.clone(),
                check_result: s.check_result.clone(),
            }
        }
        "new-session" => Command::NewSession {
            run_id,
            text: s.text(name, 1)?.filter(|t| !t.trim().is_empty()),
            request_id,
            no_wait,
        },
        "try-model" => {
            let Some(model) = s.positional.get(1).cloned() else {
                return err("ham try-model needs <model> (an id or an alias such as opus)");
            };
            Command::TryModel {
                run_id,
                model,
                text: s.text(name, 2)?.filter(|t| !t.trim().is_empty()),
                request_id,
                no_wait,
            }
        }
        _ => Command::Finish {
            run_id,
            request_id,
            no_wait,
        },
    })
}

/// `ham watch` (issues 1068, 1079) or, with `--session`, the session watch (issue 1245). The session options without `--session` and
/// `--session` beside what only a watch of one run takes are usage errors.
/// `file_no_progress_after_s` is `run.watch_no_progress_after_minutes` of the config file in seconds ([`FileInputs`]): the threshold of a
/// watch that gives no `--no-progress-after`, never of `--ack`.
fn watch_command(s: &Sub, file_no_progress_after_s: Option<u32>) -> Result<Command, ParseError> {
    let Some(session) = s.opt("--session") else {
        for f in [
            "--ack",
            "--heartbeat",
            "--stale-after",
            "--oldest",
            "--until",
            "--no-progress-after",
        ] {
            if s.has(f) {
                return err(format!(
                    "{f} is an option of ham watch --session <name>; give the session"
                ));
            }
        }
        // Issue 1364: the run's events so far; `--once` and `--no-download` beside it change nothing.
        if s.has("--events") {
            return Ok(Command::WatchEvents {
                run_id: s.positional.first().cloned(),
                tail: s.opt("--tail").map(|v| watch_tail(&v)).transpose()?,
            });
        }
        if s.has("--tail") {
            return err(format!(
                "--tail keeps the newest events of {WATCH_EVENTS_FORM}; give --events"
            ));
        }
        return Ok(Command::Watch {
            run_id: s.positional.first().cloned(),
            no_download: s.has("--no-download"),
            once: s.has("--once"),
        });
    };
    if let Err(rule) = harness_protocol::session_watch::check_watch_session(&session) {
        return err(format!("--session {session:?}: {rule}"));
    }
    if s.has("--events") || s.has("--tail") {
        return err(format!(
            "ham watch --session reads the transitions of a session; --events and --tail read one run: {WATCH_EVENTS_FORM}"
        ));
    }
    if let Some(run) = s.positional.first() {
        return err(format!(
            "ham watch --session reads every run of the session; it takes no run id ({run}): use ham watch {run} for one run"
        ));
    }
    if s.has("--no-download") {
        return err(
            "ham watch --session downloads nothing; --no-download is an option of ham watch <runId>",
        );
    }
    let seconds = |f: &str| -> Result<Option<u32>, ParseError> {
        let Some(v) = s.opt(f) else { return Ok(None) };
        match v.parse::<u32>() {
            Ok(n) if (1..=MAX_WATCH_SECONDS).contains(&n) => Ok(Some(n)),
            _ => err(format!(
                "{f} takes whole seconds from 1 to {MAX_WATCH_SECONDS}, got {v:?}"
            )),
        }
    };
    let heartbeat_s = seconds("--heartbeat")?;
    let stale_after_s = seconds("--stale-after")?;
    let oldest = s.has("--oldest");
    if oldest && s.has("--once") {
        return err(
            "--oldest waits for one transition and --once reads the session once and returns; give one of them",
        );
    }
    // Issue 1350: the threshold of `no_progress` transitions, in whole minutes; the switch wins over the file's setting.
    let switch_no_progress_after_s = match s.opt("--no-progress-after") {
        None => None,
        Some(v) => match v.parse::<u32>() {
            Ok(n) if (1..=MAX_NO_PROGRESS_MINUTES).contains(&n) => Some(n * 60),
            _ => {
                return err(format!(
                    "--no-progress-after takes whole minutes from 1 to {MAX_NO_PROGRESS_MINUTES}, got {v:?}"
                ));
            }
        },
    };
    let no_progress_after_s = switch_no_progress_after_s.or(file_no_progress_after_s);
    let until = match s.opt("--until") {
        None => Vec::new(),
        Some(v) => {
            for (f, given) in [
                ("--once", s.has("--once")),
                ("--oldest", oldest),
                ("--ack", s.has("--ack")),
            ] {
                if given {
                    return err(format!(
                        "--until waits for one transition of the kinds it names; it takes no {f}"
                    ));
                }
            }
            let until = watch_until(&v)?;
            if until.contains(&crate::session_watch::Kind::NoProgress)
                && no_progress_after_s.is_none()
            {
                return err(NO_PROGRESS_NEEDS_THRESHOLD);
            }
            until
        }
    };
    let ack = match s.opt("--ack") {
        None => None,
        Some(v) => {
            if switch_no_progress_after_s.is_some() {
                return err(
                    "--ack records one acknowledgment and returns; it takes no --no-progress-after",
                );
            }
            if s.has("--once") || oldest || heartbeat_s.is_some() || stale_after_s.is_some() {
                return err(
                    "--ack records one acknowledgment and returns; it takes no --once, --oldest, --heartbeat or --stale-after",
                );
            }
            match v.split_once(':') {
                Some((run, t))
                    if harness_protocol::common::is_ulid(run)
                        && harness_protocol::common::is_ulid(t) =>
                {
                    Some(WatchAck {
                        run_id: run.to_string(),
                        transition_id: t.to_string(),
                    })
                }
                _ => {
                    return err(format!(
                        "--ack takes <runId>:<transitionId>, two ids of 26 characters as ham watch --session prints them, got {v:?}"
                    ));
                }
            }
        }
    };
    Ok(Command::WatchSession(WatchSessionArgs {
        session,
        once: s.has("--once"),
        oldest,
        heartbeat_s,
        stale_after_s,
        // An acknowledgment reads no threshold, so the file's setting is not carried into it.
        no_progress_after_s: if ack.is_some() {
            None
        } else {
            no_progress_after_s
        },
        ack,
        until,
    }))
}

/// The kinds of `--until <kind>[,<kind>...]` (issue 1350): words of [`crate::session_watch::Kind::ALL`] separated by commas, each kept once in
/// the order given. An empty part or an unknown word is a usage error that lists the words.
fn watch_until(v: &str) -> Result<Vec<crate::session_watch::Kind>, ParseError> {
    use crate::session_watch::Kind;
    let words = || {
        Kind::ALL
            .iter()
            .map(|k| k.word())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut out = Vec::new();
    for part in v.split(',') {
        let Some(k) = Kind::of_word(part) else {
            return err(format!(
                "--until takes kinds separated by commas, got {part:?}; the kinds are {}",
                words()
            ));
        };
        if !out.contains(&k) {
            out.push(k);
        }
    }
    Ok(out)
}

/// The `n` of `--tail <n>` (issue 1364): a whole number of 1 or more, written in decimal digits. There is no upper bound: a number too
/// large to count is every event.
fn watch_tail(v: &str) -> Result<usize, ParseError> {
    if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) && v.bytes().any(|b| b != b'0') {
        return Ok(v.parse::<usize>().unwrap_or(usize::MAX));
    }
    err(format!(
        "--tail takes a whole number of 1 or more, as in {WATCH_EVENTS_FORM}, got {v:?}"
    ))
}

fn parse_sub(name: &str, a: Args) -> Result<Command, ParseError> {
    let one = |a: Args| -> Result<String, ParseError> {
        scan(name, a, &[], &[], 1)?.pos(0, name, "runId")
    };
    Ok(match name {
        "runs" => {
            let s = scan(name, a, &["--ref", "--q"], &["--probes", "--no-runway"], 0)?;
            match (s.opt("--ref"), s.opt("--q")) {
                (Some(_), Some(_)) => {
                    return err("ham runs takes --q or --ref, not both");
                }
                // Issue 1299: the runs the server filter `q` passes; the runway belongs to the whole list.
                (None, Some(_)) if s.has("--no-runway") => {
                    return err("ham runs --q prints no runway; leave out --no-runway");
                }
                (None, Some(text)) => Command::RunsMatching {
                    q: runs_query(&text)?,
                    probes: s.has("--probes"),
                },
                // Issue 757: the runs of one ticket; the runway belongs to the whole list.
                (Some(_), None) if s.has("--no-runway") => {
                    return err("ham runs --ref prints no runway; leave out --no-runway");
                }
                (Some(k), None) => Command::TicketRuns {
                    ticket: crate::ticket::TicketRef::parse(&k).map_err(ParseError)?,
                    probes: s.has("--probes"),
                },
                (None, None) => Command::Runs {
                    probes: s.has("--probes"),
                    no_runway: s.has("--no-runway"),
                },
            }
        }
        "watch" => {
            let twice = |f: &str| a.tokens[a.pos..].iter().filter(|t| *t == f).count() > 1;
            if twice("--session") {
                return err("--session is given twice; one watch reads one session");
            }
            for f in [
                "--ack",
                "--heartbeat",
                "--stale-after",
                "--oldest",
                "--tail",
                "--until",
                "--no-progress-after",
            ] {
                if twice(f) {
                    return err(format!("{f} is given twice; give it once"));
                }
            }
            // Issue 1364: `--tail` takes its value as [`Args::value_not_option`] does, so `--tail --events` names the missing value of
            // `--tail`; a negative number (`--tail -1`) is a value, refused by the rule of `--tail`.
            if let Some(i) = a.tokens[a.pos..].iter().position(|t| t == "--tail") {
                let mut probe = Args {
                    tokens: a.tokens.clone(),
                    pos: a.pos + i + 1,
                    no_progress_after_s: a.no_progress_after_s,
                };
                if !probe
                    .tokens
                    .get(probe.pos)
                    .is_some_and(|n| n.parse::<i64>().is_ok())
                {
                    probe.value_not_option("--tail")?;
                }
            }
            let file_no_progress_after_s = a.no_progress_after_s;
            let s = scan(
                name,
                a,
                &[
                    "--session",
                    "--heartbeat",
                    "--stale-after",
                    "--ack",
                    "--tail",
                    "--until",
                    "--no-progress-after",
                ],
                &["--no-download", "--once", "--oldest", "--events"],
                1,
            )?;
            watch_command(&s, file_no_progress_after_s)?
        }
        "cancel" => {
            let s = scan(name, a, &[], &["--discard"], 1)?;
            Command::Cancel {
                run_id: s.pos(0, name, "runId")?,
                discard: s.has("--discard"),
            }
        }
        "models" => match scan(name, a, &[], &["--server"], 0)?.has("--server") {
            true => Command::ModelsServer,
            false => Command::Models,
        },
        "pr" if a.tokens.get(a.pos).is_none_or(|t| t != "close") => Command::Pr { run_id: one(a)? },
        "pr" => parse_pr_close(scan(name, a, &["--older-than", "--repo"], &["--yes"], 2)?)?,
        "pull" => {
            let s = scan(
                name,
                a,
                &["--artifact", "--read-back", "--before-refusal"],
                &["--snapshot"],
                1,
            )?;
            // The copy from before a storage refusal is neither the newest copy, the files read back nor a delivered file,
            // and its id is an event id, 26 characters of the id alphabet.
            let before_refusal = match s.opt("--before-refusal") {
                None => None,
                Some(_) if s.has("--snapshot") || s.has("--artifact") || s.has("--read-back") => {
                    return err(BEFORE_REFUSAL_USAGE);
                }
                Some(id) if harness_protocol::common::is_ulid(&id) => Some(id),
                Some(_) => return err(BEFORE_REFUSAL_USAGE),
            };
            if s.has("--snapshot") && s.has("--artifact") {
                return err(
                    "ham pull takes --snapshot or --artifact, not both: the snapshot is the work so far, an artifact is a delivered file",
                );
            }
            // The files read back from one session are neither the newest copy of the work nor a delivered file.
            if s.has("--read-back") && (s.has("--snapshot") || s.has("--artifact")) {
                return err(
                    "ham pull takes --read-back <n> alone, without --snapshot or --artifact: it downloads the files the service read back from the storage of session n",
                );
            }
            let read_back = match s.opt("--read-back") {
                None => None,
                // A plain session number and nothing else: no sign, no blank, no leading zero.
                Some(v) => match v.parse::<u32>() {
                    Ok(n) if (1..=MAX_SLICES).contains(&n) && n.to_string() == v => Some(n),
                    _ => {
                        return err(format!(
                            "--read-back takes the number of a session of the run, 1 to {MAX_SLICES}, got {v:?}"
                        ));
                    }
                },
            };
            let artifact = match (read_back, s.opt("--artifact").as_deref()) {
                _ if before_refusal.is_some() => {
                    PullArtifact::BeforeRefusal(before_refusal.unwrap_or_default())
                }
                (Some(n), _) => PullArtifact::ReadBack(n),
                (None, None) if s.has("--snapshot") => PullArtifact::Snapshot,
                (None, None | Some("zip")) => PullArtifact::Zip,
                (None, Some("partial")) => PullArtifact::Partial,
                (None, Some("evidence")) => PullArtifact::Evidence,
                (None, Some("findings")) => PullArtifact::Findings,
                (None, Some(v)) => {
                    return err(format!(
                        "--artifact takes zip, partial, evidence or findings, got {v:?}"
                    ));
                }
            };
            Command::Pull {
                run_id: s.pos(0, name, "runId")?,
                artifact,
            }
        }
        "clone" => {
            let s = scan(name, a, &[], &[], 2)?;
            let dir = s.positional.get(1).cloned();
            if dir.as_deref() == Some("") {
                return err("ham clone <dir> must name a directory, got an empty string");
            }
            Command::Clone {
                run_id: s.pos(0, name, "runId")?,
                dir,
            }
        }
        "decisions" => {
            // Issue 1262: one optional file; a second --download, a word, an empty name or another option is refused in one sentence.
            if a.tokens[a.pos..]
                .iter()
                .filter(|t| *t == "--download")
                .count()
                > 1
            {
                return err(DECISIONS_USAGE);
            }
            let s = scan(name, a, &["--download"], &["--all"], 0)
                .map_err(|_| ParseError(DECISIONS_USAGE.into()))?;
            let (all, download) = (s.has("--all"), s.opt("--download"));
            if download.as_deref().is_some_and(|f| f.trim().is_empty()) {
                return err(DECISIONS_USAGE);
            }
            Command::Decisions { all, download }
        }
        "costs" => {
            // Issue 21: each option once; a word, another option, a grouping or a day it cannot read is refused in one sentence.
            for f in ["--by", "--since", "--until"] {
                if a.tokens[a.pos..].iter().filter(|t| *t == f).count() > 1 {
                    return err(COSTS_USAGE);
                }
            }
            let s = scan(name, a, &["--by", "--since", "--until"], &[], 0)
                .map_err(|_| ParseError(COSTS_USAGE.into()))?;
            let by = match s.opt("--by") {
                None => crate::costs::CostsBy::default(),
                Some(w) => crate::costs::CostsBy::parse(&w)
                    .ok_or_else(|| ParseError(COSTS_USAGE.into()))?,
            };
            let (since, until) = (s.opt("--since"), s.opt("--until"));
            if [&since, &until]
                .iter()
                .any(|d| d.as_deref().is_some_and(|d| !is_utc_day(d)))
            {
                return err(COSTS_USAGE);
            }
            if let (Some(a), Some(b)) = (&since, &until)
                && a > b
            {
                return err(COSTS_USAGE);
            }
            Command::Costs { by, since, until }
        }
        "emptied" => {
            let s = scan(name, a, &["--base"], &[], 2)?;
            let older = s.pos(0, name, "older copy")?;
            let newer = s.pos(1, name, "newer copy")?;
            let base = s.opt("--base");
            if [&older, &newer].iter().any(|p| p.is_empty()) || base.as_deref() == Some("") {
                return err(EMPTIED_USAGE);
            }
            Command::Emptied { older, newer, base }
        }
        "push" => {
            let s = scan(name, a, &["--branch"], &[], 2)
                .map_err(|e| ParseError(mask_userinfo(&e.0)))?;
            let run_id = s.pos(0, name, "runId")?;
            // The first word must be a run id: a URL typed there is never repeated in an error.
            if !run_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                || run_id.is_empty()
                || run_id.len() > 64
            {
                return err(
                    "ham push takes the run id first (the id ham runs prints), then the git URL",
                );
            }
            let url = s.pos(1, name, "git-url")?;
            check_git_url(&url).map_err(|p| ParseError(format!("ham push: {p}")))?;
            let branch = s.opt("--branch");
            if let Some(b) = &branch {
                check_branch(b).map_err(|e| ParseError(format!("--branch {e}")))?;
            }
            Command::Push {
                run_id,
                url,
                branch,
            }
        }
        "link" => Command::Link { run_id: one(a)? },
        // Issue 1315: a word that starts with one `-` is a removal of `/tag`, never an option; the other words go through `scan` like the
        // words of any command, so an unknown `--option` is named as one.
        "tag" => {
            let (removals, rest): (Vec<String>, Vec<String>) = a.tokens[a.pos..]
                .iter()
                .cloned()
                .partition(|t| t.starts_with('-') && !t.starts_with("--"));
            let a = Args {
                tokens: rest,
                pos: 0,
                no_progress_after_s: a.no_progress_after_s,
            };
            let s = scan(name, a, &[], &[], 32)?;
            let run_id = s.pos(0, name, "runId")?;
            if run_id.is_empty()
                || run_id.len() > 64
                || !run_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            {
                return err(
                    "ham tag takes the run id first (the id ham runs prints), then the tags",
                );
            }
            tag_command(run_id, &s.positional[1..], &removals)?
        }
        "risk" => {
            let s = scan(name, a, &["--reason", "--hotfix-run"], &[], 3)?;
            parse_risk(s)?
        }
        "doctor" => {
            let s = scan(name, a, &["--catalog-max-age"], &[], 0)?;
            Command::Doctor {
                catalog_max_age_hours: s
                    .opt("--catalog-max-age")
                    .map(|v| parse_catalog_max_age(&v))
                    .transpose()?,
            }
        }
        "update" => {
            let s = scan(
                name,
                a,
                &["--wait"],
                &["--check", "--yes", "-y", "--no-wait"],
                0,
            )?;
            update_command(&s)?
        }
        "rules" => parse_rules(a)?,
        "lifecycle" => parse_lifecycle(a)?,
        "continue" => parse_continue(a)?,
        "resume" => {
            // Issue 1109: a resume sends the stopped run's own request again, so it keeps that run's compute; the refusal of `--compute`
            // names the follow-up that takes another one, with the run id and the kind the line gave.
            let rest = &a.tokens[a.pos..];
            if let Some(i) = rest.iter().position(|t| t == "--compute") {
                let kind = rest
                    .get(i + 1)
                    .filter(|k| ComputeMode::parse(k).is_some())
                    .map_or("instances", String::as_str);
                let run_id = rest
                    .iter()
                    .enumerate()
                    .find(|(j, t)| {
                        *j != i + 1
                            && !t.is_empty()
                            && t.len() <= 64
                            && !t.starts_with('-')
                            && t.bytes()
                                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                    })
                    .map_or("<runId>", |(_, t)| t.as_str());
                return err(format!(
                    "{RESUME_KEEPS}, so it takes no --compute; ham continue {run_id} --compute {kind} starts a follow-up run from \
                     the code that run delivered, with the compute you name"
                ));
            }
            let s = scan(name, a, &[], &["--all", "--dry-run"], 1)?;
            let (run_id, all) = (s.positional.first().cloned(), s.has("--all"));
            if run_id.is_some() == all {
                return err(
                    "ham resume takes one run id, or --all for every paused and stalled run",
                );
            }
            Command::Resume {
                run_id,
                all,
                dry_run: s.has("--dry-run"),
            }
        }
        "config" => parse_config_cmd(a)?,
        "engine" => parse_engine_cmd(a)?,
        "say" if status_switch(&a.tokens) => parse_message_status(a)?,
        "say" | "new-session" | "try-model" | "finish" => parse_answer(name, a)?,
        "review" => {
            // Issue 1349: the spec named twice is refused before `scan`, which would keep the last one.
            if a.tokens[a.pos..].iter().filter(|t| *t == "--spec").count() > 1 {
                return err("--spec is given twice; a review group has one spec");
            }
            let s = scan(name, a, &["--spec"], &["--findings"], 1)?;
            let run_id = s.positional.first().cloned().unwrap_or_default();
            if !harness_protocol::common::is_ulid(&run_id) {
                return err(REVIEW_USAGE);
            }
            Command::Review {
                run_id,
                spec: s.opt("--spec"),
                findings: s.has("--findings"),
            }
        }
        other => return err(format!("unknown command {other:?}")),
    })
}

/// The most minutes `ham update --wait` takes: one day.
pub const UPDATE_WAIT_MAX_MINUTES: u32 = 1440;

/// `ham update`: `--check` stands alone; `--no-wait` and `--wait` exclude each other.
fn update_command(s: &Sub) -> Result<Command, ParseError> {
    let (check, yes, no_wait) = (
        s.has("--check"),
        s.has("--yes") || s.has("-y"),
        s.has("--no-wait"),
    );
    let wait_minutes = match s.opt("--wait") {
        None => None,
        Some(v) => match v.parse::<u32>() {
            Ok(n) if (1..=UPDATE_WAIT_MAX_MINUTES).contains(&n) => Some(n),
            _ => {
                return err(format!(
                    "ham update --wait takes whole minutes from 1 to {UPDATE_WAIT_MAX_MINUTES}, not {v:?}"
                ));
            }
        },
    };
    if no_wait && wait_minutes.is_some() {
        return err("ham update takes --no-wait or --wait <minutes>, not both");
    }
    if check && (yes || no_wait || wait_minutes.is_some()) {
        return err(
            "ham update --check only shows the versions and the changes; it takes no other option",
        );
    }
    Ok(Command::Update {
        check,
        yes,
        no_wait,
        wait_minutes,
    })
}

/// Options of a new run that take a value (the target flags, `--prompt` and `--prompt-file` are told apart in [`mistyped_command`]).
const START_VALUE_OPTIONS: [&str; 27] = [
    "--prompt-file",
    "--read",
    "--tag",
    "--fetch-branch",
    "--test-command",
    "--base",
    "--model",
    "--rules",
    "--skills",
    "--continue",
    "--input-wait",
    "--goal",
    "--attach",
    "--compute",
    "--container-signals",
    "--max-run-hours",
    "--stall-window-minutes",
    "--command-grace-minutes",
    "--silence-minutes",
    "--model-region",
    "--check-wait",
    "--context",
    "--engine",
    "--provider-sharing",
    "--session",
    "--ref",
    "--ref-url",
];

/// The message for a first word that is no subcommand but one edit from one, such as `ham pul` or `ham psuh`, or one of the
/// words the user guide names as no command (`registry::NOT_COMMANDS`, issue 1066: `ham status`, `ham stop`). Any other first word is the
/// prompt of a new run, and the old messages for a start that lacks its target still say what is missing. The word is refused only when
/// nothing else says "this is a start": no target flag, no `--prompt`, and no second word other than one run id. A word of two letters or
/// fewer, or one with a character other than a letter, a digit, `-` or `_`, is a prompt. The text names both readings.
///
/// Issue 1219: a run id after the word (`ham status <runId>`, `ham show <runId>`, `ham pul <runId>`) is a person reading a run, not a
/// prompt of two words; the text names the unknown command, the closest commands and the reads of one run and of the list. A second bare
/// word that is no run id, or a run id and another word, is still two prompts.
fn mistyped_command(first: &str, rest: &[String]) -> Option<String> {
    let plain = first.len() >= 3
        && first.starts_with(|c: char| c.is_ascii_alphabetic())
        && first
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    if !plain {
        return None;
    }
    let mut run_id: Option<&str> = None;
    let mut tokens = rest.iter().map(String::as_str);
    while let Some(t) = tokens.next() {
        match t {
            "--repo" | "--new-repo" | "--s3-only" | "--prompt" | "--prompt-file" => return None,
            _ if START_VALUE_OPTIONS.contains(&t) => {
                tokens.next();
            }
            _ if t.starts_with('-') => {}
            _ if run_id.is_none() && harness_protocol::common::is_ulid(t) => run_id = Some(t),
            _ => return None,
        }
    }
    let read_one = run_id.map(|id| {
        format!(
            "; to read run {id} once: ham watch {id} --once --json, and to list your runs: ham runs --json; to read its events so far: \
             ham watch {id} --events"
        )
    });
    let typed = first.to_ascii_lowercase();
    let mut near: Vec<(usize, &str)> = crate::registry::subcommand_names()
        .into_iter()
        .map(|n| (crate::registry::edit_distance(&typed, n), n))
        .filter(|(d, _)| *d <= 1)
        .collect();
    near.sort_by_key(|(d, _)| *d);
    // Issue 1219: with a run id the words are a read of that run; a start with them as the prompt quotes them.
    let quoted_start = |closest: String| {
        read_one.as_ref().map(|read| {
            format!(
                "no command \"{first}\"{closest}{read}; to start a run with these words as the prompt, quote them and add --repo, \
                 --new-repo or --s3-only and --direct"
            )
        })
    };
    let Some(meant) = crate::registry::meant_by(&typed) else {
        if near.is_empty() {
            return None;
        }
        let names: Vec<&str> = near.into_iter().map(|(_, n)| n).collect();
        if let Some(text) = quoted_start(format!("; closest: {}", names.join(", "))) {
            return Some(text);
        }
        return Some(format!(
            "no command \"{first}\"; closest: {}; to start a run with \"{first}\" as the prompt, add --repo, --new-repo or --s3-only and --direct",
            names.join(", ")
        ));
    };
    // Issue 1066: the commands the word means lead, then the ones a typo is near.
    let mut names: Vec<&str> = meant.to_vec();
    for (_, n) in near {
        if !names.contains(&n) {
            names.push(n);
        }
    }
    let closest = if names.is_empty() {
        String::new()
    } else {
        format!("; closest: {}", names.join(", "))
    };
    if let Some(text) = quoted_start(closest.clone()) {
        return Some(text);
    }
    let start_line = if meant.is_empty() {
        "; a new run is ham \"<prompt>\" with --repo, --new-repo or --s3-only and --direct"
    } else {
        ""
    };
    Some(format!(
        "no command \"{first}\"{closest}{start_line}; to start a run with \"{first}\" as the prompt, give it as --prompt {first} with \
         --repo, --new-repo or --s3-only and --direct"
    ))
}

/// The options that take the next word as their value, wherever they stand (a value is never read as a flag such as `--json` or `--help`).
pub const VALUE_OPTIONS: [&str; 38] = [
    "--read",
    "--tag",
    "--fetch-branch",
    "--test-command",
    "--prompt",
    "--prompt-file",
    "--repo",
    "--new-repo",
    "--base",
    "--rules",
    "--model",
    "--artifact",
    "--continue",
    "--request",
    "--text",
    "--input-wait",
    "--branch",
    "--pack",
    "--skills",
    "--goal",
    "--attach",
    "--compute",
    "--container-signals",
    "--max-run-hours",
    "--stall-window-minutes",
    "--command-grace-minutes",
    "--silence-minutes",
    "--model-region",
    "--check-wait",
    "--check-result",
    "--context",
    "--engine",
    "--provider-sharing",
    "--ref",
    "--ref-url",
    "--q",
    "--spec",
    "--head",
];

/// For each word of `args`: true when it stands as the value of the option before it. `--skills` is a switch of `ham rules init --pack ..`
/// and takes a directory in every other form; a `--json` that is not a value is a flag and takes no value.
pub fn value_positions<S: AsRef<str>>(args: &[S]) -> Vec<bool> {
    let in_rules = args.first().is_some_and(|a| a.as_ref() == "rules");
    let mut out = Vec::with_capacity(args.len());
    let mut prev_takes_value = false;
    for a in args {
        let a = a.as_ref();
        out.push(prev_takes_value);
        prev_takes_value = if prev_takes_value || a == "--json" {
            false
        } else {
            VALUE_OPTIONS.contains(&a) && !(in_rules && a == "--skills")
        };
    }
    out
}

/// Parses `ham` arguments (without the program name).
pub fn parse<S: AsRef<str>>(args: &[S]) -> Result<Invocation, ParseError> {
    parse_with_file(args, &FileInputs::default())
}

/// What the config file lends the parse: the threshold of `run.watch_no_progress_after_minutes`
/// in seconds (issue 1350), which `ham watch --session` takes when `--no-progress-after` is not given (the switch wins) and `--ack` ignores.
/// The binary reads the file before it parses; a file that cannot be read lends nothing, and the default lends nothing ([`parse`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileInputs {
    pub no_progress_after_s: Option<u32>,
}

/// [`parse`] with what the config file lends it ([`FileInputs`]).
pub fn parse_with_file<S: AsRef<str>>(
    args: &[S],
    file: &FileInputs,
) -> Result<Invocation, ParseError> {
    let mut json = false;
    let mut tokens = Vec::with_capacity(args.len());
    // `--json` is a flag wherever it stands, except as the value of the option before it.
    let is_value = value_positions(args);
    for (a, value) in args.iter().zip(is_value) {
        let a = a.as_ref();
        if a == "--json" && !value {
            json = true;
            continue;
        }
        tokens.push(a.to_string());
    }
    let Some(first) = tokens.first().cloned() else {
        return err(format!(
            "ham \"<prompt>\" (--repo cc:<name> | --new-repo cc:<name> | --s3-only) --direct | ham <command> ({})",
            crate::registry::subcommand_names().join(", ")
        ));
    };
    let rest = Args {
        tokens: tokens[1..].to_vec(),
        pos: 0,
        no_progress_after_s: file.no_progress_after_s,
    };
    // The registry is the list of subcommands (a test pins it equal to `SUBCOMMANDS`).
    let command = if crate::registry::subcommand(&first).is_some() {
        parse_sub(&first, rest)?
    } else {
        if let Some(message) = mistyped_command(&first, &rest.tokens) {
            return err(message);
        }
        parse_start(Some(first), rest)?
    };
    if json && matches!(command, Command::Update { check: false, .. }) {
        return err(
            "ham update --json goes with --check: the update itself hands the terminal to setup",
        );
    }
    Ok(Invocation { json, command })
}

/// The prompt of a start or a follow-up as the line gave it: the source the client reads (issue 1331), else the text. A follow-up's text of a
/// lone `-` goes as `--text -`, the one form that reads it as text; a follow-up without a text writes nothing (the editor opens).
fn push_prompt(push: &mut impl FnMut(&[&str]), d: &DirectArgs, follow_up: bool) {
    match &d.prompt_from {
        Some(PromptFrom::File(path)) => push(&["--prompt-file", path]),
        Some(PromptFrom::Stdin) => push(&["--prompt", "-"]),
        None if follow_up && d.prompt.is_empty() => {}
        None if follow_up && d.prompt == "-" => push(&["--text", "-"]),
        // Issue 1331 review: a new run has no text form of a lone dash; the word `-` parses to the refusal `LONE_DASH_PROMPT`, never to a read of
        // standard input.
        None if d.prompt == "-" => push(&["-"]),
        None => push(&["--prompt", &d.prompt]),
    }
}

/// The text of an answer: positional, or `--text` when it starts with `-` (the lone `-` stays positional and means standard input).
fn push_text(push: &mut impl FnMut(&[&str]), text: Option<&str>) {
    if let Some(t) = text {
        if t.starts_with('-') && t != "-" {
            push(&["--text", t]);
        } else {
            push(&[t]);
        }
    }
}

/// The start options of package REQ1 (`--goal`, `--research` / `--no-research`, `--allow-third-party`, `--attach`) of a direct run.
/// `by_ticket` is true for `ham continue --ref <key>`, whose line names the ticket in place of the run id.
fn push_members(push: &mut impl FnMut(&[&str]), d: &DirectArgs, by_ticket: bool) {
    if let Some(g) = d.goal {
        push(&["--goal", if g { "on" } else { "off" }]);
    }
    match d.research {
        Some(true) => push(&["--research"]),
        Some(false) => push(&["--no-research"]),
        None => {}
    }
    if d.allow_third_party {
        push(&["--allow-third-party"]);
    }
    if d.no_follow {
        push(&["--no-follow"]);
    }
    for f in &d.attach {
        push(&["--attach", f]);
    }
    if d.allow_attached_secrets {
        push(&["--allow-attached-secrets"]);
    }
    if d.keep_uploads {
        push(&["--keep-uploads"]);
    }
    match d.test_account {
        Some(true) => push(&["--test-account"]),
        Some(false) => push(&["--no-test-account"]),
        None => {}
    }
    for r in &d.read {
        push(&["--read", &read_word(r)]);
    }
    for b in &d.fetch_branches {
        push(&["--fetch-branch", b]);
    }
    if let Some(c) = d.compute {
        push(&["--compute", c.word()]);
    }
    if let Some(list) = &d.container_signals {
        push(&[
            "--container-signals",
            &crate::container_signals::setting_text(list),
        ]);
    }
    if let Some(h) = d.max_run_hours {
        push(&["--max-run-hours", &h.to_string()]);
    }
    if let Some(m) = d.stall_window_minutes {
        push(&["--stall-window-minutes", &m.to_string()]);
    }
    if let Some(m) = d.command_grace_minutes {
        push(&["--command-grace-minutes", &m.to_string()]);
    }
    if let Some(r) = &d.model_region {
        push(&["--model-region", r]);
    }
    if let Some(m) = d.silence_minutes {
        push(&["--silence-minutes", &m.to_string()]);
    }
    if let Some(m) = d.check_wait {
        push(&["--check-wait", &m.to_string()]);
    }
    if let Some(c) = &d.context {
        push(&["--context", &c.word()]);
    }
    if let Some(e) = &d.engine {
        push(&["--engine", e]);
    }
    if let Some(p) = d.provider_sharing {
        push(&["--provider-sharing", if p { "on" } else { "off" }]);
    }
    if let Some(s) = &d.watch_session {
        push(&["--session", s]);
    }
    for t in &d.tags {
        push(&["--tag", t]);
    }
    // Issue 757: the ticket of a run. A follow-up by ticket names it in place of the run id (`Command::Continue` above), so only its
    // address follows here.
    if let Some(t) = &d.ticket {
        if !by_ticket {
            push(&["--ref", &t.query()]);
        }
        if let Some(u) = &t.url {
            push(&["--ref-url", u]);
        }
    }
}

fn push_answer_options(push: &mut impl FnMut(&[&str]), request_id: Option<&str>, no_wait: bool) {
    if let Some(r) = request_id {
        push(&["--request", r]);
    }
    if no_wait {
        push(&["--no-wait"]);
    }
}

impl Command {
    /// Whether the command writes in the folder of the user's own files (`config.toml`, `engines/`, `rules/`, `skills/`, `continue.md`,
    /// `review.md`). While only the folder of the earlier command name holds those files, such a command is refused (`config_dir::write_refusal`)
    /// before it opens an editor or builds anything. `config migrate` writes only the new folder, so it is not one.
    pub fn writes_config_folder(&self) -> bool {
        match self {
            Command::Config(ConfigCommand::Set { .. } | ConfigCommand::Unset { .. })
            | Command::Config(ConfigCommand::Edit) => true,
            Command::Engine(EngineCommand { action, .. }) => {
                !matches!(action, EngineAction::Show | EngineAction::Check)
            }
            Command::Rules(
                RulesCommand::Init
                | RulesCommand::InitNoSkills
                | RulesCommand::InitPack { .. }
                | RulesCommand::Edit { .. },
            ) => true,
            _ => false,
        }
    }
}

impl Invocation {
    /// The canonical argv; `parse(&inv.to_argv()) == Ok(inv)` for every invocation the parser and the New run form make. A start that holds
    /// the prompt text `-`, which neither makes, gives the word `-`, which parses to the refusal [`LONE_DASH_PROMPT`] (issue 1331 review).
    pub fn to_argv(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        let mut push = |xs: &[&str]| v.extend(xs.iter().map(|x| (*x).to_string()));
        match &self.command {
            Command::StartDirect(d) | Command::CheckStart(d) => {
                push_prompt(&mut push, d, false);
                match &d.target {
                    TargetArg::Repo(t) => push(&["--repo", &t.to_string()]),
                    TargetArg::NewRepo(t) => push(&["--new-repo", &t.to_string()]),
                    TargetArg::S3Only => push(&["--s3-only"]),
                }
                push(&["--direct"]);
                if let Some(m) = &d.model {
                    push(&["--model", m]);
                }
                if let Some(b) = &d.base {
                    push(&["--base", b]);
                }
                if let Some(r) = &d.rules {
                    push(&["--rules", r]);
                }
                if d.no_rules {
                    push(&["--no-rules"]);
                }
                if let Some(c) = &d.continue_file {
                    push(&["--continue", c]);
                }
                if let Some(t) = &d.test_command_file {
                    push(&["--test-command", t]);
                }
                if let Some(w) = d.input_wait {
                    push(&["--input-wait", &w.to_string()]);
                }
                if let Some(s) = &d.skills {
                    push(&["--skills", s]);
                }
                if d.no_skills {
                    push(&["--no-skills"]);
                }
                push_members(&mut push, d, false);
                if matches!(self.command, Command::CheckStart(_)) {
                    push(&["--check"]);
                }
            }
            Command::Continue(d, explicit) => {
                // Issue 757: `ham continue --ref <key>` names the ticket in place of the run id.
                match (&d.continue_from, &d.ticket) {
                    (None, Some(t)) => push(&["continue", "--ref", &t.query()]),
                    (from, _) => push(&["continue", from.as_deref().unwrap_or_default()]),
                }
                match explicit {
                    Some(TargetArg::Repo(t)) => push(&["--repo", &t.to_string()]),
                    Some(TargetArg::NewRepo(t)) => push(&["--new-repo", &t.to_string()]),
                    Some(TargetArg::S3Only) => push(&["--s3-only"]),
                    None => {}
                }
                if d.review {
                    push(&["--review"]);
                }
                if let Some(h) = &d.review_head {
                    push(&["--head", h]);
                }
                if d.no_carry {
                    push(&["--no-carry"]);
                }
                push_prompt(&mut push, d, true);
                if let Some(m) = &d.model {
                    push(&["--model", m]);
                }
                if let Some(r) = &d.rules {
                    push(&["--rules", r]);
                }
                if d.no_rules {
                    push(&["--no-rules"]);
                }
                if let Some(c) = &d.continue_file {
                    push(&["--continue", c]);
                }
                if let Some(t) = &d.test_command_file {
                    push(&["--test-command", t]);
                }
                if let Some(w) = d.input_wait {
                    push(&["--input-wait", &w.to_string()]);
                }
                if let Some(s) = &d.skills {
                    push(&["--skills", s]);
                }
                if d.no_skills {
                    push(&["--no-skills"]);
                }
                push_members(&mut push, d, d.continue_from.is_none());
            }
            Command::Lifecycle(LifecycleCommand::Init { dir, kiro }) => {
                push(&["lifecycle", "init"]);
                if *kiro {
                    push(&["--kiro"]);
                }
                push(&[dir]);
            }
            Command::Lifecycle(LifecycleCommand::Story { file }) => {
                push(&["lifecycle", "story", file]);
            }
            Command::Rules(r) => match r {
                RulesCommand::Init => push(&["rules", "init"]),
                RulesCommand::InitNoSkills => push(&["rules", "init", "--no-skills"]),
                RulesCommand::InitPack {
                    pack,
                    skills_as_rules,
                    skills,
                } => {
                    push(&["rules", "init", "--pack", pack.name()]);
                    if *skills_as_rules {
                        push(&["--skills-as-rules"]);
                    }
                    if *skills {
                        push(&["--skills"]);
                    }
                }
                RulesCommand::Edit { which } => {
                    push(&["rules", "edit"]);
                    if let Some(w) = which {
                        push(&[w]);
                    }
                }
                RulesCommand::Show {
                    rules,
                    no_rules,
                    continue_file,
                    skills,
                    no_skills,
                } => {
                    push(&["rules", "show"]);
                    if let Some(r) = rules {
                        push(&["--rules", r]);
                    }
                    if *no_rules {
                        push(&["--no-rules"]);
                    }
                    if let Some(c) = continue_file {
                        push(&["--continue", c]);
                    }
                    if let Some(k) = skills {
                        push(&["--skills", k]);
                    }
                    if *no_skills {
                        push(&["--no-skills"]);
                    }
                }
            },
            Command::Runs { probes, no_runway } => {
                push(&["runs"]);
                if *probes {
                    push(&["--probes"]);
                }
                if *no_runway {
                    push(&["--no-runway"]);
                }
            }
            Command::TicketRuns { ticket, probes } => {
                push(&["runs", "--ref", &ticket.query()]);
                if *probes {
                    push(&["--probes"]);
                }
            }
            Command::RunsMatching { q, probes } => {
                push(&["runs", "--q", q]);
                if *probes {
                    push(&["--probes"]);
                }
            }
            Command::Watch {
                run_id,
                no_download,
                once,
            } => {
                push(&["watch"]);
                if let Some(r) = run_id {
                    push(&[r]);
                }
                if *no_download {
                    push(&["--no-download"]);
                }
                if *once {
                    push(&["--once"]);
                }
            }
            Command::WatchEvents { run_id, tail } => {
                push(&["watch"]);
                if let Some(r) = run_id {
                    push(&[r]);
                }
                push(&["--events"]);
                if let Some(n) = tail {
                    push(&["--tail", &n.to_string()]);
                }
            }
            Command::WatchSession(w) => {
                push(&["watch", "--session", &w.session]);
                if w.once {
                    push(&["--once"]);
                }
                if w.oldest {
                    push(&["--oldest"]);
                }
                if let Some(n) = w.heartbeat_s {
                    push(&["--heartbeat", &n.to_string()]);
                }
                if let Some(n) = w.stale_after_s {
                    push(&["--stale-after", &n.to_string()]);
                }
                if let Some(a) = &w.ack {
                    push(&["--ack", &format!("{}:{}", a.run_id, a.transition_id)]);
                }
                if !w.until.is_empty() {
                    let words: Vec<&str> = w.until.iter().map(|k| k.word()).collect();
                    push(&["--until", &words.join(",")]);
                }
                if let Some(s) = w.no_progress_after_s {
                    push(&["--no-progress-after", &(s / 60).to_string()]);
                }
            }
            Command::Cancel { run_id, discard } => {
                push(&["cancel", run_id]);
                if *discard {
                    push(&["--discard"]);
                }
            }
            Command::Models => push(&["models"]),
            Command::ModelsServer => push(&["models", "--server"]),
            Command::Config(c) => match c {
                ConfigCommand::List => push(&["config"]),
                ConfigCommand::Get { key } => push(&["config", "get", key]),
                ConfigCommand::Set { key, value } => push(&["config", "set", key, value]),
                ConfigCommand::Unset { key } => push(&["config", "unset", key]),
                ConfigCommand::Show => push(&["config", "show"]),
                ConfigCommand::Check { strict } => {
                    push(&["config", "check"]);
                    if *strict {
                        push(&["--strict"]);
                    }
                }
                ConfigCommand::Edit => push(&["config", "edit"]),
                ConfigCommand::Docs => push(&["config", "docs"]),
                ConfigCommand::Migrate { dry_run } => {
                    push(&["config", "migrate"]);
                    if *dry_run {
                        push(&["--dry-run"]);
                    }
                }
            },
            Command::Engine(EngineCommand { engine, action }) => {
                push(&["engine", engine]);
                match action {
                    EngineAction::Choose => {}
                    EngineAction::Init => push(&["init"]),
                    EngineAction::Show => push(&["show"]),
                    EngineAction::Check => push(&["check"]),
                    EngineAction::Edit => push(&["edit"]),
                    EngineAction::Set { key, value } => push(&["set", key, value]),
                    EngineAction::Unset { key } => push(&["unset", key]),
                    EngineAction::Import { file, replace } => {
                        push(&["import", file]);
                        if *replace {
                            push(&["--replace"]);
                        }
                    }
                }
            }
            Command::Pr { run_id } => push(&["pr", run_id]),
            Command::PrClose(c) => c.argv().iter().for_each(|w| push(&[w])),
            Command::Pull { run_id, artifact } => {
                push(&["pull", run_id]);
                match artifact {
                    PullArtifact::Zip => {}
                    PullArtifact::Partial => push(&["--artifact", "partial"]),
                    PullArtifact::Evidence => push(&["--artifact", "evidence"]),
                    PullArtifact::Findings => push(&["--artifact", "findings"]),
                    PullArtifact::Snapshot => push(&["--snapshot"]),
                    PullArtifact::ReadBack(n) => push(&["--read-back", &n.to_string()]),
                    PullArtifact::BeforeRefusal(id) => push(&["--before-refusal", id]),
                }
            }
            Command::Clone { run_id, dir } => {
                push(&["clone", run_id]);
                if let Some(d) = dir {
                    push(&[d]);
                }
            }
            Command::Decisions { all, download } => {
                push(&["decisions", "--all"][..1 + usize::from(*all)]);
                if let Some(f) = download {
                    push(&["--download", f]);
                }
            }
            Command::Costs { by, since, until } => {
                push(&["costs", "--by", by.word()]);
                for (option, day) in [("--since", since), ("--until", until)] {
                    if let Some(d) = day {
                        push(&[option, d]);
                    }
                }
            }
            Command::Emptied { older, newer, base } => {
                // The parser takes no path that starts with `-` (it reads as an option), so the argv reads back the same.
                push(&["emptied", older, newer]);
                if let Some(b) = base {
                    push(&["--base", b]);
                }
            }
            Command::Push {
                run_id,
                url,
                branch,
            } => {
                push(&["push", run_id, url]);
                if let Some(b) = branch {
                    push(&["--branch", b]);
                }
            }
            Command::Link { run_id } => push(&["link", run_id]),
            Command::Tag {
                run_id,
                add,
                remove,
            } => {
                push(&["tag", run_id]);
                for t in add {
                    push(&[t]);
                }
                for t in remove {
                    push(&[&format!("-{t}")]);
                }
            }
            Command::Risk(RiskCommand::Calibration) => push(&["risk", "calibration"]),
            Command::Risk(RiskCommand::Record {
                run_id,
                decision,
                reason,
                hotfix_run_id,
            }) => {
                push(&["risk", "record", run_id, decision.word()]);
                if let Some(r) = reason {
                    push(&["--reason", r]);
                }
                if let Some(h) = hotfix_run_id {
                    push(&["--hotfix-run", h]);
                }
            }
            Command::Resume {
                run_id,
                all,
                dry_run,
            } => {
                push(&["resume"]);
                if let Some(r) = run_id {
                    push(&[r]);
                }
                if *all {
                    push(&["--all"]);
                }
                if *dry_run {
                    push(&["--dry-run"]);
                }
            }
            Command::Update {
                check,
                yes,
                no_wait,
                wait_minutes,
            } => {
                push(&["update"]);
                if *check {
                    push(&["--check"]);
                }
                if *yes {
                    push(&["--yes"]);
                }
                if *no_wait {
                    push(&["--no-wait"]);
                }
                if let Some(m) = wait_minutes {
                    push(&["--wait", &m.to_string()]);
                }
            }
            Command::Doctor {
                catalog_max_age_hours,
            } => {
                push(&["doctor"]);
                if let Some(h) = catalog_max_age_hours {
                    push(&["--catalog-max-age", &h.to_string()]);
                }
            }
            Command::MessageStatus { run_id } => push(&["say", run_id, "--status"]),
            Command::Say {
                run_id,
                text,
                request_id,
                no_wait,
                next,
                now,
                model,
                fetch_branch,
                check_result,
            } => {
                push(&["say", run_id]);
                push_text(&mut push, Some(text.as_str()));
                push_answer_options(&mut push, request_id.as_deref(), *no_wait);
                if *next {
                    push(&["--next"]);
                }
                if *now {
                    push(&["--now"]);
                }
                if let Some(m) = model {
                    push(&["--model", m]);
                }
                if let Some(b) = fetch_branch {
                    push(&["--fetch-branch", b]);
                }
                if let Some(f) = check_result {
                    push(&["--check-result", f]);
                }
            }
            Command::NewSession {
                run_id,
                text,
                request_id,
                no_wait,
            } => {
                push(&["new-session", run_id]);
                push_text(&mut push, text.as_deref());
                push_answer_options(&mut push, request_id.as_deref(), *no_wait);
            }
            Command::TryModel {
                run_id,
                model,
                text,
                request_id,
                no_wait,
            } => {
                push(&["try-model", run_id, model]);
                push_text(&mut push, text.as_deref());
                push_answer_options(&mut push, request_id.as_deref(), *no_wait);
            }
            Command::Finish {
                run_id,
                request_id,
                no_wait,
            } => {
                push(&["finish", run_id]);
                push_answer_options(&mut push, request_id.as_deref(), *no_wait);
            }
            Command::Review {
                run_id,
                spec,
                findings,
            } => {
                push(&["review", run_id]);
                if let Some(s) = spec {
                    push(&["--spec", s]);
                }
                if *findings {
                    push(&["--findings"]);
                }
            }
        }
        if self.json {
            v.push("--json".into());
        }
        v
    }
}
