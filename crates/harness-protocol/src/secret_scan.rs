//! The rules of every secret scan the harness runs (issue 1342): gitleaks' default rules plus two allowlists aimed at the generic rule
//! alone, for an API operation name and a pagination cursor, the test text of a fake service that the generic rule read as a key.
//!
//! The delivery's commit scan and its scan of outgoing texts (`delivery::validator::Gitleaks`) and agentd's scan of the files its end
//! commit adds (`agentd::leave_out`) write [`RULES_TOML`] into the scan's own empty working directory as [`RULES_FILE_NAME`] and pass
//! `--config=<that file>` to the pinned gitleaks. The bytes travel inside the binaries. The module has no wire type and no schema.

/// The rules file (`secret_scan.toml` beside this module): `[extend] useDefault = true` and `[[allowlists]]` entries, each with
/// `targetRules = ["generic-api-key"]`; no `[[rules]]` table and no global allowlist.
pub const RULES_TOML: &str = include_str!("secret_scan.toml");

/// The name each scan gives the rules file in its working directory. It is not `.gitleaks.toml`, the name gitleaks looks for in the
/// scanned source, so only `--config` makes gitleaks read it.
pub const RULES_FILE_NAME: &str = "harness-secret-scan.toml";
