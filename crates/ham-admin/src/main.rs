//! `ham-admin`: operator commands through `/v1/admin/*`, with
//! the `ham` configuration file and SigV4 client. `ham` itself never writes the allowlist.
//!
//! - `ham-admin repos allow <target>`
//! - `ham-admin repos deny <target>`
//! - `ham-admin repos list`
//! - `ham-admin runs list [--tag <tag>] [--json]` (issue 1361): every run of the stage, of every owner, newest first: one line per run
//!   (run id, status, creation time, owner, start tags) or, with `--json`, `{"runs": [...]}` of the API's rows. `--tag` keeps the runs whose
//!   start tags hold the tag exactly; a tag added later with a tag edit lives in the run index and is not read.
//! - `ham-admin runs show <runId>` (issue 1361): the run's detail as JSON, the body its owner reads, whoever owns the run.
//! - `ham-admin --version` (`-V`) and `ham-admin --help` (`-h`): one line on stdout, exit 0, before
//!   any configuration is read or any call is made.
//!
//! Exit 0 when done; 1 when the API refused or failed (its exact reason on stderr); 2 on a usage
//! error, before any call.

use ham::api::ApiError;
use harness_protocol::api::v1::{RepoAdminAction, RepoAdminRequest, RepoAllowView, RunSummary};
use harness_protocol::target::RepoTarget;

const USAGE: &str = "usage: ham-admin repos allow <target> | deny <target> | list";
/// Issue 1361: the read-only run commands, printed beside [`USAGE`] on a usage error.
const RUNS_USAGE: &str = "usage: ham-admin runs list [--tag <tag>] [--json] | runs show <runId>";

#[derive(Debug, PartialEq, Eq)]
enum Cmd {
    Allow(RepoTarget),
    Deny(RepoTarget),
    List,
    /// `runs list`: the start tag to keep, and whether to print JSON.
    Runs {
        tag: Option<String>,
        json: bool,
    },
    /// `runs show <runId>`.
    Show(String),
}

/// The answer to a lone `--version`/`-V` or `--help`/`-h`; `None` for any other arguments (a flag
/// followed by more arguments is a usage error like any unknown command).
fn info(args: &[String]) -> Option<String> {
    match args {
        [a] if a == "--version" || a == "-V" => {
            Some(format!("ham-admin {}", env!("CARGO_PKG_VERSION")))
        }
        // Issue 1361: the help names the run commands too, as a usage error does.
        [a] if a == "--help" || a == "-h" => Some(format!("{USAGE}\n{RUNS_USAGE}")),
        _ => None,
    }
}

fn target(s: &str) -> Result<RepoTarget, String> {
    s.parse().map_err(|e| format!("{e}"))
}

fn parse(args: &[String]) -> Result<Cmd, String> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a.as_slice() {
        ["repos", "allow", t] => Ok(Cmd::Allow(target(t)?)),
        ["repos", "deny", t] => Ok(Cmd::Deny(target(t)?)),
        ["repos", "list"] => Ok(Cmd::List),
        ["runs", "list", rest @ ..] => runs_flags(rest),
        ["runs", "show", id] => Ok(Cmd::Show((*id).to_string())),
        _ => Err("unknown or incomplete command".into()),
    }
}

/// The options of `runs list`: `--tag <tag>` and `--json`, each at most once, in any order; a tag is not empty.
fn runs_flags(rest: &[&str]) -> Result<Cmd, String> {
    let (mut tag, mut json) = (None, false);
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match *a {
            "--json" if !json => json = true,
            "--tag" if tag.is_none() => match it.next() {
                Some(t) if !t.is_empty() => tag = Some((*t).to_string()),
                _ => return Err("--tag needs a tag".into()),
            },
            "--json" | "--tag" => return Err(format!("{a} is given twice")),
            other => return Err(format!("runs list does not take {other}")),
        }
    }
    Ok(Cmd::Runs { tag, json })
}

/// The status word of a run as the API writes it (`complete`, `active`).
fn status_word(r: &RunSummary) -> String {
    serde_json::to_value(r.status)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default()
}

/// One line of `runs list`: run id, status, creation time and owner, then the start tags when the run has any.
fn run_line(r: &RunSummary) -> String {
    let mut line = format!(
        "{}  {}  {}  {}",
        r.run_id,
        status_word(r),
        r.created_at,
        r.owner_principal_arn
    );
    if !r.start_tags.is_empty() {
        line.push_str("  ");
        line.push_str(&r.start_tags.join(" "));
    }
    line
}

/// Every page of the stage's runs, the ones whose start tags hold `tag` (all with none), newest first.
async fn stage_runs<P: ham::http::ControlPlane>(
    api: &ham::api::Api<P>,
    tag: Option<&str>,
) -> Result<Vec<RunSummary>, ApiError> {
    let mut out = Vec::new();
    let mut next: Option<String> = None;
    loop {
        let page = api.admin_runs_page(next.as_deref()).await?;
        out.extend(
            page.runs
                .into_iter()
                .filter(|r| tag.is_none_or(|t| r.start_tags.iter().any(|s| s == t))),
        );
        match page.next_token {
            Some(t) if next.as_deref() != Some(t.as_str()) => next = Some(t),
            _ => break,
        }
    }
    out.sort_by(|a, b| (&b.created_at, &b.run_id).cmp(&(&a.created_at, &a.run_id)));
    Ok(out)
}

fn line(e: &RepoAllowView) -> String {
    format!("{} added by {} at {}", e.target, e.added_by, e.added_at)
}

/// The API's own reason for a refusal; the error text otherwise.
fn reason(e: &ApiError) -> String {
    match e {
        ApiError::Http { error, .. } => error.message.clone(),
        other => other.to_string(),
    }
}

async fn run(args: &[String]) -> i32 {
    if let Some(answer) = info(args) {
        println!("{answer}");
        return 0;
    }
    let cmd = match parse(args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ham-admin: {e}\n{USAGE}\n{RUNS_USAGE}");
            return 2;
        }
    };
    let api = match ham::cli::configured_api().await {
        Ok(a) => a,
        Err(e) => {
            eprintln!("ham-admin: {e}");
            return 1;
        }
    };
    let (action, target) = match cmd {
        Cmd::List => {
            return match api.list_repos().await {
                Ok(entries) => {
                    for e in &entries {
                        println!("{}", line(e));
                    }
                    0
                }
                Err(e) => {
                    eprintln!("ham-admin: {}", reason(&e));
                    1
                }
            };
        }
        Cmd::Runs { tag, json } => {
            return match stage_runs(&api, tag.as_deref()).await {
                Ok(runs) if json => {
                    println!("{}", serde_json::json!({ "runs": runs }));
                    0
                }
                Ok(runs) => {
                    for r in &runs {
                        println!("{}", run_line(r));
                    }
                    0
                }
                Err(e) => {
                    eprintln!("ham-admin: {}", reason(&e));
                    1
                }
            };
        }
        Cmd::Show(id) => {
            return match api.admin_run(&id).await {
                Ok(detail) => match serde_json::to_string_pretty(&detail) {
                    Ok(text) => {
                        println!("{text}");
                        0
                    }
                    Err(e) => {
                        eprintln!("ham-admin: {e}");
                        1
                    }
                },
                Err(e) => {
                    eprintln!("ham-admin: {}", reason(&e));
                    1
                }
            };
        }
        Cmd::Allow(t) => (RepoAdminAction::Allow, t),
        Cmd::Deny(t) => (RepoAdminAction::Deny, t),
    };
    let req = RepoAdminRequest { action, target };
    match api.admin_repos(&req).await {
        Ok(r) => {
            match (&r.action, &r.entry) {
                (RepoAdminAction::Allow, Some(e)) => println!(
                    "allowed {} (added by {} at {})",
                    r.target, e.added_by, e.added_at
                ),
                _ => println!("denied {}", r.target),
            }
            0
        }
        Err(e) => {
            eprintln!("ham-admin: {}", reason(&e));
            1
        }
    }
}

#[tokio::main]
async fn main() {
    // nosemgrep: args -- the first element, the program path, is skipped and the rest is the ham-admin subcommand and options, parsed as data by the run function and never used to decide who may do what
    let args: Vec<String> = std::env::args().skip(1).collect();
    // COMPAT-CAH: the operator tool reads the config folder and the variables of `ham`, so it makes the same notices of the window of the earlier
    // names, once, before it does anything else. It has no link under an earlier name.
    ham::cli::announce_earlier_names(false, &args);
    std::process::exit(run(&args).await);
}
