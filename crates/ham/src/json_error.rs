//! Issue 1367: under `--json`, an error that ends `ham` with exit 1 or 2 is also one JSON object on standard output, the last line it
//! writes there: `{"error":{"code":"<code>","message":"<text>","httpStatus":<n>}}`. A script reads why the command failed from it, not from
//! the English line on standard error, which stays as it was, as do the exit codes. Without `--json` nothing more is printed.
//!
//! - `code`: the stage's own code when a stage refused the call (`not-found` for a run it does not hold for the caller, `bad-request`, ...),
//!   `usage` for a usage error (exit 2) and `error` for every other failure (no stage URL, a network failure, an answer that could not be
//!   read, a refusal of the client's own), and `stage-predates-route` when the stage is older than the command's route ([`STAGE_PREDATES_ROUTE`]:
//!   such a stage answers 404 `not-found` "no such route", which is no unknown run).
//! - `message`: the text of the standard-error line without its `ham: ` or `usage: ` prefix; for a refusal of the stage, the stage's message
//!   alone, without `HTTP <n>:` and the `(<code>)` after it. Made safe with [`sanitize_line`].
//! - `httpStatus`: the HTTP status the stage answered; absent when no stage answered.
//!
//! The code and the status come from the [`ApiError`] as data, never from its text. Which `--json`: the shell's own helpers of `cli.rs`
//! print through [`shell`], switched by the process's flag ([`set_shell_json`], which `cli::main_with` sets from the arguments by the rule
//! of [`json_flag`] and from the parsed invocation); a command that writes to an [`Output`] prints through [`write`], switched by that
//! output's own flag ([`Output::set_json_errors`], set by `cli::execute`), so the chat box's captured output holds the line the shell prints.

use crate::api::ApiError;
use crate::output::Output;
use ham_core::sanitize::sanitize_line;
use serde_json::{Map, Value, json};
use std::fmt::Display;
use std::sync::atomic::{AtomicBool, Ordering};

/// The code of a usage error (exit 2).
pub const USAGE: &str = "usage";
/// The code of every failure that is neither a usage error nor a refusal of the stage.
pub const ERROR: &str = "error";
/// The code of a stage that predates the route of the command (review of issue 1367): the client's own, for every such refusal.
pub const STAGE_PREDATES_ROUTE: &str = "stage-predates-route";

/// The members of one error object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonError {
    pub code: String,
    pub message: String,
    pub http_status: Option<u16>,
}

impl JsonError {
    fn of(code: &str, text: impl Display) -> Self {
        Self {
            code: code.to_string(),
            message: sanitize_line(&text.to_string()),
            http_status: None,
        }
    }

    /// A usage error: `text` is the standard-error line without `usage: `.
    pub fn usage(text: impl Display) -> Self {
        Self::of(USAGE, text)
    }

    /// A failure that no stage refused: `text` is the standard-error line without `ham: `.
    pub fn error(text: impl Display) -> Self {
        Self::of(ERROR, text)
    }

    /// A failed call: the stage's code, message and status when the stage answered with an error, else [`JsonError::error`] of `text`.
    pub fn refused(e: &ApiError, text: impl Display) -> Self {
        match e {
            ApiError::Http { status, error } => Self {
                code: error.code.clone(),
                message: sanitize_line(&error.message),
                http_status: Some(*status),
            },
            _ => Self::error(text),
        }
    }

    /// Review of issue 1367: a stage that predates the route of the command (`ham` says so in a sentence of its own that names `ham update`):
    /// the client's code [`STAGE_PREDATES_ROUTE`], never the stage's `not-found`, which a script reads as a run the stage does not hold; the
    /// status the stage answered, and `text` as the message.
    pub fn predates_route(e: &ApiError, text: impl Display) -> Self {
        Self {
            code: STAGE_PREDATES_ROUTE.to_string(),
            http_status: e.status(),
            ..Self::error(text)
        }
    }

    /// A refusal of the stage that `ham` says in a sentence of its own: the stage's code and status with `text` as the message. Any other
    /// failure is [`JsonError::error`] of `text`.
    pub fn refused_as(e: &ApiError, text: impl Display) -> Self {
        match e {
            ApiError::Http { status, error } => Self {
                code: error.code.clone(),
                http_status: Some(*status),
                ..Self::error(text)
            },
            _ => Self::error(text),
        }
    }

    /// A failed watch: [`JsonError::refused`] for a call the stage refused, else [`JsonError::error`].
    pub fn of_watch(e: &crate::watch::WatchError) -> Self {
        match e {
            crate::watch::WatchError::Api(a) => Self::refused(a, e),
            crate::watch::WatchError::Pull(p) => Self::of_pull(p, e),
            crate::watch::WatchError::Io(_) => Self::error(e),
        }
    }

    /// A failed download: [`JsonError::refused`] for a call the stage refused, else [`JsonError::error`] of `text`.
    pub fn of_pull(e: &crate::pull::PullError, text: impl Display) -> Self {
        match e {
            crate::pull::PullError::Api(a) => Self::refused(a, text),
            _ => Self::error(text),
        }
    }

    /// A failed clone: as [`JsonError::of_pull`] for its download.
    pub fn of_clone(e: &crate::clone::CloneError, text: impl Display) -> Self {
        match e {
            crate::clone::CloneError::Pull(p) => Self::of_pull(p, text),
            _ => Self::error(text),
        }
    }

    /// A failed push: as [`JsonError::of_clone`] for the clone it makes first.
    pub fn of_push(e: &crate::push::PushError, text: impl Display) -> Self {
        match e {
            crate::push::PushError::Clone(c) => Self::of_clone(c, text),
            _ => Self::error(text),
        }
    }

    /// The line: `{"error":{"code":...,"message":...,"httpStatus":...}}`, with `httpStatus` only when a stage answered.
    pub fn line(&self) -> String {
        let mut error = Map::new();
        error.insert("code".into(), Value::from(self.code.as_str()));
        error.insert("message".into(), Value::from(self.message.as_str()));
        if let Some(status) = self.http_status {
            error.insert("httpStatus".into(), Value::from(status));
        }
        json!({ "error": error }).to_string()
    }
}

/// Whether `args` ask for `--json`: a `--json` word that is not the value of the option before it, the rule of `ham_core::help::request`
/// and `ham_core::command::parse`.
pub fn json_flag<S: AsRef<str>>(args: &[S]) -> bool {
    args.iter()
        .zip(ham_core::command::value_positions(args))
        .any(|(w, value)| w.as_ref() == "--json" && !value)
}

/// Whether the shell's own error helpers print the object: the `--json` of the process's command line.
static SHELL_JSON: AtomicBool = AtomicBool::new(false);

/// Sets the `--json` of the process's command line (`cli::main_with`).
pub fn set_shell_json(on: bool) {
    SHELL_JSON.store(on, Ordering::Relaxed);
}

/// The object on the real standard output, when the command line asked for `--json`.
pub fn shell(e: &JsonError) {
    if SHELL_JSON.load(Ordering::Relaxed) {
        Output::live().out_line(e.line());
    }
}

/// The object on `out`'s standard output, when `out` belongs to a command that asked for `--json`.
pub fn write(out: &Output, e: &JsonError) {
    if out.json_errors() {
        out.out_line(e.line());
    }
}
