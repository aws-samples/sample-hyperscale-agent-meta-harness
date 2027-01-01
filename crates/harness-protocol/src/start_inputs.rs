//! The inputs a run was started with that a follow-up of it keeps (protocol 1.90.0, issue 1399).
//!
//! `ham continue <runId>` starts a new run from the code a finished run delivered. Before this version the client could not learn the
//! source run's `--read` repositories, its attachments or its compute choice, so a follow-up that did not repeat them started without
//! them. control-api now writes [`StartInputs`] on every Run item it creates (`RunItem.startInputs`) and the run's summary names it
//! (`RunSummary.startInputs`), so the client can carry them. The object holds names and choices only: never a file's content, size, hash or
//! link. An absent member means a run stored before 1.90.0, or a stage that predates it; an empty object means a run started without any.
//!
//! Two rules of the review of issue 1399 shape the object. It is bounded: a start request may weigh up to
//! [`crate::direct::MAX_REQUEST_BYTES`] and neither `uploads` nor `readRepos` has a count of its own, while one DynamoDB item holds at most
//! 400 KB, so [`StartInputs::of`] keeps at most [`MAX_KEPT`] entries of each list, of at most [`MAX_KEPT_BYTES`] each, and counts what it left
//! out in `omitted`. And it is open: it is a member of a response, so its types are its own ([`StartReadRepo`], [`StartCompute`],
//! [`StartOmitted`]), with no `deny_unknown_fields`, and a later protocol that adds a member to `ReadRepo` or `ComputeOptions` never stops a
//! client from reading a summary. Its words are open too: the repository of a read-repo entry and the mode of the compute entry are kept as
//! the strings the stage stored, so a later stage's repository scheme or compute mode never stops a client either;
//! [`StartReadRepo::read_repo`] and [`StartCompute::compute_mode`] read them, `None` for a word this client does not know.

use crate::api::v1::StartDirectRunRequest;
use crate::direct::{ComputeMode, ReadRepo};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Issue 1399: the most entries of one list a Run item keeps (file names, `readRepos` entries, container signals).
pub const MAX_KEPT: usize = 50;
/// Issue 1399: the most bytes of one kept entry. A file name is cut to it; a `readRepos` entry (its `cc:<name>@<branch>`) or a container
/// signal that is longer is left out and counted, because a cut one would name another repository, branch or signal.
pub const MAX_KEPT_BYTES: usize = 256;

/// Protocol 1.90.0 (issue 1399): what a run's start request named that a follow-up keeps, as the request named it, within [`MAX_KEPT`] and
/// [`MAX_KEPT_BYTES`]. Each member is left out when empty, so the object of a run started without any is `{}`. It refuses no member it does
/// not know.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StartInputs {
    /// Protocol 1.90.0 (issue 1399): the repositories the run read besides its own (`readRepos` of the start request), in the request's
    /// order: of its first [`MAX_KEPT`] entries, each whose words fit in [`MAX_KEPT_BYTES`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_repos: Vec<StartReadRepo>,
    /// Protocol 1.90.0 (issue 1399): the file names of the request's `attachments` and then of its `uploads`, in the request's order: the
    /// first [`MAX_KEPT`], each cut at [`MAX_KEPT_BYTES`]. Names only: the content, the size, the hash and the place of a file are never part
    /// of it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    /// Protocol 1.90.0 (issue 1399): the compute choice of the request (`compute`, its mode and container signals) as the request sent it;
    /// the signals only when there are at most [`MAX_KEPT`] of at most [`MAX_KEPT_BYTES`] each. Absent when the request left the choice to
    /// the stage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compute: Option<StartCompute>,
    /// Protocol 1.96.0: the inference Region the request named (`modelRegion`), which a follow-up keeps with the model. Absent: the model's first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_region: Option<String>,
    /// Protocol 1.90.0 (issue 1399): how many entries of each list were left out. Absent when nothing was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omitted: Option<StartOmitted>,
}

/// Protocol 1.90.0 (issue 1399): one kept entry of `readRepos`, with the members of `ReadRepo`; it refuses no member it does not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StartReadRepo {
    /// `cc:<name>`, as the request named it. A string, not a `RepoTarget`, so a scheme a later stage stores never stops a client from
    /// reading the summary; [`StartReadRepo::read_repo`] reads it.
    pub repo: String,
    /// The branch the request named; absent for the repository's default branch.
    #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

/// Protocol 1.90.0 (issue 1399): the kept compute choice, with the members of `ComputeOptions`; it refuses no member it does not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StartCompute {
    /// The mode the request sent (`auto`, `microvm` or `instances` today). A string, not a `ComputeMode`, so a mode a later stage stores
    /// never stops a client from reading the summary; [`StartCompute::compute_mode`] reads it.
    pub mode: String,
    /// The container signals the request sent, when they were kept; absent when it sent none or they were left out (`omitted`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container_signals: Option<Vec<String>>,
}

/// Protocol 1.90.0 (issue 1399): the counts of what [`StartInputs::of`] left out, each absent when none; it refuses no member it does not
/// know.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct StartOmitted {
    /// The file names after the first [`MAX_KEPT`].
    #[serde(default, skip_serializing_if = "is_zero")]
    pub attachments: u64,
    /// The `readRepos` entries after the first [`MAX_KEPT`], and those that did not fit in [`MAX_KEPT_BYTES`].
    #[serde(default, skip_serializing_if = "is_zero")]
    pub read_repos: u64,
    /// The container signals of a list that was not kept, all of them.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub container_signals: u64,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl From<&ReadRepo> for StartReadRepo {
    fn from(r: &ReadRepo) -> StartReadRepo {
        StartReadRepo {
            repo: r.repo.to_string(),
            branch: r.branch.clone(),
        }
    }
}

/// Issue 1399: the stored mode word against a mode this client knows, so a test or a caller compares the kept mode with `ComputeMode`
/// as it did before the word was a string.
impl PartialEq<ComputeMode> for String {
    fn eq(&self, mode: &ComputeMode) -> bool {
        self == mode.word()
    }
}

impl StartReadRepo {
    /// Issue 1399: the entry as a `--read` this client can send: a CodeCommit repository (`cc:<name>`); `None` for a repository this
    /// client cannot read (another scheme, such as one a later stage stores).
    pub fn read_repo(&self) -> Option<ReadRepo> {
        let read = ReadRepo {
            repo: self.repo.parse().ok()?,
            branch: self.branch.clone(),
        };
        read.codecommit_name().is_some().then_some(read)
    }

    /// The word of the entry as `--read` takes it: `cc:<name>`, then `@<branch>` when it names one.
    pub fn word(&self) -> String {
        match &self.branch {
            Some(b) => format!("{}@{b}", self.repo),
            None => self.repo.to_string(),
        }
    }
}

impl StartCompute {
    /// Issue 1399: the mode as a `--compute` this client can send; `None` for a mode this client does not know (one a later stage stores).
    pub fn compute_mode(&self) -> Option<ComputeMode> {
        ComputeMode::parse(&self.mode)
    }
}

/// `name` cut to at most [`MAX_KEPT_BYTES`], on a character boundary.
fn cut(name: &str) -> String {
    let mut end = name.len().min(MAX_KEPT_BYTES);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name[..end].to_string()
}

impl StartInputs {
    /// Issue 1399: the inputs `request` names, for the Run item control-api creates from it, within [`MAX_KEPT`] and [`MAX_KEPT_BYTES`]: its
    /// `readRepos`, the names of its `attachments` and then of its `uploads` in order, and its `compute`, with the count of what was left out.
    pub fn of(request: &StartDirectRunRequest) -> StartInputs {
        let mut omitted = StartOmitted::default();
        let names: Vec<&str> = request
            .attachments
            .iter()
            .map(|a| a.name.as_str())
            .chain(request.uploads.iter().map(|u| u.name.as_str()))
            .collect();
        omitted.attachments = names.len().saturating_sub(MAX_KEPT) as u64;
        let attachments = names.iter().take(MAX_KEPT).map(|n| cut(n)).collect();
        let first: Vec<StartReadRepo> = request
            .read_repos
            .iter()
            .take(MAX_KEPT)
            .map(StartReadRepo::from)
            .collect();
        let read_repos: Vec<StartReadRepo> = first
            .into_iter()
            .filter(|r| r.word().len() <= MAX_KEPT_BYTES)
            .collect();
        omitted.read_repos = (request.read_repos.len() - read_repos.len()) as u64;
        let compute = request.compute.as_ref().map(|c| {
            let signals = c.container_signals.clone().filter(|list| {
                let kept = list.len() <= MAX_KEPT && list.iter().all(|s| s.len() <= MAX_KEPT_BYTES);
                if !kept {
                    omitted.container_signals = list.len() as u64;
                }
                kept
            });
            StartCompute {
                mode: c.mode.word().to_string(),
                container_signals: signals,
            }
        });
        StartInputs {
            read_repos,
            attachments,
            compute,
            model_region: request.model_region.clone(),
            omitted: (omitted != StartOmitted::default()).then_some(omitted),
        }
    }
}
