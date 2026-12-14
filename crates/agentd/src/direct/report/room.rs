//! Room on the disk for the clean-checkout report (issue 1346).
//!
//! The report's checkout, its commands' `HOME` and npm cache, their short `TMPDIR` (under agentd's data folder, or `/tmp` for a data folder too
//! deep for a socket), the engine's home and the engine's temp folder are all on the session's root volume (`crate::direct::disk`), a few GiB
//! free at the start. A report whose commands install JavaScript packages filled it: the engine's own installs had left their npm cache in its
//! home and the report's installs filled a second one. This module holds what the report does about it:
//!
//! * [`free_engine_cache`]: before the report's first command (and its service steps) the npm cache of the engine's session goes: `<engine home>/.npm`, and the folder
//!   the engine's `npm_config_cache` names when it lies below the engine's home. The engine has ended and its work is committed, bundled,
//!   uploaded and copied (invariant 9) before the report step, and nothing after the report reads the engine's home. Nothing else of the home
//!   goes (its git identity, its settings, the Maven settings the steps copy), and nothing of the engine's temp folder, which the session's
//!   container runtime may still use. The removal never follows a link ([`crate::direct::prune::remove_below`]).
//! * [`NPM_CACHE_DIR`]: the commands' own npm cache in the report's work folder. `run::step_env` names it in `npm_config_cache` after the
//!   engine's variables, and `run` empties it after every command ([`crate::direct::prune::empty_folder`]), so the report keeps only what the
//!   installs put in the checkout. pnpm's store and pip's cache are left as they are.
//! * [`Room`] and [`disk_line`]: a command that ran out of disk gets the line `DISK: ...` among agentd's head lines after its `NOT RUN:` line: the free space and the size
//!   of the volume that holds the report's work folder (`statvfs`) and the space each folder of the run on that volume holds, each measured by a
//!   walk bounded by an entry count and a time ([`crate::direct::disk::used_bytes`]); a walk cut short reads `at least`.

use crate::direct::disk::{WalkBudget, used_bytes};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

/// The folder of the commands' npm cache in the report's work folder.
pub const NPM_CACHE_DIR: &str = "npm-cache";

/// The name npm's cache has in a home when nothing names another.
pub const HOME_NPM_CACHE: &str = ".npm";

/// The start of the line of a command that ran out of disk.
pub const DISK_PREFIX: &str = "DISK: ";

/// The bound of the walk of one folder: fewer entries and less time than the walk of the session-disk check, because up to six folders are
/// walked one after the other while the report waits.
pub const ROOM_WALK: WalkBudget = WalkBudget {
    entries: 200_000,
    time: Duration::from_secs(2),
};

/// The engine's temp folder: the driver makes it beside the engine's home in the run's agent data folder (`<agent data>/home` and
/// `<agent data>/tmp`, step 3 of `crate::direct`).
pub fn engine_tmp_of(home: &Path) -> Option<PathBuf> {
    home.parent().map(|agent| agent.join("tmp"))
}

/// The folders below the engine's home that hold the npm cache of the engine's session, each relative to the home: `.npm`, and the folder
/// `npm_config_cache` names when it is an absolute path strictly below the home whose part below the home is plain names.
pub fn engine_caches(home: &Path, named: Option<&str>) -> Vec<PathBuf> {
    let mut out = vec![PathBuf::from(HOME_NPM_CACHE)];
    if let Some(rel) = named
        .map(Path::new)
        .filter(|p| p.is_absolute())
        .and_then(|p| p.strip_prefix(home).ok())
        .filter(|rel| {
            rel.components().next().is_some()
                && rel.components().all(|c| matches!(c, Component::Normal(_)))
        })
        && !out.iter().any(|have| have == rel)
    {
        out.push(rel.to_path_buf());
    }
    out
}

/// Removes the npm cache of the engine's session from its home ([`engine_caches`]) and returns the estimated bytes freed. The work runs on a
/// blocking thread.
pub async fn free_engine_cache(home: &Path, named: Option<&str>) -> u64 {
    let home = home.to_path_buf();
    let named = named.map(str::to_string);
    tokio::task::spawn_blocking(move || {
        engine_caches(&home, named.as_deref())
            .iter()
            .map(|rel| crate::direct::prune::remove_below(&home, rel).0)
            .fold(0u64, u64::saturating_add)
    })
    .await
    .unwrap_or(0)
}

/// What [`measure`] read: the volume of the report's work folder and the folders of the run on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Room {
    /// Free MiB an unprivileged writer can use, and the size in MiB, of the volume; `None` when `statvfs` gave no answer.
    pub volume: Option<(u64, u64)>,
    /// Each folder on the same volume that could be read: its name in the line, the MiB it holds, and whether its walk was cut short.
    pub folders: Vec<(&'static str, u64, bool)>,
}

/// Reads [`Room`] for the report's work folder `work` and the named `folders`. A folder that is missing, is a link, cannot be read or is on
/// another volume than `work` is left out.
pub fn measure(work: &Path, folders: &[(&'static str, PathBuf)], budget: WalkBudget) -> Room {
    let volume = rustix::fs::statvfs(work).ok().map(|s| {
        (
            s.f_bavail.saturating_mul(s.f_frsize) >> 20,
            s.f_blocks.saturating_mul(s.f_frsize) >> 20,
        )
    });
    let device = std::fs::metadata(work).ok().map(|m| m.dev());
    let folders = folders
        .iter()
        .filter(|(_, dir)| {
            std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir() && Some(m.dev()) == device)
        })
        .filter_map(|(name, dir)| {
            used_bytes(dir, budget).map(|(bytes, whole)| (*name, bytes >> 20, !whole))
        })
        .collect();
    Room { volume, folders }
}

/// The line of a command that ran out of disk: `DISK: <free> MiB free of <size> MiB on the report's volume; the checkout <n> MiB, ...`, one
/// `<name> <n> MiB` (or `<name> at least <n> MiB` for a walk cut short) for each folder that was measured.
pub fn disk_line(room: &Room) -> String {
    let mut line = match room.volume {
        Some((free, size)) => {
            format!("{DISK_PREFIX}{free} MiB free of {size} MiB on the report's volume")
        }
        None => format!("{DISK_PREFIX}the free space of the report's volume could not be read"),
    };
    let parts: Vec<String> = room
        .folders
        .iter()
        .map(|(name, mib, cut)| {
            if *cut {
                format!("{name} at least {mib} MiB")
            } else {
                format!("{name} {mib} MiB")
            }
        })
        .collect();
    if !parts.is_empty() {
        line.push_str("; ");
        line.push_str(&parts.join(", "));
    }
    line
}
