//! Module `attachments`: a run may carry files of the user's own that the engine reads as context. `ham ... --attach
//! <file>` sends them in the `attachments` member of the start request (`harness_protocol::direct::Attachment`, one validator for the three
//! ends); this module puts them where the engine reads them and tells the engine where, before any model call.
//!
//! What `on_startup` does (an `Err` ends the run `stopped_setup_failed`, "did not start", before any model call):
//!
//! 1. A request with no attachments, no repositories to read (`readRepos`, issue 1082) and no uploaded files (`uploads`, issue 1146)
//!    stops here: nothing is created, no variable is set, no event and no log line are written, so a run without them is the run it was
//!    (the 13 golden files do not move).
//! 2. The request's attachments pass the shared validator (`check_attachments`); a refusal names the item and the rule, never the text.
//! 3. [`place::place`] writes them read-only into `<agent data>/context/attachments/` (outside the work tree, so nothing in them reaches a
//!    snapshot, the zip or a pull request) with an index in the columns of the lifecycle pack's context index.
//! 4. The engine gets `HAMH_ATTACHMENTS_DIR`, and one `turn.progress` event of kind `attachments` names the files (count, bytes, names; never
//!    the text). The user's prompt is not changed (root invariant 1): the engine learns of the files from the directory, the variable and
//!    the rules.
//!
//! Repositories to read (issue 1082): agentd's setup has read each staged copy with the run's credentials; [`repos::place`] checks them out
//! read-only in `<agent data>/context/read-repos/`, the index lists them in a second table, `HAMH_ATTACHMENTS_DIR` is set as for files, and
//! one `turn.progress` event of kind `read-repos` names each repository, branch and commit (never a file's text).
//!
//! Files that did not fit in the request (issue 1146, `uploads`): agentd's setup has measured the room for them and read each one with the
//! run's credentials into `<agent data>/upload-files/`; [`place::place_all`] checks each one's size and SHA-256 ([`uploads::verify`]) and
//! moves it into `context/attachments/` with the rows of an attachment, and the `attachments` event names it with the other files.
//!
//! The module does not depend on the research module: a stage or a run with research off still gets the user's own files. The exact-copy
//! delivery rule never reads them (`delivery::third_party`): they are the user's, not material the research route stored.

pub mod place;
pub mod repos;
pub mod uploads;

use crate::BoxFuture;
use crate::direct::compat;
use crate::direct::context::ContextDir;
use crate::direct::hooks::{DirectHook, HookEnv, StartupCtx};
use crate::time::{format_rfc3339, now_unix};
use harness_protocol::direct::{DIRECT_TURN, check_attachments, check_read_repos, check_uploads};
use harness_protocol::envelope::EventType;
use serde_json::json;
use std::sync::Arc;

/// The environment variable that names the directory for the engine.
pub const ENV_DIR: &str = "HAMH_ATTACHMENTS_DIR";

/// The module, always registered: it acts only when the request carries attachments. `Hooks::standard` calls it once per run.
pub fn hook(_env: &HookEnv) -> Option<Arc<dyn DirectHook>> {
    Some(Arc::new(AttachmentsHook::new()))
}

/// The module.
#[derive(Debug, Default)]
pub struct AttachmentsHook;

impl AttachmentsHook {
    pub fn new() -> Self {
        Self
    }
}

impl DirectHook for AttachmentsHook {
    fn name(&self) -> &'static str {
        "attachments"
    }

    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            let items = &ctx.request.attachments;
            let reads = &ctx.request.read_repos;
            let sent = &ctx.request.uploads;
            if items.is_empty() && reads.is_empty() && sent.is_empty() {
                return Ok(());
            }
            check_attachments(items).map_err(|e| e.to_string())?;
            check_read_repos(reads).map_err(|e| e.to_string())?;
            check_uploads(sent, items).map_err(|e| e.to_string())?;
            let context = ContextDir::create(&ctx.env.agent_data)?;
            let copies = repos::place(&context, &ctx.env.agent_data, reads)?;
            let files: Vec<_> = sent
                .iter()
                .map(|u| (u.clone(), uploads::path(&ctx.env.agent_data, &u.name)))
                .collect();
            let placed = place::place_all(
                &context,
                &ctx.env.run_id,
                items,
                &files,
                &format_rfc3339(now_unix()),
                &copies,
            )?;
            // COMPAT-CAH-DATA: both prefixes (rules the user edited before the rename name the earlier one).
            compat::set_both(
                ctx.engine_env,
                "ATTACHMENTS_DIR",
                placed.dir.display().to_string(),
            );
            if !items.is_empty() || !sent.is_empty() {
                let bytes: u64 = placed.items.iter().map(|i| i.bytes).sum();
                let names: Vec<&str> = placed.items.iter().map(|i| i.name.as_str()).collect();
                ctx.env.log.line(&format!(
                    "direct attachments placed: {} file(s), {bytes} bytes",
                    placed.items.len()
                ));
                ctx.env.rec.record(
                    EventType::TurnProgress,
                    json!({"turn": DIRECT_TURN, "kind": "attachments", "count": placed.items.len(), "bytes": bytes, "names": names}),
                );
            }
            if !copies.is_empty() {
                let files: u64 = copies.iter().map(|c| c.files).sum();
                ctx.env.log.line(&format!(
                    "direct read repositories placed: {} repositories, {files} files",
                    copies.len()
                ));
                let rows: Vec<_> = copies
                    .iter()
                    .map(|c| json!({"repo": c.repo, "ref": c.git_ref, "commit": c.commit, "files": c.files}))
                    .collect();
                ctx.env.rec.record(
                    EventType::TurnProgress,
                    json!({"turn": DIRECT_TURN, "kind": "read-repos", "count": copies.len(), "repos": rows}),
                );
            }
            Ok(())
        })
    }
}
