//! File digests and per-invocation scratch directories.

use crate::error::DeliveryError;
use ham_core::download::sha256_of_reader;
pub use ham_core::request::hex;
pub use harness_protocol::direct::sha256_hex;
use std::path::Path;

/// SHA-256 (hex) and size of a file, read in 1 MiB chunks.
pub fn sha256_file(path: &Path) -> Result<(String, u64), DeliveryError> {
    let mut f = std::fs::File::open(path)?;
    Ok(sha256_of_reader(&mut f)?)
}

/// A scratch directory under `root`, removed when dropped (Lambda keeps `/tmp` across warm
/// invocations).
pub fn scratch(root: &Path, prefix: &str) -> Result<tempfile::TempDir, DeliveryError> {
    std::fs::create_dir_all(root)?;
    Ok(tempfile::Builder::new().prefix(prefix).tempdir_in(root)?)
}
