//! `/v1` handler behind the public API Gateway: the caller is the IAM
//! principal from the request context, and every run route under `/v1/runs/` checks it against the run's owner (the operator's read
//! of every run, `GET /v1/admin/runs` and `GET /v1/admin/runs/{runId}`, checks the operator principals instead; issue 1361).
//! `direct` and `direct_models` are the direct run's `POST /v1/direct/runs` and its static model list
//! (`engine/catalog/models.json`); `controls` holds the cancel of a run and the answer to a stuck run's question (`input` holds the pieces of that answer that need no store); `cost` prices a run's token usage (W10) for
//! `GET /v1/runs/{runId}`, and `costs` sums it over the caller's runs by run, model and day for `GET /v1/costs` (issue 21). `chat_events` reads a run's events forward or from the end (`tail`, `before`) with the user's answers;
//! `run_index` keeps the owner-keyed search item that `GET /v1/runs` joins to its rows (title, model, last activity) and filters on; `snapshot`
//! is the download URL of the work in progress; `messages` is the owner's side of message control,
//! over the `message-ledger` crate. `head` is the commit a finished run delivered, read from the
//! verified bundle's header. `transcript` reads a run's stored conversation and
//! `search` the bounded chat-content index; `cursor` is the opaque position token the first issues and the second mints for a hit.
//! `tags` is the edit of a run's tags: `POST /v1/tags/edit` changes the two lists the person owns on the run's search item.
//! `tag_synonyms` is the caller's tag synonyms: `GET /v1/tags/synonyms` pages through them, and a tag edit asks run-session to
//! write the synonyms of the tags it added with one asynchronous invoke.
//! `retry` is the start of a blocked run again: `POST /v1/runs/{runId}/retry` reads the run's stored request and starts a new run with the
//! same bytes, linked to the blocked one; `direct` holds the checks and the write that it shares with a fresh start.
//! `resume` is the continuation of a run that stopped delivered, `paused` or `stalled`: `POST /v1/runs/{runId}/resume` starts a follow-up
//! run from the code the stopped run delivered, with the stopped run's request and a continuation paragraph on the prompt.
//! `admission` is the look at the stage's deploy lock before a run is created: a stage that is being updated answers a start with 409
//! `stage-updating` and `Retry-After`.
//! `stage_reads` wraps the execution client of the Lambda (issue 1329): the start's Parameter Store reads (the deployment, the Instances runtime
//! parameter, the deploy lock) are tried again with jittered backoff inside the request and kept briefly in the container.
//! `stage_values` sits under it (issue 1329, part c): on a stage whose deploy wrote the variable `HAMH_STAGE_DEPLOYED` the deploy-only values come
//! from that variable and the deploy lock from the harness table item `STAGE#deploy-lock`, so a start makes no Parameter Store call.
//! `stage_start` builds both from the function's environment at the start of a container (`main.rs` calls it).
//! `test_account` is the stage's test-account access for a run: the read of `TEST_ACCOUNT_AUTHORITY` and the checks of a start
//! that asks for it with `testAccount: true` (an operator principal on a stage with the authority; never a series).
//! `version` is the backend's version (the root `VERSION` file that `build.rs` embeds) with the header that carries it on every answer;
//! `version_check` is the shape check `build.rs` shares with the library.
//! `signer` is the credentials provider of the download links of a run's deliverables and evidence (issue 54): the role `DownloadSigner`,
//! assumed and kept in the process, whose credentials have an expiry the answer can name.

pub mod admission;
pub mod aws;
pub mod body;
pub mod chat_events;
pub mod controls;
pub mod cost;
pub mod costs;
pub mod cursor;
pub mod decisions;
pub mod direct;
pub mod direct_models;
pub mod handler;
pub mod head;
pub mod ids;
pub mod input;
pub mod lambda;
pub mod limits;
pub mod messages;
pub mod pinned_protocol;
pub mod prompt_help;
pub mod quota;
pub mod repo_names;
pub mod resume;
pub mod retry;
pub mod review_head;
/// Issue 763: `POST /v1/runs/{runId}/decision` and `GET /v1/risk/calibration`.
pub mod risk_decision;
pub mod run_index;
pub mod search;
pub mod signer;
pub mod snapshot;
pub mod stage_failed;
pub mod stage_reads;
pub mod stage_start;
pub mod stage_values;
pub mod tag_synonyms;
pub mod tags;
pub mod test_account;
pub mod transcript;
pub mod version;
pub mod version_check;
pub mod watch_ack;
