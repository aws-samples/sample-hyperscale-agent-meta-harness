//! Issue 1406: the end of a session when the root volume refuses writes.
//!
//! The end sequence (`crate::direct::finish`) writes the bundle and `summary.json` under agentd's own data directory on the root volume
//! and stores them from there. A run whose root volume was full could write neither, so turn-complete carried no record of either, the
//! service ended the run with `no_end_record`, and the label of the disk stop and its notice were lost with the summary. Two ways around
//! the root volume, each used only when the write there failed:
//!
//! * the summary is small (at most `MAX_DIRECT_SUMMARY_BYTES`, 1 MiB): its bytes go to an anonymous file in memory ([`MemoryFile`]),
//!   and the same create-only put, the same check after a lost answer and the same receipt read it by its path under `/proc/self/fd`;
//! * the bundle can be large: it is written once more in the run's own folder on the checkout's mount ([`checkout_bundle`]), the folder
//!   agentd makes beside the engine's folder and never hands to the engine's user, and removed when the end no longer needs it.

use std::io::Write as _;
use std::os::fd::AsRawFd as _;
use std::path::{Path, PathBuf};

/// The name of the bundle of a session's end in the run's own folder on the checkout's mount ([`checkout_bundle`]).
pub const CHECKOUT_BUNDLE: &str = "end.bundle";

/// Where the bundle of a session's end goes when the root volume refused it: `<workspace root>/<run>/end.bundle`, in the folder agentd
/// makes for the run on the checkout's mount (`crate::direct::disk::run_write_dirs`, `crate::direct::marker`), beside the engine's
/// folder `direct/` and outside it, so the engine's user cannot plant a link at the name.
pub fn checkout_bundle(workspace_root: &Path, run: &str) -> PathBuf {
    workspace_root.join(run).join(CHECKOUT_BUNDLE)
}

/// Whether a write of agentd's own end file was refused by the storage it is on, so the file is made somewhere else: no space left
/// (`ENOSPC`), a quota (`EDQUOT`), a read-only file system (`EROFS`), or a folder that refuses the new file (`EACCES`, `EPERM`). A name
/// that stands for something else (a folder, a file in place of a folder) is no refusal of the storage, and the end goes on as before.
pub fn refused_by_storage(e: &std::io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(libc::ENOSPC | libc::EDQUOT | libc::EROFS | libc::EACCES | libc::EPERM)
    )
}

/// An anonymous file in memory that holds the bytes of one end file, readable by its path while the value lives. It takes no room on any
/// disk. The uploads of the end open files by path, so the summary goes through the same create-only put and the same receipt as the
/// file on the root volume would.
#[derive(Debug)]
pub struct MemoryFile {
    /// Held so that [`Self::path`] names the file while the value lives; a read of the path opens it anew, from its start.
    _file: std::fs::File,
    path: PathBuf,
}

impl MemoryFile {
    /// A memory file named `name` (the name is only shown in `/proc`) that holds `bytes`.
    pub fn with(name: &str, bytes: &[u8]) -> std::io::Result<Self> {
        let fd = rustix::fs::memfd_create(name, rustix::fs::MemfdFlags::CLOEXEC)?;
        let mut file = std::fs::File::from(fd);
        file.write_all(bytes)?;
        let path = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
        Ok(Self { _file: file, path })
    }

    /// The path that reads the bytes from their start, while the value lives.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Where the bytes of `summary.json` are read from for its upload: the file on the root volume, as always, or a [`MemoryFile`] when the
/// root volume refused that file.
#[derive(Debug)]
pub enum SummaryFile {
    Disk(PathBuf),
    Memory(MemoryFile),
}

impl SummaryFile {
    /// The file the summary was written to: `path` on the root volume, or memory when the storage refused `path` ([`refused_by_storage`]).
    /// `Err` with the error of the root volume when the write failed for another reason or no memory file could be made; `Ok` with the
    /// error of the root volume beside a memory file, so the caller names the refused path once.
    pub fn write(
        path: &Path,
        bytes: &[u8],
    ) -> Result<(Self, Option<std::io::Error>), std::io::Error> {
        let wrote = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(path, bytes));
        match wrote {
            Ok(()) => Ok((Self::Disk(path.to_path_buf()), None)),
            Err(e) if refused_by_storage(&e) => match MemoryFile::with("summary.json", bytes) {
                Ok(memory) => Ok((Self::Memory(memory), Some(e))),
                Err(_) => Err(e),
            },
            Err(e) => Err(e),
        }
    }

    /// Writes `bytes` in place of what the file held (the summary that names a conflict): the file on the root volume again, or a new
    /// memory file. The error names the path.
    pub fn rewrite(&mut self, bytes: &[u8]) -> Result<(), String> {
        match self {
            Self::Disk(path) => {
                std::fs::write(&*path, bytes).map_err(|e| format!("{}: {e}", path.display()))
            }
            Self::Memory(memory) => {
                *memory = MemoryFile::with("summary.json", bytes)
                    .map_err(|e| format!("summary.json in memory: {e}"))?;
                Ok(())
            }
        }
    }

    /// The path the upload reads.
    pub fn path(&self) -> &Path {
        match self {
            Self::Disk(path) => path,
            Self::Memory(memory) => memory.path(),
        }
    }
}
