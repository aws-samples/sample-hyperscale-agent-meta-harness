//! The command line: `ham` alone opens the TUI; `ham "<prompt>"... --direct`
//! starts a run and watches it; `ham watch`, `ham pull`, `ham clone`, `ham link`, `ham runs`,
//! `ham doctor` and the commands of `crate::commands` (`cancel`, `pr`). On a terminal
//! without `--json` a watched run opens in the TUI dashboard; otherwise output is lines (plain or
//! JSON). Exit codes: `ham_core::exit` (run states for a watched run, 1 errors, 2 usage).
//! Local state is the user's own files (`config.toml`, the rules and skills directories, `continue.md`) and downloads (invariant 5);
//! errors name the failing call and never carry a request body,
//! a presigned query or a credential.
//!
//! The commands that are not a stream or a start ([`execute`]) write to an [`Output`] and return their exit code, so the shell and the
//! chat box run the same code: the shell with [`Output::live`], the box with [`run_captured`], which gives back the text as data.
//! `watch` and a new run stay with the shell: they own the terminal until they end.

use crate::api::{Api, ApiError};
use crate::clone::{Git, RunRequest, clone_run};
use crate::commands::{self, AnswerOptions};
use crate::config_cmd;
use crate::http::{ControlPlane, redact_url};
use crate::https::HttpsPlane;
use crate::json_error::JsonError;
use crate::output::{Output, Stream};
use crate::pull::{card, pull_with, range_bytes, select};
use crate::push::{PushError, PushRequest, push_run};
use crate::sigv4::Signer;
use crate::start::{launch_nonce, start_direct_with_files};
use crate::tui::{App, DirectSettings};
use crate::watch::{WatchOptions, exit_of, pulled_json, watch_with_links};
use ham_core::command::{
    Command, DirectArgs, Invocation, PullArtifact, TargetArg, parse_with_file,
};
use ham_core::config::{Config, download_dir};
use ham_core::exit::{ERROR, USAGE, exit_code};
use ham_core::render::{FinalCard, final_card};
use ham_core::request::{
    resolve_run_settings_continuing, resolve_run_settings_with_stage_list, wants_stage_engine_of,
    wants_stage_model,
};
use ham_core::sanitize::sanitize_line;
use ham_core::state::RunState;
use ham_core::ticket::TicketRef;
use harness_protocol::api::v1::{RunSummary, RunTarget};
use serde_json::json;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Polling interval for the run in focus.
pub const FOCUSED_POLL: Duration = Duration::from_secs(1);

type CliApi = Api<crate::backends::Backends<HttpsPlane>>;

/// An error: `ham: <msg>` on standard error and exit 1; under `--json` also the object of [`crate::json_error`] with the code `error`
/// (issue 1367).
fn fail(msg: impl std::fmt::Display) -> i32 {
    fail_with(JsonError::error(&msg), msg)
}

/// [`fail`] whose object under `--json` is `json`.
fn fail_with(json: JsonError, msg: impl std::fmt::Display) -> i32 {
    eprintln!("ham: {msg}");
    crate::json_error::shell(&json);
    ERROR
}

/// [`fail`] of a call that failed with `e`: under `--json` the object carries the stage's code and status when the stage answered.
fn fail_call(e: &ApiError, msg: impl std::fmt::Display) -> i32 {
    fail_with(JsonError::refused(e, &msg), msg)
}

/// A usage error of the shell: `usage: <msg>` on standard error and exit 2; under `--json` also the object with the code `usage`.
fn usage(msg: impl std::fmt::Display) -> i32 {
    eprintln!("usage: {msg}");
    crate::json_error::shell(&JsonError::usage(&msg));
    USAGE
}

/// A file the user has to correct before a run can start: `ham: <msg>` on standard error and exit 2, the object with the code `usage`.
fn usage_ham(msg: impl std::fmt::Display) -> i32 {
    eprintln!("ham: {msg}");
    crate::json_error::shell(&JsonError::usage(&msg));
    USAGE
}

/// [`fail`] onto an [`Output`].
fn fail_out(out: &Output, msg: impl std::fmt::Display) -> i32 {
    fail_out_with(out, JsonError::error(&msg), msg)
}

/// [`fail_out`] whose object under `--json` is `json`, written through `out` so a captured output holds the line the shell prints.
fn fail_out_with(out: &Output, json: JsonError, msg: impl std::fmt::Display) -> i32 {
    out.err_line(format!("ham: {msg}"));
    crate::json_error::write(out, &json);
    ERROR
}

/// [`fail_out`] of a call that failed with `e` (see [`fail_call`]).
fn fail_out_call(out: &Output, e: &ApiError, msg: impl std::fmt::Display) -> i32 {
    fail_out_with(out, JsonError::refused(e, &msg), msg)
}

/// A command that cannot run in this place: the usage exit code and the reason on standard error; under `--json` also the object with
/// the code `usage`.
fn not_here(out: &Output, msg: &str) -> i32 {
    out.err_line(format!("usage: {msg}"));
    crate::json_error::write(out, &JsonError::usage(msg));
    USAGE
}

/// The process environment, through the fallback to the earlier names of the client's variables (`ham_core::envnames`).
fn env(k: &str) -> Option<String> {
    ham_core::envnames::os_env(k)
}

fn interactive() -> bool {
    std::io::stdout().is_terminal() && std::io::stdin().is_terminal()
}

/// The config file (absent is empty), its path for messages. A file with a bad key is refused with the line of each problem.
fn load_config() -> Result<(Config, String), String> {
    config_cmd::load(&env).map(|(cfg, path)| (cfg, path.display().to_string()))
}

/// The config for `ham doctor`: the keys that could be read from a file with a bad key, so the checks that need the stage still run and
/// the bad lines are listed with them. A file that leaves nothing to connect with (not TOML, too large, no readable `apiEndpoint`) is the
/// whole report: the lines of what is wrong, and exit 1 (`Err` holds that exit code).
fn doctor_config(json: bool) -> Result<(Config, String), i32> {
    let loaded = config_cmd::load_file(&env).map_err(fail)?;
    let shown = loaded.shown();
    let usable = loaded.refusal().is_none()
        && (loaded.read.findings.is_empty() || loaded.read.config.api_endpoint.is_some());
    if usable {
        return Ok((loaded.read.config, shown));
    }
    let report = crate::doctor::Doctor {
        checks: crate::doctor::config_checks(&env),
        allowlist: Vec::new(),
        lists: Vec::new(),
    };
    Err(crate::doctor::report(&report, json, &Output::live()))
}

/// The client's backends from the config: `default` from the three top-level keys and one more for each `[[backend]]` table. A config with
/// no table has the one backend it always had, and a failure to build it ends the start with the words it always had; with several, a backend
/// that cannot be built is a `Down` entry and the others work.
async fn connect(cfg: &Config, shown: &str) -> Result<CliApi, String> {
    if let Some(problem) = ham_core::backends::check_backends(cfg).into_iter().next() {
        return Err(format!("{problem}. Your config file is {shown}."));
    }
    let defs = ham_core::backends::backend_defs(cfg);
    if let [only] = defs.as_slice()
        && only.api_endpoint.as_deref().is_none_or(str::is_empty)
    {
        return Err(format!(
            "No stage URL is set. You set api_endpoint to your stage URL with `ham config set api_endpoint <url>`. Your stage URL ends in /direct, or in /<stage> for a stage of another name. Your config file is {shown}."
        ));
    }
    let backends = crate::backends::Backends::connect(
        defs,
        cfg.default_backend.clone(),
        crate::backends::https_factory(
            ham_core::config::aws_env_credentials(&env, cfg)?,
            crate::sigv4::Registry::new(),
        ),
    )
    .await?;
    backends.install_title_version();
    Ok(Api::new(Arc::new(backends))
        .waiting_during_update(ham_core::config::wait_for_stage_update(cfg))
        .reporting_after_delivery(ham_core::config::report_after_delivery(cfg)))
}

/// The one-stage client of the top-level keys, for `ham-admin`, which administers a single stage.
async fn connect_single(cfg: &Config, shown: &str) -> Result<Api<HttpsPlane>, String> {
    let Some(endpoint) = cfg.api_endpoint.as_deref().filter(|e| !e.is_empty()) else {
        return Err(format!(
            "No stage URL is set. You set api_endpoint to your stage URL with `ham config set api_endpoint <url>`. Your stage URL ends in /direct, or in /<stage> for a stage of another name. Your config file is {shown}."
        ));
    };
    let signer = Signer::from_profile_with(
        cfg.aws_profile.as_deref(),
        cfg.region.as_deref(),
        ham_core::config::aws_env_credentials(&env, cfg)?,
        &crate::sigv4::Registry::new(),
    )
    .await
    .map_err(|e| e.to_string())?;
    let plane = HttpsPlane::new(endpoint, signer).map_err(|e| format!("apiEndpoint: {e}"))?;
    Ok(Api::new(Arc::new(plane)))
}

fn downloads(cfg: &Config) -> PathBuf {
    download_dir(&env, cfg)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

fn nonce() -> Result<String, String> {
    launch_nonce(env("HAMH_IDEMPOTENCY_NONCE").as_deref())
}

/// The name the program had before the rename. `setup.sh` makes a link of this name to `ham` for the window of the earlier name.
pub const EARLIER_COMMAND: &str = "cah"; // COMPAT-CAH

/// Whether a program started as `program` (the first element of its arguments, a path or a bare name) is started under its earlier name: the file
/// name is [`EARLIER_COMMAND`]. The name only adds one notice; the program behaves as `ham` does. The test driver binary asks it too.
pub fn started_under_earlier_name(program: Option<&str>) -> bool {
    program
        .and_then(|p| Path::new(p).file_name())
        .is_some_and(|n| n == EARLIER_COMMAND)
}

/// The notice made when the program is started under its earlier name.
const ALIAS_NOTICE: &str =
    "cah is the old name of ham and will stop working in a later release. Use ham."; // COMPAT-CAH

/// COMPAT-CAH: the notices of the window of the earlier names, once, on standard error, before anything is drawn: the program started as `cah`,
/// each earlier variable name that is set, and the folder of the earlier name when it is the one read. `HAMH_NO_DEPRECATION_NOTICES` and the
/// setting `ui.deprecation_notices` silence all of them. The window ends at VERSION 6.00.
pub fn announce_earlier_names(started_under_earlier_name: bool, args: &[String]) {
    let raw = |k: &str| std::env::var(k).ok();
    let mut lines: Vec<String> = Vec::new();
    if started_under_earlier_name {
        lines.push(ALIAS_NOTICE.to_string());
    }
    lines.extend(ham_core::envnames::notices(&raw));
    // `ham config migrate` is the remedy the folder notice names: it needs no notice to point at itself.
    let migrating = args
        .windows(2)
        .any(|w| w[0] == "config" && w[1] == "migrate");
    if !migrating && let Some(line) = ham_core::config_dir::read_notice(&raw) {
        lines.push(line);
    }
    if lines.is_empty() || ham_core::envnames::silenced_by_env(&raw) {
        return;
    }
    // The setting is read from the file the folder rule picks; a file that cannot be read leaves the notices on.
    if let Ok(loaded) = config_cmd::load_file(&env)
        && !ham_core::config::deprecation_notices_on(&raw, &loaded.read.config)
    {
        return;
    }
    for line in lines {
        eprintln!("{line}");
    }
}

/// Runs `ham` with `args` (without the program name) and returns the exit code.
pub async fn main_with(args: &[String]) -> i32 {
    // Issue 1367: an error under `--json` is also one JSON object on standard output; until the line is parsed, `--json` is a word that is
    // not the value of the option before it, by the rule of the parser.
    crate::json_error::set_shell_json(crate::json_error::json_flag(args));
    // `ham --version` and `ham -V`, by themselves: the client's own version, answered before any configuration, credential or network is read
    // (the notices of the window of the earlier names come first and read one key of the config file, only when there is a notice to print).
    if let [flag] = args
        && VERSION_FLAGS.contains(&flag.as_str())
    {
        Output::live().out_line(version_line());
        return 0;
    }
    // `ham --help`, `ham -h`, `ham help [<command>]` and `ham <command> --help`: the usage, answered before any configuration, credential or
    // network is read, like the version.
    if let Some(help) = ham_core::help::request(args) {
        let out = Output::live();
        out.set_json_errors(crate::json_error::json_flag(args));
        return answer_help(&help, &out);
    }
    // `--backend <alias>` and `--customer-content` stand outside the command grammar and are taken out first.
    let (flags, stripped) = match ham_core::backends::take_flags(args) {
        Ok(taken) => taken,
        Err(e) => return usage(e),
    };
    let args = stripped.as_slice();
    if args.is_empty() && interactive() {
        return tui_session(flags.backend).await;
    }
    // Issue 524: `engine.preview` of the config file lets `--engine` name an engine on its way; a file that cannot be read turns none on.
    // Issue 1350: `run.watch_no_progress_after_minutes` is the threshold of a session watch that gives no `--no-progress-after`.
    let file = config_cmd::load(&env)
        .map(|(cfg, _)| ham_core::command::FileInputs {
            preview: ham_core::config::preview_engines(&cfg),
            no_progress_after_s: ham_core::config::watch_no_progress_after_s(&cfg),
        })
        .unwrap_or_default();
    let inv = match parse_with_file(args, &file) {
        Ok(inv) => inv,
        Err(e) => {
            // The parser's words start with `usage: ` already; the object holds them without it.
            let words = e.to_string();
            eprintln!("{words}");
            let message = words.strip_prefix("usage: ").unwrap_or(&words);
            crate::json_error::shell(&JsonError::usage(message));
            return USAGE;
        }
    };
    crate::json_error::set_shell_json(inv.json);
    // Issue 1331: a prompt from `--prompt-file <path>` or `--prompt -` is read now, before any configuration, credential or network, so a source
    // that gives no prompt, or one that no request can carry, is a usage error with nothing sent.
    let mut inv = inv;
    if let Err(e) = ham_core::prompt_source::fill_invocation(
        &mut inv,
        &mut ham_core::prompt_source::open_file,
        &mut || Box::new(std::io::stdin()),
    ) {
        return usage(e);
    }
    let inv = inv;
    // Issue 1349: the spec of `ham review` is read and checked now, before any configuration, credential or network, so a spec that cannot be
    // read or has no lane is a usage error with nothing sent.
    if let Command::Review { spec, .. } = &inv.command
        && let Err(why) = crate::review_group::read_spec(spec.as_deref())
    {
        return usage(why);
    }
    // The rules commands, `ham config` and `ham models` read and write local files and the compiled-in model list only: no config
    // file, network or credentials. The one exception is the stage's default engine for the texts that name the next run's engine,
    // read only where such a text is printed (issue 1161).
    if let Some(code) = execute_local(&inv, &env, &Output::live(), &|| {
        stage_engine_for_texts(&inv)
    }) {
        return code;
    }
    // `ham doctor` runs on a file with a bad key and lists what is wrong with it; every other command that needs the stage refuses the file.
    let loaded = if matches!(inv.command, Command::Doctor { .. }) {
        match doctor_config(inv.json) {
            Ok(c) => c,
            Err(code) => return code,
        }
    } else {
        match load_config() {
            Ok(c) => c,
            Err(e) => return fail(e),
        }
    };
    let (cfg, shown) = loaded;
    // `ham update`: the off switch and the refusals that need no network are answered before any connection is made.
    if matches!(inv.command, Command::Update { .. }) {
        match crate::update::source_of(&cfg) {
            Ok(ham_core::update::Source::Off) => {
                eprintln!("ham update: {}", crate::update::off_text(&shown));
                return crate::update::exit::OFF;
            }
            Ok(_) => {}
            Err(e) => return usage(e),
        }
    }
    let chunk = match range_bytes(env("HAMH_RANGE_BYTES").as_deref()) {
        Ok(c) => c,
        Err(e) => return usage(e),
    };
    // Issue 1459: a line command keeps trying a call while the stage address does not resolve, for up to `api_endpoint_lookup_wait_seconds`, and
    // says so once on standard error. `connect` itself keeps the policy of before, for the terminal app and `ham-admin`.
    let api = match connect(&cfg, &shown).await {
        Ok(a) => a
            .with_lookup_wait(ham_core::config::api_endpoint_lookup_wait(&cfg))
            .with_lookup_notice(crate::api::LookupNotice::stderr()),
        Err(e) => return fail(e),
    };
    // Issue 757: `ham continue --ref <key>` continues the newest delivered run of the ticket; the run is found first (one list read, every
    // backend when there are several), so the aim below takes the backend that holds it, as for any follow-up.
    let mut inv = inv;
    let mut listed: Option<crate::ticket_cmd::TicketList> = None;
    if let Command::Continue(a, _) = &mut inv.command
        && a.continue_from.is_none()
        && let Some(ticket) = a.ticket.clone()
    {
        match crate::ticket_cmd::newest_delivered(&api, &ticket).await {
            Ok(Ok((run, named, list))) => {
                // The start reads this list again for nothing: the same-ticket check and the earlier runs come from it (one list read).
                listed = Some(list);
                eprintln!(
                    "ham: ticket {}: continuing run {run}, its newest delivered run",
                    sanitize_line(&ticket.query())
                );
                a.continue_from = Some(run);
                a.ticket = Some(TicketRef {
                    url: ticket.url.clone().or(named.url.clone()),
                    ..named
                });
            }
            Ok(Err(why)) => return usage(why),
            Err(e) => return fail(e),
        }
    }
    // Which backend the command is aimed at, and the customer-content check of a start. Issue 1268: a start that follows a run (`--after`,
    // `ham continue`, or both) is aimed at the backend that holds it.
    let after = |a: &'_ DirectArgs| -> Option<String> {
        a.start_when.as_ref().and_then(|w| w.after_run.clone())
    };
    let (continues, waits_for) = match &inv.command {
        Command::StartDirect(a) | Command::CheckStart(a) => (None, after(a)),
        Command::Continue(a, _) => (a.continue_from.clone(), after(a)),
        // Issue 1349: a review group follows the reviewed run (its lanes' runs and their skeptics are on the same backend), in both forms.
        Command::Review { run_id, .. } => (Some(run_id.clone()), None),
        _ => (None, None),
    };
    let kind = match &inv.command {
        // Issue 1201: the check asks the backend a start of the same line would start on.
        Command::StartDirect(_)
        | Command::CheckStart(_)
        | Command::Continue(..)
        | Command::Review { .. } => crate::backends::Aim::of_start(ham_core::backends::Followed {
            continues: continues.as_deref(),
            waits_for: waits_for.as_deref(),
        }),
        _ => crate::backends::Aim::Other,
    };
    // Issue 1269: a `--repo cc:<name>` start or check that names no backend and follows no run goes to the backend whose allowlist holds it. Such a
    // start is not aimed by `aim`: the allowlists are read first, so neither `default_backend` nor its customer-content declaration is asked for
    // until no backend holds the repository (issue 1269). Every other command is aimed by `aim` as before.
    let placed = placed_repo(&inv.command, &api, flags.backend.is_some(), kind).cloned();
    let aimed = match &placed {
        Some(repo) => placed_by_repo(&api, repo, flags.customer_content).await,
        None => {
            crate::backends::aim(&api, flags.backend.as_deref(), flags.customer_content, kind).await
        }
    };
    let api = match aimed {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let dir = downloads(&cfg);
    dispatch(inv, &api, &cfg, dir, chunk, listed).await
}

/// Issue 1269: the CodeCommit repository of a start or a check whose backend its allowlist may choose: a `--repo cc:<name>` target, with two or
/// more backends, no `--backend` and no run it follows (that run's backend wins, issue 1268). Zip-only and `--new-repo` starts are not placed.
fn placed_repo<'a>(
    command: &'a Command,
    api: &CliApi,
    named: bool,
    kind: crate::backends::Aim<'_>,
) -> Option<&'a harness_protocol::target::RepoTarget> {
    let args = match command {
        Command::StartDirect(a) | Command::CheckStart(a) => a,
        _ => return None,
    };
    let repo = match &args.target {
        TargetArg::Repo(repo @ harness_protocol::target::RepoTarget::CodeCommit { .. }) => repo,
        _ => return None,
    };
    (!named && kind == crate::backends::Aim::Start && api.plane().aliases().len() >= 2)
        .then_some(repo)
}

/// Issue 1269: [`placed_repo`]'s start aimed by the allowlists of every backend: the one that holds the repository takes it (with a line on standard
/// error), two that hold it refuse it, and none sends it to `default_backend`, or refuses it with [`ham_core::backends::Local::NoBackendChosen`]
/// when there is none. A backend whose list could not be read is named. A start marked as customer content is checked once, on the backend
/// chosen here.
async fn placed_by_repo(
    api: &CliApi,
    repo: &harness_protocol::target::RepoTarget,
    customer_content: bool,
) -> Result<CliApi, String> {
    let reads = api.plane().allow_reads(repo, None).await;
    for line in ham_core::backends::not_read_lines(&reads) {
        eprintln!("{line}");
    }
    let placement = ham_core::backends::place_by_allowlist(&reads);
    let name = repo.to_string();
    if let Some(refusal) = placement.refusal(&name) {
        return Err(refusal);
    }
    let alias = match &placement {
        ham_core::backends::Placement::One(alias) => Some(alias.clone()),
        _ => api
            .plane()
            .select(None)
            .map_err(|local| local.to_string())?,
    };
    if let Some(def) = alias.as_deref().and_then(|a| api.plane().def_of(a))
        && let Some(refusal) = ham_core::backends::customer_content_refusal(&def, customer_content)
    {
        return Err(refusal.to_string());
    }
    if let Some(line) = placement.chosen_line(&name) {
        eprintln!("{line}");
    }
    Ok(match alias {
        Some(a) => api.on(&a),
        None => api.clone(),
    })
}

/// Issue 1269: whether a refused check names a reason the start answers with 422 `repo-not-allowed` (the stage's
/// allowlist, `allowlist` and `allowlist-target`, or its rule of repository names, `repo-names`): the refusals after which the start names the
/// other backends whose allowlist holds the repository, so the check names them too (issue 1268).
///
/// Issue 1357: a reason of a `--read` repository (its message starts `refused for --read: `) does not count: the hints name the holders of the
/// run's own target, which need not hold the read repository. Issue 1336: a missing base branch (`base-ref`) does not count either: another
/// backend's allowlist does not make the branch.
pub fn refused_for_repo(answer: &harness_protocol::api::v1::StartCheckResponse) -> bool {
    use harness_protocol::api::v1::StartCheckRule;
    answer.reasons.iter().any(|r| {
        matches!(
            r.rule,
            StartCheckRule::Allowlist | StartCheckRule::AllowlistTarget | StartCheckRule::RepoNames
        ) && !refused_only_for_reads(&r.message)
    })
}

/// Issue 1357: whether a refusal names only `--read` repositories: control-api puts the target's own sentence first, so a reason that starts
/// with `refused for --read: ` refused no target.
fn refused_only_for_reads(reason: &str) -> bool {
    reason.starts_with("refused for --read: ")
}

/// Issue 1269: after a stage refused `repo` for a start or a check that follows no run, one line on standard error for each other backend whose
/// allowlist holds it. A client with one backend reads nothing.
async fn holder_hints(api: &CliApi, target: &TargetArg, follows: bool) {
    let TargetArg::Repo(repo @ harness_protocol::target::RepoTarget::CodeCommit { .. }) = target
    else {
        return;
    };
    if follows || api.plane().aliases().len() < 2 {
        return;
    }
    let reads = api.plane().allow_reads(repo, api.target()).await;
    let name = repo.to_string();
    for (alias, read) in &reads {
        if *read == ham_core::backends::AllowRead::Holds {
            eprintln!("{}", ham_core::backends::holder_hint(&name, alias));
        }
    }
}

/// The flags that print the client's version when they are the only argument.
pub const VERSION_FLAGS: [&str; 2] = ["--version", "-V"];

/// The flags that ask for help (`ham_core::help::HELP_FLAGS`, which `tests/help_cli.rs` holds equal).
pub const HELP_FLAGS: [&str; 2] = ["--help", "-h"];

/// Prints the help a request asks for on standard output and returns 0; for `ham help <word>` with a word that is no command, the usage error on
/// standard error and 2.
fn answer_help(help: &ham_core::help::HelpRequest, out: &Output) -> i32 {
    use ham_core::help::{HelpRequest, command_text, top_text, unknown_text};
    match help {
        HelpRequest::Top => out.out_line(top_text().trim_end()),
        HelpRequest::Command(name) => {
            out.out_line(command_text(name).unwrap_or_default().trim_end())
        }
        HelpRequest::Unknown(word) => return not_here(out, &unknown_text(word)),
    }
    0
}

/// What `ham --version` prints: `ham v4.01`.
pub fn version_line() -> String {
    format!("ham v{}", crate::version::CLIENT)
}

/// How a command reads the environment (`HOME`, `XDG_CONFIG_HOME`, `VISUAL`, `HAMH_*`).
pub type EnvFn<'a> = &'a (dyn Fn(&str) -> Option<String> + Send + Sync);

/// Where a message given as `-` comes from; `None` means there is no standard input to read (the chat box).
pub type StdinFn<'a> = &'a (dyn Fn() -> Result<String, String> + Send + Sync);

/// What a command needs besides the invocation.
pub struct ExecContext<'a, P: ControlPlane> {
    pub api: &'a Api<P>,
    pub cfg: &'a Config,
    /// Where `pull`, `clone` and `push` put the zip.
    pub downloads: &'a Path,
    /// The size of one download range (`HAMH_RANGE_BYTES`; 16 MiB by default).
    pub chunk: u64,
    pub env: EnvFn<'a>,
    pub stdin: Option<StdinFn<'a>>,
}

impl<P: ControlPlane> std::fmt::Debug for ExecContext<'_, P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExecContext")
            .field("downloads", &self.downloads)
            .field("chunk", &self.chunk)
            .finish_non_exhaustive()
    }
}

/// The text of an answer: as typed, or what `stdin` reads (to its end, without the final line break) when the argument is `-`.
fn read_text(arg: &str, stdin: Option<StdinFn<'_>>) -> Result<String, String> {
    if arg != "-" {
        return Ok(arg.to_string());
    }
    let Some(read) = stdin else {
        return Err("a message of - is read from standard input, which is not available here; type the message itself".into());
    };
    read().map(|t| t.trim_end_matches(['\n', '\r']).to_string())
}

/// The message of `ham say -`: standard input, to its end.
fn read_stdin() -> Result<String, String> {
    let mut text = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)
        .map_err(|e| format!("reading the message from standard input: {e}"))?;
    Ok(text)
}

/// `ham rules`, `ham config` and `ham models`: they need no network, no config file and no credentials. `None` for any other command.
/// `stage_engine` reads the stage's own default engine for the texts that name the engine of the next run ([`stage_engine_for_texts`] in a
/// shell, [`execute`] in the message box), which asks only for `ham config get default_engine` ([`names_next_run_engine`]); a rules command
/// calls it only where it prints such a text (issue 1161, `rules_cmd::run`), so every other command makes no call.
fn execute_local(
    inv: &Invocation,
    env: EnvFn<'_>,
    out: &Output,
    stage_engine: crate::rules_cmd::StageEngine<'_>,
) -> Option<i32> {
    // COMPAT-CAH: a command that writes the user's files is refused, before an editor opens, while only the folder of the earlier command name
    // holds them; `ham config migrate` is the way out.
    if inv.command.writes_config_folder()
        && let Some(text) = ham_core::config_dir::write_refusal(env)
    {
        out.err_line(format!("ham: {text}"));
        out.set_json_errors(inv.json);
        crate::json_error::write(out, &JsonError::usage(&text));
        return Some(USAGE);
    }
    let json = inv.json;
    let (mut o, mut e) = (out.writer(Stream::Out), out.writer(Stream::Err));
    Some(match &inv.command {
        Command::Rules(r) => crate::rules_cmd::run(r, env, stage_engine, json, &mut o, &mut e),
        Command::Lifecycle(l) => crate::lifecycle_cmd::run(l, json, &mut o, &mut e),
        Command::Config(c) => {
            // `names_next_run_engine` inside the closure picks `config get default_engine`; every other config command gets `None` without a call.
            let stage = stage_engine();
            config_cmd::run_config(c, env, stage.as_deref(), json, &mut o, &mut e)
        }
        Command::Engine(c) => crate::engine_cmd::run(c, env, json, &mut o, &mut e),
        Command::Models => config_cmd::run_models(env, json, &mut o, &mut e),
        // Issue 923: two downloaded copies compared on this machine; no stage, no credentials.
        Command::Emptied { older, newer, base } => {
            crate::emptied::run(older, newer, base.as_deref(), json, out)
        }
        _ => return None,
    })
}

/// How long a text that names the engine of the next run with no run at hand waits for the stage's default engine before it names
/// the engine it named before: the connection and one `GET /v1/direct/models`, sent once.
pub const STAGE_ENGINE_WAIT: Duration = Duration::from_secs(5);

/// Whether `inv` may print a text that names the engine of the next run with no run at hand: `ham config get default_engine` (either
/// spelling of the key) and the `ham rules` commands (the line of `init` for a new nudge file and the refusal of a rule file named `AGENTS.md`;
/// they ask only where they print one). A command that the earlier name's folder refuses ([`execute_local`]) asks nothing.
fn names_next_run_engine(inv: &Invocation, env: EnvFn<'_>) -> bool {
    let named = match &inv.command {
        Command::Config(ham_core::command::ConfigCommand::Get { key }) => {
            config_cmd::is_default_engine_key(key)
        }
        Command::Rules(_) => true,
        _ => false,
    };
    named
        && !(inv.command.writes_config_folder()
            && ham_core::config_dir::write_refusal(env).is_some())
}

/// The stage's own default engine (issue 1065) as `api` serves it, asked once with no retry and given up after [`STAGE_ENGINE_WAIT`]: `None`
/// when the stage names none, does not answer in time or answers with an error.
async fn stage_engine_of<P: ControlPlane>(api: &Api<P>) -> Option<String> {
    let once = api.clone().with_retry(crate::api::Retry {
        attempts: 1,
        base: Duration::ZERO,
    });
    tokio::time::timeout(STAGE_ENGINE_WAIT, once.direct_models())
        .await
        .ok()?
        .ok()?
        .default_engine
        .map(|e| e.as_str().to_string())
}

/// `fut` run to its end from the synchronous code of [`execute_local`] at the point where a text needs it (issue 1161). The shell and the terminal
/// app run on the multi-thread runtime, where the worker hands its other tasks on while this one waits; on any other runtime (a current-thread
/// test runtime) or none, nothing is asked and `None` comes back, so the texts name what they named before.
fn wait_here<F: std::future::Future>(fut: F) -> Option<F::Output> {
    let handle = tokio::runtime::Handle::try_current().ok()?;
    if handle.runtime_flavor() != tokio::runtime::RuntimeFlavor::MultiThread {
        return None;
    }
    Some(tokio::task::block_in_place(|| handle.block_on(fut)))
}

/// The stage's default engine for the texts of [`names_next_run_engine`] in a shell, so that they name the engine a start would run on:
/// read only when such a text is printed (issue 1161), while `default_engine` of a config file without errors is unset and the file names a stage.
/// Anything else, and a stage that does not answer within [`STAGE_ENGINE_WAIT`] (the connection included), is `None`, and the texts name what they
/// named before.
fn stage_engine_for_texts(inv: &Invocation) -> Option<String> {
    if !names_next_run_engine(inv, &env) {
        return None;
    }
    let (cfg, shown) = load_config().ok()?;
    if !ham_core::engines::wants_stage_engine(None, cfg.default_engine.as_deref()) {
        return None;
    }
    wait_here(tokio::time::timeout(STAGE_ENGINE_WAIT, async {
        let api = connect(&cfg, &shown).await.ok()?;
        stage_engine_of(&api).await
    }))?
    .ok()
    .flatten()
}

/// Runs one command and writes what it prints to `out`; returns the exit code. The same code runs for the shell (`out` is
/// [`Output::live`]) and for the chat box ([`run_captured`]). `watch` and a new run are not run here: `watch` follows a run until
/// it ends (the box opens the run instead) and a start is billable (the box opens the New run form). `rules edit` and the git
/// prompts of `push` use the terminal: the caller must have handed it over.
pub async fn execute<P: ControlPlane>(
    inv: &Invocation,
    ctx: &ExecContext<'_, P>,
    out: &Output,
) -> i32 {
    // Issue 1367: an error of a command that asked for `--json` is also one JSON object on `out`'s standard output.
    out.set_json_errors(inv.json);
    // The texts that name the next run's engine read the stage's default engine through the box's own connection, only where one is
    // printed (issue 1161) and only while the config the command reads leaves the engine to the stage.
    let stage_engine = || {
        if names_next_run_engine(inv, ctx.env)
            && ham_core::engines::wants_stage_engine(None, ctx.cfg.default_engine.as_deref())
        {
            wait_here(stage_engine_of(ctx.api)).flatten()
        } else {
            None
        }
    };
    if let Some(code) = execute_local(inv, ctx.env, out, &stage_engine) {
        return code;
    }
    let (api, json) = (ctx.api, inv.json);
    match &inv.command {
        Command::StartDirect(_) => not_here(
            out,
            "a new run starts from the New run form after you confirm it, never from a typed line",
        ),
        // Issue 1201: the check of a start is for a shell, and the box starts nothing for it.
        Command::CheckStart(_) => not_here(out, ham_core::command::CHECK_IN_A_SHELL),
        // Issues 1068 and 1079: the two options are for a shell; the terminal app opens the run with a plain watch.
        Command::Watch {
            no_download: true, ..
        }
        | Command::Watch { once: true, .. } => not_here(
            out,
            "--no-download and --once are options of ham watch in a shell; here, watch <runId> opens the run",
        ),
        // Issue 1364: the read of a run's events so far is a script's; the run screen shows the conversation.
        Command::WatchEvents { .. } => not_here(
            out,
            "--events is an option of ham watch in a shell; here, watch <runId> opens the run and its conversation",
        ),
        Command::Watch { .. } => not_here(
            out,
            "watch follows a run until it ends; the terminal app opens the run instead",
        ),
        // Issue 1245: a session watch is a coordinator's line reader in a shell; the chat box starts nothing.
        Command::WatchSession(_) => not_here(
            out,
            "watch --session reads a watch session in a shell, line by line; run ham watch --session <name> there",
        ),
        Command::Continue(..) => not_here(
            out,
            "a follow-up run is billable and starts from a shell: ham continue <runId> '<prompt>'",
        ),
        Command::Update { .. } => not_here(
            out,
            "ham update runs from a shell: it waits for your runs and hands the terminal to setup",
        ),
        // Answered by `execute_local` above.
        Command::Rules(_)
        | Command::Lifecycle(_)
        | Command::Config(_)
        | Command::Engine(_)
        | Command::Emptied { .. }
        | Command::Models => 0,
        Command::Pull { run_id, artifact } if *artifact == PullArtifact::Snapshot => {
            crate::snapshot_cmd::pull_snapshot(api, run_id, None, json, ctx.downloads, out).await
        }
        // The files the service read back from one session's storage, used or not.
        Command::Pull {
            run_id,
            artifact: PullArtifact::ReadBack(session),
        } => {
            crate::snapshot_cmd::pull_snapshot(
                api,
                run_id,
                Some(*session),
                json,
                ctx.downloads,
                out,
            )
            .await
        }
        // The last copy saved before ham first saw the session's storage refuse a write, by the id of the run's notice.
        Command::Pull {
            run_id,
            artifact: PullArtifact::BeforeRefusal(notice_id),
        } => {
            crate::snapshot_cmd::pull_before_refusal(
                api,
                run_id,
                notice_id,
                json,
                ctx.downloads,
                out,
            )
            .await
        }
        // Issue 1209: the report of a review run and the record that binds it to the reviewed commits.
        Command::Pull {
            run_id,
            artifact: PullArtifact::Findings,
        } => crate::findings::pull_findings(api, run_id, json, ctx.downloads, ctx.chunk, out).await,
        // Issue 1349: the review group of a delivered run: its starts, or its findings list.
        Command::Review {
            run_id,
            spec,
            findings,
        } => {
            let spec = match crate::review_group::read_spec(spec.as_deref()) {
                Ok(s) => s,
                Err(why) => return not_here(out, &why),
            };
            if *findings {
                Box::pin(crate::review_group::findings(
                    api,
                    run_id,
                    &spec,
                    json,
                    ctx.downloads,
                    ctx.chunk,
                    out,
                ))
                .await
            } else {
                let prepare = review_prepare(api, ctx.cfg, ctx.env, run_id, out);
                Box::pin(crate::review_group::start(
                    api, run_id, &spec, json, out, prepare,
                ))
                .await
            }
        }
        Command::Pull { run_id, artifact } => cmd_pull(api, run_id, artifact, json, ctx, out).await,
        Command::Clone { run_id, dir } => {
            cmd_clone(
                api,
                run_id,
                dir.as_deref(),
                json,
                ctx.downloads,
                ctx.chunk,
                out,
            )
            .await
        }
        Command::Push {
            run_id,
            url,
            branch,
        } => {
            cmd_push(
                api,
                run_id,
                url,
                branch.as_deref(),
                json,
                ctx.downloads,
                ctx.chunk,
                out,
            )
            .await
        }
        Command::Link { run_id } => cmd_link(api, run_id, json, out).await,
        // Issue 1315: one edit of the person's tags on one run, as `/tag` sends it.
        Command::Tag {
            run_id,
            add,
            remove,
        } => commands::cmd_tag(api, run_id, add, remove, json, out).await,
        // Issue 763: a reviewer's decision on a run's risk report, and the count of the caller's decisions with the gate line.
        Command::Risk(ham_core::command::RiskCommand::Record {
            run_id,
            decision,
            reason,
            hotfix_run_id,
        }) => {
            crate::risk_cmd::record(
                api,
                run_id,
                *decision,
                reason.as_deref(),
                hotfix_run_id.as_deref(),
                json,
                out,
            )
            .await
        }
        Command::Risk(ham_core::command::RiskCommand::Calibration) => {
            crate::risk_cmd::calibration(api, ctx.cfg, json, out).await
        }
        Command::Resume {
            run_id,
            all,
            dry_run,
        } => {
            let sharing_on = sharing_setting(ctx.cfg);
            cmd_resume(
                api,
                run_id.as_deref(),
                *all,
                *dry_run,
                sharing_on,
                json,
                out,
            )
            .await
        }
        Command::Runs { probes, no_runway } => {
            let ask_below = ham_core::config::runway_ask_hours(ctx.cfg);
            cmd_runs(api, *probes, (!*no_runway).then_some(ask_below), json, out).await
        }
        // Issue 757: the runs of one ticket, oldest first.
        Command::TicketRuns { ticket, probes } => {
            cmd_runs_of_ticket(api, ticket, *probes, json, out).await
        }
        // Issue 1299: the runs the server filter `q` passes, newest first.
        Command::RunsMatching { q, probes } => cmd_runs_matching(api, q, *probes, json, out).await,
        Command::Cancel { run_id, discard } => {
            commands::cmd_cancel(api, run_id, *discard, json, out).await
        }
        Command::MessageStatus { run_id } => {
            commands::cmd_message_status(api, run_id, json, out).await
        }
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
            let opts = AnswerOptions {
                request_id: request_id.clone(),
                no_wait: *no_wait,
                model: model.clone(),
                fetch_branch: fetch_branch.clone(),
                check_result: check_result.clone(),
                ..AnswerOptions::default()
            };
            match read_text(text, ctx.stdin) {
                Ok(t) => {
                    // Issue 1123: a switch sends the text as a message; none answers the open question.
                    let send = if *now {
                        Some(harness_protocol::messages::MessageMode::Now)
                    } else if *next {
                        Some(harness_protocol::messages::MessageMode::Next)
                    } else {
                        None
                    };
                    commands::cmd_say(api, run_id, &t, send, &opts, json, out).await
                }
                Err(e) => fail_out(out, e),
            }
        }
        Command::NewSession {
            run_id,
            text,
            request_id,
            no_wait,
        } => {
            let opts = AnswerOptions {
                request_id: request_id.clone(),
                no_wait: *no_wait,
                ..AnswerOptions::default()
            };
            let text = match text.as_deref().map(|t| read_text(t, ctx.stdin)).transpose() {
                Ok(t) => t,
                Err(e) => return fail_out(out, e),
            };
            commands::cmd_new_session(api, run_id, text.as_deref(), &opts, json, out).await
        }
        Command::TryModel {
            run_id,
            model,
            text,
            request_id,
            no_wait,
        } => {
            let opts = AnswerOptions {
                request_id: request_id.clone(),
                no_wait: *no_wait,
                ..AnswerOptions::default()
            };
            let text = match text.as_deref().map(|t| read_text(t, ctx.stdin)).transpose() {
                Ok(t) => t,
                Err(e) => return fail_out(out, e),
            };
            commands::cmd_try_model(api, run_id, model, text.as_deref(), &opts, json, out).await
        }
        Command::Finish {
            run_id,
            request_id,
            no_wait,
        } => {
            let opts = AnswerOptions {
                request_id: request_id.clone(),
                no_wait: *no_wait,
                ..AnswerOptions::default()
            };
            commands::cmd_finish(api, run_id, &opts, json, out).await
        }
        Command::ModelsServer => cmd_models_server(api, ctx.cfg, ctx.env, json, out).await,
        Command::Pr { run_id } => commands::cmd_pr(api, run_id, json, out).await,
        Command::Decisions { all, download } => {
            let days = (!all).then(|| ham_core::config::decisions_days(ctx.cfg));
            crate::decisions_cmd::run(api, days, download.as_deref(), json, out).await
        }
        // Issue 21: the cost totals of the user's runs.
        Command::Costs { by, since, until } => {
            crate::costs_cmd::run(api, *by, since.as_deref(), until.as_deref(), json, out).await
        }
        Command::Doctor {
            catalog_max_age_hours,
        } => {
            let endpoint = ctx.cfg.api_endpoint.clone().unwrap_or_default();
            // Issue 1472: the profile label names the AWS_* environment variables when they sign in place of the named profile.
            let policy = ham_core::config::aws_env_credentials(&env, ctx.cfg).unwrap_or_default();
            let label =
                |p: Option<&String>| crate::doctor::profile_label(p.map(String::as_str), policy);
            let profile = label(ctx.cfg.aws_profile.as_ref());
            let now = crate::doctor::unix_now();
            // Several backends: the checks of each, every line led by its alias, a versions line of its own, and the allowlist of
            // each backend under its own line (issue 1271, point 4).
            let mut owners: Option<Vec<String>> = None;
            let mut checks = match (api.plane().backend_view(), api.target()) {
                (Some(view), None) => {
                    let defs = ham_core::backends::backend_defs(ctx.cfg);
                    let targets: Vec<crate::doctor::DoctorTarget> = view
                        .backends
                        .iter()
                        .map(|info| {
                            let def = defs.iter().find(|d| d.alias == info.alias);
                            crate::doctor::DoctorTarget {
                                alias: info.alias.clone(),
                                endpoint: def
                                    .and_then(|d| d.api_endpoint.clone())
                                    .unwrap_or_default(),
                                profile: label(def.and_then(|d| d.aws_profile.as_ref())),
                            }
                        })
                        .collect();
                    let each = crate::doctor::checks_each(
                        api,
                        &targets,
                        *catalog_max_age_hours,
                        now,
                        crate::doctor::DOCTOR_DEADLINE,
                    )
                    .await;
                    owners = Some(each.backends);
                    each.doctor
                }
                _ => {
                    crate::doctor::checks_at(api, &endpoint, &profile, *catalog_max_age_hours, now)
                        .await
                }
            };
            // Issue 1490: the model of a run that names none, on each stage that answered its list.
            for (alias, list) in std::mem::take(&mut checks.lists) {
                let mut c = crate::doctor::default_model_check(&list, ctx.env, ctx.cfg);
                if let Some(alias) = alias {
                    c.detail = format!("{alias}: {}", c.detail);
                }
                checks.checks.push(c);
            }
            // AWS data review: the setting and the account's Bedrock data retention mode, one line for each backend.
            let sharing_on = sharing_setting(ctx.cfg);
            match (api.plane().backend_view(), api.target()) {
                (Some(view), None) => {
                    for info in &view.backends {
                        // Issue 1272: a backend whose checks stopped at one cause gets that cause here too, and no call is made for it.
                        let line = match crate::doctor::stopped_cause(&checks, &info.alias) {
                            Some(cause) => {
                                Some(crate::doctor::sharing_not_checked(sharing_on, &cause))
                            }
                            None => {
                                crate::doctor::sharing_check(&api.on(&info.alias), sharing_on).await
                            }
                        };
                        if let Some(mut c) = line {
                            c.detail = format!("{}: {}", info.alias, c.detail);
                            checks.checks.push(c);
                        }
                    }
                }
                _ => {
                    if let Some(c) = crate::doctor::sharing_check(api, sharing_on).await {
                        checks.checks.push(c);
                    }
                }
            }
            // What is wrong with the config file comes first; a healthy file adds no line.
            let mut lines = crate::doctor::config_checks(ctx.env);
            lines.append(&mut checks.checks);
            checks.checks = lines;
            match owners {
                Some(backends) => crate::doctor::report_of(
                    &crate::doctor::Owned {
                        doctor: checks,
                        backends,
                    },
                    json,
                    out,
                ),
                None => crate::doctor::report(&checks, json, out),
            }
        }
    }
}

/// [`execute`] with the text kept as data: what the chat box shows in its result panel.
pub async fn run_captured<P: ControlPlane>(
    inv: &Invocation,
    ctx: &ExecContext<'_, P>,
) -> crate::output::CmdOutput {
    let out = Output::capture();
    let code = execute(inv, ctx, &out).await;
    out.finish(code)
}

/// The shell: `watch` and a new run keep the terminal and print through their own writers; every other command is [`execute`] with
/// a live output. Public so a test runs the dispatch of a parsed command in process (issue 1251), with an `Api` it built itself.
/// `listed` is the run list of the ticket `ham continue --ref` read to find its run; the start uses it in place of a second read.
pub async fn dispatch(
    inv: Invocation,
    api: &CliApi,
    cfg: &Config,
    dir: PathBuf,
    chunk: u64,
    listed: Option<crate::ticket_cmd::TicketList>,
) -> i32 {
    let json = inv.json;
    if let Command::Update {
        check,
        yes,
        no_wait,
        wait_minutes,
    } = &inv.command
    {
        return cmd_update(api, cfg, dir, *check, *yes, json, *no_wait, *wait_minutes).await;
    }
    match &inv.command {
        // The three starts are large futures: each is boxed so the dispatch's own future does not carry them (a test that polls the dispatch
        // on a thread of 2 MiB overflowed its stack once issue 1331's check of the request grew a start).
        Command::StartDirect(args) => {
            Box::pin(cmd_start_direct(api, args, json, dir, cfg, None, None)).await
        }
        Command::CheckStart(args) => Box::pin(cmd_check_start(api, args, json, cfg)).await,
        Command::Continue(args, explicit) => {
            Box::pin(cmd_continue(
                api,
                args,
                explicit.as_ref(),
                json,
                dir,
                cfg,
                listed,
            ))
            .await
        }
        Command::Watch {
            run_id,
            no_download,
            once,
        } => {
            let run_id = match run_id_or_newest(api, run_id.as_deref()).await {
                Ok(r) => r,
                Err(code) => return code,
            };
            let follow = crate::watch::follow_of_watch(*no_download, *once, json, interactive());
            // The follow carries the terminal app: boxed for the reason of the starts above. A session watch on a thread of 2 MiB overflowed its
            // stack once the app grew the answers it keeps for their repeats (issue 1375).
            Box::pin(follow_run(api, &run_id, follow, json, dir, cfg)).await
        }
        // Issue 1364: the run's events so far, then the `--once` line; nothing is followed or downloaded.
        Command::WatchEvents { run_id, tail } => {
            let run_id = match run_id_or_newest(api, run_id.as_deref()).await {
                Ok(r) => r,
                Err(code) => return code,
            };
            let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
            match crate::watch::watch_events(api, &run_id, json, *tail, &mut out, &mut err).await {
                Ok(view) => once_end(api, &run_id, &view).await,
                // Issue 1367: under --json the error of the read is one object, as the --once arm gives it.
                Err(e) => fail_with(JsonError::of_watch(&e), e),
            }
        }
        // Issue 1245: every run of a watch session; with several backends and none named, one watch over every backend (issue 1271).
        Command::WatchSession(w) => {
            let opts = crate::session_watch::SessionWatchOptions::of(w, json);
            let out = std::io::stdout();
            match (&w.ack, w.once, w.oldest) {
                (Some(a), _, _) => crate::session_watch::ack(api, &w.session, a, json, out).await,
                (None, true, _) => crate::session_watch::once(api, &opts, out).await,
                // Issue 1251: the oldest outstanding transition, once, for a coordinator that acts on one at a time.
                (None, false, true) => crate::session_watch::oldest(api, &opts, out).await,
                // Issue 1350: the oldest one of the named kinds or a blocker; the parse refuses --until beside --once, --oldest and --ack.
                (None, false, false) if !w.until.is_empty() => {
                    crate::session_watch::until(api, &opts, &w.until, out).await
                }
                // The follow over every backend is a large future: it is boxed so the dispatch's own future does not carry it (a test that
                // polls the dispatch on a thread of 2 MiB overflowed its stack once issue 1283 grew it).
                (None, false, false) => {
                    Box::pin(crate::session_watch::follow(api, &opts, out)).await
                }
            }
        }
        _ => {
            let ctx = ExecContext {
                api,
                cfg,
                downloads: &dir,
                chunk,
                env: &env,
                stdin: Some(&read_stdin),
            };
            // Every other command in one future, the largest here: boxed for the reason of the starts above. A thread of 2 MiB held the dispatch of a
            // session watch with 12 KiB to spare before issue 1375 grew the reads around an answer.
            Box::pin(execute(&inv, &ctx, &Output::live())).await
        }
    }
}

/// Issue 1201: the last line of `ham "<prompt>" <target> --direct --check` in plain form.
pub const CHECK_LAST_LINE: &str =
    "nothing was started: a start of this line is checked again when it is sent";

/// Issue 1201: the exit code of a check the stage answered with reasons: the start would be refused.
const CHECK_REFUSED: i32 = 1;

/// Issue 1201: `ham "<prompt>" <target> --direct --check`. The request is built as [`cmd_start_direct`] builds it (the settings, the stage's model list
/// when nothing chooses the model, the rules, the skills and the files), and one `POST /v1/direct/runs/check` asks the stage what a start of it would be
/// told about its repository. Nothing is started or uploaded, and the Bedrock data retention mode is not switched. The exit code is 0 when the start would be
/// admitted and 1 when it would be refused; an error before an answer is 1 with the words on standard error (and, under `--json`, the error
/// object of `crate::json_error` on standard output).
/// The sentence of a check that a stage of a release before the check answered (issue 1201). With several backends (issue 1270) it names the
/// backend the check asked and the version that backend reported, and says that `ham update` updates every backend; with one it is the
/// sentence it always was.
fn older_stage_of_check<P: ControlPlane>(api: &Api<P>) -> String {
    let view = api.plane().backend_view();
    match (api.target(), view) {
        (Some(alias), Some(view)) => {
            let opening = view
                .info(alias)
                .and_then(|b| b.version.clone())
                .map_or_else(
                    || format!("backend {alias} reports no version and may predate"),
                    |v| format!("backend {alias} is v{v}, which predates"),
                );
            format!(
                "{opening} the check of a start (it has no POST /v1/direct/runs/check): update it with ham update, which updates every backend, or ask the person who runs that stage"
            )
        }
        _ => "this stage predates the check of a start (it has no POST /v1/direct/runs/check): update it with ham update, or ask the person who runs the stage".to_string(),
    }
}

async fn cmd_check_start(api: &CliApi, args: &DirectArgs, json: bool, cfg: &Config) -> i32 {
    let served = if wants_stage_model(cfg, &env, args) || wants_stage_engine_of(cfg, args) {
        api.direct_models().await.ok()
    } else {
        None
    };
    let resolved =
        match resolve_run_settings_with_stage_list(cfg, &env, args, false, served.as_ref()) {
            Ok(r) => r,
            Err(e) => return fail(e),
        };
    let inputs = match crate::rules_cmd::direct_inputs_for(&env, &resolved.args) {
        Ok(i) => i,
        Err(e @ crate::rules_cmd::InputsError::EngineFile(_)) => return usage_ham(e),
        Err(e) => return fail(e),
    };
    let files = inputs.uploads.clone();
    let request = match resolved.request(inputs) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    let (request, _files) =
        match ham_core::attachments::fit_request(request, files, &resolved.args.attach) {
            Ok(placed) => placed,
            Err(e) => return fail(e),
        };
    // Issue 1331: a request the check cannot carry is refused here, before it is sent, as a start is.
    if let Err(code) = request_fits(&request) {
        return code;
    }
    // Issue 524: a default model the preview engine does not list gave way to its default row; the check says so as the start does.
    if let Some(note) = &resolved.model_note {
        eprintln!("ham: {note}");
    }
    let answer = match api.check_direct_run(&request).await {
        Ok(a) => a,
        Err(e) if crate::api::check_route_missing(&e) => {
            let words = older_stage_of_check(api);
            return fail_with(JsonError::predates_route(&e, &words), words);
        }
        Err(e) if crate::api::stage_updating(&e) => {
            return fail_call(&e, crate::api::start_failure(&e));
        }
        // Issue 1276: the check of a start on a model whose quota is 0 there names the other backends that can take it, as the start does.
        Err(e) if crate::api::model_quota_zero(&e) => {
            let code = fail_call(&e, format!("POST /v1/direct/runs/check: {e}"));
            quota_hints(api, &request).await;
            return code;
        }
        Err(e) => return fail_call(&e, format!("POST /v1/direct/runs/check: {e}")),
    };
    let code = if answer.admissible { 0 } else { CHECK_REFUSED };
    if json {
        match serde_json::to_string(&answer) {
            Ok(line) => println!("{line}"),
            Err(e) => return fail(e),
        }
    } else {
        for line in check_lines(&answer) {
            println!("{line}");
        }
    }
    let _ = std::io::stdout().flush();
    // Issue 1269: a check refused for the stage's allowlist or its rule of repository names names, on standard error, the other backends whose
    // allowlist holds the repository, as the start's 422 does; a check refused only for another rule (a `--new-repo` name, the scheme) prints
    // no such line.
    if !answer.admissible && refused_for_repo(&answer) {
        holder_hints(api, &args.target, follows_a_run(&request)).await;
    }
    code
}

/// Issue 1331: the check of a start request before it is sent. A request over `harness_protocol::direct::MAX_REQUEST_BYTES`, as the request
/// counts it, is a usage error (exit 2) in the words of `RequestTooLarge`: its size, the limit and the part that weighs most.
fn request_fits(request: &harness_protocol::api::v1::StartDirectRunRequest) -> Result<(), i32> {
    harness_protocol::direct::check_request(request).map_err(usage)
}

/// Issue 1268: whether a start follows a run (it continues one or waits for one); such a start goes where that run is.
fn follows_a_run(request: &harness_protocol::api::v1::StartDirectRunRequest) -> bool {
    request.continue_from.is_some()
        || request
            .start_when
            .as_ref()
            .is_some_and(|w| w.after_run.is_some())
}

/// Issue 1276: after the backend `api` is aimed at refused `request` with 422 `model-quota-zero`, the lines of
/// [`ham_core::backends::cannot_take_lines`] on standard error: the model list of every other backend is read at once (5 seconds each), and the
/// backends whose list offers the model with a quota above 0 are named with `--backend`. A client with one backend reads nothing and prints
/// nothing more. Nothing is started or sent anywhere else.
async fn quota_hints(api: &CliApi, request: &harness_protocol::api::v1::StartDirectRunRequest) {
    let Some(refused) = api.target() else {
        return;
    };
    let reads = api
        .plane()
        .model_reads(refused, &request.model, request.engine)
        .await;
    let why = ham_core::backends::Unable::QuotaZero {
        model: sanitize_line(&request.model),
    };
    for line in ham_core::backends::cannot_take_lines(refused, &why, &reads, follows_a_run(request))
    {
        eprintln!("{line}");
    }
}

/// Issue 1276: whether [`capacity_hints`] has a line for `view`: two or more backends and a run blocked with run-session's reason of no EC2
/// capacity (the event's reason, else the summary's).
fn capacity_due(api: &CliApi, view: &ham_core::state::RunView) -> bool {
    if api.plane().aliases().len() < 2
        || view.status != Some(harness_protocol::goal::GoalStatus::Blocked)
    {
        return false;
    }
    view.blocked
        .as_ref()
        .map(|b| b.reason.as_str())
        .or(view.status_reason.as_deref())
        .is_some_and(ham_core::backends::is_capacity_reason)
}

/// Issue 1276: when a followed run ended blocked with run-session's reason of no EC2 capacity, the line of
/// [`ham_core::backends::cannot_take_lines`] once on standard error, naming every other backend (one the view holds as down or signed out as not
/// reachable, [`ham_core::backends::capacity_reads`]); no model list is read (the cause is the account's
/// capacity, not the model). A client with one backend, and a run blocked for any other reason, print nothing more. `detail` is the run's summary,
/// which says whether the run follows another; without it the run is taken to follow none.
fn capacity_hints(
    api: &CliApi,
    run_id: &str,
    view: &ham_core::state::RunView,
    detail: Option<&harness_protocol::api::v1::RunDetail>,
) {
    if !capacity_due(api, view) {
        return;
    }
    let backends = api.plane();
    let aliases = backends.aliases();
    // Issue 1302: a run of one stage reached under several aliases is refused on the alias its calls go to (the first), and the stage's other
    // aliases are that stage too, so none of them is offered.
    let Some(refused) = api
        .target()
        .map(str::to_string)
        .or_else(|| backends.route_alias(run_id))
    else {
        return;
    };
    let same_stage = backends.run_stage_aliases(run_id).unwrap_or_default();
    let follows = detail.is_some_and(|d| {
        d.summary.continue_from.is_some()
            || d.summary
                .start_when
                .as_ref()
                .is_some_and(|w| w.after_run.is_some())
    });
    // Issue 1276: the health the view holds (no new call) names a backend that is down or signed out as not reachable.
    let others: Vec<(String, ham_core::backends::ModelRead)> = match backends.backend_view() {
        Some(view) => ham_core::backends::capacity_reads(&view, &refused),
        None => aliases
            .into_iter()
            .filter(|a| *a != refused)
            .map(|a| (a, ham_core::backends::ModelRead::Takes))
            .collect(),
    };
    let others: Vec<_> = others
        .into_iter()
        .filter(|(a, _)| !same_stage.contains(a))
        .collect();
    for line in ham_core::backends::cannot_take_lines(
        &refused,
        &ham_core::backends::Unable::Capacity,
        &others,
        follows,
    ) {
        eprintln!("{line}");
    }
}

/// Issue 1201: the plain lines of a check's answer: the target with `admissible` or `refused`, one line for each reason, what `--repo` of the same name
/// would get when the stage says it, and [`CHECK_LAST_LINE`]. Every text of the stage is made safe for the terminal.
pub fn check_lines(answer: &harness_protocol::api::v1::StartCheckResponse) -> Vec<String> {
    use harness_protocol::target::RunTarget;
    let safe = ham_core::sanitize::sanitize_line;
    let word = |ok: bool| if ok { "admissible" } else { "refused" };
    let target = match &answer.target {
        RunTarget::Repo { repo } => repo.to_string(),
        RunTarget::NewRepo { repo } => format!("{repo} (new repository)"),
        RunTarget::S3Only => "s3-only".to_string(),
    };
    let mut lines = vec![format!("{}: {}", safe(&target), word(answer.admissible))];
    lines.extend(
        answer
            .reasons
            .iter()
            .map(|r| format!("  {}", safe(&r.message))),
    );
    if let (Some(as_repo), RunTarget::NewRepo { repo }) = (&answer.as_repo, &answer.target) {
        lines.push(format!(
            "as --repo {} (an existing repository): {}",
            safe(&repo.to_string()),
            word(as_repo.admissible)
        ));
        lines.extend(
            as_repo
                .reasons
                .iter()
                .map(|r| format!("  {}", safe(&r.message))),
        );
    }
    lines.push(CHECK_LAST_LINE.to_string());
    lines
}

/// `ham "<prompt>" --direct --model <id>`: the settings are resolved and the rules, the nudge and the skills are read from
/// disk first, so a bad setting or file stops the run before anything is sent; then one `POST /v1/direct/runs` and the same watch as any run.
async fn cmd_start_direct(
    api: &CliApi,
    args: &DirectArgs,
    json: bool,
    dir: PathBuf,
    cfg: &Config,
    follows: Option<&FollowNote>,
    listed: Option<crate::ticket_cmd::TicketList>,
) -> i32 {
    // The settings first, in the order flag, environment, file, default: a model or a wait that names nothing stops the start before the
    // rules are read or anything is sent. A terminal on both ends and no --json shows the dashboard, so the wait defaults to 30 minutes
    // there and to none for any other client (design decision B). A start with `--no-follow` shows nothing after its line (issue 1068).
    let follow = crate::watch::follow_of_start(args.no_follow, json, interactive());
    let dashboard = follow == crate::watch::Follow::Dashboard;
    // When nothing the user set chooses the model or the engine, the stage's own defaults do:
    // one GET /v1/direct/models asks for them. A list that cannot be read leaves the built-in defaults, as before the settings existed;
    // the model line names the source.
    // Issue 1490: a follow-up keeps the model of the run it continues, so no default is asked for it.
    let kept = follows.and_then(|f| f.model.as_deref());
    let served = if (kept.is_none() && wants_stage_model(cfg, &env, args))
        || wants_stage_engine_of(cfg, args)
    {
        api.direct_models().await.ok()
    } else {
        None
    };
    let resolved =
        match resolve_run_settings_continuing(cfg, &env, args, dashboard, served.as_ref(), kept) {
            Ok(r) => r,
            Err(e) => return fail(e),
        };
    let chosen = (
        resolved.model.id.clone(),
        resolved.model.name.clone(),
        resolved.model.source,
    );
    // The rules, the nudge, the skills and the files `--attach` names are read now, so a file that cannot be sent stops the
    // start before anything is.
    let inputs = match crate::rules_cmd::direct_inputs_for(&env, &resolved.args) {
        Ok(i) => i,
        // A file the user has to correct before a run can start: the usage exit code, and nothing was sent.
        Err(e @ crate::rules_cmd::InputsError::EngineFile(_)) => return usage_ham(e),
        Err(e) => return fail(e),
    };
    // Issue 757: a start that names a ticket reads the caller's runs of it once (`ham continue --ref` read them already and passes them on):
    // `run.same_ticket` decides what an active one means, and the earlier runs ride as the file `earlier-runs.md` among the run's
    // attachments (the run's input, like a file of --attach). The file takes another name when a file of --attach has this one, and it is
    // placed after the files of --attach: a request with no room left for it starts without it, and says so.
    let mut earlier: Option<(crate::ticket_cmd::EarlierRuns, String)> = None;
    if let Some(ticket) = &resolved.args.ticket {
        match crate::ticket_cmd::before_start(
            api,
            ticket,
            ham_core::ticket::same_ticket(cfg),
            listed,
        )
        .await
        {
            Ok(crate::ticket_cmd::Before::Refuse(why)) => return usage(why),
            // A backend did not answer the list: the check cannot be made, as for a list that could not be read at all.
            Ok(crate::ticket_cmd::Before::Unread(why)) => return fail(why),
            Ok(crate::ticket_cmd::Before::Start {
                lines,
                earlier: runs,
            }) => {
                for line in lines {
                    eprintln!("{line}");
                }
                let taken: Vec<String> = inputs
                    .attachments
                    .iter()
                    .map(|a| a.name.clone())
                    .chain(inputs.uploads.iter().map(|u| u.item.name.clone()))
                    .collect();
                earlier = runs.map(|r| (r, ham_core::ticket::earlier_file_name(&taken)));
            }
            Err(e) => return fail(e),
        }
    }
    // Issue 1146: the files that do not fit in one request; the start PUTs each one before the run starts, and says so first.
    let (request, files) = match finish_request(
        &resolved,
        inputs,
        follows.and_then(|n| n.head.as_deref()),
        follows.and_then(|n| n.later.as_ref()),
    ) {
        Ok(built) => built,
        Err(RequestStop::Fail(e)) => return fail(e),
        Err(RequestStop::Usage(e)) => return usage(e),
    };
    let mut request = request;
    if let Some((runs, name)) = &earlier {
        request.attachments.push(runs.file(name));
        if harness_protocol::direct::check_request(&request).is_ok() {
            eprintln!(
                "{}",
                ham_core::ticket::earlier_line(&runs.ticket, runs.count, name)
            );
        } else {
            request.attachments.pop();
            eprintln!(
                "{}",
                ham_core::ticket::earlier_left_out_line(&runs.ticket, runs.count, name)
            );
        }
    }
    let nonce = match nonce() {
        Ok(n) => n,
        Err(e) => return fail(e),
    };
    // AWS data review in the account: `run.provider_sharing` on, or `--provider-sharing on`, is the user's agreement, so a mode that does
    // not let the model run is switched now, without a question, and said in one line; a switch that fails stops the start before anything is sent.
    // The start goes through the client the check aimed: the account that was read and switched is the one of the backend the run starts on.
    let cleared =
        match crate::sharing::preflight(api, &request, &resolved, ham_core::sharing::BY_OPTION)
            .await
        {
            Ok(c) => c,
            Err(stop) => return fail(stop),
        };
    if let Some(line) = &cleared.note {
        eprintln!("{line}");
    }
    for f in &files {
        eprintln!(
            "ham: {} does not fit in the request ({} bytes); ham uploads it to the run's input before the run starts",
            f.path.display(),
            f.item.size
        );
    }
    // Issue 524: a start on an engine that `engine.preview` turned on says so, once, before the request is sent.
    if ham_core::engines::is_preview(resolved.engine.id, &ham_core::config::preview_engines(cfg)) {
        eprintln!("{}", resolved.engine.say(ham_core::engines::PREVIEW_LINE));
    }
    // A model of `default_model` or `HAMH_MODEL` that the preview engine does not list gave way to its default row: said once.
    if let Some(note) = &resolved.model_note {
        eprintln!("ham: {note}");
    }
    // The start is told which key of the file set the copy interval: a stage that predates it is answered with that key's name.
    let started = match start_direct_with_files(
        &cleared.api,
        &request,
        &nonce,
        resolved.copy_interval_key(),
        &files,
    )
    .await
    {
        Ok(s) => s,
        // A stage that is being updated says so in one sentence, which is shown alone
        Err(e) if crate::api::stage_updating(&e) => {
            return fail_call(&e, crate::api::start_failure(&e));
        }
        // Issue 1164: a repository the stage has not allowed. No run exists, and the start line says so: `blocked: <the stage's sentence>` (in
        // `--json`, the line with `status`, `code` and `blocked.reason` and no `runId`), with the code of a blocked run, never the 10 of an active one.
        Err(e) if crate::api::repo_not_allowed(&e).is_some() => {
            let reason = crate::api::repo_not_allowed(&e).unwrap_or_default();
            if json {
                println!(
                    "{}",
                    json!({"status": harness_protocol::goal::GoalStatus::Blocked, "code": ham_core::allowlist::REPO_NOT_ALLOWED,
                           "blocked": {"reason": reason}})
                );
            } else {
                println!("blocked: {reason}");
            }
            let _ = std::io::stdout().flush();
            // Issue 1269: with several backends, the backends whose allowlist holds the repository are named on standard error. Issue 1357:
            // not when only `--read` repositories were refused; the holders of the target need not hold them.
            if !refused_only_for_reads(&reason) {
                holder_hints(&cleared.api, &args.target, follows_a_run(&request)).await;
            }
            return exit_code(Some(harness_protocol::goal::GoalStatus::Blocked));
        }
        Err(e) => {
            let code = fail_call(&e, format!("POST /v1/direct/runs: {e}"));
            // Issue 1370: the client's own tries all ended in an answer it retries, so the stage may have made the run; the value this start
            // used makes a resend from another `ham` process send the same key.
            if e.is_retryable() {
                let line = match ham_core::request::unrepeatable_flag(&resolved.args) {
                    Some(flag) => ham_core::request::uncertain_unrepeatable_line(flag),
                    // A model or engine that the line and config.toml did not choose is named, so another `ham` sends the same request.
                    None => ham_core::request::uncertain_start_line_pinned(
                        &nonce,
                        resolved.resend_pins().as_deref(),
                    ),
                };
                eprintln!("{line}");
            }
            // A stage whose model list lacks a model this client lists is named, with its version, under the service's message.
            if let Some(line) = crate::api::older_backend_note(&e, &request) {
                eprintln!("ham: {line}");
            }
            // Issue 1276: a stage whose quota of the model is 0 is followed by the other backends that can take the run; nothing starts there.
            if crate::api::model_quota_zero(&e) {
                quota_hints(&cleared.api, &request).await;
            }
            // Issue 1304: a session the setting named has no --session on the line to drop; the line names the key.
            if let crate::api::ApiError::Http { error, .. } = &e
                && request.watch_session.is_some()
                && let Some(line) = ham_core::session_watch::setting_refused_line(
                    &error.code,
                    watch_source(&resolved) == ham_core::request::Origin::File,
                )
            {
                eprintln!("{line}");
            }
            return code;
        }
    };
    if json {
        let mut start = json!({"runId": started.run_id, "status": started.status, "idempotencyKey": started.idempotency_key,
                   "model": chosen.0, "modelSource": chosen.2.label()});
        // Named only when the stage holds the run until its update has ended.
        if started.waits_for_update {
            start["waitsForUpdate"] = json!(true);
        }
        // The engine is named only when the user chose a second one: the line of a run on the default engine is the line it always was.
        if let Some(engine) = resolved.engine_member() {
            start["engine"] = json!(engine);
        }
        // Issue 1080: the settings a script checks the run against, under the request's own names and only when the request carries
        // them; a member that is absent leaves the stage's own default, as in the request.
        if let Some(base) = &request.base_ref {
            start["baseRef"] = json!(base);
        }
        // Issue 1365: the commit the run must start from, from `--base <branch>@<commit>`.
        if let Some(sha) = &request.required_base_sha {
            start["requiredBaseSha"] = json!(sha);
        }
        if let Some(compute) = &request.compute {
            start["compute"] = json!(compute.mode);
        }
        if let Some(max_run_s) = request.max_run_s {
            start["maxRunS"] = json!(max_run_s);
        }
        // Issue 1304: the watch session the run joined at acceptance, and the layer that named it (`flag` or `file`).
        if let Some(session) = &request.watch_session {
            start["watchSession"] = json!(session);
            start["watchSessionSource"] = json!(watch_source(&resolved).label());
        }
        // A follow-up says which target the new run has and where that came from.
        if let Some(note) = follows {
            start["target"] = note.target.clone();
            start["targetSource"] = json!(note.source);
            if let Some(later) = &note.later {
                start["review"] = later.json();
            }
        }
        println!("{start}");
    } else {
        println!("started run {}", started.run_id);
        if started.waits_for_update {
            eprintln!("ham: {UPDATE_WAIT_WORDS}");
        }
        eprintln!(
            "model: {} ({}), from {}",
            chosen.1,
            chosen.0,
            chosen.2.label()
        );
        // Issue 1490: once, under the model line, for a person at a terminal: the default this run would have had with AWS data review on.
        if let Some(line) = &resolved.review_hint
            && std::io::stderr().is_terminal()
        {
            eprintln!("{line}");
        }
        if let Some(session) = &request.watch_session {
            eprintln!(
                "{}",
                ham_core::session_watch::joined_line(
                    session,
                    watch_source(&resolved) == ham_core::request::Origin::File
                )
            );
        }
    }
    // Issue 1197: a start that asks for the Instances machine says once, on stderr in both forms, what that session cannot run. stdout of
    // `--json` stays the start line.
    if request
        .compute
        .as_ref()
        .is_some_and(|c| c.mode == harness_protocol::direct::ComputeMode::Instances)
    {
        eprintln!(
            "ham: {}",
            ham_core::container_signals::INSTANCES_START_NOTICE
        );
    }
    // Issue 1286: a start that asks for the microVM and whose test command runs `cargo` says once, on stderr in both forms, that a Rust build
    // may not fit on that machine's session storage. It refuses nothing and changes nothing in the request.
    if request
        .compute
        .as_ref()
        .is_some_and(|c| c.mode == harness_protocol::direct::ComputeMode::Microvm)
        && let Some(line) = request
            .test_command
            .as_deref()
            .and_then(ham_core::container_signals::microvm_cargo_line)
    {
        eprintln!(
            "ham: {}",
            ham_core::container_signals::microvm_cargo_notice(&line)
        );
    }
    let _ = std::io::stdout().flush();
    if follow == crate::watch::Follow::Detach {
        // Issue 1068: the start line is the answer; the code is the one of the state that line names (10 for an active run).
        return exit_code(Some(started.status));
    }
    follow_run(api, &started.run_id, follow, json, dir, cfg).await
}

/// Issue 1349: the settings of the starts of `ham review <runId>` resolved and their rules, nudge, skills and engine file read once, as
/// [`cmd_start_direct`] resolves and reads them for `ham continue <runId> --review --no-follow`; a setting or a file that stops a start stops the
/// command here, with the same words, before anything is sent.
async fn review_prepare<P: ControlPlane>(
    api: &Api<P>,
    cfg: &Config,
    env: EnvFn<'_>,
    run_id: &str,
    out: &Output,
) -> crate::review_group::Prepared {
    let args = crate::review_group::start_args(run_id);
    let served = if wants_stage_model(cfg, env, &args) || wants_stage_engine_of(cfg, &args) {
        api.direct_models().await.ok()
    } else {
        None
    };
    let resolved = resolve_run_settings_with_stage_list(cfg, env, &args, false, served.as_ref())
        .map_err(|e| fail_out(out, e))?;
    match crate::rules_cmd::direct_inputs_for(env, &resolved.args) {
        Ok(inputs) => Ok((resolved, inputs)),
        Err(e @ crate::rules_cmd::InputsError::EngineFile(_)) => {
            out.err_line(format!("ham: {e}"));
            crate::json_error::write(out, &JsonError::usage(&e));
            Err(USAGE)
        }
        Err(e) => Err(fail_out(out, e)),
    }
}

/// Why [`finish_request`] built no request: a failure (exit 1) or a request no start can carry (exit 2).
pub(crate) enum RequestStop {
    Fail(String),
    Usage(String),
}

/// The request of a start from what [`cmd_start_direct`] resolved and read: the request of the inputs, `continueFrom.headSha` set to `head` when
/// the start is bound to one (issue 1209: control-api refuses it when that is not the run's delivered head), the files of `--attach` placed
/// (issue 1157: a file that fits beside the files before it but not beside the prompt, the rules and the skills is uploaded, not refused), and
/// the size of the whole refused when no request can carry it (issue 1331). Returns the request and the files the start uploads.
pub(crate) fn finish_request(
    resolved: &ham_core::request::ResolvedRun,
    inputs: ham_core::request::DirectInputs,
    head: Option<&str>,
    later: Option<&ham_core::review::ReviewHeader>,
) -> Result<
    (
        harness_protocol::api::v1::StartDirectRunRequest,
        Vec<ham_core::attachments::LocalUpload>,
    ),
    RequestStop,
> {
    let files = inputs.uploads.clone();
    let mut request = resolved
        .request(inputs)
        .map_err(|e| RequestStop::Fail(e.to_string()))?;
    if let (Some(head), Some(from)) = (head, request.continue_from.as_mut()) {
        from.head_sha = Some(head.to_string());
    }
    // Issue 1503: a review of a later commit names the reviewed run's own branch, pinned to the commit; `continueFrom` keeps the head that
    // run delivered, which the stage compares with the commit. Set before the files are placed, which counts the whole request.
    if let Some(later) = later {
        request.base_ref = Some(ham_core::review::run_branch(&later.run_id));
        request.required_base_sha = Some(later.head.clone());
    }
    let (request, files) =
        ham_core::attachments::fit_request(request, files, &resolved.args.attach)
            .map_err(|e| RequestStop::Fail(e.to_string()))?;
    harness_protocol::direct::check_request(&request)
        .map_err(|e| RequestStop::Usage(e.to_string()))?;
    Ok((request, files))
}

/// The layer that named the watch session of a start (issue 1304): `--session` of the line, else `run.watch_session` of the file.
fn watch_source(resolved: &ham_core::request::ResolvedRun) -> ham_core::request::Origin {
    resolved
        .origin(ham_core::settings::Key::RunWatchSession)
        .unwrap_or(ham_core::request::Origin::Flag)
}

/// What `ham continue` adds to the start line of `--json`: the target of the new run as the service stores it (`{"mode":"repo","repo":"cc:calc"}`
/// or `{"mode":"s3-only"}`) and where it came from (`run`, `flag`, or `review` for a review run, which is always a zip alone). `head` is the
/// delivered head a review run is bound to (issue 1209): the start sends it as `continueFrom.headSha`, so control-api refuses another commit.
struct FollowNote {
    target: serde_json::Value,
    source: &'static str,
    head: Option<String>,
    /// Issue 1490: the model id of the run that is continued, which the new run keeps when the line names none; `None` for a review run, which
    /// reads the change on the model a new run gets.
    model: Option<String>,
    /// Issue 1503: what a review of a later commit is bound to; `None` for every other follow-up, a review of the delivered head included.
    later: Option<ham_core::review::ReviewHeader>,
}

/// The words of the usage error when no text was given and nothing can ask for it.
const CONTINUE_NEEDS: &str =
    "ham continue needs the prompt for the coding agent: ham continue <runId> '<prompt>'";

/// `ham continue <runId> [<prompt>] [--repo cc:<name> | --s3-only]`: a new run that starts from the code a finished run
/// delivered. The prompt is the argument; with none, a terminal opens the editor on an empty draft, and any other place is a usage error
/// before anything is sent. The target is the one on the line, else the one the source run had: the client reads the run for it before the
/// editor opens, and a run it cannot read, or whose target the service does not continue, stops the command there (it never falls back to a
/// zip alone). control-api checks that the run is the caller's and finished, resolves the head it delivered and stores it; the rules and
/// skills travel as for any run. Issue 1399: the same one read gives the inputs the source run was started with (`startInputs`), and
/// `ham_core::continue_inputs::carry` keeps its `--read` repositories and compute choice where the line gives none and writes its sentences
/// to standard error, `--json` included; with a target on the line the source is read for its inputs, engine and model too, unless `--no-carry`, `--engine` and `--model` are given.
async fn cmd_continue(
    api: &CliApi,
    args: &DirectArgs,
    explicit: Option<&TargetArg>,
    json: bool,
    dir: PathBuf,
    cfg: &Config,
    listed: Option<crate::ticket_cmd::TicketList>,
) -> i32 {
    let mut args = args.clone();
    // Issue 1209: a review run needs no text of its own (the contract is the prompt), reads the run's head route first and goes to a zip alone.
    if args.review {
        return cmd_continue_review(api, args, explicit, json, dir, cfg).await;
    }
    let needs_editor = args.prompt.trim().is_empty();
    if needs_editor && !crate::tty::can_ask() {
        return usage(CONTINUE_NEEDS);
    }
    let source = args.continue_from.clone().unwrap_or_default();
    // Issue 1399: one read of the source run gives its target (when the line names none) and the inputs it was started with
    // (`startInputs`), which the new run keeps unless the line gives its own or says --no-carry. With a target, --no-carry, a model and an
    // engine on the line nothing of the source is needed, so nothing is read.
    // Issue 1490: a line that names no engine or no model keeps that of the source run, so the run is read then, also with --no-carry, which is
    // about the inputs.
    let summary =
        if explicit.is_some() && args.no_carry && args.model.is_some() && args.engine.is_some() {
            None
        } else {
            match source_summary(api, &source, explicit.is_some()).await {
                Ok(s) => Some(s),
                Err(msg) => return fail(msg),
            }
        };
    if let Some(t) = explicit {
        args.target = t.clone();
    }
    if let Some(s) = &summary
        && explicit.is_none()
    {
        args.target = match ham_core::followup::follow_up_target(&s.target, &source) {
            Ok(t) => t,
            Err(msg) => return fail(msg),
        };
    }
    // Issue 1490: work that exists keeps its engine and its model, whatever the settings and the defaults are now; the line alone changes them.
    if let Some(s) = &summary
        && args.engine.is_none()
    {
        args.engine = Some(
            harness_protocol::common::Engine::or_default(s.engine)
                .as_str()
                .to_string(),
        );
    }
    let mut model_line = None;
    let kept = if summary.is_some() && args.model.is_none() {
        let model = match crate::sharing::continued_model(api, &source).await {
            Ok(m) => m,
            Err(e) => return fail(follow_up_model_unread(&source, &e)),
        };
        let (kept, line) = kept_model(&source, model, args.engine.as_deref());
        model_line = line;
        kept
    } else {
        None
    };
    // Issue 1399: the inputs are carried now and the sentences wait until the line passed its own checks, so a follow-up that a usage error
    // stops says nothing about a run that never starts.
    let carried = summary
        .as_ref()
        .map(|s| ham_core::continue_inputs::carry(&mut args, &source, s.start_inputs.as_ref()))
        .unwrap_or_default();
    // Issue 1193: a follow-up that took its source run's target checks the branches to fetch against that target before anything is sent;
    // issue 1217: and against `main`, where its clone holds the delivered head.
    if let Err(e) = harness_protocol::direct::check_fetch_run(
        &ham_core::request::run_target(&args.target),
        harness_protocol::direct::clone_base(args.base.as_deref(), true),
        &args.fetch_branches,
    ) {
        return usage(e);
    }
    for line in carried.into_iter().chain(model_line) {
        eprintln!("ham: {line}");
    }
    let note = FollowNote {
        target: serde_json::to_value(ham_core::request::run_target(&args.target))
            .unwrap_or_default(),
        source: if explicit.is_some() { "flag" } else { "run" },
        head: None,
        model: kept,
        later: None,
    };
    if !json {
        eprintln!(
            "{}",
            ham_core::followup::continue_target_line(&args.target, &source, explicit.is_some())
        );
    }
    if needs_editor {
        match prompt_from_editor() {
            Ok(text) => args.prompt = text,
            Err(msg) => return usage(msg),
        }
    }
    cmd_start_direct(api, &args, json, dir, cfg, Some(&note), listed).await
}

/// `ham continue <runId> --review [<text>]` (issue 1209): a review run of the change run `<runId>` delivered. The run's head route gives the
/// delivered head `P` and the base `B` of the delivery's change record; without that record, with an answer about another run or with an error
/// of the route the command stops here and starts nothing. The one start then has the zip-only target, `continueFrom` at `P`, the review round
/// off and the prompt of `ham_core::review::prompt`: the header that names the run, `B` and `P`, the contract, a blank line and the text.
///
/// Issue 1503: with `--head <commit>` the header and the contract name that commit in the place of `P`, and the start carries it as the run's
/// own branch pinned to it. The run is read first for its target: one without a repository has no other commit, and nothing is sent. A
/// `--head` that names `P` itself is the start without the option.
async fn cmd_continue_review(
    api: &CliApi,
    mut args: DirectArgs,
    explicit: Option<&TargetArg>,
    json: bool,
    dir: PathBuf,
    cfg: &Config,
) -> i32 {
    let source = args.continue_from.clone().unwrap_or_default();
    if let Some(commit) = &args.review_head {
        match api.get_run(&source).await {
            Ok(d)
                if matches!(
                    d.summary.target,
                    harness_protocol::target::RunTarget::S3Only
                ) =>
            {
                return fail(ham_core::review::no_repository_words(&source, commit));
            }
            Ok(_) => {}
            Err(e) => return fail(review_run_read_failed(&source, &e.to_string())),
        }
    }
    let (base, head) = match review_commits(api, &source).await {
        Ok(pair) => pair,
        Err(msg) => return fail(msg),
    };
    args.target = TargetArg::S3Only;
    let later = args
        .review_head
        .take()
        .filter(|commit| *commit != head)
        .map(|commit| ham_core::review::ReviewHeader {
            run_id: source.clone(),
            base: base.clone(),
            head: commit,
        });
    let reviewed = later.as_ref().map_or(&head, |l| &l.head).clone();
    args.prompt = ham_core::review::prompt_of(&source, &base, &head, &reviewed, &args.prompt);
    let note = FollowNote {
        target: serde_json::to_value(ham_core::request::run_target(&args.target))
            .unwrap_or_default(),
        source: if explicit.is_some() { "flag" } else { "review" },
        head: Some(head.clone()),
        model: None,
        later,
    };
    if !json {
        eprintln!(
            "review: run {source}, base {base}, proposed head {reviewed}; target: {}",
            ham_core::followup::target_words(&args.target)
        );
    }
    cmd_start_direct(api, &args, json, dir, cfg, Some(&note), None).await
}

/// The base and the delivered head a review of `run_id` is bound to, from the run's head route, or the sentence that says why there are none.
async fn review_commits(api: &CliApi, run_id: &str) -> Result<(String, String), String> {
    use ham_core::head::{ChangeBase, Changes};
    let head = api
        .delivered_head(run_id)
        .await
        .map_err(|e| review_head_read_failed(run_id, &e.to_string()))?;
    match &head.changes {
        Changes::Recorded(list) => {
            let base = match &list.base {
                ChangeBase::Commit { sha } => sha.clone(),
                ChangeBase::EmptyTree => {
                    ham_core::review::empty_tree_for(&head.head_sha).to_string()
                }
            };
            Ok((base, head.head_sha))
        }
        Changes::Unavailable => Err(format!(
            "run {run_id} has no change record of its delivery, so the base of the change cannot be named and the review cannot be bound to it; nothing was started"
        )),
    }
}

/// The summary of the run a follow-up of `run_id` continues (`GET /v1/runs/{id}`): its target, for a line that names none, and the inputs
/// it was started with (issue 1399). A failed read stops the command; the sentence says how to go on without it: a target of its own when
/// the line has none (the refusal of before), else `--no-carry`, `--model` and `--engine`.
async fn source_summary(
    api: &CliApi,
    run_id: &str,
    explicit: bool,
) -> Result<harness_protocol::api::v1::RunSummary, String> {
    let detail = api
        .get_run(run_id)
        .await
        .map_err(|e| follow_up_read_failed(run_id, &e.to_string(), explicit))?;
    Ok(detail.summary)
}

/// The error text of a failed read with one trailing period dropped, so the next sentence follows after exactly one (issue 1462: the words of
/// an unresolved stage address end in a period).
fn without_period(error: &str) -> &str {
    error.strip_suffix('.').unwrap_or(error)
}

/// Issue 1462: the sentence of a follow-up of `run_id` whose read of that run failed with `error`: what a follow-up takes from the run it
/// continues and how to go on without the read (`explicit`: the line named its own target, so `--no-carry`, `--model` and `--engine`; else a target of its own).
pub fn follow_up_read_failed(run_id: &str, error: &str, explicit: bool) -> String {
    let error = without_period(error);
    if explicit {
        format!(
            "GET /v1/runs/{run_id}: {error}. A follow-up keeps the --read repositories, the compute choice, the engine and the model of the run it continues; to start it without reading that run add --no-carry, --model <id|alias> and --engine <name>."
        )
    } else {
        format!(
            "GET /v1/runs/{run_id}: {error}. A follow-up goes where the run it continues went; to choose the target yourself add --s3-only or --repo cc:<name>."
        )
    }
}

/// Issue 1490: the sentence of a follow-up of `run_id` that stops because the read of that run's model failed with `error`: a failed read is no
/// run without a model, so no default is taken for it.
pub fn follow_up_model_unread(run_id: &str, error: &str) -> String {
    let run = ham_core::sanitize::sanitize_line(run_id);
    let error = without_period(error);
    format!(
        "GET /v1/runs: {error}. ham could not read which model run {run} was started with, and a follow-up keeps that model. Nothing was started; to choose the model yourself add --model <id|alias>."
    )
}

/// Issue 1490: the model a follow-up of `run_id` keeps, from the model of that run (`model`) and the engine of the new run, and the sentence when
/// it keeps none: the stage has no model of that run on record (a stage without the run index), or the line names another engine, which does not
/// list it. A model that could not be read never comes here ([`follow_up_model_unread`]). The settings choose the model then, and nobody should find that out later.
pub fn kept_model(
    run_id: &str,
    model: Option<String>,
    engine: Option<&str>,
) -> (Option<String>, Option<String>) {
    let run = ham_core::sanitize::sanitize_line(run_id);
    let Some(id) = model else {
        return (
            None,
            Some(format!(
                "the stage does not say which model run {run} was started with, so your settings choose the model of the new run; --model names it"
            )),
        );
    };
    let catalog = ham_core::models::builtin_catalog();
    let on = engine
        .and_then(|e| ham_core::engines::choose_with(e, &every_engine()).ok())
        .and_then(|e| harness_protocol::common::Engine::new(e.id).ok());
    let lists = |e| {
        catalog
            .for_engine(e)
            .is_some_and(|l| l.find_route(&id).is_some())
    };
    let elsewhere = catalog.engines().into_iter().any(lists);
    match on {
        Some(e) if !lists(e) && elsewhere => (
            None,
            Some(format!(
                "run {run} was on {}, which {} does not list, so your settings choose the model of the new run; --model names it",
                ham_core::render::model_name(&id),
                e.display_name()
            )),
        ),
        _ => (Some(id), None),
    }
}

/// The ids of every engine of the table: a word of the line is looked up here only to know which list it means; the start refuses an engine that
/// cannot be chosen.
fn every_engine() -> Vec<String> {
    ham_core::models::builtin_catalog()
        .engines()
        .iter()
        .map(|e| e.as_str().to_string())
        .collect()
}

/// Issue 1462: the sentence of a review of `run_id` whose read of the run's delivered head failed with `error`.
pub fn review_head_read_failed(run_id: &str, error: &str) -> String {
    let error = without_period(error);
    format!(
        "GET /v1/runs/{run_id}/head: {error}. A review run starts only from a run that delivered its work; nothing was started."
    )
}

/// Issue 1503: the sentence of a review with `--head` of `run_id` whose read of that run failed with `error`.
pub fn review_run_read_failed(run_id: &str, error: &str) -> String {
    let error = without_period(error);
    format!(
        "GET /v1/runs/{run_id}: {error}. A review with --head reads the repository of the run it reviews; nothing was started."
    )
}

/// The prompt of a follow-up written in the user's editor (`$VISUAL`, else `$EDITOR`); only on a terminal.
fn prompt_from_editor() -> Result<String, String> {
    const NEEDS: &str = CONTINUE_NEEDS;
    // The chat box runs this command as a child whose output goes to a file, so the editor may draw on the controlling terminal.
    if !crate::tty::can_ask() {
        return Err(NEEDS.to_string());
    }
    let editor = ham_core::editor::Editor::from_env().map_err(|e| format!("{NEEDS} ({e})"))?;
    let run = |c: &mut std::process::Command| {
        crate::tty::editor_stdio(c);
        c.status()
    };
    match ham_core::editor::edit_with(&editor, "", &ham_core::editor::default_dir(), run) {
        Ok(ham_core::editor::Outcome::Edited { text, .. }) if !text.trim().is_empty() => Ok(text),
        Ok(_) => Err(format!("{NEEDS}: the editor returned no prompt")),
        Err(e) => Err(format!("{NEEDS} ({e})")),
    }
}

/// `ham models --server`: the list the direct stage serves, with the default it marks, and the model the next run would use.
async fn cmd_models_server<P: ControlPlane>(
    api: &Api<P>,
    cfg: &Config,
    env: EnvFn<'_>,
    json: bool,
    out: &Output,
) -> i32 {
    let list = match api.direct_models().await {
        Ok(l) => l,
        Err(e) => return fail_out_call(out, &e, format!("GET /v1/direct/models: {e}")),
    };
    if let Some(note) = config_cmd::default_drift(&list) {
        out.err_line(format!("ham: {note}"));
    }
    let (mut o, mut e) = (out.writer(Stream::Out), out.writer(Stream::Err));
    let code = config_cmd::print_stage_models(&list, env, cfg, json, &mut o, &mut e);
    // The stage's rows are printed as the stage holds them; a short name it holds differently from this build is said under the table.
    if let Some(note) = config_cmd::name_drift(&list) {
        out.err_line(format!("ham: {note}"));
    }
    code
}

/// The run a `ham watch` without `--session` reads: the one named, or the newest of the user's runs.
/// The read stops at the first page that holds such a run. With several backends and none named (issue 1271) it is the newest of
/// every backend's merged list, and standard error names its backend and each backend that did not answer. `Err` is the exit code.
async fn run_id_or_newest(api: &CliApi, run_id: Option<&str>) -> Result<String, i32> {
    if let Some(r) = run_id {
        return Ok(r.to_string());
    }
    match api.newest_run(|r| !r.is_probe()).await {
        Ok(Some(r)) => {
            crate::session_watch::say_newest(api, &r.run_id);
            Ok(r.run_id)
        }
        Ok(None) => {
            crate::session_watch::say_newest(api, "");
            Err(fail("no runs to watch"))
        }
        Err(e) => Err(fail_call(&e, &e)),
    }
}

/// The end of `ham watch --once` and `--events` (issues 1079, 1364): the code of the view's status after, issue 1276, the same lines
/// as after a followed watch; the summary's reason is on the view. Whether the run follows another is on its summary, read again only for
/// a run blocked for no EC2 capacity with several backends.
async fn once_end(api: &CliApi, run_id: &str, view: &ham_core::state::RunView) -> i32 {
    let detail = if capacity_due(api, view) {
        api.get_run(run_id).await.ok()
    } else {
        None
    };
    capacity_hints(api, run_id, view, detail.as_ref());
    exit_of(view)
}

/// `ham watch` and a start line: the TUI dashboard on a terminal, else line output until the run is finished, with the zip or (issue 1068)
/// without it, or (issues 1079 and 1125) one read of the run.
async fn follow_run(
    api: &CliApi,
    run_id: &str,
    follow: crate::watch::Follow,
    json: bool,
    dir: PathBuf,
    cfg: &Config,
) -> i32 {
    use crate::watch::Follow;
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let download = match follow {
        Follow::Dashboard => return tui_dashboard(api, run_id, dir, cfg).await,
        Follow::Once => {
            return match crate::watch::watch_once(api, run_id, json, &mut out).await {
                Ok(view) => once_end(api, run_id, &view).await,
                Err(e) => fail_with(JsonError::of_watch(&e), e),
            };
        }
        Follow::Lines { download } => download,
        // A start with `--no-follow` returns before it reaches here; nothing else asks for it.
        Follow::Detach => return 0,
    };
    let opts = WatchOptions {
        interval: FOCUSED_POLL,
        json,
        download_dir: download.then_some(dir),
    };
    // Issue 1236: `ui.signed_links` off (or `HAMH_NO_SIGNED_LINKS`) keeps the signed query of the link out of the card and the JSON.
    let signed = ham_core::config::signed_links_on(&env, cfg);
    let lines = ham_core::config::failed_output_lines(cfg);
    match watch_with_links(api, run_id, &opts, signed, lines, &mut out, &mut err).await {
        Ok(done) => {
            // Issue 1276: a run blocked for no EC2 capacity names, on standard error, the other backends where a start could go.
            capacity_hints(api, run_id, &done.view, done.detail.as_ref());
            exit_of(&done.view)
        }
        Err(e) => fail_with(JsonError::of_watch(&e), e),
    }
}

async fn tui_dashboard(api: &CliApi, run_id: &str, dir: PathBuf, cfg: &Config) -> i32 {
    // Issue 1459: the dashboard is the terminal app, which keeps the tries of before and says nothing on standard error.
    let api = &api.clone().without_lookup_wait();
    let nonce = match nonce() {
        Ok(n) => n,
        Err(e) => return fail(e),
    };
    let mut app = tui_app(nonce, cfg);
    let (stage_models, stage_engine) = stage_choices_for_tui(api, cfg, &env).await;
    app.set_stage_engine(stage_engine);
    app.set_stage_models(stage_models);
    let mut first = app.open_run(run_id);
    // The chat opens without the Runs screen: the list is read once, so that the history has the prompts of earlier runs.
    first.extend(app.load_earlier_runs());
    first.extend(app.update_look_first());
    let modes = crate::tui::session::Modes::for_session(&env, cfg.mouse)
        .with_keyboard(ham_core::config::keyboard_enhancement_on(cfg));
    // The terminal app is a large future: boxed, so the dispatch's own future does not carry it (a test polls the dispatch on a thread of 2 MiB).
    match Box::pin(crate::tui::run(api.clone(), dir, app, first, modes)).await {
        Ok(view) => view.map_or_else(|| exit_code(None), |v| exit_of(&v)),
        Err(e) => fail(format!("terminal: {e}")),
    }
}

/// The switches of `[ui]` on the app: a run that starts to wait while the window is not in front is announced with a terminal
/// notification when `HAMH_NOTIFY` is on (or, with the variable unset, `ui.notify`), the bell rings unless `ui.bell` is `false`, the mascot
/// follows `ui.mascot` and `HAMH_NO_MASCOT`, its smoke moves unless `ui.mascot_motion` is `false`, the New run screen opens on the layout of
/// `ui.new_run_layout` (the prompt view by default), and a copy to the clipboard carries up to `ui.copy_limit_kib` KiB (64 by default).
pub fn apply_ui_settings(app: &mut App, env: EnvFn<'_>, cfg: &Config) {
    app.set_notify(ham_core::config::notify_on(env, cfg));
    app.set_bell(ham_core::config::bell_on(cfg));
    // Prompt help belongs to the New run form of the app; no command reads it.
    app.set_prompt_help(ham_core::config::prompt_help_on(cfg));
    app.set_meaning_search(ham_core::config::meaning_search_on(cfg));
    app.set_mascot(
        ham_core::config::mascot_mode(env, cfg),
        crate::tui::mascot::look_from_env(|key| env(key)),
    );
    app.set_mascot_motion(ham_core::config::mascot_motion_on(cfg));
    // Issue 520: how the New run screen opens.
    app.set_new_run_layout(ham_core::config::new_run_layout(cfg));
    app.set_copy_limit(ham_core::config::copy_limit_bytes(cfg));
    // Issue 524: the engines `engine.preview` turns on, which the Engine box, `/engine` and the start of the New run screen offer.
    app.set_preview_engines(ham_core::config::preview_engines(cfg));
    // Issue 1490: the agreement to AWS data review and the approved list, which decide the model the New run form opens on and its line about it.
    app.set_review_choice(
        config_cmd::sharing_agreed(cfg),
        ham_core::config::allowed_models(cfg),
    );
    // Issue 1350: a session watch typed in the chat box takes the file's threshold, as the shell does.
    app.set_watch_no_progress_after_s(ham_core::config::watch_no_progress_after_s(cfg));
}

/// The mascot's switches for this environment and file (`ui.mascot`, `HAMH_NO_MASCOT`; `tui/head.rs`): the title band and the picture in
/// the empty Runs table on, in the look the environment asks for (`NO_COLOR`, `TERM=dumb` and a locale that is not UTF-8 ask for ASCII);
/// `ascii` forces the ASCII look; `off`, or `HAMH_NO_MASCOT=1` whatever the file says, hides both.
pub fn head_from(env: EnvFn<'_>, cfg: &Config) -> crate::tui::head::Head {
    crate::tui::head::Head::for_mode(
        ham_core::config::mascot_mode(env, cfg),
        crate::tui::mascot::look_from_env(|key| env(key)),
    )
}

/// The stage's own default model for the TUI's composer (issue 1065): read only when nothing the user set chooses the model. A stage whose list
/// cannot be read leaves the built-in default; the composer shows the model a run starts on.
pub async fn stage_model_for_tui<P: ControlPlane>(
    api: &Api<P>,
    cfg: &Config,
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    if !ham_core::models::wants_stage_default(None, &config_cmd::model_prefs(env, cfg)) {
        return None;
    }
    api.direct_models().await.ok().map(|list| list.default)
}

/// The stage's own default model and default engine for the terminal app (issue 1065), read with one `GET /v1/direct/models` only when the user set
/// nothing that chooses one of them. Each is `None` when the user chose it, when the stage names none, and when the stage's list cannot be read.
pub async fn stage_defaults_for_tui<P: ControlPlane>(
    api: &Api<P>,
    cfg: &Config,
    env: &dyn Fn(&str) -> Option<String>,
) -> (Option<String>, Option<String>) {
    let (models, engine) = stage_choices_for_tui(api, cfg, env).await;
    (
        models
            .for_engine(harness_protocol::common::Engine::DEFAULT)
            .map(str::to_string),
        engine,
    )
}

/// [`stage_defaults_for_tui`] with the stage's default model of every engine: the same one `GET /v1/direct/models`, read only
/// when the user set nothing that chooses the model or the engine. The models are none when the user chose the model or the list cannot be read.
pub async fn stage_choices_for_tui<P: ControlPlane>(
    api: &Api<P>,
    cfg: &Config,
    env: &dyn Fn(&str) -> Option<String>,
) -> (ham_core::models::StageModels, Option<String>) {
    let model = ham_core::models::wants_stage_default(None, &config_cmd::model_prefs(env, cfg));
    let engine = ham_core::engines::wants_stage_engine(None, cfg.default_engine.as_deref());
    if !model && !engine {
        return Default::default();
    }
    match api.direct_models().await {
        Ok(list) => (
            if model {
                ham_core::models::StageModels::of_list(&list)
            } else {
                Default::default()
            },
            list.default_engine
                .filter(|_| engine)
                .map(|e| e.as_str().to_string()),
        ),
        Err(_) => Default::default(),
    }
}

/// [`stage_choices_for_tui`] through the backend the New run form starts on, as [`stage_model_for_tui_on`] reads it.
pub async fn stage_choices_for_tui_on<P: ControlPlane>(
    api: &Api<P>,
    backend: Option<&str>,
    cfg: &Config,
    env: &dyn Fn(&str) -> Option<String>,
) -> (ham_core::models::StageModels, Option<String>) {
    let aimed = backend.map_or_else(|| api.clone(), |alias| api.on(alias));
    stage_choices_for_tui(&aimed, cfg, env).await
}

/// [`stage_defaults_for_tui`] through the backend the New run form starts on, as [`stage_model_for_tui_on`] reads it.
pub async fn stage_defaults_for_tui_on<P: ControlPlane>(
    api: &Api<P>,
    backend: Option<&str>,
    cfg: &Config,
    env: &dyn Fn(&str) -> Option<String>,
) -> (Option<String>, Option<String>) {
    let aimed = backend.map_or_else(|| api.clone(), |alias| api.on(alias));
    stage_defaults_for_tui(&aimed, cfg, env).await
}

/// [`stage_model_for_tui`] through the backend the New run form starts on (`backend`: `--backend`, else `default_backend`; issue 1065). It is read
/// once, when the app starts; with no backend named the client's own target answers.
pub async fn stage_model_for_tui_on<P: ControlPlane>(
    api: &Api<P>,
    backend: Option<&str>,
    cfg: &Config,
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    let aimed = backend.map_or_else(|| api.clone(), |alias| api.on(alias));
    stage_model_for_tui(&aimed, cfg, env).await
}

/// The TUI of a direct run: its composer starts direct runs on the user's model (`HAMH_MODEL`, then the config file's
/// `default_model`, else the default of its engine) and `d` on its Model field saves a pick as the default.
fn tui_app(nonce: String, cfg: &Config) -> App {
    let mut app = App::new_direct(
        nonce,
        cfg.default_repo.clone(),
        DirectSettings {
            prefs: config_cmd::model_prefs(&env, cfg),
            rules: None,
            no_rules: false,
        },
    );
    // The engine a new run starts on is `default_engine` of the file, unless the person chooses another.
    app.set_default_engine(cfg.default_engine.as_deref());
    // `o` opens a link with this program (`HAMH_OPEN_COMMAND`), else `open` on macOS and `xdg-open` elsewhere.
    app.set_open_command(env("HAMH_OPEN_COMMAND"));
    // The expiry of the download link is written in the local zone of this machine.
    app.set_clock(crate::link::local_clock);
    // A command previewed in the message box does not run if the config file changed since.
    app.set_config_revision(crate::tui::commands::config_revision);
    // `ui.notify` and `ui.bell`, with `HAMH_NOTIFY` winning over the file when it is set.
    apply_ui_settings(&mut app, &env, cfg);
    app.set_tmux(env("TMUX").is_some_and(|v| !v.is_empty()));
    // A run opens with its message box focused (plan 3.3): letters are text until Esc gives the hotkeys back.
    app.set_run_opens_typing(true);
    // The mouse of the session as the guard will ask for it, so `/mouse` knows where it stands; a session with the mouse on starts with the
    // one-line hint on selecting text with the terminal itself.
    let on = crate::tui::session::wants_mouse(&env, cfg.mouse);
    app.set_mouse(
        crate::tui::MouseState {
            on,
            forced_off: crate::tui::session::mouse_forced_off(&env),
        },
        Some(crate::tui::session::selection_hint(&env)),
    );
    // `C` clones into the directory `ham` was started in, as `ham clone <run>` does.
    app.set_clone_dir(std::env::current_dir().ok());
    // The git the look for a newer release may start, read once: none for a client outside a folder named `bin`, without git on
    // `PATH`, or on a Mac whose git is only the system's launcher. These are file checks; no process is started.
    app.set_update_look(crate::update::look_program(
        crate::update::running_exe().as_deref(),
        std::env::var_os("PATH").as_deref(),
        &|p| p.is_file(),
        cfg!(target_os = "macos"),
    ));
    app
}

/// `ham` with no arguments on a terminal: the Runs screen.
async fn tui_session(backend: Option<String>) -> i32 {
    let (cfg, shown) = match load_config() {
        Ok(c) => c,
        Err(e) => return fail(e),
    };
    let api = match connect(&cfg, &shown).await {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    // `ham --backend <alias>` opens the composer on that backend.
    let chosen = match backend.as_deref().map(|b| api.plane().select(Some(b))) {
        Some(Err(local)) => return fail(local.to_string()),
        _ => backend,
    };
    let nonce = match nonce() {
        Ok(n) => n,
        Err(e) => return fail(e),
    };
    let start_on = chosen.or_else(|| cfg.default_backend.clone());
    let mut app = tui_app(nonce, &cfg);
    let (stage_models, stage_engine) =
        stage_choices_for_tui_on(&api, start_on.as_deref(), &cfg, &env).await;
    app.set_stage_engine(stage_engine);
    app.set_stage_models(stage_models);
    // The Runs list names the backend of a run from the plane's run map; the composer starts on the backend `--backend` or `default_backend` names.
    crate::tui::attach_backends(&mut app, api.plane(), start_on);
    let mut first = app.start();
    // The first look for a newer release does not wait for the first tick.
    first.extend(app.update_look_first());
    let modes = crate::tui::session::Modes::for_session(&env, cfg.mouse)
        .with_keyboard(ham_core::config::keyboard_enhancement_on(&cfg));
    match Box::pin(crate::tui::run(api, downloads(&cfg), app, first, modes)).await {
        Ok(_) => 0,
        Err(e) => fail(format!("terminal: {e}")),
    }
}

/// `ham update`: the newest version on main of the update source, the wait for the caller's runs, and the `setup.sh --update` of
/// that commit (`crate::update`).
#[allow(clippy::too_many_arguments)]
async fn cmd_update<P: ControlPlane>(
    api: &Api<P>,
    cfg: &Config,
    downloads: PathBuf,
    check: bool,
    yes: bool,
    json: bool,
    no_wait: bool,
    wait_minutes: Option<u32>,
) -> i32 {
    // `main_with` answered the off switch and a source it refuses before any connection was made, so a URL is what is left here.
    let Ok(ham_core::update::Source::Url(source)) = crate::update::source_of(cfg) else {
        return crate::update::exit::OFF;
    };
    let Some(exe) = crate::update::running_exe() else {
        eprintln!("ham update: could not find the program that runs");
        return crate::update::exit::FAILED;
    };
    let stage = ham_core::backends::backend_defs(cfg).into_iter().next();
    let ask = |question: &str| -> Option<String> {
        eprint!("{question}");
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).ok().map(|_| line)
    };
    let ctx = crate::update::Context {
        source,
        downloads,
        git: crate::update::Git::system(),
        exe,
        terminal: interactive(),
        ask: &ask,
        backend_recheck: crate::update::BACKEND_RECHECK,
        stage_profile: stage.as_ref().and_then(|b| b.aws_profile.clone()),
        stage_region: stage.as_ref().and_then(|b| b.region.clone()),
        stage_name: stage
            .as_ref()
            .and_then(|b| b.api_endpoint.as_deref())
            .and_then(crate::update::stage_of_endpoint),
    };
    let req = crate::update::request(check, yes, json, no_wait, wait_minutes);
    // Issue 1270: a config with `[[backend]]` tables updates each backend in turn, through a config folder of its own.
    if crate::update::takes_backends(cfg) {
        let shown = ham_core::config::config_path(&env)
            .map_or_else(|| "config.toml".to_string(), |p| p.display().to_string());
        let fan = crate::update::fanout_of(cfg, &env, &shown);
        return crate::update::run_backends(
            api,
            &req,
            &ctx,
            &fan,
            &Output::live(),
            crate::update::PLAN_LIMIT,
        )
        .await;
    }
    crate::update::run(api, &req, &ctx, &Output::live()).await
}

async fn cmd_pull<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    which: &PullArtifact,
    json: bool,
    ctx: &ExecContext<'_, P>,
    out: &Output,
) -> i32 {
    // Issue 1236: `ui.signed_links` off (or `HAMH_NO_SIGNED_LINKS`) keeps the signed query of the link out of the output.
    let signed = ham_core::config::signed_links_on(ctx.env, ctx.cfg);
    let pulled = match pull_with(api, run_id, which, ctx.downloads, ctx.chunk).await {
        Ok(p) => p,
        // A run without a zip is told where its work is, in words for its status.
        Err(crate::pull::PullError::NoArtifact(_)) if *which == PullArtifact::Zip => {
            return fail_out(out, no_zip_text(api, run_id).await);
        }
        Err(e) => return fail_out_with(out, JsonError::of_pull(&e, &e), e),
    };
    let mut state = RunState::new(run_id);
    if let Err(e) = api.poll(&mut state).await {
        return fail_out_call(out, &e, format!("reading events: {e}"));
    }
    let detail = api.get_run(run_id).await.ok();
    // Issue 1151: the card says why the run stopped with the reason the summary stores; no event carries it.
    let view = state.view().with_status_reason(
        detail
            .as_ref()
            .and_then(|d| d.summary.status_reason.as_deref()),
    );
    // The clean-checkout test report of the zip, beside the label and never in it: the card carries its `Tests` line and,
    // under it, the last lines of each failed step (issue 1475, `ui.failed_output_lines`). The report is read once; the card and the `--json`
    // member use the same report.
    let tests = crate::report::report_of_pulled(&pulled);
    let report = tests.as_ref().map(crate::report::ZipReport::summary);
    // The flow the run declared, from the same zip: a fact beside the label, shown as the `Flow` row and the `flow` member of `--json`.
    let flow = crate::flow::flow_of_pulled(&pulled);
    let mut c = crate::flow::with_flow_of(
        crate::report::with_report(
            card(detail.as_ref(), Some(&pulled)),
            tests.as_ref(),
            ham_core::config::failed_output_lines(ctx.cfg),
        ),
        flow,
    );
    // Issue 1354: the check of the delivered head, from the same zip: a `Check` row beside the label.
    c.check = crate::flow::check_line_of_pulled(&pulled);
    // The download link is a bearer capability: the shell prints the card with the whole link, a captured output (the chat panel) shows
    // the link without its signed query and carries the whole link apart for the key press. With `ui.signed_links` off (issue 1236) the
    // shell prints the panel's form too and says once on standard error that `ham link <runId>` prints the whole link.
    let secret = pulled.url.url.clone();
    if json {
        let mut v = pulled_json(&pulled);
        if let Some(obj) = v.as_object_mut() {
            obj.insert("runId".into(), json!(run_id));
            obj.insert("prUrl".into(), json!(view.pr_url));
            if let Some(r) = detail.as_ref().and_then(ham_core::review::later_review) {
                obj.insert("review".into(), r.json());
            }
            crate::watch::insert_result(obj, &view);
            // A run the stage reported no usage for has neither member (never a fake 0); a range adds `usdHigh`, and the card's `Outside`
            // row adds `outsidePrompts` (`pull::insert_usage_json`, `pull::insert_outside_json`).
            if let Some(u) = c.usage {
                crate::pull::insert_usage_json(obj, &u);
                crate::pull::insert_outside_json(obj, &u, c.outside_prompts);
            }
            if let Some(s) = &report {
                obj.insert("testReport".into(), json!(s));
            }
            if let Some(f) = flow {
                obj.insert("flow".into(), json!(f.word()));
            }
        }
        let mut shown = v.clone();
        if let Some(obj) = shown.as_object_mut() {
            obj.insert("url".into(), json!(redact_url(&secret)));
        }
        let (shown, whole) = (shown.to_string(), v.to_string());
        out.out_bearer_line(if signed { &whole } else { &shown }, &shown, &secret);
    } else {
        // Issue 1503: a review of a later commit says what it read, on a line of its own before the card.
        if let Some(r) = detail.as_ref().and_then(ham_core::review::later_review) {
            out.out_line(r.line());
        }
        let shown = FinalCard {
            presigned_url: c.presigned_url.as_deref().map(redact_url),
            ..c.clone()
        };
        let view = crate::pull::view_of_pulled(&view, &pulled);
        let (shown, whole) = (final_card(&view, &shown), final_card(&view, &c));
        out.out_bearer_line(if signed { &whole } else { &shown }, &shown, &secret);
    }
    if !signed {
        out.err_line(crate::watch::signed_part_left_out(run_id));
    }
    0
}

/// `ham clone <runId> [dir]`: the run's zip like `ham pull` (into `downloads`), then its `repo.bundle` as a
/// git repository in `into` (default `./<repo name>`), with no remote and a tree that equals the zip's `src/`.
async fn cmd_clone<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    into: Option<&str>,
    json: bool,
    downloads: &Path,
    chunk: u64,
    out: &Output,
) -> i32 {
    let cwd = match std::env::current_dir() {
        Ok(c) => c,
        Err(e) => return fail_out(out, format!("the working directory: {e}")),
    };
    let req = RunRequest {
        run_id,
        dest: into.map(Path::new),
        downloads,
        cwd: &cwd,
        chunk,
    };
    let mut notice = |n: &str| out.err_line(format!("ham: {}", sanitize_line(n)));
    let (cloned, pulled) = match clone_run(api, &Git::system(), &req, &mut notice).await {
        Ok(r) => r,
        // A run that delivered nothing has no repository to clone; its work is in its saved copy.
        Err(crate::clone::CloneError::NoDelivery(_)) => {
            return fail_out(out, no_zip_text(api, run_id).await);
        }
        Err(e) => {
            let words = sanitize_line(&e.to_string());
            return fail_out_with(out, JsonError::of_clone(&e, &words), words);
        }
    };
    for w in &cloned.warnings {
        out.err_line(format!("ham: warning: {}", sanitize_line(w)));
    }
    if json {
        out.out_line(
            json!({"runId": run_id, "dir": cloned.dir.display().to_string(), "branch": cloned.branch, "head": cloned.head,
                "commits": cloned.commits, "files": cloned.files, "partial": cloned.partial, "treeEqualsZip": true,
                "zip": {"path": cloned.zip.display().to_string(), "sha256": cloned.zip_sha256,
                        "artifactId": pulled.artifact.artifact_id, "resumedFrom": pulled.resumed_from},
                "warnings": cloned.warnings}),
        );
    } else {
        out.out_line(clone_text(run_id, &cloned));
    }
    0
}

/// `ham push <runId> <git-url> [--branch <name>]`: the run's code in another git repository, pushed with the user's own
/// git (see `crate::push`). Standard output has the result (a line, or one JSON object); git's own lines are on stderr.
#[allow(clippy::too_many_arguments)]
async fn cmd_push<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    url: &str,
    branch: Option<&str>,
    json: bool,
    downloads: &Path,
    chunk: u64,
    out: &Output,
) -> i32 {
    let cwd = match std::env::current_dir() {
        Ok(c) => c,
        Err(e) => return fail_out(out, format!("the working directory: {e}")),
    };
    let req = PushRequest {
        run_id,
        url,
        branch,
        downloads,
        cwd: &cwd,
        chunk,
    };
    let mut notice = |n: &str| out.err_line(format!("ham: {}", sanitize_line(n)));
    let pushed = match push_run(api, &Git::system(), &req, &mut notice).await {
        Ok(p) => p,
        Err(e @ PushError::Usage(_)) => {
            out.err_line(sanitize_line(&format!("usage: {e}")));
            crate::json_error::write(out, &JsonError::usage(&e));
            return USAGE;
        }
        Err(e) => {
            let words = sanitize_line(&e.to_string());
            return fail_out_with(out, JsonError::of_push(&e, &words), words);
        }
    };
    if let Some(w) = &pushed.leftover {
        out.err_line(format!("ham: warning: {}", sanitize_line(w)));
    }
    let c = &pushed.cloned;
    if json {
        out.out_line(
            json!({"runId": run_id, "url": url, "branch": pushed.branch, "pushed": true, "head": c.head,
                "commits": c.commits, "files": c.files, "partial": c.partial,
                "zip": {"path": c.zip.display().to_string(), "sha256": c.zip_sha256,
                        "artifactId": pushed.pulled.artifact.artifact_id}}),
        );
    } else {
        out.out_line(push_text(run_id, &pushed));
    }
    0
}

/// The plain output of `ham push`: where the run's branch went, what it holds, and what was left on this machine.
fn push_text(run_id: &str, p: &crate::push::Pushed) -> String {
    let c = &p.cloned;
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let partial = if c.partial {
        " (PARTIAL: the run did not complete; this is its partial delivery)"
    } else {
        ""
    };
    format!(
        "pushed run {run_id} to {} as branch {}{partial}\n  head {} ({}, {}), built from the zip's repo.bundle\n  the temporary repository beside the zip was removed; the zip is kept at {} (sha256 {})",
        sanitize_line(&p.url),
        sanitize_line(&p.branch),
        &c.head[..c.head.len().min(12)],
        plural(c.commits, "commit", "commits"),
        plural(c.files, "file", "files"),
        sanitize_line(&c.zip.display().to_string()),
        &c.zip_sha256[..c.zip_sha256.len().min(12)],
    )
}

/// The plain output of `ham clone`: where, which branch and commit, the proof, the zip, and how to publish.
fn clone_text(run_id: &str, c: &crate::clone::Cloned) -> String {
    let dir = sanitize_line(&c.dir.display().to_string());
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let partial = if c.partial {
        " (PARTIAL: the run did not complete; this is its partial delivery)"
    } else {
        ""
    };
    format!(
        "cloned run {run_id} into {dir}{partial}\n  branch {} at {} ({}, {})\n  tree equals the zip's src/ (path, blob id and mode of all {} files)\n  zip kept at {} (sha256 {})\n  no remote is set. To publish it: git -C {dir} remote add origin <url> && git -C {dir} push -u origin {}\n  or push the run to another repository in one step, with your own git credentials: ham push {run_id} <git-url>",
        c.branch,
        &c.head[..c.head.len().min(12)],
        plural(c.commits, "commit", "commits"),
        plural(c.files, "file", "files"),
        c.files,
        sanitize_line(&c.zip.display().to_string()),
        &c.zip_sha256[..c.zip_sha256.len().min(12)],
        c.branch
    )
}

/// What a command that needs a zip says for a run that has none: the sentence for the run's status (asked once, here) with the
/// command that downloads the latest saved copy of its work. A status that cannot be read is not guessed.
async fn no_zip_text<P: ControlPlane>(api: &Api<P>, run_id: &str) -> String {
    let run = api.get_run(run_id).await.ok().map(|d| d.summary);
    if let Some(r) = &run
        && ham_core::render::did_not_start(Some(r.status), Some(r.phase))
    {
        let why = ham_core::held::blocked_reason(r).unwrap_or_default();
        return sanitize_line(&format!("run {run_id} did not start and has no zip. {why}"));
    }
    ham_core::saved_copy::no_zip(run_id, run.map(|r| r.status))
}

/// The local time of a link's expiry for the panel (`06:12 MDT`); the stage's own text when it is no time.
fn expiry_text(expires_at: &str) -> String {
    crate::doctor::parse_utc(expires_at)
        .and_then(|t| i64::try_from(t).ok())
        .map_or_else(|| sanitize_line(expires_at), crate::link::local_clock)
}

/// `ham link <runId>`: a fresh download URL. The shell prints it. A captured output keeps it out of the text: the panel reads
/// "Download link ready, expires 06:12 MDT; u copies, o opens" and the URL goes apart to [`crate::output::CmdOutput::bearer`].
async fn cmd_link<P: ControlPlane>(api: &Api<P>, run_id: &str, json: bool, out: &Output) -> i32 {
    let list = match api.list_artifacts(run_id).await {
        Ok(l) => l,
        Err(e) => return fail_out_call(out, &e, &e),
    };
    let a = match select(&list, &PullArtifact::Zip) {
        Ok(a) => a,
        // No zip, so no link; the run's work is in its saved copy.
        Err(_) => return fail_out(out, no_zip_text(api, run_id).await),
    };
    match api.download_url(run_id, &a.artifact_id).await {
        Ok(u) => {
            let shell_text = if json {
                let mut v = json!({"runId": run_id, "artifactId": a.artifact_id, "url": u.url, "expiresAt": u.expires_at});
                // Issue 54: when the credentials the link was signed with expire, as the stage names it; a stage that names none adds no member.
                if let Some(c) = &u.credential_expires_at {
                    v["credentialExpiresAt"] = json!(c);
                }
                v.to_string()
            } else {
                format!("{} (expires {})", u.url, u.expires_at)
            };
            let panel_text = format!(
                "Download link ready, expires {}; u copies, o opens",
                expiry_text(&u.expires_at)
            );
            out.out_bearer_line(&shell_text, &panel_text, &u.url);
            0
        }
        Err(e) => fail_out_call(out, &e, &e),
    }
}

/// What a resume of a list of runs did: the outcome of each run in the order given, and for a run that started after ham looked at its account
/// the line about that account, with the id of the new run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resumed {
    pub outcomes: Vec<ham_core::resume::Outcome>,
    pub notes: Vec<(String, String)>,
}

/// What the service said to one resume: the id of the run that started, or the plain words for the refusal. The service starts the request the
/// run was started with, so the check of AWS data review comes first (`crate::sharing::preflight_stored`): its stop is the outcome, and
/// nothing is sent; its line comes back beside the outcome of a run that started.
pub async fn resume_one<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    model: crate::sharing::StoredModel<'_>,
    sharing_on: bool,
) -> (ham_core::resume::Outcome, Option<String>) {
    let outcome = |result| ham_core::resume::Outcome {
        run_id: run_id.to_string(),
        result,
    };
    let cleared = match crate::sharing::preflight_stored(api, run_id, model, sharing_on).await {
        Ok(c) => c,
        Err(stop) => return (outcome(Err(stop)), None),
    };
    match cleared.api.resume_run(run_id).await {
        Ok(r) => (outcome(Ok(r.run_id)), cleared.note),
        Err(e) => {
            let why = match e {
                ApiError::Http { status, error } => {
                    ham_core::resume::explain(status, &error.code, &error.message)
                }
                other => ham_core::resume::explain(0, "", &other.to_string()),
            };
            (outcome(Err(cleared.failed(why))), None)
        }
    }
}

/// Resumes `run_ids`, [`ham_core::resume::MAX_AT_ONCE`] at a time, and returns what each did in the order given. `models` holds the model of
/// each run when the caller read the rows of the run list (a run it does not hold has a row that names no model); `None` leaves the read of
/// each row to the check.
pub async fn resume_many<P: ControlPlane>(
    api: &Api<P>,
    run_ids: &[String],
    models: Option<&std::collections::BTreeMap<String, String>>,
    sharing_on: bool,
) -> Resumed {
    use crate::sharing::StoredModel;
    let mut out = Resumed::default();
    for wave in run_ids.chunks(ham_core::resume::MAX_AT_ONCE) {
        let one = |i: usize| async move {
            match wave.get(i) {
                Some(id) => {
                    let model = match models {
                        Some(known) => StoredModel::Row(known.get(id).map(String::as_str)),
                        None => StoredModel::Unread,
                    };
                    Some(resume_one(api, id, model, sharing_on).await)
                }
                None => None,
            }
        };
        let (a, b, c, d) = tokio::join!(one(0), one(1), one(2), one(3));
        for (outcome, note) in [a, b, c, d].into_iter().flatten() {
            if let (Ok(new_run), Some(note)) = (&outcome.result, note) {
                out.notes.push((new_run.clone(), note));
            }
            out.outcomes.push(outcome);
        }
    }
    out
}

/// `run.provider_sharing` of the config: the user's standing agreement to AWS data review.
pub fn sharing_setting(cfg: &Config) -> bool {
    cfg.run
        .as_ref()
        .and_then(|r| r.provider_sharing)
        .unwrap_or(false)
}

/// `ham resume <runId>` and `ham resume --all [--dry-run]`. `--all` plans from the caller's list of runs, as the terminal app's `R` does,
/// and starts what the plan takes; `--dry-run` prints the plan and starts nothing. A named run is sent to the service as it stands: the service
/// decides, and its refusal is the answer. The exit code is 0 when every run in the plan started (or the plan was empty or a dry run) and 1 when
/// any call failed.
async fn cmd_resume<P: ControlPlane>(
    api: &Api<P>,
    run_id: Option<&str>,
    all: bool,
    dry_run: bool,
    sharing_on: bool,
    json: bool,
    out: &Output,
) -> i32 {
    // `--all` reads the rows of the run list, so the model of each run is known without another call; for a named run the check reads its row.
    let mut models: Option<std::collections::BTreeMap<String, String>> = None;
    let plan = if all {
        match api.list_run_rows().await {
            Ok(rows) => {
                models = Some(
                    rows.iter()
                        .filter_map(|r| Some((r.summary.run_id.clone(), r.model.clone()?)))
                        .collect(),
                );
                let runs: Vec<_> = rows.into_iter().map(|r| r.summary).collect();
                ham_core::resume::plan(&runs)
            }
            Err(e) => return fail_out_call(out, &e, &e),
        }
    } else if let (true, Some(id)) = (dry_run, run_id) {
        // Issue 1157: the dry run of a named run reads its row, so a run the service would refuse for its uploads is named as left. A row
        // that cannot be read leaves the plan as it was: the run is sent, and the service decides.
        let row = crate::sharing::run_summary(api, id).await;
        ham_core::resume::named(id, row.as_ref())
    } else {
        ham_core::resume::ResumePlan {
            resume: run_id.map(str::to_string).into_iter().collect(),
            skipped: Vec::new(),
        }
    };
    if dry_run {
        // Issue 1115: what each run delivered, from its delivery events, is named before the follow-up it would start.
        let mut reads = Vec::with_capacity(plan.resume.len());
        for id in &plan.resume {
            reads.push(read_delivery(api, id).await);
        }
        // Issue 1273: with two backends or more each line and object names the backend of its run, as the list read taught it
        // (`backend_on`); a run the client cannot place says so. One backend gives `None`, so the plan keeps the bytes of before.
        // Issue 1302: a run of one stage reached under several aliases is planned once (the merged read keeps one row of it) and its line
        // names every alias (`on work,spare`); its object has `backend` (the first alias) and `aliases`, as `ham runs --json` has.
        fn backend_on(owner: &Option<Option<String>>) -> Option<ham_core::resume::BackendOf<'_>> {
            owner.as_ref().map(|b| match b {
                Some(alias) => ham_core::resume::BackendOf::Known(alias),
                None => ham_core::resume::BackendOf::Unknown,
            })
        }
        let multi = api.plane().backend_view().is_some();
        let stages = if multi {
            stage_aliases(&listed_by_backend(api))
        } else {
            StageAliases::new()
        };
        let owner = |id: &str| multi.then(|| backend_field(api, id, &stages));
        let resume_owners: Vec<Option<Option<String>>> =
            plan.resume.iter().map(|id| owner(id)).collect();
        let skipped_owners: Vec<Option<Option<String>>> =
            plan.skipped.iter().map(|s| owner(&s.run_id)).collect();
        let on = backend_on;
        let first_of = |o: &Option<Option<String>>, id: &str| match stages.get(id) {
            Some(aliases) => Some(Some(aliases[0].clone())),
            None => o.clone(),
        };
        let with_aliases = |mut v: serde_json::Value, id: &str| {
            if let (Some(aliases), Some(obj)) = (stages.get(id), v.as_object_mut()) {
                obj.insert("aliases".into(), json!(aliases));
            }
            v
        };
        let planned: Vec<serde_json::Value> = plan
            .resume
            .iter()
            .zip(&reads)
            .zip(&resume_owners)
            .map(|((id, read), o)| {
                let o = first_of(o, id);
                with_aliases(ham_core::resume::dry_run_json_on(id, read, on(&o)), id)
            })
            .chain(plan.skipped.iter().zip(&skipped_owners).map(|(s, o)| {
                let o = first_of(o, &s.run_id);
                with_aliases(ham_core::resume::skipped_json(s, on(&o)), &s.run_id)
            }))
            .collect();
        if json {
            for v in planned {
                out.out_line(v);
            }
        } else {
            for ((id, read), o) in plan.resume.iter().zip(&reads).zip(&resume_owners) {
                for line in ham_core::resume::dry_run_lines_on(id, read, on(o)) {
                    out.out_line(line);
                }
            }
            for (s, o) in plan.skipped.iter().zip(&skipped_owners) {
                out.out_line(ham_core::resume::skipped_line(s, on(o)));
            }
            if plan.resume.is_empty() && plan.skipped.is_empty() {
                out.out_line("no paused or stalled run to resume");
            }
        }
        return 0;
    }
    let Resumed { outcomes, notes } =
        resume_many(api, &plan.resume, models.as_ref(), sharing_on).await;
    // The line about the account of a run that started, on standard error like the line of any other start.
    for (_, line) in &notes {
        out.err_line(line);
    }
    if json {
        for v in ham_core::resume::report_json(&plan, &outcomes) {
            out.out_line(v);
        }
    } else {
        let lines = ham_core::resume::report_lines(&plan, &outcomes);
        if lines.is_empty() {
            out.out_line("no paused or stalled run to resume");
        }
        for line in lines {
            out.out_line(line);
        }
    }
    i32::from(outcomes.iter().any(|o| o.result.is_err()))
}

/// Issue 1115: what `run_id` delivered, from its delivery events as `ham pr` reads them (invariant 4), for the dry run of `ham resume`;
/// the words of the error when the events could not be read.
async fn read_delivery<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
) -> ham_core::resume::DeliveryRead {
    let mut state = RunState::new(run_id);
    match api.poll(&mut state).await {
        Ok(_) => {
            let v = state.view();
            ham_core::resume::DeliveryRead::Read {
                pr_url: v.pr_url.clone(),
                zip: v.zip.clone(),
            }
        }
        Err(e) => ham_core::resume::DeliveryRead::Unread(e.to_string()),
    }
}
/// The configured `/v1` client from `config.toml` (for `ham-admin`, which shares it).
pub async fn configured_api() -> Result<Api<HttpsPlane>, String> {
    let (cfg, shown) = load_config()?;
    connect_single(&cfg, &shown).await
}

/// `ham runs [--probes] [--no-runway]`: the caller's runs, newest first. The runs a probe wrote
/// (`kind: probe`) are left out, with a count on stderr, unless
/// `--probes` asks for them; then their line ends `  probe`. The runs are read as rows: a run that has a name prints it
/// after its creation time, and `--json` gives that run `name` and `nameSource`. Since a run with tags prints them after the name as
/// ` [a b c]`, and `--json` gives a run `tags` when its row has the member (an empty list too).
/// Issue 1263: unless `--no-runway`, the runway of the deployment ([`ham_core::runway`], from every row read, probe runs included in
/// the read and left out of the count) goes to standard error after the hidden-probes note and before the backend banners, and `--json`
/// carries it as `runway` beside `runs`; standard output keeps one line per run. With two backends or more each deployment whose list was
/// read gets its own line, `runway <alias>: ...` ([`runways_of`]: one deployment under two aliases is one line, `runway work, spare: ...`,
/// counting each run once), and `--json` a list `runways` of the objects with `backend` (the first alias) and, for such a deployment,
/// `aliases`. A backend whose list could not be read gets no runway: its banner, or one line `<alias>: its run list could not be read: ...`;
/// both name a backend missing from the list, so they are printed with `--no-runway` too.
/// Issue 1264: `runway` is `None` for `--no-runway`, else the setting `run.runway_ask_hours`. When a runway's shown hours are below it
/// ([`ham_core::runway::ask`]), the ask line follows that runway's line on standard error, and `--json` carries it as `runwayAsk` beside
/// `runway` (inside each entry of `runways` with two backends or more): the ask is judged for each deployment and names it. 0 asks nothing.
async fn cmd_runs<P: ControlPlane>(
    api: &Api<P>,
    probes: bool,
    runway: Option<u32>,
    json: bool,
    out: &Output,
) -> i32 {
    // Issue 1325: `--json` asks the stage for each run's messages beside its row; the lines read none.
    let api = &api.clone().with_list_messages(json);
    let (mut rows, unread) = match api.every_backend_rows().await {
        Ok(r) => r,
        Err(e) => return fail_out_call(out, &e, &e),
    };
    let runways = runway.map(|below| {
        runways_of(api, &rows, &unread)
            .into_iter()
            .map(|(aliases, r)| {
                let ask = ham_core::runway::ask(&r, below);
                (aliases, r, ask)
            })
            .collect::<Vec<_>>()
    });
    let stages = stage_aliases(&listed_by_backend(api));
    once_per_stage(&mut rows, &stages);
    let all = rows.len();
    if !probes {
        rows.retain(|r| !r.summary.is_probe());
    }
    let hidden = all - rows.len();
    // With two backends or more each run names its backend: the second field of a line and a `backend` member of the JSON. A client with
    // one backend prints what it always printed. Issue 1302: a run of one stage reached under several aliases names them all.
    let multi = api.plane().backend_view().is_some();
    if json {
        // Issue 1325: the state of each message the user sent, from the control plane's own record that the list carried
        // (`messages=1`, asked only by `ham runs --json`).
        let runs: Vec<serde_json::Value> = rows
            .iter()
            .map(|r| {
                let mut v = run_json_with_backend(api, r, multi, &stages);
                let engine = r
                    .summary
                    .engine
                    .as_ref()
                    .map_or(ham_core::engines::default_engine().id, |e| e.as_str());
                if let (Some(m), Some(o)) = (
                    r.messages.as_ref().and_then(|p| {
                        crate::message_states::json(engine, &p.page(&r.summary.run_id), None)
                    }),
                    v.as_object_mut(),
                ) {
                    o.insert("messages".into(), m);
                }
                v
            })
            .collect();
        let mut body = json!({ "runs": runs });
        match (runways.as_deref(), body.as_object_mut()) {
            (Some([(aliases, r, ask)]), Some(obj)) if aliases.is_empty() => {
                obj.insert("runway".into(), r.json());
                if let Some(a) = ask {
                    obj.insert("runwayAsk".into(), a.json());
                }
            }
            (Some(list), Some(obj)) if multi => {
                let each: Vec<serde_json::Value> = list
                    .iter()
                    .map(|(aliases, r, ask)| {
                        let mut v = r.json();
                        if let Some(o) = v.as_object_mut() {
                            if let Some(first) = aliases.first() {
                                o.insert("backend".into(), json!(first));
                            }
                            if aliases.len() > 1 {
                                o.insert("aliases".into(), json!(aliases));
                            }
                            if let Some(a) = ask {
                                o.insert("runwayAsk".into(), a.json());
                            }
                        }
                        v
                    })
                    .collect();
                obj.insert("runways".into(), json!(each));
            }
            _ => {}
        }
        out.out_line(body);
    } else {
        for r in &rows {
            let line = runs_row_line(r);
            out.out_line(if multi {
                line_with_backend(&line, backend_field(api, &r.summary.run_id, &stages))
            } else {
                line
            });
        }
        if hidden > 0 {
            let (runs_word, pronoun) = if hidden == 1 {
                ("run", "it")
            } else {
                ("runs", "them")
            };
            out.err_line(format!(
                "{hidden} probe {runs_word} hidden; ham runs --probes shows {pronoun}"
            ));
        }
        for (aliases, r, ask) in runways.iter().flatten() {
            let named: Vec<&str> = aliases.iter().map(String::as_str).collect();
            let head = (!named.is_empty()).then(|| named.join(", "));
            out.err_line(r.line_for(head.as_deref(), crate::link::local_date_clock));
            if let Some(a) = ask {
                out.err_line(a.line_for_aliases(&named));
            }
        }
    }
    // One line for each backend that did not answer, with the way forward, then one for each backend whose run list could not be
    // read while its health shows none (a refusal of the service, an answer that does not parse): it has no runway and no ask.
    let mut named: Vec<String> = Vec::new();
    if let Some(view) = api.plane().backend_view() {
        for b in &view.backends {
            let one = ham_core::backends::BackendView {
                backends: vec![b.clone()],
            };
            for banner in one.banners() {
                named.push(b.alias.clone());
                out.err_line(banner);
            }
        }
    }
    for (alias, why) in unread.iter().filter(|(a, _)| !named.contains(a)) {
        out.err_line(format!(
            "{}: its run list could not be read: {}",
            sanitize_line(alias),
            sanitize_line(why)
        ));
    }
    0
}

/// Issue 757: `ham runs --ref <key>`: the caller's runs of one ticket, oldest first, from one list read (`ticket_cmd::ticket_rows`: `q` with
/// one backend, the merged list of every backend with several), each matched exactly on its `externalRef`. A line is the line of `ham runs`
/// with `  ticket <kind>:<key>` after it; `--json` gives `{"runs": [...]}` with the member `externalRef` of each run. Probe runs are left out
/// unless `--probes`. No runway is printed: the list is one ticket's history, not the deployment's queue.
async fn cmd_runs_of_ticket<P: ControlPlane>(
    api: &Api<P>,
    ticket: &TicketRef,
    probes: bool,
    json: bool,
    out: &Output,
) -> i32 {
    // A backend that did not answer is named on standard error: by its banner below, as `ham runs` names it, or, for a failure no banner
    // shows (an answer of the service that is no list), by the line of `missed`.
    let (mut rows, missed) = match crate::ticket_cmd::ticket_rows(api, ticket).await {
        Ok(r) => (r.rows, r.missed),
        Err(e) => return fail_out(out, e),
    };
    if !probes {
        rows.retain(|r| !r.summary.is_probe());
    }
    let multi = api.plane().backend_view().is_some();
    let stages = stage_aliases(&listed_by_backend(api));
    if json {
        let runs: Vec<serde_json::Value> = rows
            .iter()
            .map(|r| run_json_with_backend(api, r, multi, &stages))
            .collect();
        out.out_line(json!({ "runs": runs }));
    } else {
        for r in &rows {
            let line = runs_ticket_line(r);
            out.out_line(if multi {
                line_with_backend(&line, backend_field(api, &r.summary.run_id, &stages))
            } else {
                line
            });
        }
    }
    let mut named: Vec<String> = Vec::new();
    if let Some(view) = api.plane().backend_view() {
        for b in &view.backends {
            let one = ham_core::backends::BackendView {
                backends: vec![b.clone()],
            };
            for banner in one.banners() {
                named.push(b.alias.clone());
                out.err_line(banner);
            }
        }
    }
    for (alias, why) in missed.iter().filter(|(a, _)| !named.contains(a)) {
        out.err_line(format!(
            "{}: its run list could not be read: {}",
            sanitize_line(alias),
            sanitize_line(why)
        ));
    }
    0
}

/// Issue 1299: `ham runs --q <text>`: the caller's runs that the list's server filter `q` passes (the prompt's first 2,000 characters, the
/// name, the tags, the ticket, the model, the repository, the status word, the outcome label and the run id hold every word), newest first,
/// read with that filter from every backend at once unless `--backend` names one ([`Api::every_backend_rows_matching`]). A line is the line of `ham runs` (with the backend field when
/// the client has two backends or more); `--json` gives `{"runs": [...]}` with the members of `ham runs --json`, `title` among them. Probe
/// runs are left out unless `--probes`, with the count on standard error. No runway: the list is a search, not the deployment's queue. A
/// backend that did not answer is named on standard error, by its banner or by one line `<alias>: its run list could not be read: ...`.
async fn cmd_runs_matching<P: ControlPlane>(
    api: &Api<P>,
    q: &str,
    probes: bool,
    json: bool,
    out: &Output,
) -> i32 {
    let filter = ham_core::run_index::RunFilter {
        q: Some(q.to_string()),
        ..ham_core::run_index::RunFilter::default()
    };
    let read = match api.every_backend_rows_matching(&filter).await {
        Ok(r) => r,
        Err(e) => return fail_out_call(out, &e, &e),
    };
    let mut rows = read.rows;
    let all = rows.len();
    if !probes {
        rows.retain(|r| !r.summary.is_probe());
    }
    let hidden = all - rows.len();
    let multi = api.plane().backend_view().is_some();
    let stages = stage_aliases(&read.listed);
    if json {
        let runs: Vec<serde_json::Value> = rows
            .iter()
            .map(|r| run_json_with_backend(api, r, multi, &stages))
            .collect();
        out.out_line(json!({ "runs": runs }));
    } else {
        for r in &rows {
            let line = runs_row_line(r);
            out.out_line(if multi {
                line_with_backend(&line, backend_field(api, &r.summary.run_id, &stages))
            } else {
                line
            });
        }
        if hidden > 0 {
            let (runs_word, pronoun) = if hidden == 1 {
                ("run", "it")
            } else {
                ("runs", "them")
            };
            out.err_line(format!(
                "{hidden} probe {runs_word} hidden; ham runs --probes shows {pronoun}"
            ));
        }
    }
    let mut named: Vec<String> = Vec::new();
    if let Some(view) = api.plane().backend_view() {
        for b in &view.backends {
            let one = ham_core::backends::BackendView {
                backends: vec![b.clone()],
            };
            for banner in one.banners() {
                named.push(b.alias.clone());
                out.err_line(banner);
            }
        }
    }
    for (alias, why) in read.failed.iter().filter(|(a, _)| !named.contains(a)) {
        out.err_line(format!(
            "{}: its run list could not be read: {}",
            sanitize_line(alias),
            sanitize_line(why)
        ));
    }
    0
}

/// Issue 757: the line of `ham runs --ref`: the line of `ham runs`, then `  ticket <kind>:<key>` and, for a run whose row names it, `  base
/// <first 12 of the commit>`.
pub fn runs_ticket_line(r: &ham_core::run_index::RunRow) -> String {
    let mut line = runs_row_line(r);
    if let Some(x) = r.summary.external_ref.as_deref() {
        line.push_str("  ticket ");
        line.push_str(&ham_core::ticket::shown(x));
    }
    if let Some(base) = &r.base_sha {
        line.push_str("  base ");
        line.push_str(&sanitize_line(&base[..base.len().min(12)]));
    }
    line
}

/// Issue 1263: the runway of each deployment in `rows` at the time now of the system clock. With one backend, one runway of every row
/// and no alias. With two or more, one runway for each deployment that answered, in config order: a backend's rows are the ones its own read
/// gave in this listing, and backends whose lists show one stage ([`deployments_of`]) are one deployment reached under several aliases, whose
/// runway counts each of its runs once and names every alias. A backend that did not answer, or whose list
/// could not be read (`unread`), gets none: its banner or its line says why; with `--backend` (this Api aimed at one) only that backend is
/// read and judged. Backends of one deployment that hold no run yet cannot be told apart and get a line each.
fn runways_of<P: ControlPlane>(
    api: &Api<P>,
    rows: &[ham_core::run_index::RunRow],
    unread: &[(String, String)],
) -> Vec<(Vec<String>, ham_core::runway::Runway)> {
    let now = i64::try_from(crate::doctor::unix_now()).unwrap_or(i64::MAX);
    let Some(view) = api.plane().backend_view() else {
        return vec![(Vec::new(), ham_core::runway::of(rows, now))];
    };
    let read: Vec<(String, Vec<ham_core::run_index::RunRow>)> = {
        let seen = crate::api::lock_seen(&api.seen);
        view.backends
            .iter()
            .filter(|b| b.health == ham_core::backends::Health::Up)
            .filter(|b| !unread.iter().any(|(a, _)| *a == b.alias))
            .filter(|b| api.target().is_none_or(|t| t == b.alias))
            .map(|b| {
                let own = seen.get(&b.alias).cloned().unwrap_or_else(|| {
                    rows.iter()
                        .filter(|r| {
                            api.plane().backend_of(&r.summary.run_id).as_deref()
                                == Some(b.alias.as_str())
                        })
                        .cloned()
                        .collect()
                });
                (b.alias.clone(), own)
            })
            .collect()
    };
    deployments_of(read)
        .into_iter()
        .map(|(aliases, own)| (aliases, ham_core::runway::of(&own, now)))
        .collect()
}

/// The backends of `read` (alias and its rows, in config order) as deployments: backends whose rows show them to be one stage reached under
/// several aliases ([`ham_core::backends::deployments`], issue 1302: a run id in common and no older run that only one of them lists) are
/// one, with the aliases in config order and each run once (the first backend's row of it). The deployments keep the order of their first
/// alias.
fn deployments_of(
    read: Vec<(String, Vec<ham_core::run_index::RunRow>)>,
) -> Vec<(Vec<String>, Vec<ham_core::run_index::RunRow>)> {
    let lists: Vec<(String, std::collections::BTreeSet<String>)> = read
        .iter()
        .map(|(a, own)| {
            (
                a.clone(),
                own.iter().map(|r| r.summary.run_id.clone()).collect(),
            )
        })
        .collect();
    ham_core::backends::deployments(&lists)
        .into_iter()
        .map(|aliases| {
            let mut seen_ids = std::collections::HashSet::new();
            let rows = read
                .iter()
                .filter(|(a, _)| aliases.contains(a))
                .flat_map(|(_, own)| own.iter().cloned())
                .filter(|r| seen_ids.insert(r.summary.run_id.clone()))
                .collect();
            (aliases, rows)
        })
        .collect()
}

/// Issue 1302: the run ids that each backend's own read of this listing named, in config order (the rows `Api::every_backend_rows` keeps for
/// each backend; with `--backend`, that backend only). Empty with one backend, whose listing has no backend field.
fn listed_by_backend<P: ControlPlane>(
    api: &Api<P>,
) -> Vec<(String, std::collections::BTreeSet<String>)> {
    let Some(view) = api.plane().backend_view() else {
        return Vec::new();
    };
    let seen = crate::api::lock_seen(&api.seen);
    view.backends
        .iter()
        .filter(|b| api.target().is_none_or(|t| t == b.alias))
        .filter_map(|b| {
            seen.get(&b.alias).map(|own| {
                let ids = own.iter().map(|r| r.summary.run_id.clone()).collect();
                (b.alias.clone(), ids)
            })
        })
        .collect()
}

/// Issue 1302: the aliases of each run that one stage holds under several aliases, in config order, from one grouping of the backends'
/// lists for the whole listing ([`ham_core::backends::aliases_by_run`], the review of issue 1302: a lookup per row, not a grouping per
/// row). A run of one backend, and a run id that two different stages hold, have no entry.
type StageAliases = std::collections::HashMap<String, Vec<String>>;

fn stage_aliases(lists: &[(String, std::collections::BTreeSet<String>)]) -> StageAliases {
    if lists.len() < 2 {
        return StageAliases::new();
    }
    let mut by_run = ham_core::backends::aliases_by_run(lists);
    by_run.retain(|_, aliases| aliases.len() > 1);
    by_run
}

/// Issue 1302: keeps one row of each run that one stage holds under several aliases (the first, newest first as merged); every other row
/// stays, also both rows of a run id that two different stages hold.
fn once_per_stage(rows: &mut Vec<ham_core::run_index::RunRow>, stages: &StageAliases) {
    let mut shown = std::collections::HashSet::new();
    rows.retain(|r| {
        !stages.contains_key(&r.summary.run_id) || shown.insert(r.summary.run_id.clone())
    });
}

/// The second field of a `ham runs` line with two backends or more: the run's backend, its aliases joined by `,` for a run of one stage
/// under several aliases (issue 1302, `work,spare`), `None` (printed `?`) while the client cannot place the run.
fn backend_field<P: ControlPlane>(
    api: &Api<P>,
    run_id: &str,
    stages: &StageAliases,
) -> Option<String> {
    match stages.get(run_id) {
        Some(aliases) => Some(aliases.join(",")),
        None => api.plane().backend_of(run_id),
    }
}

/// [`run_json`] with, for two backends or more, `backend` (the run's backend; the first alias for a run of one stage under several aliases)
/// and, for such a run, `aliases` (every alias in config order, issue 1302), as the runway entries of `ham runs --json` name them.
fn run_json_with_backend<P: ControlPlane>(
    api: &Api<P>,
    r: &ham_core::run_index::RunRow,
    multi: bool,
    stages: &StageAliases,
) -> serde_json::Value {
    let mut v = run_json(r);
    if !multi {
        return v;
    }
    let Some(obj) = v.as_object_mut() else {
        return v;
    };
    match stages.get(&r.summary.run_id) {
        Some(aliases) => {
            obj.insert("backend".into(), json!(aliases[0]));
            obj.insert("aliases".into(), json!(aliases));
        }
        None => {
            if let Some(alias) = api.plane().backend_of(&r.summary.run_id) {
                obj.insert("backend".into(), json!(alias));
            }
        }
    }
    v
}

/// A `ham runs` line with the backend of the run as its second field; the run id stays first.
fn line_with_backend(line: &str, alias: Option<String>) -> String {
    let alias = alias.unwrap_or_else(|| "?".to_string());
    match line.split_once("  ") {
        Some((id, rest)) => format!("{id}  {alias}  {rest}"),
        None => format!("{line}  {alias}"),
    }
}

/// The JSON of one run of `ham runs --json`: the summary as the service wrote it,
/// plus `name` and `nameSource` when the row has a name and `tags` when
/// the row has the member. The row's `model` (the model the run was started with),
/// `lastActivity` (for a run that has ended, the time the service recorded its end; for an active run, its newest event) and `outcome`
/// (the harness label of how the run ended) are added when the row carries them (issues 1075, 1077 and 1080), each cleaned like every API
/// string. The row's `title`, the first line of the prompt, is added when the row carries it (issue 1299), cleaned the same way: a script
/// that writes a key on that line finds its run by it (`ham runs --q`). The `phase` is written as the line writes it:
/// `delivered` for a run that delivered (`complete`, `paused` or `stalled`) whose stored phase
/// is `delivering`, every other pair as stored. `ham runs`, `ham watch --json` and this JSON agree, except that a run the model provider stopped
/// reads `provider stopped it; work so far saved` on the line and keeps `delivered` here, where `statusReason` says why (issue 1151), as does
/// a run whose last session sent no end record (`no end record; ...` on the line, `statusReason` `no_end_record: ...`, issue 1286), and
/// that a run the stage holds reads `held` here and on the `ham runs` line (`listed_phase`, issue 1220), as the view of `ham watch --once
/// --json` does from the run's summary, with `startWhen` and `updateWaitSince` (issue 1466).
/// `providerDetail` is that run's provider's text (issue 1151), as the line shows it. `baseSha` is the commit the run started from (issue
/// 1161), when the row carries it; `requiredBaseSha`, a member of the summary, is the commit `--base <branch>@<commit>` required (issue 1365). `outcomeCode` is the outcome word (`stopped_other`, the `outcome` of `ham watch --json`) and `goalStop`
/// the goal loop's stop (`rule`, and `workFiles` when the tree was counted), each when the row carries it (issue 1235): a queue finds a
/// stop of the goal loop from the list alone, without the words of the label.
/// `sessionGap` says that an active run goes on without a session that answers, from the row's own facts
/// (`ham_core::state::SessionGap::of_summary`): `gap` (`cancelling`, `paused` (issue 1420) or `silent`), `words` (what the line prints after the phase) and
/// `session` (the row's session) when the row names it. Absent for a run whose session answers and for every run that has ended.
/// `needsInput` (issue 1477) is the run's open question as the service sent it, with `title` and `reason` cleaned and `askedAt` added, the
/// time the question was asked, read from its ULID request id ([`question_json`]); a row without a question has no member.
pub fn run_json(r: &ham_core::run_index::RunRow) -> serde_json::Value {
    let mut v = summary_json(&r.summary);
    if let Some(obj) = v.as_object_mut() {
        for (key, value) in [
            ("title", &r.title),
            ("model", &r.model),
            ("lastActivity", &r.last_activity),
            ("outcome", &r.outcome),
        ] {
            if let Some(value) = value {
                obj.insert(key.into(), json!(sanitize_line(value)));
            }
        }
    }
    if let (Some(name), Some(obj)) = (&r.name, v.as_object_mut()) {
        obj.insert("name".into(), json!(name));
        if let Some(source) = &r.name_source {
            obj.insert("nameSource".into(), json!(source));
        }
    }
    if let (Some(tags), Some(obj)) = (&r.tags, v.as_object_mut()) {
        obj.insert("tags".into(), json!(clean_tags(tags)));
    }
    // Issue 1151: the provider's text of a run the model provider stopped, as the line shows it.
    if let (Some(d), Some(obj)) = (r.provider_detail.as_deref(), v.as_object_mut()) {
        obj.insert(
            "providerDetail".into(),
            json!(ham_core::render::provider_detail_shown(d)),
        );
    }
    // Issue 1099: the tags of the list that the run carries from its parent, when the row names any.
    if let (Some(carried), Some(obj)) = (&r.tags_from_parent, v.as_object_mut()) {
        obj.insert("tagsFromParent".into(), json!(clean_tags(carried)));
    }
    // Issue 1161: the commit the run started from, beside `baseRef`, for every run whose first session recorded it (a commit id; the row
    // carries no other value).
    if let (Some(base), Some(obj)) = (&r.base_sha, v.as_object_mut()) {
        obj.insert("baseSha".into(), json!(base));
    }
    // Issue 1235: the outcome word (the `outcome` of `ham watch --json`) and the goal loop's stop, when the row carries them.
    // The client checks them again as it reads them (a server is not trusted to have): the word is cleaned like every API string, and a
    // stop is shown only when its rule is a plain word.
    if let (Some(code), Some(obj)) = (&r.outcome_code, v.as_object_mut()) {
        obj.insert("outcomeCode".into(), json!(sanitize_line(code)));
    }
    if let (Some(stop), Some(obj)) = (
        r.goal_stop
            .as_ref()
            .filter(|g| harness_protocol::direct::DirectGoalStop::is_valid(g)),
        v.as_object_mut(),
    ) {
        obj.insert("goalStop".into(), json!(stop));
    }
    // Issue 1362: the model a run that switched ended on and its switch count, when the row carries both; the client checks them again
    // (a plain model id, a count of at least 1). `model` stays the model the run was started with.
    if let (Some((model, switches)), Some(obj)) = (
        ham_core::run_index::ended_on_pair(r.ended_on_model_id.as_deref(), r.model_switches),
        v.as_object_mut(),
    ) {
        obj.insert("endedOnModelId".into(), json!(model));
        obj.insert("modelSwitches".into(), json!(switches));
    }
    if let (Some(gap), Some(obj)) = (session_gap_json(&r.summary), v.as_object_mut()) {
        obj.insert("sessionGap".into(), gap);
    }
    // Issue 1477: the open question as the summary serialised it, edited in place so a later member of the brief still passes: `title` and
    // `reason` cleaned like every API string, and `askedAt`, the time of its request id (the question's event id), when that is a ULID.
    if let Some(brief) = v
        .get_mut("needsInput")
        .and_then(serde_json::Value::as_object_mut)
    {
        question_json(brief);
    }
    // Issue 1375: the answer to the last question and where it is, as the service sent it, its words cleaned the same way.
    if let Some(brief) = v
        .get_mut("answeredInput")
        .and_then(serde_json::Value::as_object_mut)
    {
        for value in brief.values_mut() {
            if let Some(text) = value.as_str() {
                *value = json!(sanitize_line(text));
            }
        }
    }
    // Row R43: the series a run belongs to, beside the summary's `schedule` and `scheduledFrom`: the first run's id, which is the run's own
    // for the first run of a series. A queue finds every run of one series by it.
    if let (Some(series), Some(obj)) = (ham_core::series::series_id(&r.summary), v.as_object_mut())
    {
        obj.insert("seriesId".into(), json!(sanitize_line(series)));
    }
    // Issue 1385: a delivered row names the command that reads its engine's final message, built from the row alone (no request). The run
    // id comes from the server, so only a plain one (ASCII letters and digits) goes into the command.
    if let Some(obj) = v.as_object_mut()
        && let Some(from) = final_message_from(&r.summary.run_id, obj.get("phase"))
    {
        obj.insert("finalMessageFrom".into(), json!(from));
    }
    v
}

/// The summary of a row with the `phase` of its line and, for a blocked run, why it is blocked ([`ham_core::held::blocked_reason`]).
fn summary_json(s: &RunSummary) -> serde_json::Value {
    let mut v = serde_json::to_value(s).unwrap_or_default();
    let stored = |s: &RunSummary| ham_core::render::phase_listed(Some(s.status), Some(s.phase));
    v["phase"] = json!(listed_phase(s, stored));
    if let Some(reason) = ham_core::held::blocked_reason(s) {
        v["statusReason"] = json!(reason);
    }
    v
}

/// Issue 1477: the `needsInput` member of a row of `ham runs --json`, as [`run_json`] writes it: `requestId` and `expiresAt` stay as the
/// service sent them, `title` and `reason` pass `sanitize_line`, and `askedAt` (`YYYY-MM-DDTHH:MM:SSZ`) is the time in the request id when
/// it is a ULID (agentd gives a question its event id as its request id) whose time has that form; another id, or a time past the year 9999,
/// gets no `askedAt`.
fn question_json(brief: &mut serde_json::Map<String, serde_json::Value>) {
    for key in ["title", "reason"] {
        if let Some(text) = brief.get(key).and_then(serde_json::Value::as_str) {
            let clean = sanitize_line(text);
            brief.insert(key.into(), json!(clean));
        }
    }
    let asked = brief
        .get("requestId")
        .and_then(serde_json::Value::as_str)
        .filter(|id| harness_protocol::common::is_ulid(id))
        .and_then(ham_core::stored::ulid_secs)
        .map(harness_protocol::common::rfc3339_of_unix)
        // A ULID can hold a time after the year 9999, which has no `YYYY-MM-DDTHH:MM:SSZ` form: no `askedAt` then.
        .filter(|at| harness_protocol::common::is_utc_timestamp(at));
    if let Some(at) = asked {
        brief.insert("askedAt".into(), json!(at));
    }
}

/// Issue 1385: `ham watch <runId> --once --json` for a row whose listed `phase` (the member [`run_json`] wrote) is `delivered` and whose
/// run id is ASCII letters and digits; `None` for every other row.
fn final_message_from(run_id: &str, phase: Option<&serde_json::Value>) -> Option<String> {
    let delivered = phase.and_then(serde_json::Value::as_str) == Some("delivered");
    let plain = !run_id.is_empty() && run_id.chars().all(|c| c.is_ascii_alphanumeric());
    (delivered && plain).then(|| format!("ham watch {run_id} --once --json"))
}

/// Issue 864: the `sessionGap` member of a row of `ham runs --json`, or `None` for a run whose session answers and for a run that has
/// ended. The words are the line's (`ham_core::cancel_note::row_trailer`), so the two say the same.
fn session_gap_json(r: &RunSummary) -> Option<serde_json::Value> {
    let gap = ham_core::state::SessionGap::of_summary(r)?;
    let words = ham_core::cancel_note::row_trailer(r).unwrap_or_else(|| gap.words());
    let mut v = json!({ "gap": gap.code(), "words": words });
    if let (Some(n), Some(obj)) = (r.session, v.as_object_mut()) {
        obj.insert("session".into(), json!(n));
    }
    Some(v)
}

/// The tags of a row as the client may print them: each through `sanitize_line` (an escape sequence is removed), then the grammar of a typed tag
/// (a text with a space, or one the policy refuses, is left out, so a server cannot make a tag look like a trailer), equal tags once, at most 19.
pub fn clean_tags(tags: &[String]) -> Vec<String> {
    let cleaned: Vec<String> = tags.iter().map(|t| sanitize_line(t)).collect();
    ham_core::runtag::effective::effective("", &[], &cleaned, &[]).tags
}

/// Issue 1107: `<status>: <sentence>` for a paused, stalled or blocked run whose summary carries `statusReason`, the sentence after its
/// code, cleaned like every API string. `None` for every other run and for a run without the member (a stage before it stored one).
fn stop_words(r: &RunSummary) -> Option<String> {
    use harness_protocol::goal::GoalStatus;
    let word = match r.status {
        GoalStatus::Paused => "paused",
        GoalStatus::Stalled => "stalled",
        GoalStatus::Blocked => "blocked",
        _ => return None,
    };
    let reason = r.status_reason.as_deref()?;
    let sentence = reason.split_once(": ").map_or(reason, |(_, t)| t);
    let sentence = sanitize_line(sentence);
    let sentence = sentence.trim();
    (!sentence.is_empty()).then(|| format!("{word}: {sentence}"))
}

/// The words of a start the stage holds in its queue until its update has ended, for the start line and the TUI.
pub const UPDATE_WAIT_WORDS: &str =
    "the stage is being updated; the run waits in the stage's queue and starts after the update";

/// Issue 1220: the phase word of a run the stage holds and whether the stage holds a run, now the one rule of `ham_core::held` (issue
/// 1466), so `ham runs` and `ham watch` read the same words.
pub use ham_core::held::{HELD_PHASE, is_held};

/// Issue 1220: the phase `ham runs` and its `--json` write for `r`. A run that is `active` and carries `startWhen` or `updateWaitSince` is
/// held by the stage (only the stage's launch takes the members off, as `ham_core::held::held_words` reads them), so its stored phase,
/// `planning`, would read like a run that has started planning: it reads [`HELD_PHASE`]. Every other run, a run that ended without starting
/// included (it keeps the members and its `did not start` trailer), reads `stored(r)`. The status is never changed. `render::phase_listed`
/// stays as it is; `ham watch` writes `held` from the view's own hold (`RunView::with_held`, issue 1466), from the same rule.
fn listed_phase(r: &RunSummary, stored: impl FnOnce(&RunSummary) -> String) -> String {
    if is_held(r) {
        HELD_PHASE.to_string()
    } else {
        stored(r)
    }
}

/// One `ham runs` line of a row of the list route: [`runs_line_carried`] of its summary, name, tags and the tags it carries from its
/// parent (issue 1099), then (issue 1151) the provider's text of a run the model provider stopped, `  provider detail: <text>`, as
/// [`ham_core::render::provider_detail_shown`] cuts it.
pub fn runs_row_line(r: &ham_core::run_index::RunRow) -> String {
    let mut line = runs_line_carried(
        &r.summary,
        r.name.as_deref(),
        r.tags.as_deref().unwrap_or_default(),
        r.tags_from_parent.as_deref().unwrap_or_default(),
    );
    if let Some(d) = r
        .provider_detail
        .as_deref()
        .map(ham_core::render::provider_detail_shown)
        .filter(|d| !d.is_empty())
    {
        line.push_str("  provider detail: ");
        line.push_str(&d);
    }
    line
}

/// One `ham runs` line: run id, status (phase), target and creation time, then why a cleared run
/// ended early (`ended early: <STATUS> <error>: <cause>`, the reaper's `aborted`), then `  probe` for
/// a run a probe wrote.
pub fn runs_line(r: &RunSummary) -> String {
    runs_line_named(r, None)
}

/// [`runs_line`] with the run's name: two spaces and the name follow the creation time, before the trailers, so every byte up to
/// and including the creation time is what it was and the id stays the first field. The name is display text, cleaned like every API string.
pub fn runs_line_named(r: &RunSummary, name: Option<&str>) -> String {
    runs_line_tagged(r, name, &[])
}

/// [`runs_line_named`] with the run's tags: two spaces and `[a b c]` follow the name (the creation time when the run has no name),
/// before the trailers, so every byte up to the name is what it was and the trailers still end the line. No tags, no bracket. The tags pass
/// [`clean_tags`] whoever the caller is.
pub fn runs_line_tagged(r: &RunSummary, name: Option<&str>, tags: &[String]) -> String {
    runs_line_carried(r, name, tags, &[])
}

/// [`runs_line_tagged`] for a follow-up that carries tags from its parent (issue 1099): the run's own tags in the bracket, then
/// `  from parent [d e]` with the tags of `tags` whose key is in `carried`. No carried tag, the line of [`runs_line_tagged`].
pub fn runs_line_carried(
    r: &RunSummary,
    name: Option<&str>,
    tags: &[String],
    carried: &[String],
) -> String {
    let v = serde_json::to_value(r).unwrap_or_default();
    let target = match &r.target {
        RunTarget::Repo { repo } => repo.to_string(),
        RunTarget::NewRepo { repo } => format!("new {repo}"),
        RunTarget::S3Only => "s3-only".to_string(),
    };
    // What the service says about the session of an active run, after the phase: a recorded cancel, else a session it
    // finds silent. The words come from the service's members alone; the client's clock is not asked.
    let session = ham_core::cancel_note::row_trailer(r)
        .or_else(|| ham_core::held::held_words(r))
        .map(|words| format!(" \u{b7} {words}"))
        .unwrap_or_default();
    // Row R43: the waiting run of a series says that it repeats, after what it waits for.
    let session = match ham_core::series::repeats_words(r) {
        Some(words) => format!("{session} \u{b7} {words}"),
        None => session,
    };
    let mut line = format!(
        "{}  {} ({}){}  {}  {}",
        sanitize_line(&r.run_id),
        v["status"].as_str().unwrap_or("-"),
        listed_phase(r, |r| ham_core::render::phase_listed_for(
            Some(r.status),
            Some(r.phase),
            r.status_reason.as_deref()
        )),
        session,
        sanitize_line(&target),
        sanitize_line(&r.created_at),
    );
    if let Some(name) = name.map(sanitize_line).filter(|n| !n.trim().is_empty()) {
        line.push_str("  ");
        line.push_str(name.trim());
    }
    let tags = clean_tags(tags);
    let carried: std::collections::HashSet<String> = clean_tags(carried)
        .iter()
        .map(|t| ham_core::runtag::grammar::key_of(t))
        .collect();
    let (from_parent, own): (Vec<String>, Vec<String>) = tags
        .into_iter()
        .partition(|t| carried.contains(&ham_core::runtag::grammar::key_of(t)));
    if !own.is_empty() {
        line.push_str("  [");
        line.push_str(&own.join(" "));
        line.push(']');
    }
    if !from_parent.is_empty() {
        line.push_str("  from parent [");
        line.push_str(&from_parent.join(" "));
        line.push(']');
    }
    if let Some(a) = &r.aborted {
        line.push_str("  ended early: ");
        line.push_str(&ham_core::state::AbortedView::of(a).line());
    }
    // Issue 1107: why a paused, stalled or blocked run stopped, in the service's own words (`statusReason` is `code: sentence`; the line
    // says the status and the sentence, as the note of the Runs screen does).
    if let Some(words) = stop_words(r) {
        line.push_str("  ");
        line.push_str(&words);
    }
    // Issue 1413: a run whose repository delivery failed says so, in the words of `ham watch`.
    if let Some(p) = &r.delivery_problem {
        line.push_str("  ");
        line.push_str(&ham_core::delivery_problem::line(p));
    }
    if let Some(n) = &r.needs_input {
        line.push_str("  needs input: ");
        line.push_str(&sanitize_line(&n.title));
    }
    if let Some(a) = &r.answered_input {
        line.push_str("  last question: ");
        line.push_str(&ham_core::input::brief_phrase(a));
    }
    if r.is_probe() {
        line.push_str("  probe");
    }
    line
}
