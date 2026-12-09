//! The record of one toolchain in the stage's store (issue 1188): `archives/<sha256>.json`, one JSON object of at most 16 KiB with exactly
//! the keys of the contract, written as `json.dumps(record, sort_keys=True, separators=(",", ":"))` and a newline. A record is accepted only
//! when its bytes are exactly that line again ([`Record::line`]), so no other spelling, no extra key and no free text gets through.

use crate::toolchains::unpack::{MAX_PATH_BYTES, MAX_SEGMENT_BYTES, MAX_SEGMENTS};
use serde_json::Value;

/// The most bytes a record may have.
pub const MAX_RECORD_BYTES: usize = 16 * 1024;
/// The largest archive a record may name (5 GiB).
pub const MAX_ARCHIVE_BYTES: u64 = 5_368_709_120;
/// The most bin directories a record may name.
pub const MAX_BIN: usize = 8;
/// The keys of a record, in the order the writer sorts them.
const KEYS: [&str; 9] = [
    "bin",
    "bytes",
    "files",
    "members",
    "name",
    "schema",
    "sha256",
    "tarBytes",
    "unpackedBytes",
];

/// One record, checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub name: String,
    pub sha256: String,
    /// The archive's size.
    pub bytes: u64,
    /// Every byte of the decoded stream.
    pub tar_bytes: u64,
    /// The sizes of all regular files, a hard link at full size.
    pub unpacked_bytes: u64,
    /// Every tar entry of the four kinds.
    pub members: u64,
    /// Regular files plus hard links.
    pub files: u64,
    /// Plain relative paths of directories of the archive.
    pub bin: Vec<String>,
}

/// `^[a-z0-9][a-z0-9._-]{0,63}$`.
pub fn valid_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-')
        })
}

/// 64 lowercase hex digits.
pub fn valid_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

/// A plain relative path of a directory: the archive's path rules, with no "./", no trailing slash and no empty segment. ASCII only, as the
/// fill writes it: `json.dumps` writes any other character as an escape that is not [`Record::line`].
pub fn valid_bin(path: &str) -> bool {
    !path.is_empty()
        && path.is_ascii()
        && path.len() <= MAX_PATH_BYTES
        && path.split('/').count() <= MAX_SEGMENTS
        && path.split('/').all(|s| {
            !s.is_empty()
                && s != "."
                && s != ".."
                && s.len() <= MAX_SEGMENT_BYTES
                && !s.contains('\\')
                && !s.chars().any(char::is_control)
        })
}

impl Record {
    /// The record's one line: sorted keys, no spaces, a newline.
    pub fn line(&self) -> String {
        let mut m = serde_json::Map::new();
        m.insert("bin".into(), Value::from(self.bin.clone()));
        m.insert("bytes".into(), Value::from(self.bytes));
        m.insert("files".into(), Value::from(self.files));
        m.insert("members".into(), Value::from(self.members));
        m.insert("name".into(), Value::from(self.name.clone()));
        m.insert("schema".into(), Value::from(1));
        m.insert("sha256".into(), Value::from(self.sha256.clone()));
        m.insert("tarBytes".into(), Value::from(self.tar_bytes));
        m.insert("unpackedBytes".into(), Value::from(self.unpacked_bytes));
        // serde_json's map is ordered by key (the workspace does not switch on `preserve_order`): the writer's `sort_keys`.
        let mut s = Value::Object(m).to_string();
        s.push('\n');
        s
    }

    /// The record of `bytes` for the toolchain `digest`. The words name the rule, never the record's text.
    pub fn parse(bytes: &[u8], digest: &str) -> Result<Record, String> {
        if bytes.len() > MAX_RECORD_BYTES {
            return Err(format!("it holds more than {MAX_RECORD_BYTES} bytes"));
        }
        let one_object = || "it is not one JSON object".to_string();
        let v: Value = serde_json::from_slice(bytes).map_err(|_| one_object())?;
        let Value::Object(m) = &v else {
            return Err(one_object());
        };
        if m.len() != KEYS.len() || KEYS.iter().any(|k| !m.contains_key(*k)) {
            return Err("its keys are not the contract's".into());
        }
        if m["schema"].as_u64() != Some(1) {
            return Err("its schema is not 1".into());
        }
        let num = |k: &str| {
            m[k].as_u64()
                .ok_or_else(|| format!("{k} is not a whole number"))
        };
        let name = m["name"].as_str().unwrap_or_default().to_string();
        if !valid_name(&name) {
            return Err("its name is not a plain lowercase name".into());
        }
        let sha256 = m["sha256"].as_str().unwrap_or_default().to_string();
        if sha256 != digest {
            return Err("it names another SHA-256".into());
        }
        let size = num("bytes")?;
        if !(1..=MAX_ARCHIVE_BYTES).contains(&size) {
            return Err(format!(
                "its bytes are not between 1 and {MAX_ARCHIVE_BYTES}"
            ));
        }
        let Some(bin) = m["bin"].as_array() else {
            return Err("bin is not a list".into());
        };
        if bin.len() > MAX_BIN {
            return Err(format!("bin names more than {MAX_BIN} directories"));
        }
        let mut dirs = Vec::new();
        for b in bin {
            match b.as_str() {
                Some(p) if valid_bin(p) => dirs.push(p.to_string()),
                _ => return Err("bin names a path that is not plain and relative".into()),
            }
        }
        let r = Record {
            name,
            sha256,
            bytes: size,
            tar_bytes: num("tarBytes")?,
            unpacked_bytes: num("unpackedBytes")?,
            members: num("members")?,
            files: num("files")?,
            bin: dirs,
        };
        if r.line().as_bytes() != bytes {
            return Err("it is not written in the contract's one line".into());
        }
        Ok(r)
    }
}
