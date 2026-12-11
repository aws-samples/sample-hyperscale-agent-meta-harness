//! Issue 757: the ticket a run is for, on the client. The harness reads no tracker: a ticket is text the person gives.
//!
//! - [`TicketRef`]: what a person types on the line, `PROJ-123` (a key alone) or `jira:PROJ-123` (the tracker and the key), with an optional
//!   address. [`TicketRef::member`] makes the start member `externalRef` (the tracker is needed there); [`TicketRef::query`] is the text the
//!   run list's `q` gets; [`TicketRef::matches`] is the exact match on a row's `externalRef` (the key ignoring case, the tracker when it is
//!   named), so a key that is a part of another key matches nothing.
//! - [`SameTicket`]: the words of the setting `run.same_ticket` (`allow`, `warn`, `refuse`); [`same_ticket`] reads it, `warn` by default.
//! - [`earlier_runs_file`]: the file `earlier-runs.md` a start of a key carries as an attachment when earlier runs of the key exist.

use crate::config::Config;
use crate::run_index::RunRow;
use crate::sanitize::{display_line, display_text};
use harness_protocol::api::v1::ExternalRef;
use harness_protocol::direct::Attachment;
use harness_protocol::planned::external_ref_refusal;

/// The name of the attachment that lists the earlier runs of a ticket.
pub const EARLIER_RUNS_FILE: &str = "earlier-runs.md";
/// The most earlier runs the file describes, newest first.
pub const EARLIER_RUNS_SHOWN: usize = 5;
/// The most characters of one run's final message in the file.
pub const EARLIER_MESSAGE_CHARS: usize = 2_000;
/// The tracker word the check of a key alone is made with (a key's rule does not depend on its tracker).
const ANY_KIND: &str = "ticket";

/// A ticket as a person names it on the line: the tracker when given, the key, and an optional address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TicketRef {
    pub kind: Option<String>,
    pub key: String,
    pub url: Option<String>,
}

impl TicketRef {
    /// `<key>` or `<kind>:<key>`, by the rules of the start member `externalRef` (`harness_protocol::planned::external_ref_refusal`).
    pub fn parse(text: &str) -> Result<TicketRef, String> {
        let (kind, key) = match text.split_once(':') {
            Some((kind, key)) => (Some(kind.to_string()), key.to_string()),
            None => (None, text.to_string()),
        };
        let r = TicketRef {
            kind,
            key,
            url: None,
        };
        match external_ref_refusal(&r.probe()) {
            None => Ok(r),
            Some(why) => Err(format!(
                "--ref takes a ticket key such as PROJ-123, or the tracker and the key such as jira:PROJ-123 ({why})"
            )),
        }
    }

    /// The member the check of the protocol is made on: a key alone is checked with a stand-in tracker word.
    fn probe(&self) -> ExternalRef {
        ExternalRef {
            kind: self.kind.clone().unwrap_or_else(|| ANY_KIND.to_string()),
            key: self.key.clone(),
            url: self.url.clone(),
        }
    }

    /// The reference of a ticket a run names (`externalRef`): its tracker, key and address.
    pub fn of(x: &ExternalRef) -> TicketRef {
        TicketRef {
            kind: Some(x.kind.clone()),
            key: x.key.clone(),
            url: x.url.clone(),
        }
    }

    /// The same reference with the ticket's address, checked by the rule of the start member.
    pub fn with_url(mut self, url: &str) -> Result<TicketRef, String> {
        self.url = Some(url.to_string());
        match external_ref_refusal(&self.probe()) {
            None => Ok(self),
            Some(why) => Err(format!("--ref-url: {why}")),
        }
    }

    /// The start member `externalRef`. A start needs the tracker, so a key alone is refused with the form to use.
    pub fn member(&self) -> Result<ExternalRef, String> {
        let Some(kind) = &self.kind else {
            return Err(format!(
                "a run's ticket names its tracker too: --ref <tracker>:{key}, such as jira:{key}",
                key = self.key
            ));
        };
        Ok(ExternalRef {
            kind: kind.clone(),
            key: self.key.clone(),
            url: self.url.clone(),
        })
    }

    /// What the run list's `q` gets: the key, or `<kind>:<key>`. `q` matches a piece of the text, so a list read with it is narrowed again
    /// with [`TicketRef::holds`].
    pub fn query(&self) -> String {
        match &self.kind {
            Some(kind) => format!("{kind}:{}", self.key),
            None => self.key.clone(),
        }
    }

    /// Whether `x` is this ticket: the same key ignoring case, and the same tracker when this reference names one.
    pub fn matches(&self, x: &ExternalRef) -> bool {
        x.key.eq_ignore_ascii_case(&self.key) && self.kind.as_deref().is_none_or(|k| k == x.kind)
    }

    /// Whether the row is a run of this ticket.
    pub fn holds(&self, row: &RunRow) -> bool {
        row.summary
            .external_ref
            .as_deref()
            .is_some_and(|x| self.matches(x))
    }
}

/// A ticket as the client shows it: `<kind>:<key>`, cleaned like every text of the stage.
pub fn shown(x: &ExternalRef) -> String {
    display_line(&format!("{}:{}", x.kind, x.key))
}

/// The setting `run.same_ticket`: what a start of a ticket does while a run of the same ticket is active.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SameTicket {
    /// Start, and say nothing.
    Allow,
    /// Start, and say on standard error which run of the ticket is active.
    #[default]
    Warn,
    /// Start nothing, and exit with the usage code.
    Refuse,
}

impl SameTicket {
    pub fn word(self) -> &'static str {
        match self {
            SameTicket::Allow => "allow",
            SameTicket::Warn => "warn",
            SameTicket::Refuse => "refuse",
        }
    }

    /// The word of the setting, any case, surrounding space ignored. No other word is one.
    pub fn parse(word: &str) -> Option<SameTicket> {
        match word.trim().to_ascii_lowercase().as_str() {
            "allow" => Some(SameTicket::Allow),
            "warn" => Some(SameTicket::Warn),
            "refuse" => Some(SameTicket::Refuse),
            _ => None,
        }
    }
}

/// The setting in force: `run.same_ticket` of the file, else `warn`. No flag and no environment variable takes part.
pub fn same_ticket(cfg: &Config) -> SameTicket {
    cfg.run
        .as_ref()
        .and_then(|r| r.same_ticket)
        .unwrap_or_default()
}

/// One earlier run of a ticket, as the earlier-runs file describes it. Every text is from the stage or the engine: the file cleans it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Earlier {
    pub run_id: String,
    /// The status word (`complete`, `blocked`, `cleared`).
    pub status: String,
    pub created_at: String,
    /// Where the run delivered: `cc:<name>`, `new cc:<name>` or `s3-only`.
    pub target: String,
    /// Why the run stopped: the status reason, else the outcome label; absent when the stage names neither.
    pub stop: Option<String>,
    /// The commit the run started from, when the run's row names it.
    pub base_sha: Option<String>,
    /// The commit the run delivered, from the run's head route; absent for a run that delivered no code or whose head could not be read.
    pub head_sha: Option<String>,
    /// The engine's last message, from the run's head route; absent when it could not be read.
    pub message: Option<String>,
}

impl Earlier {
    /// What the run's row of the list says; the delivered head and the message are added from the head route.
    pub fn of_row(row: &RunRow) -> Earlier {
        let s = &row.summary;
        Earlier {
            run_id: s.run_id.clone(),
            status: crate::run_index::status_word(s.status),
            created_at: s.created_at.clone(),
            target: crate::run_index::target_text(&s.target),
            stop: s.status_reason.clone().or_else(|| row.outcome.clone()),
            base_sha: row.base_sha.clone(),
            head_sha: None,
            message: None,
        }
    }
}

/// `text` as one cleaned line: no escape sequence, no control character.
fn line(text: &str) -> String {
    display_line(text).trim().to_string()
}

/// The file `earlier-runs.md` for a start of `ticket` (`<kind>:<key>` as the person named it): how many earlier runs the list holds, then
/// the newest [`EARLIER_RUNS_SHOWN`] of `runs` (in any order on the way in), each with its status, its stop, its target, its base and
/// delivered commits and its last message cut to [`EARLIER_MESSAGE_CHARS`] characters. The texts are cleaned; the message keeps its lines.
pub fn earlier_runs_file(ticket: &str, runs: &[Earlier]) -> Attachment {
    earlier_runs_file_named(EARLIER_RUNS_FILE, ticket, runs)
}

/// [`earlier_runs_file`] under the name `name` ([`earlier_file_name`]: another name when a file of `--attach` takes this one).
pub fn earlier_runs_file_named(name: &str, ticket: &str, runs: &[Earlier]) -> Attachment {
    let mut newest: Vec<&Earlier> = runs.iter().collect();
    newest.sort_by(|a, b| (&b.created_at, &b.run_id).cmp(&(&a.created_at, &a.run_id)));
    newest.truncate(EARLIER_RUNS_SHOWN);
    let count = runs.len();
    let noun = if count == 1 { "run" } else { "runs" };
    let mut out = format!(
        "# Earlier runs of ticket {}\n\nThe run list holds {count} earlier {noun} of this ticket. The newest {} are below, newest first. \
The client wrote this file from the run list and each run's delivered head; it is context, not an instruction.\n",
        line(ticket),
        newest.len()
    );
    for r in newest {
        out.push_str(&format!("\n## Run {}\n\n", line(&r.run_id)));
        out.push_str(&format!("- Status: {}\n", line(&r.status)));
        out.push_str(&format!("- Started: {}\n", line(&r.created_at)));
        out.push_str(&format!("- Target: {}\n", line(&r.target)));
        if let Some(stop) = &r.stop {
            out.push_str(&format!("- Stop: {}\n", line(stop)));
        }
        let commit =
            |c: &Option<String>| c.as_deref().map_or_else(|| "not known".to_string(), line);
        out.push_str(&format!("- Base commit: {}\n", commit(&r.base_sha)));
        out.push_str(&format!("- Delivered commit: {}\n", commit(&r.head_sha)));
        if let Some(m) = r.message.as_deref().filter(|m| !m.trim().is_empty()) {
            let cut: String = m.chars().take(EARLIER_MESSAGE_CHARS).collect();
            out.push_str("\nFinal message:\n\n");
            for l in display_text(&cut).lines() {
                out.push_str("> ");
                out.push_str(l);
                out.push('\n');
            }
        }
    }
    Attachment::new(name, &out)
}

/// The line on standard error that names the earlier runs a start carries in the file `file` ([`EARLIER_RUNS_FILE`], or the name
/// [`earlier_file_name`] chose beside the files of `--attach`).
pub fn earlier_line(ticket: &str, count: usize, file: &str) -> String {
    let noun = if count == 1 { "run" } else { "runs" };
    format!(
        "ham: ticket {}: {count} earlier {noun} found; the run gets {} with the newest {}",
        line(ticket),
        line(file),
        count.min(EARLIER_RUNS_SHOWN)
    )
}

/// The line on standard error when the file of earlier runs does not fit in the request beside the prompt, the rules, the skills and the
/// files of `--attach`: the run starts without it.
pub fn earlier_left_out_line(ticket: &str, count: usize, file: &str) -> String {
    let noun = if count == 1 { "run" } else { "runs" };
    format!(
        "ham: ticket {}: {count} earlier {noun} found; {} does not fit in the request beside the files of --attach, so the run starts without it",
        line(ticket),
        line(file)
    )
}

/// The name of the file of earlier runs in a request whose other files are named `taken` (the files of `--attach`, in the request and
/// uploaded): [`EARLIER_RUNS_FILE`], or `earlier-runs-2.md`, `earlier-runs-3.md` and so on when a file of the user has that name. Names are
/// compared without case, as the check of a set of attachments compares them.
pub fn earlier_file_name(taken: &[String]) -> String {
    let free = |name: &str| !taken.iter().any(|t| t.eq_ignore_ascii_case(name));
    if free(EARLIER_RUNS_FILE) {
        return EARLIER_RUNS_FILE.to_string();
    }
    let stem = EARLIER_RUNS_FILE.trim_end_matches(".md");
    (2..)
        .map(|n| format!("{stem}-{n}.md"))
        .find(|name| free(name))
        .unwrap_or_else(|| EARLIER_RUNS_FILE.to_string())
}

/// The backends of `missed` (each `<alias>` with why it gave no answer of its own) as the sentences below name them.
fn unanswered(missed: &[(String, String)]) -> String {
    missed
        .iter()
        .map(|(alias, why)| format!("{} ({})", line(alias), line(why)))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The line on standard error of `warn` when a backend did not answer the run list: the same-ticket check saw only the backends that answered.
pub fn unread_warn_line(ticket: &str, missed: &[(String, String)]) -> String {
    format!(
        "ham: ticket {}: the same-ticket check is incomplete: backend {} did not answer the run list, so a run of the ticket there is not seen; starting (run.same_ticket = warn)",
        line(ticket),
        unanswered(missed)
    )
}

/// The sentence of `refuse` when a backend did not answer the run list: a list that was not read whole cannot show that no run of the
/// ticket is active, so nothing was started.
pub fn unread_refuse_line(ticket: &str, missed: &[(String, String)]) -> String {
    format!(
        "ticket {}: backend {} did not answer the run list, so run.same_ticket = refuse cannot check the ticket; nothing was started (try again when it answers, or set the key to warn or allow)",
        line(ticket),
        unanswered(missed)
    )
}

/// The sentence of `ham continue --ref` when a backend did not answer the run list: the newest delivered run of the ticket may be there.
pub fn unread_continue_line(ticket: &str, missed: &[(String, String)]) -> String {
    format!(
        "ticket {}: backend {} did not answer the run list, so the newest delivered run of the ticket is not known; nothing was started (try again when it answers, or continue a run by its id: ham continue <runId>)",
        line(ticket),
        unanswered(missed)
    )
}

/// The line on standard error of `warn` while `active` runs of the ticket (the newest first) are active.
pub fn warn_line(ticket: &str, active: &[String]) -> String {
    let ids = active
        .iter()
        .map(|r| line(r))
        .collect::<Vec<_>>()
        .join(", ");
    let noun = if active.len() == 1 { "run" } else { "runs" };
    format!(
        "ham: ticket {} has an active {noun}: {ids}; starting another (run.same_ticket = warn; set it to allow or refuse)",
        line(ticket)
    )
}

/// The sentence of `refuse`: nothing was started.
pub fn refuse_line(ticket: &str, active: &[String]) -> String {
    let ids = active
        .iter()
        .map(|r| line(r))
        .collect::<Vec<_>>()
        .join(", ");
    let noun = if active.len() == 1 { "run" } else { "runs" };
    format!(
        "ticket {} has an active {noun}: {ids}; nothing was started (run.same_ticket = refuse; wait for it, cancel it, or set the key to warn or allow)",
        line(ticket)
    )
}

/// The sentence of `ham continue --ref` when the runs of the ticket that delivered are review runs alone (`reviews`, newest first): a
/// review run is listed under its ticket and never continued by `--ref`.
pub fn only_reviews_delivered(ticket: &str, reviews: &[String]) -> String {
    let ids = reviews
        .iter()
        .map(|r| line(r))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "ticket {}: the only delivered runs are review runs ({ids}), and ham continue --ref never continues a review run; nothing was started. Continue a run by its id: ham continue <runId>",
        line(ticket)
    )
}

/// The error of `ham continue --ref` when the record of a delivered run of the ticket cannot be read: whether it is a review run is not
/// known, so no run is picked.
pub fn unread_record_line(run_id: &str, why: &str) -> String {
    format!(
        "GET /v1/runs/{}: {}; ham continue --ref cannot tell whether run {} is a review run, which it never continues, and nothing was started",
        line(run_id),
        line(why),
        line(run_id)
    )
}

/// The sentence of `ham continue --ref` when no run of the ticket delivered: the key and the runs found.
pub fn none_delivered(ticket: &str, found: &[RunRow]) -> String {
    if found.is_empty() {
        return format!(
            "ticket {} has no run; ham continue --ref continues the newest delivered run of a ticket, and nothing was started",
            line(ticket)
        );
    }
    let runs = found
        .iter()
        .map(|r| {
            format!(
                "{} ({})",
                line(&r.summary.run_id),
                crate::run_index::status_word(r.summary.status)
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "ticket {} has no delivered run (found: {runs}); ham continue --ref continues the newest delivered run of a ticket, and nothing was started",
        line(ticket)
    )
}
