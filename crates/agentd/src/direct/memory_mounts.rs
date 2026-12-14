//! The memory-backed folders the memory guard names (issue 1356; the guard is [`crate::direct::memory_guard`]).
//!
//! A file in a memory-backed folder (a `tmpfs` or a `ramfs` mount) is held in the machine's memory and counts in `Shmem` of
//! `/proc/meminfo`; ending a process frees none of it. When `Shmem` holds the most at a look under the floor, the guard ends
//! nothing and names each memory-backed mount that holds a watched folder (the engine's `TMPDIR`, the work tree, the shared
//! scratch folders `/tmp`, `/var/tmp` and `/dev/shm`) or stands below one of them, with the space its files use.
//!
//! - **The table** is the worker's own `/proc/self/mountinfo` (proc(5): the mount point is the fifth field, the type the first
//!   field after the lone `-`; a space, a tab, a line end and a backslash in a path are written as octal escapes). The engine
//!   shares the worker's mount namespace on every launch the worker makes.
//! - **The space used** is the mount's blocks less its free blocks, by `statvfs`, in kB; `None` when it cannot be read.
//! - Nothing is guessed: a line that does not parse names nothing, and a table that cannot be read names no folder.

use crate::direct::memory_guard::Folders;
use std::path::{Path, PathBuf};

/// The types of mount whose files the machine's memory holds.
pub const MEMORY_TYPES: &[&str] = &["tmpfs", "ramfs"];

/// A path of `mountinfo` with its octal escapes (`\040` a space) undone. `None` for an escape that names no byte.
fn unescape(field: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            let digits = bytes.get(i + 1..i + 4)?;
            let text = std::str::from_utf8(digits).ok()?;
            out.push(u8::from_str_radix(text, 8).ok()?);
            i += 4;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(PathBuf::from(std::ffi::OsString::from_vec(out)))
}

/// The mount points of the text of a `mountinfo` file with whether each is memory-backed, in the order of the file. A mount point
/// that is mounted again later keeps its last entry: the later mount covers the earlier one.
pub fn parse_mounts(text: &str) -> Vec<(PathBuf, bool)> {
    let mut out: Vec<(PathBuf, bool)> = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        let Some(dash) = fields.iter().position(|f| *f == "-") else {
            continue;
        };
        // id parent major:minor root mount-point options [optional fields] - type source super-options
        if dash < 6 {
            continue;
        }
        let Some(kind) = fields.get(dash + 1) else {
            continue;
        };
        if let Some(point) = unescape(fields[4])
            && point.is_absolute()
        {
            out.retain(|(p, _)| *p != point);
            out.push((point, MEMORY_TYPES.contains(kind)));
        }
    }
    out
}

/// The mount points of the memory-backed mounts of the text of a `mountinfo` file, in the order of the file, each once.
pub fn parse_memory_mounts(text: &str) -> Vec<PathBuf> {
    parse_mounts(text)
        .into_iter()
        .filter_map(|(p, memory)| memory.then_some(p))
        .collect()
}

/// The memory-backed mounts of `mounts` that hold the files of one of `watched` or stand below one of them, each once and in the
/// order of `mounts`. The files of a watched folder are held by the deepest mount of any type whose point holds it: a memory-backed
/// mount is named for it only when it is that mount, so a disk mounted inside a memory-backed folder keeps the folder off the list.
pub fn holding(mounts: &[(PathBuf, bool)], watched: &[PathBuf]) -> Vec<PathBuf> {
    let deepest = |w: &PathBuf| {
        mounts
            .iter()
            .filter(|(m, _)| w.starts_with(m))
            .max_by_key(|(m, _)| m.components().count())
            .map(|(m, _)| m.clone())
    };
    let holders: Vec<PathBuf> = watched.iter().filter_map(deepest).collect();
    let mut out: Vec<PathBuf> = Vec::new();
    for (m, memory) in mounts {
        if !memory || out.contains(m) {
            continue;
        }
        // A mount below a watched folder (the engine writes it), or the mount that holds a watched folder's files.
        if watched.iter().any(|w| m.starts_with(w) && m != w) || holders.contains(m) {
            out.push(m.clone());
        }
    }
    out
}

/// The space the files of the mount at `point` use, in kB, by `statvfs`.
pub fn used_kb(point: &Path) -> Option<u64> {
    let s = rustix::fs::statvfs(point).ok()?;
    let used = s.f_blocks.checked_sub(s.f_bfree)?;
    used.checked_mul(s.f_frsize).map(|bytes| bytes / 1024)
}

/// How the space of a mount is read: [`used_kb`] for the machine, a scripted figure in a test.
pub type Usage = Box<dyn Fn(&Path) -> Option<u64> + Send>;

/// The mount table of the worker ([`Mounts::of_machine`]) or a planted one ([`Mounts::at`]).
pub struct Mounts {
    file: PathBuf,
    usage: Usage,
}

impl std::fmt::Debug for Mounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mounts")
            .field("file", &self.file)
            .finish_non_exhaustive()
    }
}

impl Mounts {
    /// `/proc/self/mountinfo`, with the space read by `statvfs`.
    pub fn of_machine() -> Self {
        Self::at(PathBuf::from("/proc/self/mountinfo"))
    }

    /// The table of the file `file` (a test's), with the space read by `statvfs`.
    pub fn at(file: PathBuf) -> Self {
        Self {
            file,
            usage: Box::new(used_kb),
        }
    }

    /// Reads the space of a mount with `usage` in place of `statvfs` (a test's scripted figures).
    #[must_use]
    pub fn with_usage(mut self, usage: Usage) -> Self {
        self.usage = usage;
        self
    }
}

impl Folders for Mounts {
    fn memory_backed(&self, watched: &[PathBuf]) -> Vec<(PathBuf, Option<u64>)> {
        let Ok(text) = std::fs::read_to_string(&self.file) else {
            return Vec::new();
        };
        holding(&parse_mounts(&text), watched)
            .into_iter()
            .map(|m| {
                let kb = (self.usage)(&m);
                (m, kb)
            })
            .collect()
    }
}
