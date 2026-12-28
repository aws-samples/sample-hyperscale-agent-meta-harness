//! The repository-name rule of a stage ([`ham_core::repo_names`]) and the prefix its default entry had in the earlier release.

pub use ham_core::repo_names::{DEFAULT_ENTRY, RepoNames};

/// The prefix of the default rule before the rename to `hamh-e2e-`. Repositories the earlier release made keep it.
pub const EARLIER_DEFAULT_PREFIX: &str = "cah-e2e-"; // COMPAT-CAH-DATA
