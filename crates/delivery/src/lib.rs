//! Delivery: the
//! three Lambdas that turn a verified head into a pull request and a zip.
//!
//! - `repo-gateway`, the only holder of git write access: `stage`, `new-repo`, `push-pr`.
//! - `bundle-validator` (no secrets): branch, path, workflow, buildspec, engine-config, size,
//!   gitleaks and third-party-copy checks over `base..head`, and the record of what a passing delivery changed (`changes`).
//! - `packager` (no secrets): the zip with `MANIFEST.sha256` and SHA-256 metadata; for a delivery from a saved copy of the
//!   work tree it also says which files of the copy differ from the engine's last commit (`copy_differs`), and for a head the end of a
//!   session committed it names what that commit took in (`end_commit`, issue 1259; `push-pr` names it in the pull request description).
//!   EVIDENCE.md and the pull request description list what the run kept under `.ham/held-back/` (`held_back`, issue 1319), and the
//!   lockfiles of the head that name the session's package proxy.
//!
//! Handlers are independent of the Lambda event types; CodeCommit, S3 and DynamoDB sit behind
//! traits, and `git` and `gitleaks` run as child processes.

pub mod aws;
pub mod bundle;
pub mod changes;
pub mod checks;
pub mod codecommit_reads;
pub mod copy_differs;
pub mod credential;
pub mod earlier;
pub mod end_commit;
pub mod error;
pub mod export;
pub mod files;
pub mod follow_up;
pub mod gateway;
pub mod git;
pub mod git_tries;
pub mod glob;
pub mod held_back;
pub mod lambda;
pub mod outgoing;
pub mod packager;
pub mod ports;
pub mod pr_check;
pub mod proxy_lockfiles;
pub mod repo_names;
pub mod rewrite;
pub mod risk;
pub mod risk_model;
pub mod third_party;
/// The throttles of CodeCommit: the push-pr wait of issue 1413 for a throttled CreatePullRequest (the push is `git_tries`' alone,
/// issue 1430) and the planning classifier of issue 1395, which turns a throttle at planning into `Throttled`.
pub mod throttle;
pub mod validator;
