//! Module `decisions` (issue 1262, protocol 1.83.0): the decisions a run raises ahead reach the stage.
//!
//! The lifecycle pack asks a run whose work meets a choice only the user can make to write `<records>/decisions/<slug>.md` (the records folder
//! of the run, `.ham` unless its `records` file names another; none when the records are `off`) and to work on with its own pick. This module
//! reads that folder at each turn end and once more when the engine has stopped, and records one `decision.records` event (agent authority)
//! with every record ([`harness_protocol::decisions::bounded`]: path order, each text cut with a marker, at most 16 records in 15 KiB) only when
//! the set differs from the one it posted last. A run that never wrote a record posts nothing. worker-api keeps the newest set in one item per
//! run, which `GET /v1/decisions` lists.
//!
//! The text is the engine's: the run's secret values are removed from it before it leaves (the set the recorder redacts with), and nothing
//! reads it to decide anything. The module votes nothing, stops nothing and changes no label (root invariants 1 and 4). Only regular files
//! directly in the folder whose names end in `.md` are read, without following a link.

use crate::BoxFuture;
use crate::direct::hooks::{DirectHook, HookEnv, Shutdown, StartupCtx, TurnEnd, TurnVote};
use crate::direct::records::{DEFAULT_BASE, Records, choose};
use crate::direct::snapshot::read_regular_nofollow;
use harness_protocol::decisions::{DECISIONS_DIR, DecisionRecordsPayload, bounded};
use harness_protocol::envelope::EventType;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The most files of the folder that are looked at. Source: a folder a person reads, many times
/// [`harness_protocol::decisions::MAX_RECORDS`]; `bounded` counts every file past the records it carries.
pub const MAX_FILES_LOOKED_AT: usize = 256;

/// The records of `<repo>/<base>/decisions/`, `(path relative to the repository, bytes)`; empty when the folder is missing, a link or no
/// folder. Only regular files whose names end in `.md` are read, without following a link.
pub fn read_folder(repo: &Path, base: &str) -> Vec<(String, Vec<u8>)> {
    let rel = format!("{base}/{DECISIONS_DIR}");
    let dir = repo.join(&rel);
    match std::fs::symlink_metadata(&dir) {
        Ok(m) if m.file_type().is_dir() => {}
        _ => return Vec::new(),
    }
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten().take(MAX_FILES_LOOKED_AT) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".md") || name.starts_with('.') {
            continue;
        }
        if let Some(bytes) = read_regular_nofollow(&entry.path()) {
            out.push((format!("{rel}/{name}"), bytes));
        }
    }
    out
}

/// The records folder of the run in `repo` (`.ham`, the folder its `records` file names, or `None` when that file says `off`), read now: the
/// engine may write the `records` file during the run.
fn records_base(repo: &Path) -> Option<String> {
    let folder = choose(repo).unwrap_or(DEFAULT_BASE);
    Records::read_in(repo, folder).base().map(str::to_string)
}

/// The module.
pub struct DecisionsHook {
    env: HookEnv,
    repo: Mutex<Option<PathBuf>>,
    last: Mutex<Option<DecisionRecordsPayload>>,
}

impl std::fmt::Debug for DecisionsHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecisionsHook").finish_non_exhaustive()
    }
}

impl DecisionsHook {
    pub fn new(env: &HookEnv) -> Self {
        Self {
            env: env.clone(),
            repo: Mutex::new(None),
            last: Mutex::new(None),
        }
    }

    /// The module of a run in `repo`, without a startup: for tests that drive the turn end and the shutdown alone.
    pub fn at(env: &HookEnv, repo: &Path) -> Self {
        let hook = Self::new(env);
        *hook.repo.lock().unwrap_or_else(|p| p.into_inner()) = Some(repo.to_path_buf());
        hook
    }

    /// Reads the folder and records one `decision.records` event when the set differs from the one posted last; a run that has posted none
    /// and has no record records nothing. The run's secret values are removed from every text first.
    pub fn post_if_changed(&self) {
        let Some(repo) = self.repo.lock().unwrap_or_else(|p| p.into_inner()).clone() else {
            return;
        };
        let files = records_base(&repo).map_or_else(Vec::new, |b| read_folder(&repo, &b));
        let mut set = bounded(files);
        for f in &mut set.records {
            f.text = self.env.secrets.redact(&f.text);
        }
        let mut last = self.last.lock().unwrap_or_else(|p| p.into_inner());
        let unchanged = match last.as_ref() {
            Some(prev) => *prev == set,
            None => set.records.is_empty() && set.omitted == 0,
        };
        if unchanged {
            return;
        }
        let value = serde_json::to_value(&set).unwrap_or_default();
        self.env.rec.record(EventType::DecisionRecords, value);
        *last = Some(set);
    }
}

impl DirectHook for DecisionsHook {
    fn name(&self) -> &'static str {
        "decisions"
    }

    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        *self.repo.lock().unwrap_or_else(|p| p.into_inner()) = Some(ctx.repo.to_path_buf());
        Box::pin(std::future::ready(Ok(())))
    }

    fn on_turn_end<'a>(&'a self, _end: &'a TurnEnd<'a>) -> BoxFuture<'a, TurnVote> {
        self.post_if_changed();
        Box::pin(std::future::ready(TurnVote::Done))
    }

    fn on_shutdown<'a>(&'a self, _end: &'a Shutdown<'a>) -> BoxFuture<'a, ()> {
        self.post_if_changed();
        Box::pin(std::future::ready(()))
    }

    /// Issue 1338: the records reach the stage before the question that asks the person to choose, also when no turn end asked this
    /// module after the record was written (a module before it stopped the poll).
    fn before_decision_question(&self) {
        self.post_if_changed();
    }
}

/// The module, always registered: it acts only when the run writes a record. `Hooks::standard` calls it once per run.
pub fn hook(env: &HookEnv) -> Option<Arc<dyn DirectHook>> {
    Some(Arc::new(DecisionsHook::new(env)))
}
