//! Issue 1319: what a run held back from its delivery, kept in its own records under `.ham/held-back/`.
//!
//! A delivery to a repository refuses a run that changes a file under `.github/workflows/` (unless the run's `workflowFiles` lets it in)
//! or the root `buildspec.yml`. The worker tells the engine of such a run to keep a change it holds back under [`FOLDER`] in the work tree,
//! at the file's own path below it or as one patch file, and never outside the work tree: a patch left in the session's own temporary folder
//! was gone with the session. The end of the session commits what the tree holds, so the folder reaches the saved copy, the delivered branch
//! and the zip like any other file; the bundle validator's rules match `.github/workflows/` at the root only, so a copy below the folder is
//! an ordinary path.
//!
//! The delivery names what the folder holds, so nobody has to know to look: EVIDENCE.md (the packager) and the pull request description
//! (`push-pr`) carry the section [`HEADING`] with the count of the files, the first [`MOST_NAMES`] paths and where they are. The section is an
//! aid to the reader and changes no delivery: a read that fails says nothing, and a head without the folder adds nothing. Issue 864: the
//! bundle validator reports the same files under `findings` (rule `held-back`, from the head tree it judges), and the run card names the
//! first of them and counts the rest.

use crate::error::DeliveryError;
use crate::git::Git;
use harness_protocol::direct::shown_path;
use std::path::Path;

/// The folder of the run's records that holds what the run held back, at the root of the work tree (the protocol's one name of it).
pub const FOLDER: &str = harness_protocol::direct::HELD_BACK_FOLDER;

/// The heading of the section in EVIDENCE.md and in the pull request description.
pub const HEADING: &str = "## What the run held back";

/// The most paths the section names, and the most held-back rows with a path in the bundle validator's answer;
/// the count is exact whatever this is.
pub const MOST_NAMES: usize = 20;

/// The files under [`FOLDER`] that a head holds, in path order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldBack {
    pub paths: Vec<String>,
}

impl HeldBack {
    /// The files below [`FOLDER`] in the tree of `head`; `None` when there is none.
    pub async fn read(
        git: &Git,
        repo: &Path,
        head: &str,
    ) -> Result<Option<HeldBack>, DeliveryError> {
        let mut paths: Vec<String> = git
            .ls_tree(repo, head)
            .await?
            .into_iter()
            .filter(|e| e.kind == "blob" && e.path.starts_with(FOLDER))
            .map(|e| e.path)
            .collect();
        paths.sort();
        Ok((!paths.is_empty()).then_some(HeldBack { paths }))
    }

    /// The lines under [`HEADING`]: one paragraph with the count and where the files are, then the paths one on a line (at most
    /// [`MOST_NAMES`], then how many more). `zip` says that the text is EVIDENCE.md of a zip, whose `src/` and `repo.bundle` hold them.
    pub fn lines(&self, zip: bool) -> Vec<String> {
        let n = self.paths.len();
        let files = if n == 1 {
            "1 file".to_string()
        } else {
            format!("{n} files")
        };
        let where_ = if zip {
            "This zip holds them in `src/` and `repo.bundle`, and the run's saved copy holds them too."
        } else {
            "This branch holds them, and so do the run's zip and its saved copy."
        };
        let mut lines = vec![
            format!(
                "The run kept {files} under `{FOLDER}`: changes it held back from this delivery, in the run's records. {where_} A delivery to a repository refuses a change under `.github/workflows/` unless the setting `run.delivery_workflow_files` (or the stage's `HAMH_DELIVERY_WORKFLOW_FILES`) lets it in, and always refuses a root `buildspec.yml`; move a file to its own path to deliver it."
            ),
            String::new(),
        ];
        lines.extend(
            self.paths
                .iter()
                .take(MOST_NAMES)
                .map(|p| format!("- {}", shown_path(p))),
        );
        if n > MOST_NAMES {
            lines.push(format!("- and {} more", n - MOST_NAMES));
        }
        lines
    }

    /// The section as one text: [`HEADING`], a blank line and [`Self::lines`] of a pull request.
    pub fn section(&self) -> String {
        let mut s = format!("{HEADING}\n\n");
        s.push_str(&self.lines(false).join("\n"));
        s
    }
}
