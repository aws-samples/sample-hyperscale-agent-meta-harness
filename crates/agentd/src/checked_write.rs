//! A checked write of a small file the worker itself puts on the session's storage.
//!
//! The session's storage can refuse the data of a write with errno 28 while its files leave room.
//! The write call itself then works: the refusal comes at the sync or at the close, and the file is
//! left empty. A write that checks neither does not see it. The worker's write of `.git/config` at the end of a session was such a
//! write: a refusal left the file empty, and the run ended as a repository that had changed.
//!
//! [`replace`] is the one write that sees a refusal: the bytes go to a new file beside the target, the file is synced, its close is
//! checked (EINTR after a sync that worked is no failure), and only then is it renamed over the target. A refused write leaves the target as it stood. The git settings the end of a
//! session puts back (`crate::workspace::GitState`) and the marker of the copies (`crate::direct::marker`) are written with it, and so
//! are the writes of set-up before the first prompt (issue 1025): the checkout's `.git/info/exclude`
//! (`crate::workspace::exclude_generated_with_calls`, and the entries of install and build output, issue 1345:
//! `crate::workspace::exclude_install_output_with_calls`), and the DOX starter files, their undo and the put-back of an earlier request's
//! records (`crate::direct::dox::checked_put`).
//!
//! [`FileCalls`] is the file calls of that write: the five above, the hard link and the no-replace rename that put a new file at
//! its name, and the removals and the folder the caller makes before it. The host's calls are the trait's own methods ([`Host`]); a
//! test answers one of them as the storage was seen to.

use std::fs::File;
use std::io::Write as _;
use std::os::fd::IntoRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// "No space left on device".
pub const ENOSPC: i32 = 28;

/// The step of a checked write that failed (`create`, `write`, `sync`, `close` or `rename`) with the system's error.
pub type Failed = (&'static str, std::io::Error);

/// The steps of a write of the worker's own file at which errno 28 is the storage's refusal of the data.
pub const DATA_STEPS: [&str; 5] = ["create", "write", "sync", "close", "rename"];

/// The one rule of a refused write: errno 28 at one of [`DATA_STEPS`]. The storage watch's own test write and the
/// checked write read it here.
pub fn refused_at(step: &str, errno: Option<i32>) -> bool {
    errno == Some(ENOSPC) && DATA_STEPS.contains(&step)
}

/// The calls the write of the git settings makes before the five steps of [`replace`]: the removal of a leftover or a
/// directory at the target's names, and the making of the target's folder. On the session's storage errno 28 there is the same
/// refusal as at a data step, and the write is repeated. The storage watch's own test write keeps [`refused_at`] alone.
pub const BEFORE_STEPS: [&str; 2] = ["remove", "mkdir"];

/// Errno 28 at one of [`BEFORE_STEPS`] of the write of the git settings.
pub fn refused_before(step: &str, errno: Option<i32>) -> bool {
    errno == Some(ENOSPC) && BEFORE_STEPS.contains(&step)
}

/// Whether a step of [`replace`] that failed is the storage's refusal of the data: errno 28.
pub fn refused(failed: &Failed) -> bool {
    refused_at(failed.0, failed.1.raw_os_error())
}

/// EINTR at the close is no failure of the write: Linux has closed the descriptor (close(2): the descriptor is closed even
/// when the call reports an error), and the data was synced before it. A write or a sync that failed is the answer of [`replace`]
/// before the close is looked at, so this decides only a close after a write and a sync that worked. Any other answer of the close is
/// what it was: the close stays read.
fn interrupted(e: std::io::Error) -> std::io::Result<()> {
    if e.raw_os_error() == Some(libc::EINTR) {
        Ok(())
    } else {
        Err(e)
    }
}

/// The file calls of one write. Every method is the host's call unless a stand-in replaces it.
pub trait FileCalls: Send + Sync + std::fmt::Debug {
    /// A new plain file at `path` with the mode `mode`: made with `O_EXCL` and `O_NOFOLLOW`, so a name that exists is an error and
    /// no link is followed.
    fn create(&self, path: &Path, mode: u32) -> std::io::Result<File> {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
    }

    /// All of `bytes` written to `file`.
    fn write(&self, file: &mut File, bytes: &[u8]) -> std::io::Result<()> {
        file.write_all(bytes)
    }

    /// The file's data and its size sent to the storage.
    fn sync(&self, file: &File) -> std::io::Result<()> {
        file.sync_all()
    }

    /// The file closed, with what the close answered. The descriptor is gone either way: a close is never tried twice.
    fn close(&self, file: File) -> std::io::Result<()> {
        nix::unistd::close(file.into_raw_fd()).map_err(std::io::Error::from)
    }

    /// `from` renamed to `to`. A file or a link at `to` is replaced, and a link there is not followed.
    fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::rename(from, to)
    }

    /// A second name `to` for the file `from` (a hard link). A name that stands at `to`, a link among them, is the error `EEXIST`, and
    /// no link is followed.
    fn link(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::hard_link(from, to)
    }

    /// `from` renamed to `to` only where nothing stands at `to` (`renameat2` with `RENAME_NOREPLACE`): a name there is the error `EEXIST`
    /// and stays. A file system without the flag answers `EINVAL`.
    fn rename_new(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        rename_noreplace(from, to)
    }

    /// The file or link at `path` removed; a link goes, not what it names. The caller of a checked write calls it before the write
    /// (a leftover beside the target), never one of the five steps.
    fn remove_file(&self, path: &Path) -> std::io::Result<()> {
        std::fs::remove_file(path)
    }

    /// The directory at `path` removed with what it holds; links inside it are removed, not followed.
    fn remove_dir_all(&self, path: &Path) -> std::io::Result<()> {
        std::fs::remove_dir_all(path)
    }

    /// A new directory at `path`.
    fn create_dir(&self, path: &Path) -> std::io::Result<()> {
        std::fs::create_dir(path)
    }
}

/// `renameat2` with `RENAME_NOREPLACE` on Linux, which agentd runs on; elsewhere the answer is `ENOSYS`.
fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        rustix::fs::renameat_with(
            rustix::fs::CWD,
            from,
            rustix::fs::CWD,
            to,
            rustix::fs::RenameFlags::NOREPLACE,
        )
        .map_err(std::io::Error::from)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (from, to);
        Err(std::io::Error::from_raw_os_error(libc::ENOSYS))
    }
}

/// The host's file calls.
#[derive(Clone, Copy, Debug, Default)]
pub struct Host;

impl FileCalls for Host {}

/// The host's file calls, or any others, with the mode of a new file set outright after it is made (`fchmod`), so the umask does not cut
/// it. A file that replaces a file of the user's repository keeps that file's permission bits this way (issue 1025).
#[derive(Debug)]
pub struct ExactMode<'a>(pub &'a dyn FileCalls);

impl FileCalls for ExactMode<'_> {
    fn create(&self, path: &Path, mode: u32) -> std::io::Result<File> {
        use std::os::unix::fs::PermissionsExt as _;
        let file = self.0.create(path, mode)?;
        if let Err(e) = file.set_permissions(std::fs::Permissions::from_mode(mode)) {
            drop(file);
            let _ = std::fs::remove_file(path);
            return Err(e);
        }
        Ok(file)
    }

    fn write(&self, file: &mut File, bytes: &[u8]) -> std::io::Result<()> {
        self.0.write(file, bytes)
    }

    fn sync(&self, file: &File) -> std::io::Result<()> {
        self.0.sync(file)
    }

    fn close(&self, file: File) -> std::io::Result<()> {
        self.0.close(file)
    }

    fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        self.0.rename(from, to)
    }

    fn link(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        self.0.link(from, to)
    }

    fn rename_new(&self, from: &Path, to: &Path) -> std::io::Result<()> {
        self.0.rename_new(from, to)
    }
}

/// Writes `bytes` as the file `target` so that a write the storage refuses is seen: the bytes go to the new file `beside` (a name in
/// the target's folder that must not exist), the file is synced, its close is checked, and it is renamed over `target`. The first
/// step that fails is the answer, and the target then stands as it stood: the file beside it is taken away again.
///
/// The caller decides what may stand at the two names before the call. Nothing here follows a link: the new file is made with
/// `O_EXCL` and `O_NOFOLLOW`, and the rename replaces a link at `target` itself.
pub fn replace(
    calls: &dyn FileCalls,
    beside: &Path,
    target: &Path,
    mode: u32,
    bytes: &[u8],
) -> Result<(), Failed> {
    let mut file = calls.create(beside, mode).map_err(|e| ("create", e))?;
    let written = calls
        .write(&mut file, bytes)
        .map_err(|e| ("write", e))
        .and_then(|()| calls.sync(&file).map_err(|e| ("sync", e)));
    // The close ends the descriptor whatever came before it. What the write or the sync met comes first.
    let closed = calls
        .close(file)
        .or_else(interrupted)
        .map_err(|e| ("close", e));
    let done = written
        .and(closed)
        .and_then(|()| calls.rename(beside, target).map_err(|e| ("rename", e)));
    if done.is_err() {
        // Nobody reads the file beside the target: it goes, and the target stays as it was.
        let _ = std::fs::remove_file(beside);
        return done;
    }
    // The new name is on the storage once the folder is synced. A folder that cannot be opened for that does not undo the write.
    if let Some(dir) = target.parent()
        && let Ok(folder) = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(dir)
    {
        let _ = folder.sync_all();
    }
    Ok(())
}

/// A stand-in of the session's storage for the unit tests of the worker's own writes (issue 1025).
#[cfg(test)]
pub(crate) mod stand_in {
    use super::{FileCalls, Host};
    use std::fs::File;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    fn take_one(n: &AtomicU32) -> bool {
        n.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            .is_ok()
    }

    /// The session's storage while it refuses data, as it was seen at the close: it takes the first `skip` files that are made, and for
    /// the `files` files after them the write call works, no byte arrives, the sync works and the close answers errno 28. Every file
    /// after those is taken.
    #[derive(Debug)]
    pub(crate) struct RefusedAtClose {
        skip: AtomicU32,
        files_left: AtomicU32,
        current: AtomicBool,
        pub(crate) refused: AtomicU32,
    }

    impl RefusedAtClose {
        pub(crate) fn after(skip: u32, files: u32) -> Self {
            Self {
                skip: AtomicU32::new(skip),
                files_left: AtomicU32::new(files),
                current: AtomicBool::new(false),
                refused: AtomicU32::new(0),
            }
        }

        pub(crate) fn refused(&self) -> u32 {
            self.refused.load(Ordering::SeqCst)
        }
    }

    impl FileCalls for RefusedAtClose {
        fn create(&self, path: &Path, mode: u32) -> std::io::Result<File> {
            let refuse = !take_one(&self.skip) && take_one(&self.files_left);
            self.current.store(refuse, Ordering::SeqCst);
            if refuse {
                self.refused.fetch_add(1, Ordering::SeqCst);
            }
            Host.create(path, mode)
        }

        fn write(&self, file: &mut File, bytes: &[u8]) -> std::io::Result<()> {
            if self.current.load(Ordering::SeqCst) {
                return Ok(());
            }
            Host.write(file, bytes)
        }

        fn close(&self, file: File) -> std::io::Result<()> {
            Host.close(file)?;
            if self.current.load(Ordering::SeqCst) {
                return Err(std::io::Error::from_raw_os_error(super::ENOSPC));
            }
            Ok(())
        }
    }

    /// A session's storage that makes no hard links (issue 1025): every hard link answers `EPERM`, or the errno
    /// [`NoHardLinks::link_answers`] names. With `renames` the no-replace rename is the host's; without it the rename answers `EINVAL`,
    /// as a file system that does not know `RENAME_NOREPLACE` does. Every other call is that of `calls`. It counts the links and the
    /// renames it was asked for.
    #[derive(Debug)]
    pub(crate) struct NoHardLinks<'a> {
        calls: &'a dyn FileCalls,
        renames: bool,
        link_errno: i32,
        links_asked: AtomicU32,
        renames_asked: AtomicU32,
    }

    impl<'a> NoHardLinks<'a> {
        pub(crate) fn over(calls: &'a dyn FileCalls, renames: bool) -> Self {
            Self {
                calls,
                renames,
                link_errno: libc::EPERM,
                links_asked: AtomicU32::new(0),
                renames_asked: AtomicU32::new(0),
            }
        }

        /// The same storage with every hard link answering `errno`.
        pub(crate) fn link_answers(self, errno: i32) -> Self {
            Self {
                link_errno: errno,
                ..self
            }
        }

        pub(crate) fn links_asked(&self) -> u32 {
            self.links_asked.load(Ordering::SeqCst)
        }

        pub(crate) fn renames_asked(&self) -> u32 {
            self.renames_asked.load(Ordering::SeqCst)
        }
    }

    impl FileCalls for NoHardLinks<'_> {
        fn create(&self, path: &Path, mode: u32) -> std::io::Result<File> {
            self.calls.create(path, mode)
        }

        fn write(&self, file: &mut File, bytes: &[u8]) -> std::io::Result<()> {
            self.calls.write(file, bytes)
        }

        fn sync(&self, file: &File) -> std::io::Result<()> {
            self.calls.sync(file)
        }

        fn close(&self, file: File) -> std::io::Result<()> {
            self.calls.close(file)
        }

        fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
            self.calls.rename(from, to)
        }

        fn link(&self, _from: &Path, _to: &Path) -> std::io::Result<()> {
            self.links_asked.fetch_add(1, Ordering::SeqCst);
            Err(std::io::Error::from_raw_os_error(self.link_errno))
        }

        fn rename_new(&self, from: &Path, to: &Path) -> std::io::Result<()> {
            self.renames_asked.fetch_add(1, Ordering::SeqCst);
            if self.renames {
                return self.calls.rename_new(from, to);
            }
            Err(std::io::Error::from_raw_os_error(libc::EINVAL))
        }
    }
}
