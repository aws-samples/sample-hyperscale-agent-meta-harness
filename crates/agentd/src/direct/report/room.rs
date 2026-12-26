//! Room on the disk for the clean-checkout report (issue 1346).
//!
//! The report's checkout, its commands' `HOME` and npm cache, their short `TMPDIR` (under agentd's data folder, or `/tmp` for a data folder too
//! deep for a socket), the engine's home and the engine's temp folder are on the session's root volume (`crate::direct::disk`; [`super::volumes::roomiest`] says when the report's go elsewhere), a few GiB
//! free at the start. A report whose commands install JavaScript packages filled it: the engine's own installs had left their npm cache in its
//! home and the report's installs filled a second one. This module holds what the report does about it:
//!
//! * [`super::leftovers`]: before the report's checkout, what belongs to the finished session and nothing can need any more goes: the
//!   session's temp folder and the caches the harness placed. [`engine_caches`] names the npm cache among them.
//! * [`NPM_CACHE_DIR`]: the commands' own npm cache in the report's work folder. `run::step_env` names it in `npm_config_cache` after the
//!   engine's variables, and `run` empties it after every command ([`crate::direct::prune::empty_folder`]), so the report keeps only what the
//!   installs put in the checkout. pnpm's store and pip's cache are left as they are.
//! * [`Room`] and [`disk_line`]: a command that ran out of disk gets the line `DISK: ...` behind agentd's other head lines: the free space, the size and the inodes
//!   of the volume that holds the report's work folder (`statvfs`) and the space each folder of the run on that volume holds, each measured by a
//!   walk bounded by an entry count and a time ([`crate::direct::disk::used_bytes`]); a walk cut short reads `at least`.

use crate::direct::disk::{WalkBudget, used_bytes};
use crate::direct::report::volumes::{Volume, VolumeProbe};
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

/// What [`measure`] read: the volume of the report's work folder and the folders of the run on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Room {
    /// The figures of the volume; `None` when they could not be read.
    pub volume: Option<Volume>,
    /// Each folder on the same volume that could be read: its name in the line, the MiB it holds, and whether its walk was cut short.
    pub folders: Vec<(&'static str, u64, bool)>,
}

/// Reads [`Room`] for the report's work folder `work` and the named `folders`. A folder that is missing, is a link, cannot be read or is on
/// another volume than `work` is left out.
pub fn measure(
    probe: &dyn VolumeProbe,
    work: &Path,
    folders: &[(&'static str, PathBuf)],
    budget: WalkBudget,
) -> Room {
    let volume = probe.read(work);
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

/// The line of a command that ran out of disk: `DISK: <free> MiB free of <size> MiB and <n> of <n> inodes free on the report's volume; the checkout <n> MiB, ...`, one
/// `<name> <n> MiB` (or `<name> at least <n> MiB` for a walk cut short) for each folder that was measured.
pub fn disk_line(room: &Room) -> String {
    let mut line = match room.volume {
        Some(v) => {
            let inodes = match v.inodes {
                0 => String::new(),
                all => format!(" and {} of {all} inodes free", v.free_inodes),
            };
            format!(
                "{DISK_PREFIX}{} MiB free of {} MiB{inodes} on the report's volume",
                v.free >> 20,
                v.size >> 20
            )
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
