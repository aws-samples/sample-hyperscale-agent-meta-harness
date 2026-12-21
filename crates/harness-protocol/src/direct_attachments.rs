//! The attachments of a direct run.
//!
//! An attachment is a file of the user's own that Cline may read as context: an API description, a design note, a table of data. `ham` reads the
//! files named with `--attach <file>`, sends them as the `attachments` member of `StartDirectRunRequest`, and agentd writes each
//! one read-only into `<agent data>/context/attachments/`, outside the work tree, so nothing in it reaches a snapshot, the zip or a pull request.
//!
//! A file that is not UTF-8 text, or that holds a NUL byte, travels as base64 (protocol 1.69.0): the item carries `encoding: "base64"`, its
//! `content` is the standard base64 of the file's bytes, and `size` and `sha256` describe those bytes. A run's tests may need such a file (a small
//! data file from a host that the run's network allowlist blocks); the user downloads it and attaches it. A text item has no `encoding`, so a
//! request with text files only is byte for byte the request of 1.68.0, and a service of 1.68.0 or earlier refuses an item that has one.
//! A file of no byte is an item like any other (protocol 1.91.0, issue 1432): `size` 0, `content` "" and the SHA-256 of no bytes. A review loop
//! attaches the diff since the previous review, which is empty when a round changed nothing; agentd places it as an empty file. A stage before
//! 1.91.0 refuses such an item with the words of [`AttachmentProblem::Empty`].
//! The request is stored as `runs/<run>/input/request.json`, so the invocation body does not change. The text of the user's prompt is never
//! changed: the engine learns that the files exist from the context directory, the environment variable `HAMH_ATTACHMENTS_DIR` and the rules.
//!
//! An attachment has no size of its own and the set has no count: the request as a whole is held to what the platform takes,
//! and `ham` refuses a file that alone is more than that before it reads it.
//!
//! One validator serves all three ends (`ham`, control-api, agentd): [`check_attachments`] is pure and returns the first problem as an
//! [`AttachmentError`] whose message names the item and the rule, never the content. Checks that need a disk (a link, a file that is not
//! regular, a file that is not UTF-8) belong to the code that reads the disk.
//!
//! The exact-copy delivery rule (`delivery::third_party`) never reads attachments: they are the user's own files and not material the research
//! route stored, so a delivered file that equals an attachment is not a third-party copy.
//!
//! Everything here is re-exported from [`crate::direct`].

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::borrow::Cow;

/// The longest attachment name, in bytes: the longest name a file system takes (255 bytes on ext4 and APFS).
pub const MAX_ATTACHMENT_NAME_BYTES: usize = 255;
/// The names agentd writes beside the attachments (the index); an attachment cannot have one of them, whatever the letter case.
pub const RESERVED_NAMES: [&str; 2] = ["INDEX.md", "INDEX.json"];

/// How the `content` of an [`Attachment`] holds the file (protocol 1.69.0). An item without `encoding` holds the file itself as UTF-8 text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AttachmentEncoding {
    /// `content` is the standard base64 (RFC 4648, with padding) of the file's bytes.
    Base64,
}

/// One attachment of the `attachments` member of `StartDirectRunRequest` (protocol 1.38.0). `name` is a plain file name: a letter or a digit,
/// then letters, digits, `.`, `_` or `-`, at most [`MAX_ATTACHMENT_NAME_BYTES`] bytes, with no directory part; `INDEX.md` and `INDEX.json` are reserved, whatever the letter case. Without
/// `encoding`, `content` is UTF-8 text with no NUL byte; with `encoding: "base64"` (protocol 1.69.0) it is the standard base64 of the file's bytes.
/// The file may hold no byte (protocol 1.91.0, issue 1432: `size` 0 and `content` ""); `size` is its length in bytes and `sha256` is the lowercase hex SHA-256 of those bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Attachment {
    pub name: String,
    pub sha256: String,
    pub size: u64,
    pub content: String,
    /// Protocol 1.69.0: `base64` for a file that is not text. Left out for a text file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding: Option<AttachmentEncoding>,
}

impl Attachment {
    /// A text attachment with its `size` and `sha256` computed from `content`.
    pub fn new(name: &str, content: &str) -> Attachment {
        Attachment {
            name: name.to_string(),
            sha256: sha256_hex(content.as_bytes()),
            size: content.len() as u64,
            content: content.to_string(),
            encoding: None,
        }
    }

    /// An attachment of a file that is not text: `content` is the standard base64 of `bytes`, and `size` and `sha256` describe `bytes`.
    pub fn binary(name: &str, bytes: &[u8]) -> Attachment {
        Attachment {
            name: name.to_string(),
            sha256: sha256_hex(bytes),
            size: bytes.len() as u64,
            content: BASE64.encode(bytes),
            encoding: Some(AttachmentEncoding::Base64),
        }
    }

    /// The attachment of a file's bytes as `ham` sends it: UTF-8 text with no NUL byte as text ([`Attachment::new`]), any other file as
    /// base64 ([`Attachment::binary`]).
    pub fn from_bytes(name: &str, bytes: Vec<u8>) -> Attachment {
        match String::from_utf8(bytes) {
            Ok(text) if !text.as_bytes().contains(&0) => Attachment::new(name, &text),
            Ok(text) => Attachment::binary(name, text.as_bytes()),
            Err(e) => Attachment::binary(name, e.as_bytes()),
        }
    }

    /// Whether the item holds a file that is not text (`encoding` is set).
    pub fn is_binary(&self) -> bool {
        self.encoding.is_some()
    }

    /// The file's bytes: the text of a text item, the decoded `content` of a base64 item ([`AttachmentProblem::BadBase64`] when it does not
    /// decode). agentd writes these bytes, never the base64 text.
    pub fn bytes(&self) -> Result<Cow<'_, [u8]>, AttachmentProblem> {
        match self.encoding {
            None => Ok(Cow::Borrowed(self.content.as_bytes())),
            Some(AttachmentEncoding::Base64) => BASE64
                .decode(self.content.as_bytes())
                .map(Cow::Owned)
                .map_err(|_| AttachmentProblem::BadBase64),
        }
    }
}

/// The rule an attachment breaks. The words are the same in `ham`, control-api and agentd.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttachmentProblem {
    /// The name is not a plain file name (see [`valid_attachment_name`]).
    BadName,
    /// The name is one agentd writes beside the files (`INDEX.md`, `INDEX.json`; compared without case).
    ReservedName,
    /// Two attachments have one name (compared without case: the Mac folds case, the VM does not).
    DuplicateName,
    /// The attachment holds no byte. No check of this protocol returns it (a zero-byte attachment is valid since 1.91.0, issue 1432): these are
    /// the words a stage before this protocol answers an empty file with, and `ham` reads them to tell the user that such a stage needs an update.
    Empty,
    /// Read from a disk: the file is longer than a whole request can be (`max` is [`crate::direct::MAX_REQUEST_BYTES`]). [`check_attachments`] never
    /// returns it: the size of the request as a whole is judged by [`crate::direct::check_request`].
    TooLarge { bytes: usize, max: usize },
    /// Read from disks: the files named together are longer than a whole request can be. Not returned by [`check_attachments`] either.
    TooLargeTotal { bytes: usize, max: usize },
    /// `size` is not the length of the file's bytes.
    SizeMismatch,
    /// `sha256` is not the lowercase SHA-256 of the file's bytes.
    ShaMismatch,
    /// The `content` of a text item holds a NUL byte.
    Nul,
    /// The `content` of a base64 item is not standard base64 with padding (protocol 1.69.0).
    BadBase64,
    /// Read from a disk: the path is a link, a directory or another kind of entry.
    NotRegular,
    /// A file of `uploads` (issue 1146, protocol 1.74.0) is longer than S3 stores from one PUT (`max` is [`crate::direct::MAX_UPLOAD_BYTES`]).
    UploadTooLarge { bytes: u64, max: u64 },
    /// The `sha256` of a file of `uploads` is not 64 lowercase hex digits.
    BadSha256,
}

impl AttachmentProblem {
    /// A stable word for the problem (snake case), the same in every crate.
    pub fn code(&self) -> &'static str {
        match self {
            Self::BadName => "bad_name",
            Self::ReservedName => "reserved_name",
            Self::DuplicateName => "duplicate_name",
            Self::Empty => "empty",
            Self::TooLarge { .. } => "too_large",
            Self::TooLargeTotal { .. } => "too_large_total",
            Self::SizeMismatch => "size_mismatch",
            Self::ShaMismatch => "sha_mismatch",
            Self::Nul => "nul",
            Self::BadBase64 => "bad_base64",
            Self::NotRegular => "not_regular",
            Self::UploadTooLarge { .. } => "upload_too_large",
            Self::BadSha256 => "bad_sha256",
        }
    }
}

impl std::fmt::Display for AttachmentProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadName => write!(
                f,
                "has a name that is not allowed: a plain file name of at most {MAX_ATTACHMENT_NAME_BYTES} bytes that starts with a letter or a digit and holds only letters, digits, '.', '_' and '-'"
            ),
            Self::ReservedName => write!(
                f,
                "has a name that agentd uses for its index ({})",
                RESERVED_NAMES.join(" and ")
            ),
            Self::DuplicateName => write!(
                f,
                "has the name of another attachment (names are compared without case)"
            ),
            Self::Empty => write!(f, "is empty"),
            Self::TooLarge { bytes, .. } => write!(
                f,
                "holds {bytes} bytes; a request carries at most {}, so this file can never be sent",
                crate::direct_request::bound_words()
            ),
            Self::TooLargeTotal { bytes, .. } => write!(
                f,
                "the attachments together hold {bytes} bytes; a request carries at most {}",
                crate::direct_request::bound_words()
            ),
            Self::SizeMismatch => write!(f, "has a size that is not its file's length"),
            Self::ShaMismatch => write!(f, "has a sha256 that is not its file's"),
            Self::Nul => write!(f, "holds a NUL byte"),
            Self::BadBase64 => write!(
                f,
                "is marked base64 but its content is not standard base64 with padding"
            ),
            Self::NotRegular => write!(
                f,
                "is not a regular file (a link, a directory or another kind of entry)"
            ),
            Self::UploadTooLarge { bytes, max } => write!(
                f,
                "holds {bytes} bytes; a file larger than one request is uploaded, and one upload holds at most 5 GiB ({max} bytes), the most S3 stores from one PUT"
            ),
            Self::BadSha256 => write!(f, "has a sha256 that is not 64 lowercase hex digits"),
        }
    }
}

/// The first rule a set of attachments breaks, with the attachment it names (never its content; the name is cut and made printable).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentError {
    pub name: Option<String>,
    pub problem: AttachmentProblem,
}

impl std::fmt::Display for AttachmentError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.name {
            Some(n) => write!(f, "attachment {n:?} {}", self.problem),
            None => write!(f, "attachments: {}", self.problem),
        }
    }
}

impl std::error::Error for AttachmentError {}

impl AttachmentError {
    /// An error naming an attachment; the name is cut to 40 characters and every character that is not printable ASCII becomes `?`.
    pub fn new(name: Option<&str>, problem: AttachmentProblem) -> AttachmentError {
        AttachmentError {
            name: name.map(printable),
            problem,
        }
    }
}

fn printable(text: &str) -> String {
    let mut out: String = text
        .chars()
        .take(40)
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                '?'
            }
        })
        .collect();
    if text.chars().count() > 40 {
        out.push_str("...");
    }
    out
}

/// SHA-256 of `bytes` as lowercase hex.
fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Whether `name` is a plain file name: 1 to [`MAX_ATTACHMENT_NAME_BYTES`] bytes, the first a letter or a digit, the rest letters, digits,
/// `.`, `_` or `-`. A directory part, a leading dot or hyphen, a space and any non-ASCII character are refused.
pub fn valid_attachment_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= MAX_ATTACHMENT_NAME_BYTES
        && b[0].is_ascii_alphanumeric()
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

/// Whether `name` is one of [`RESERVED_NAMES`], compared without case.
pub fn is_reserved_attachment_name(name: &str) -> bool {
    RESERVED_NAMES.iter().any(|r| r.eq_ignore_ascii_case(name))
}

/// Checks a set of attachments and returns the first problem. Pure: it reads nothing but the items. No count and no size is judged here:
/// the request as a whole is held to [`crate::direct::MAX_REQUEST_BYTES`] by [`crate::direct::check_request`].
///
/// Order: each item in turn (name, reserved name, base64, size field, NUL of a text item, hash, duplicate name). The size and the hash judge the
/// file's bytes: the decoded `content` of a base64 item. A file of no byte is valid (protocol 1.91.0, issue 1432).
pub fn check_attachments(items: &[Attachment]) -> Result<(), AttachmentError> {
    let mut seen: std::collections::HashSet<String> =
        std::collections::HashSet::with_capacity(items.len());
    for a in items {
        let fail = |p: AttachmentProblem| Err(AttachmentError::new(Some(&a.name), p));
        if !valid_attachment_name(&a.name) {
            return fail(AttachmentProblem::BadName);
        }
        if is_reserved_attachment_name(&a.name) {
            return fail(AttachmentProblem::ReservedName);
        }
        let bytes = match a.bytes() {
            Ok(b) => b,
            Err(p) => return fail(p),
        };
        if a.size != bytes.len() as u64 {
            return fail(AttachmentProblem::SizeMismatch);
        }
        if !a.is_binary() && bytes.contains(&0) {
            return fail(AttachmentProblem::Nul);
        }
        if a.sha256 != sha256_hex(&bytes) {
            return fail(AttachmentProblem::ShaMismatch);
        }
        if !seen.insert(a.name.to_ascii_lowercase()) {
            return fail(AttachmentProblem::DuplicateName);
        }
    }
    Ok(())
}
