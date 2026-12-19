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
//! 4. Issue 1400: [`scan::scan_files_with`] scans the placed files of `attachments` and `uploads` with the delivery's scanner and rules. A
//!    finding ends the run with [`scan::refusal`] (each file, line and rule, never the text) unless the request holds `allowAttachedSecrets`;
//!    then one `turn.progress` event of kind `attachment-secrets` records the findings. A scan that cannot run records why the same way; the
//!    run goes on. A file the scanner does not read (binary, larger than the big-file threshold, or a name its rules skip) is not counted: the
//!    log line and the same event name it (`notRead`), also for a clean or refused set, and it never refuses the run. No timer cuts the
//!    placement (step 3 and the read repositories), as before the scan came; the module's own timer covers the scan alone, from the end
//!    of the placement, and the scan's own limit fires first.
//! 5. The engine gets `HAMH_ATTACHMENTS_DIR`, and one `turn.progress` event of kind `attachments` names the files (count, bytes, names; never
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
pub mod scan;
pub mod uploads;

use crate::BoxFuture;
use crate::direct::compat;
use crate::direct::context::ContextDir;
use crate::direct::hooks::{DirectHook, HookEnv, Hooks, StartupCtx, SummaryCtx};
use crate::time::{format_rfc3339, now_unix};
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::direct::{DIRECT_TURN, check_attachments, check_read_repos, check_uploads};
use harness_protocol::envelope::EventType;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// The environment variable that names the directory for the engine.
pub const ENV_DIR: &str = "HAMH_ATTACHMENTS_DIR";

/// The module, always registered: it acts only when the request carries attachments. `Hooks::standard` calls it once per run.
pub fn hook(_env: &HookEnv) -> Option<Arc<dyn DirectHook>> {
    Some(Arc::new(AttachmentsHook::new()))
}

/// The module. It keeps the files it placed.
pub struct AttachmentsHook {
    placed: std::sync::Mutex<Vec<harness_protocol::direct::PlacedAttachment>>,
    /// Issue 1400: how long the scan of the attached files may take ([`scan::SCAN_LIMIT`]).
    scan_limit: Duration,
    /// Issue 1400: git's big-file threshold for the scan ([`scan::BIG_FILE_THRESHOLD`]); a file above it is named as not read.
    big_file_threshold: u64,
    /// Issue 1400: the module's own limit of the scan part, from the end of the placement: the scan's limit and [`STARTUP_MARGIN`].
    scan_part_limit: Duration,
    /// Issue 1400: the step that places the files ([`Placement::place`]; a test gives a slow one, [`Self::with_place_step`]).
    place: PlaceStep,
}

impl std::fmt::Debug for AttachmentsHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttachmentsHook")
            .field("scan_limit", &self.scan_limit)
            .field("big_file_threshold", &self.big_file_threshold)
            .field("scan_part_limit", &self.scan_part_limit)
            .field("placed", &self.placed)
            .finish_non_exhaustive()
    }
}

/// Issue 1400: the step that places the files of a run: [`Placement::place`] unless a test gives another one
/// ([`AttachmentsHook::with_place_step`]), for example one that takes longer than the 60 s that once bounded it.
pub type PlaceStep = Arc<
    dyn Fn(Placement) -> BoxFuture<'static, Result<(Vec<repos::ReadCopy>, place::Placed), String>>
        + Send
        + Sync,
>;

/// Issue 1400: what the module's limit of the scan part holds beyond the scan's own limit, so the scan's limit fires first and a long
/// scan ends as its notice.
pub const STARTUP_MARGIN: Duration = Duration::from_secs(15);

impl Default for AttachmentsHook {
    fn default() -> Self {
        Self::new()
    }
}

impl AttachmentsHook {
    pub fn new() -> Self {
        Self::with_scan_limit(scan::SCAN_LIMIT)
    }

    /// The module with another limit for the scan of the attached files (issue 1400): a test of a scanner that does not end. The module's
    /// limit of the scan part follows it (the scan's limit and [`STARTUP_MARGIN`]).
    pub fn with_scan_limit(scan_limit: Duration) -> Self {
        Self {
            placed: std::sync::Mutex::default(),
            scan_limit,
            big_file_threshold: scan::BIG_FILE_THRESHOLD,
            scan_part_limit: scan_limit.saturating_add(STARTUP_MARGIN),
            place: Arc::new(|job: Placement| -> BoxFuture<'static, _> {
                Box::pin(place_off_the_runtime(move || job.place()))
            }),
        }
    }

    /// The module with another step that places the files (issue 1400): a test of a placement that takes long, which then places the
    /// files with [`Placement::place`].
    pub fn with_place_step(mut self, place: PlaceStep) -> Self {
        self.place = place;
        self
    }

    /// The module with another limit of the scan part (issue 1400): a test of a scan part that the module's own timer ends, below the
    /// scan's own limit.
    pub fn with_scan_part_limit(mut self, limit: Duration) -> Self {
        self.scan_part_limit = limit;
        self
    }

    /// Issue 1400: the module's own limit of the scan part, which starts at the end of the placement: the scan's limit and
    /// [`STARTUP_MARGIN`] unless a test set another ([`Self::with_scan_part_limit`]).
    pub fn scan_part_limit(&self) -> Duration {
        self.scan_part_limit
    }

    /// The module with a lower big-file threshold for the scan (issue 1400): a test of a file above it without a file of 512 MiB. A value
    /// above [`scan::BIG_FILE_THRESHOLD`] keeps the pinned threshold.
    pub fn with_big_file_threshold(mut self, bytes: u64) -> Self {
        self.big_file_threshold = bytes.min(scan::BIG_FILE_THRESHOLD);
        self
    }

    /// The module's startup through the hooks' own call ([`Hooks::startup`], with its time limit), without a whole run (issue 1400): a
    /// test of a placement that takes long drives it in a runtime whose clock the test moves. `engine_env` is the engine's environment, as
    /// the module leaves it; the events go to `env.rec`.
    pub async fn start_with(
        self,
        env: &HookEnv,
        request: &StartDirectRunRequest,
        engine_env: &mut BTreeMap<String, String>,
    ) -> Result<(), String> {
        let hooks = Hooks::new(vec![Arc::new(self) as Arc<dyn DirectHook>]);
        let dir = env.agent_data.clone();
        let mut session_cwd = None;
        let mut ctx = StartupCtx::new(
            env,
            request,
            &dir,
            &dir,
            &dir,
            &dir,
            &dir,
            None,
            None,
            engine_env,
            &mut session_cwd,
            &[],
            &[],
            None,
            None,
        );
        hooks.startup(&mut ctx).await
    }
}

/// Issue 1400: what one placement needs: the request's files and repositories to read and where they go.
#[derive(Debug)]
pub struct Placement {
    context: ContextDir,
    agent_data: std::path::PathBuf,
    run_id: String,
    items: Vec<harness_protocol::direct::Attachment>,
    reads: Vec<harness_protocol::direct::ReadRepo>,
    files: Vec<(harness_protocol::direct::Upload, std::path::PathBuf)>,
    now: String,
}

impl Placement {
    /// The placement: [`repos::place`], then [`place::place_all`], in that order and with their own sentences. Synchronous: the writes,
    /// the checkouts and the checks of each upload's size and SHA-256. No timer cuts it, as before the scan came.
    pub fn place(self) -> Result<(Vec<repos::ReadCopy>, place::Placed), String> {
        let copies = repos::place(&self.context, &self.agent_data, &self.reads)?;
        let placed = place::place_all(
            &self.context,
            &self.run_id,
            &self.items,
            &self.files,
            &self.now,
            &copies,
        )?;
        Ok((copies, placed))
    }
}

/// Issue 1400: a place step (the product's is [`Placement::place`]) on the blocking pool, awaited with no timer, so the async thread goes on
/// (the heartbeat, the events) while the checks of large uploads run. A panic there is raised again here, so the hooks' guard reports it
/// as `panicked in on_startup`; a pool that cannot take the job (the runtime shuts down) gives one sentence.
pub async fn place_off_the_runtime<F>(
    step: F,
) -> Result<(Vec<repos::ReadCopy>, place::Placed), String>
where
    F: FnOnce() -> Result<(Vec<repos::ReadCopy>, place::Placed), String> + Send + 'static,
{
    match tokio::task::spawn_blocking(step).await {
        Ok(placed) => placed,
        Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        Err(_) => Err("attachments: placing the files was cancelled".to_string()),
    }
}

impl AttachmentsHook {
    /// Issue 1400: scans the placed files with the delivery's scanner and rules ([`scan::scan_files_with`]). Before the scan,
    /// [`scan::not_read`] sets aside each binary file and each file above the big-file threshold, and the scan names each file whose name its
    /// rules skip: none of them is counted, and the log line and one `attachment-secrets` event name each with its reason (`notRead`); they never refuse the run.
    /// Findings without `allowAttachedSecrets` end the run ([`scan::refusal`]); with it, and when the scan cannot run, one
    /// `attachment-secrets` event and one log line record them and the run goes on. A clean scan writes one log line. No text of a file
    /// reaches an event, a line or the error.
    async fn scan_placed(
        &self,
        ctx: &StartupCtx<'_>,
        placed: &place::Placed,
        limit: Duration,
    ) -> Result<(), String> {
        // `limit` is the scan's own limit; it starts here, after the placement.
        let all: Vec<_> = placed
            .items
            .iter()
            .map(|i| (i.name.clone(), i.path.clone()))
            .collect();
        let (files, mut skipped) = scan::not_read(&all, self.big_file_threshold);
        // The module's own timer of the scan part (from here, after the placement): past it the scan is dropped, its guard removes its
        // folders, and the run goes on with the notice; the scan's own limit, shorter, fires first.
        let part = self.scan_part_limit;
        let (found, by_name) = match tokio::time::timeout(
            part,
            scan::scan_files_with(
                &files,
                ctx.env.cfg.direct.gitleaks_bin.as_deref(),
                &ctx.env.agent_data,
                limit,
                ctx.env.cfg.direct.disk_low_mb,
                self.big_file_threshold,
            ),
        )
        .await
        {
            Ok(scanned) => scanned,
            Err(_) => (
                scan::Scanned::NotRun(format!(
                    "the scan did not end within the module's limit of {}",
                    scan::within(part)
                )),
                Vec::new(),
            ),
        };
        // One list in the order the files were placed: those set aside before the scan and those the rules leave unread by their names.
        skipped.extend(by_name);
        let place_of = |name: &str| placed.items.iter().position(|i| i.name == name);
        skipped.sort_by_key(|n| place_of(&n.file));
        let tail = scan::not_read_tail(&skipped);
        let mut event = json!({"turn": DIRECT_TURN, "kind": scan::EVENT_KIND});
        if !skipped.is_empty() {
            let rows: Vec<_> = skipped
                .iter()
                .take(scan::MAX_LISTED)
                .map(|n| json!({"file": n.file, "why": n.why}))
                .collect();
            event["notRead"] = json!(rows);
            event["notReadCount"] = json!(skipped.len());
        }
        match found {
            scan::Scanned::Clean { files } => {
                ctx.env.log.line(&format!(
                    "direct attachments secret scan clean: {files} file(s){tail}"
                ));
                if !skipped.is_empty() {
                    ctx.env.rec.record(EventType::TurnProgress, event);
                }
            }
            scan::Scanned::Found(found) if !ctx.request.allow_attached_secrets => {
                ctx.env.log.line(&format!(
                    "direct attachments secret scan refused the run: {}{tail}",
                    scan::listed(&found)
                ));
                if !skipped.is_empty() {
                    ctx.env.rec.record(EventType::TurnProgress, event);
                }
                return Err(scan::refusal(&found));
            }
            scan::Scanned::Found(found) => {
                ctx.env.log.line(&format!(
                    "direct attachments secret scan: {} finding(s) allowed by allowAttachedSecrets: {}{tail}",
                    found.len(),
                    scan::listed(&found)
                ));
                let rows: Vec<_> = found
                    .iter()
                    .take(scan::MAX_LISTED)
                    .map(|f| json!({"file": f.file, "line": f.line, "rule": f.rule}))
                    .collect();
                event["count"] = json!(found.len());
                event["findings"] = json!(rows);
                event["allowed"] = json!(true);
                ctx.env.rec.record(EventType::TurnProgress, event);
            }
            scan::Scanned::NotRun(why) => {
                let why: String = why.chars().take(scan::MAX_WHY_CHARS).collect();
                ctx.env.log.line(&format!(
                    "direct attachments secret scan not run: {why}{tail}"
                ));
                event["notRun"] = json!(why);
                ctx.env.rec.record(EventType::TurnProgress, event);
            }
        }
        Ok(())
    }
}

impl DirectHook for AttachmentsHook {
    fn name(&self) -> &'static str {
        "attachments"
    }

    /// Issue 1400: no timer of the hook seam covers this module. Placing the files is cut by no timer,
    /// as before the scan came; the module's own timer covers the scan part alone, from the end of the placement (`scan_part_limit`, the
    /// scan's limit and [`STARTUP_MARGIN`]), and the scan's own limit fires first. The run's own guard (its deadline and `SETUP_GUARD`)
    /// still bounds the setup.
    fn startup_limit(&self, _shared: Duration) -> Duration {
        Duration::MAX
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
            let files: Vec<_> = sent
                .iter()
                .map(|u| (u.clone(), uploads::path(&ctx.env.agent_data, &u.name)))
                .collect();
            let job = Placement {
                context,
                agent_data: ctx.env.agent_data.clone(),
                run_id: ctx.env.run_id.clone(),
                items: items.clone(),
                reads: reads.clone(),
                files,
                now: format_rfc3339(now_unix()),
            };
            let (copies, placed) = (self.place)(job).await?;
            // Issue 1400: the files of `attachments` and `uploads`, placed and verified, are scanned before the engine starts or reads them.
            // The scan's own limit starts now, after the placement.
            if !items.is_empty() || !sent.is_empty() {
                self.scan_placed(ctx, &placed, self.scan_limit).await?;
            }
            // COMPAT-CAH-DATA: both prefixes (rules the user edited before the rename name the earlier one).
            compat::set_both(
                ctx.engine_env,
                "ATTACHMENTS_DIR",
                placed.dir.display().to_string(),
            );
            // Issue 439: what the summary lists: each placed file by name and size, in the order it was placed.
            *self.placed.lock().unwrap_or_else(|p| p.into_inner()) = placed
                .items
                .iter()
                .map(|i| harness_protocol::direct::PlacedAttachment {
                    name: i.name.clone(),
                    bytes: i.bytes,
                })
                .collect();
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

    /// Issue 439: the summary lists the files this module placed, by name and size, never their text. A run that placed none writes no
    /// member.
    fn on_summary<'a>(&'a self, ctx: SummaryCtx<'a>) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            ctx.summary.placed_attachments = self
                .placed
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone();
        })
    }
}
