//! The Codex arm of agentd, part 1: what agentd writes and sets before Codex starts, so that a Codex session talks to Bedrock only, through the
//! run's per-session credentials, unattended, with nothing a repository can change. Each fact below was read in that binary or that adapter
//! (`codex debug prompt-input`, which makes no network call, with a scratch `CODEX_HOME`); a later pair is read again before its pin moves.
//!
//! `config` writes `$CODEX_HOME/config.toml` before every launch and reads its switches back; `launch` is the engine's last word on its
//! environment. Part 2 adds the rows of the engine tables that judge a Codex run while it works and when it stops (the tool and
//! title table of `super::tools`, the goal loop of `super::goal`, [`TOOL_IDLE_S`] for `super::watchdog`, the content-filter stop and the
//! command time limit of `super::config` and `super::direct`, the name of `super::direct::engine_label`) and the tool server's entry with
//! its tool timeout in `config`.
//!
//! Where `CODEX_HOME` is: `<data dir>/codex`, the folder `codex` of the session's data folder (`<data root>/<run>/direct/data`, on the
//! machine's root volume), where the other engines keep their state too. The copies of the work hold the work tree only: a copy while the
//! engine works is `git add -A` of `<workspace root>/<run>/direct/repo` (`crate::direct::snapshot`), and the read-back of a stopped session
//! copies that same folder from its storage (`crate::direct::recover`, step 1); none of them holds the data folder. So `CODEX_HOME` is never in
//! a copy, a commit or a bundle, and Codex's own SQLite state (`state_5.sqlite`, the rollouts under `sessions/`) stays off the session
//! storage, where a SQLite cache was seen to crash (the mypy cache, `crates/agentd/AGENTS.md`). The threads stay for every start of the engine
//! on the same machine (a restart of the engine, a second invocation of the session), which is what `session/load` needs; a new session of the
//! run starts on a new machine from the copy of the work and a new thread, as for the other engines.

pub mod config;
pub mod launch;

use std::path::{Path, PathBuf};

pub const ENGINE: &str = "codex";

/// The folder of `CODEX_HOME` in the session's data folder.
pub const HOME_DIR: &str = "codex";

/// `CODEX_HOME` of a session whose data folder is `data_dir`.
pub fn home(data_dir: &Path) -> PathBuf {
    data_dir.join(HOME_DIR)
}

/// The lock layer the image installs (`images/worker-python/codex/requirements.toml`), root's and read-only: Codex reads it at each start and answers
/// no session when it cannot. It holds switches and no secret.
pub const LOCK_LAYER: &str = "/etc/codex/requirements.toml";

/// The Codex binary the adapter starts when the profile names none (`CODEX_PATH`; the adapter's own default is `codex` on `PATH`).
pub const DEFAULT_CODEX_PATH: &str = "/opt/harness/bin/codex";

/// How long a tool call may run with Codex sending no line at all before agentd gives up on it, in seconds (`super::watchdog`). One Codex
/// call may be quiet for a whole hour on its own (read in the pinned 0.172.0 binary: the bundled `awaiter` role allows a background terminal
/// of `3600000` ms, and the multi-agent `wait` runs up to its own `max_wait_timeout_ms`), so a limit of exactly an hour could end such a call
/// as stuck at the moment it would have ended by itself (X10). An hour and a half leaves that call its hour and still ends a call that
/// hangs; a session that is recorded can move it. `AGENTD_DIRECT_TOOL_IDLE_S` replaces it (`super::watchdog`).
pub const TOOL_IDLE_S: u64 = 5_400;

/// The variables no Codex launch carries, whoever set them: Codex takes `AWS_BEARER_TOKEN_BEDROCK` before the AWS SDK's chain, and an
/// `OPENAI_API_KEY` or `CODEX_API_KEY` in place of the provider (AWS's sample 06 strips these three). The profile `agent` of `config.toml` is
/// the only source of credentials (root invariant 2). `AWS_PROFILE` is not removed: the launch sets it to that same profile
/// (`launch::finalize_env`), so the AWS CLI and the SDKs of the commands the model runs get the run's per-session credentials through its
/// `credential_process`, as under the other engines (the emitted AWS config holds `[profile agent]` only, no default profile).
pub const REMOVED_ENV: [&str; 3] = [
    "AWS_BEARER_TOKEN_BEDROCK",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
];
