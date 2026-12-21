//! Files of the user's own that are larger than one request (issue 1146, protocol 1.74.0).
//!
//! `ham ... --attach <file>` sends a file inside the start request while it fits ([`crate::direct::MAX_REQUEST_BYTES`]). A file that does not fit
//! is listed in the `uploads` member instead, with its name, size and SHA-256, and `ham` puts its bytes into the run's own input before the run
//! starts: [`crate::store::s3::upload_key`] (`runs/<run>/input/upload/<name>`). The stage starts the run only when every listed file is there; until
//! then its answer to the start names the one file it waits for in `upload` ([`UploadTarget`]): a presigned PUT whose signed headers fix the length,
//! the SHA-256 and that the object is new. `ham` PUTs that file and sends the same start again with the same Idempotency-Key.
//!
//! agentd reads each file with the run's own credentials, checks its size and SHA-256, and places it read-only beside the other attachments, with the
//! same rows in the attachments index. Nothing of it is in the work tree, so nothing of it reaches a saved copy, the zip or a pull request.
//!
//! [`check_uploads`] is the one check of `ham`, control-api (400 `invalid-attachments`) and agentd. One file holds at most [`MAX_UPLOAD_BYTES`],
//! the most S3 stores from one PUT, and may hold no byte (protocol 1.91.0, issue 1432). There is no count of its own: the request as a whole is held to [`crate::direct::MAX_REQUEST_BYTES`].

use crate::direct_attachments::{
    Attachment, AttachmentError, AttachmentProblem, is_reserved_attachment_name,
    valid_attachment_name,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

/// The most bytes one file of `uploads` holds: 5 GiB, the largest object S3 stores from one PUT ("Upload an object in a single operation ...
/// With a single PUT operation, you can upload a single object up to 5 GB in size", Amazon S3 User Guide, Uploading objects).
pub const MAX_UPLOAD_BYTES: u64 = 5 * 1024 * 1024 * 1024;

/// One file of `uploads`: what `ham` puts at [`crate::store::s3::upload_key`] before the run starts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Upload {
    /// The file's own name, by the rule of an attachment's name.
    pub name: String,
    /// The file's length in bytes, 0 to [`MAX_UPLOAD_BYTES`] (0 since protocol 1.91.0, issue 1432).
    pub size: u64,
    /// The lowercase hex SHA-256 of the file's bytes.
    pub sha256: String,
}

impl Upload {
    /// The SHA-256 in standard base64, the form of S3's `x-amz-checksum-sha256` header; `None` when `sha256` is not 64 lowercase hex digits.
    pub fn sha256_base64(&self) -> Option<String> {
        let hex = self.sha256.as_bytes();
        if hex.len() != 64 || !hex.iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
            return None;
        }
        let digits = |c: u8| match c {
            b'0'..=b'9' => c - b'0',
            _ => c - b'a' + 10,
        };
        let bytes: Vec<u8> = hex
            .chunks(2)
            .map(|pair| digits(pair[0]) << 4 | digits(pair[1]))
            .collect();
        Some(BASE64.encode(bytes))
    }
}

/// The one file the stage still waits for, in the answer to a start (`StartRunResponse.upload`): a presigned PUT of
/// [`crate::store::s3::upload_key`]. The client sends exactly `headers` with the file's bytes as the body; they are signed, so S3 refuses
/// another length, another SHA-256 and an object that is already there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct UploadTarget {
    /// The file's name, as the request lists it.
    pub name: String,
    /// The presigned URL.
    pub url: String,
    /// The headers to send, with lowercase names.
    pub headers: BTreeMap<String, String>,
    /// When the URL stops working (RFC 3339).
    pub expires_at: String,
}

/// The one check of `uploads`, with the attachments of the same request: each item in turn (name, reserved name, size, hash; a size of 0 is valid since protocol 1.91.0, issue 1432), then a name
/// used twice among the uploads and the attachments together (compared without case). The first problem names the item.
pub fn check_uploads(items: &[Upload], attachments: &[Attachment]) -> Result<(), AttachmentError> {
    let mut seen: HashSet<String> = attachments
        .iter()
        .map(|a| a.name.to_ascii_lowercase())
        .collect();
    for u in items {
        let fail = |p: AttachmentProblem| Err(AttachmentError::new(Some(&u.name), p));
        if !valid_attachment_name(&u.name) {
            return fail(AttachmentProblem::BadName);
        }
        if is_reserved_attachment_name(&u.name) {
            return fail(AttachmentProblem::ReservedName);
        }
        if u.size > MAX_UPLOAD_BYTES {
            return fail(AttachmentProblem::UploadTooLarge {
                bytes: u.size,
                max: MAX_UPLOAD_BYTES,
            });
        }
        if u.sha256_base64().is_none() {
            return fail(AttachmentProblem::BadSha256);
        }
        if !seen.insert(u.name.to_ascii_lowercase()) {
            return fail(AttachmentProblem::DuplicateName);
        }
    }
    Ok(())
}
