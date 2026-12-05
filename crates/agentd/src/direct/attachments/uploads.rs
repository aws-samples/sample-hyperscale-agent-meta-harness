//! Files of the user's own that did not fit in the start request (issue 1146, protocol 1.74.0): `uploads` of the request.
//!
//! `ham` put each one at `runs/<run>/input/upload/<name>` before the run started, and the stage started the run only when every one was there
//! with its size. agentd's setup reads each one with the run's own credentials into [`path`] (`<agent data>/upload-files/<name>`), after
//! [`room`] has measured that the files fit on the root volume with its low-room mark left free. The attachments module then checks each
//! file's size and SHA-256 ([`verify`]) and moves it beside the other attachments, read-only, with the same rows in the index
//! (`super::place::place_all`). Nothing here is in the work tree, so nothing of it reaches a saved copy, the zip or a pull request. A file
//! that is missing, of another size or another SHA-256, or a set that does not fit, ends the run before the engine starts with one sentence
//! that names the file or the numbers.

use harness_protocol::direct::Upload;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};

/// The directory under agent data that holds the downloaded files until they are checked and placed.
pub const DIR: &str = "upload-files";

const MIB: u64 = 1024 * 1024;

/// Where setup writes the downloaded file `name`.
pub fn path(agent_data: &Path, name: &str) -> PathBuf {
    agent_data.join(DIR).join(name)
}

/// Whether files of `total` bytes fit on a volume with `free` bytes free while `low_mb` MiB stay free (the root volume's low-room mark,
/// `AGENTD_DISK_LOW_MB`). The words name the three numbers.
pub fn room_for(total: u64, free: u64, low_mb: u64) -> Result<(), String> {
    // A sum past the largest number is no room: it is never compared as the largest number.
    let need = low_mb
        .checked_mul(MIB)
        .and_then(|keep| total.checked_add(keep));
    if need.is_some_and(|n| n <= free) {
        return Ok(());
    }
    Err(format!(
        "the uploaded files hold {total} bytes and the session's disk has {free} bytes free, of which {low_mb} MiB stay free for the run; \
         attach fewer or smaller files, or start the run with --compute instances for a larger disk"
    ))
}

/// [`room_for`] the files of `items`, against the free space of the volume that holds `agent_data` (`statvfs`).
pub fn room(agent_data: &Path, items: &[Upload], low_mb: u64) -> Result<(), String> {
    let total = items.iter().fold(0u64, |t, u| t.saturating_add(u.size));
    let s = rustix::fs::statvfs(agent_data).map_err(|e| {
        format!("uploaded files: the free space of the session's disk cannot be read: {e}")
    })?;
    room_for(total, s.f_bavail.saturating_mul(s.f_frsize), low_mb)
}

/// The words for a file setup could not read from the run's input.
pub fn unread_words(name: &str, why: &str) -> String {
    format!(
        "the uploaded file {name} cannot be read from the run's input in the stage's bucket ({why}); start the run again"
    )
}

/// Checks the downloaded file of `item` at `file`: a regular file (never a link) of the listed size whose SHA-256 is the listed one. The words
/// name the file and the rule, never its content.
pub fn verify(file: &Path, item: &Upload) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(file).map_err(|e| {
        format!(
            "the uploaded file {} was not downloaded: {}",
            item.name,
            e.kind()
        )
    })?;
    if !meta.file_type().is_file() {
        return Err(format!(
            "the uploaded file {} is not a regular file",
            item.name
        ));
    }
    if meta.len() != item.size {
        return Err(format!(
            "the uploaded file {} holds {} bytes and the request lists {}; start the run again",
            item.name,
            meta.len(),
            item.size
        ));
    }
    let mut f = std::fs::File::open(file).map_err(|e| {
        format!(
            "the uploaded file {} cannot be opened: {}",
            item.name,
            e.kind()
        )
    })?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| {
            format!(
                "the uploaded file {} cannot be read: {}",
                item.name,
                e.kind()
            )
        })?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != item.sha256 {
        return Err(format!(
            "the uploaded file {} does not match the SHA-256 the request lists; start the run again",
            item.name
        ));
    }
    Ok(())
}
