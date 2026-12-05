//! Reading the user's attachments from disk: `ham... --attach <file>`, repeatable. A file the user names is read and
//! sent as an item of the `attachments` member of the start request: UTF-8 text with no NUL byte as text, any other file as base64 (protocol 1.69.0,
//! `Attachment::from_bytes`); agentd places the file's bytes read-only in the run's context directory, outside the work tree.
//!
//! The shared validator (`harness_protocol::direct::check_attachments`) judges the wire form (the name, the size field, the hash, a name used
//! twice); the checks that need the disk are here:
//!
//! - the path must be a regular file (a link the user names is followed to one; a folder, a device or a pipe is refused);
//! - an attachment has no size of its own and the set has no count, but a file longer than a whole request can be
//!   (`harness_protocol::direct::MAX_REQUEST_BYTES`), or files that together are, are refused before they are read, with the bound named: they
//!   could never be sent;
//! - the item is named by the file's own name, which must be a plain file name (`.env` and `my notes.md` are refused: rename or copy the file).
//!
//! A file that does not fit in one request with the files before it, as the request carries it, is uploaded instead (issue 1146, protocol
//! 1.74.0; [`read_files`]): it is listed as an item of the request's `uploads` with its size and SHA-256 ([`LocalUpload`]), its bytes are read
//! only to hash them, and `ham` PUTs it into the run's own input before the run starts. One upload holds at most
//! `harness_protocol::direct::MAX_UPLOAD_BYTES` (5 GiB, S3's single PUT), and a larger file is refused before it is read. [`read_attachments`]
//! is the reader of a request without uploads: it refuses such a file, as before.
//!
//! A problem names the path as the user typed it and the rule, never the content of a file.

use harness_protocol::direct::{
    Attachment, AttachmentProblem, MAX_REQUEST_BYTES, Upload, check_attachments, check_uploads,
    exceeds_request,
};
use sha2::{Digest, Sha256};
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};

/// A file of `--attach` that does not fit in one request (issue 1146): the item the request lists in `uploads`, and the file it names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalUpload {
    pub path: PathBuf,
    pub item: Upload,
}

/// The files `--attach` named: those the request carries, and those `ham` uploads before the run starts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Files {
    pub attachments: Vec<Attachment>,
    pub uploads: Vec<LocalUpload>,
}

/// What is wrong with an attachment or the set of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    /// A rule of the shared validator, or a disk check that uses its words (`NotRegular`, `TooLarge`, `TooLargeTotal`).
    Invalid(AttachmentProblem),
    /// The operating system's reason.
    Unreadable(String),
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Why::Invalid(p) => write!(f, "{p}"),
            Why::Unreadable(e) => write!(f, "cannot be read: {e}"),
        }
    }
}

/// A problem, with the path it concerns (as the user typed it; `None` for a rule about the whole set).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentsError {
    pub path: Option<String>,
    pub why: Why,
}

impl fmt::Display for AttachmentsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.path {
            Some(p) => write!(f, "--attach {p:?} {}", self.why),
            None => write!(f, "--attach: {}", self.why),
        }
    }
}

impl std::error::Error for AttachmentsError {}

fn error(path: Option<&str>, why: Why) -> AttachmentsError {
    AttachmentsError {
        path: path.map(printable),
        why,
    }
}

/// The path with every control character replaced, so a hostile name cannot reach a terminal.
fn printable(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

/// The attachments `paths` name, in the order given, validated as a set, for a request without uploads: a file that does not fit is refused.
/// No path is no attachments.
pub fn read_attachments(paths: &[String]) -> Result<Vec<Attachment>, AttachmentsError> {
    read(paths, false).map(|f| f.attachments)
}

/// The files `paths` name, in the order given (issue 1146): each one in the request while it fits with the files before it, as the request
/// carries it, and otherwise an upload. Validated as a set: the rules of an attachment's name hold for both kinds, and a name is used once
/// among them. No path is no files.
pub fn read_files(paths: &[String]) -> Result<Files, AttachmentsError> {
    read(paths, true)
}

/// The lowercase hex SHA-256 of the file at `path`, read in pieces.
fn hash_file(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// One upload of `path`, whose name is `name` and whose size is `size`: the shared check judges the name and the size (at most
/// `MAX_UPLOAD_BYTES`) before a byte is read, then the file is hashed. `sha256` is given when the bytes were read already.
fn upload(
    shown: &str,
    path: &Path,
    name: &str,
    size: u64,
    sha256: Option<String>,
) -> Result<LocalUpload, AttachmentsError> {
    let mut item = Upload {
        name: name.to_string(),
        size,
        sha256: "0".repeat(64),
    };
    check_uploads(std::slice::from_ref(&item), &[])
        .map_err(|e| error(Some(shown), Why::Invalid(e.problem)))?;
    item.sha256 = match sha256 {
        Some(s) => s,
        None => hash_file(path)
            .map_err(|e| error(Some(shown), Why::Unreadable(e.kind().to_string())))?,
    };
    Ok(LocalUpload {
        path: path.to_path_buf(),
        item,
    })
}

fn read(paths: &[String], uploads: bool) -> Result<Files, AttachmentsError> {
    let mut items = Vec::with_capacity(paths.len());
    let mut sent: Vec<LocalUpload> = Vec::new();
    // What the attachments in the request take: their bytes for the reader without uploads (as before), and with uploads their content as the
    // request carries it (a file that is not text as base64, a third longer).
    let mut total: u64 = 0;
    for shown in paths {
        let path = Path::new(shown);
        let meta = std::fs::metadata(path)
            .map_err(|e| error(Some(shown), Why::Unreadable(e.kind().to_string())))?;
        if !meta.is_file() {
            return Err(error(
                Some(shown),
                Why::Invalid(AttachmentProblem::NotRegular),
            ));
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if exceeds_request(meta.len()) {
            if uploads {
                sent.push(upload(shown, path, &name, meta.len(), None)?);
                continue;
            }
            return Err(error(
                Some(shown),
                Why::Invalid(AttachmentProblem::TooLarge {
                    bytes: usize::try_from(meta.len()).unwrap_or(usize::MAX),
                    max: MAX_REQUEST_BYTES,
                }),
            ));
        }
        if exceeds_request(total.saturating_add(meta.len())) {
            if uploads {
                sent.push(upload(shown, path, &name, meta.len(), None)?);
                continue;
            }
            return Err(error(
                Some(shown),
                Why::Invalid(AttachmentProblem::TooLargeTotal {
                    bytes: usize::try_from(total.saturating_add(meta.len())).unwrap_or(usize::MAX),
                    max: MAX_REQUEST_BYTES,
                }),
            ));
        }
        let bytes = std::fs::read(path)
            .map_err(|e| error(Some(shown), Why::Unreadable(e.kind().to_string())))?;
        let size = bytes.len() as u64;
        let item = Attachment::from_bytes(&name, bytes);
        // The rules of one item (name, empty, size), so the error names the path that broke them.
        check_attachments(std::slice::from_ref(&item))
            .map_err(|e| error(Some(shown), Why::Invalid(e.problem)))?;
        // A file that is not text fits as bytes and may not as base64: it is uploaded, with the hash of the bytes that were read.
        let carried = if uploads {
            item.content.len() as u64
        } else {
            size
        };
        if uploads && exceeds_request(total.saturating_add(carried)) {
            sent.push(upload(shown, path, &name, size, Some(item.sha256.clone()))?);
            continue;
        }
        total = total.saturating_add(carried);
        items.push(item);
    }
    // The rules of the set (count, a name used twice, the total): the item the rule names is shown when there is one.
    check_attachments(&items).map_err(|e| error(e.name.as_deref(), Why::Invalid(e.problem)))?;
    let listed: Vec<Upload> = sent.iter().map(|u| u.item.clone()).collect();
    check_uploads(&listed, &items).map_err(|e| {
        let at = e
            .name
            .as_deref()
            .and_then(|n| sent.iter().find(|u| u.item.name.eq_ignore_ascii_case(n)))
            .map(|u| u.path.display().to_string());
        error(at.as_deref().or(e.name.as_deref()), Why::Invalid(e.problem))
    })?;
    Ok(Files {
        attachments: items,
        uploads: sent,
    })
}

/// The code of a retry or a resume that is refused because the run's request listed files `ham` uploaded before the run started (issue
/// 1146): both routes start a new run with the stored request, and the files sit under the earlier run's own input, so the new run would
/// wait for them for ever. No client carries them, so the code does not end in `-needs-update`.
pub const UPLOADS_NOT_CARRIED: &str = "uploads-not-carried";

/// The one sentence of [`UPLOADS_NOT_CARRIED`]: `source` is the earlier run, `retry` tells a retry (true) from a resume, and `recorded` names
/// the run a stage recorded for the call when its answer waited for a file (a 202): that run does not start.
pub fn uploads_not_carried(source: &str, retry: bool, recorded: Option<&str>) -> String {
    let (route, next) = if retry {
        (
            "a retry",
            "start a new run with the same --attach".to_string(),
        )
    } else {
        (
            "a resume",
            format!("continue it with ham continue {source} and the same --attach"),
        )
    };
    let recorded = recorded
        .map(|r| format!(" (the stage recorded run {r} for it, which does not start)"))
        .unwrap_or_default();
    format!(
        "run {source} was started with files ham uploaded before it started, which {route} cannot bring to a new run{recorded}; {next}"
    )
}
