# crates/aws-error-text

## Purpose

The one source of the words of an AWS SDK error (issues 1463 and 1465). A person reads the short text: in a run's reason, an event, an API answer or a command's message. The log gets the whole text.

## Ownership

`crates/AGENTS.md` owns this crate. Its users are dispatcher (which re-exports `error_text`, `sdk_error_text` and `MESSAGE_CHARS` under `dispatcher::aws`), run-session, control-api, delivery, message-ledger, worker-api and ham-e2e. No crate of agentd's closure depends on it, so the worker image key moves only through the root `Cargo.toml` and `Cargo.lock`.

## Local Contracts

- Pure: no I/O, no clock, no print. The caller prints the log line on its own crate's log stream.
- `error_text(&dyn Error)`: the `Display` text of the error and of each `source()`, trimmed, joined with ": ". A link that is empty or already in the text is left out. An `ErrorMetadata` link (an error code the SDK's model does not name) gives its message alone. No `Debug` view is written.
- `sdk_error_text(&SdkError<E, HttpResponse>)`: `error_text` plus ` (HTTP <code>)` after the first message. A reply gets it when it names no code (`code()` is none), or when it names an unmodeled code and its status is 429 or 5xx. A modeled code gets no status note; that includes a modeled 429 without a throttle word. A request that was never sent (a construction failure) has no reply and no status.
- A modeled error shows its shape name (`service error: ResourceNotFoundException: <message>`). An unmodeled one shows `unhandled error (<code>)`.
- `MESSAGE_CHARS` (500) bounds the SDK part of every AWS error text a person reads. A wrapper's own prefix (`<op>: `, `CodeCommit <op>: `) comes on top. A longer text keeps its first 497 characters, cut on a character boundary, and ends with "...". The doc comment of the constant gives the reason for 500.
- `whole_text(e)`: `DisplayErrorContext`, which holds the SDK's debug view of the error and, for a service error, the raw reply. It is for the log only.
- `error_line(detail)`: `{"warning":"aws-error","detail":<detail>}`, the one shape of the log line. `detail` is the `whole_text` of the error.
- Dependencies: `aws-smithy-runtime-api` (the workspace's `client` and `http-1x` features), `aws-smithy-types` and `serde_json`; nothing else.

## Work Guidance

- A crate that shows an AWS SDK error to a person calls `sdk_error_text` (or `error_text` for an error that is no `SdkError`). It prints `error_line(&whole_text(&e))` once where it returns the error. It prints no line where it drops or recovers the text.

## Verification

```bash
cargo build --locked -p aws-error-text
cargo nextest run --locked -p aws-error-text --test all
```

`tests/i1465_aws_error_text.rs` builds real DynamoDB SDK errors over recorded replies (`StaticReplayClient`, no network).

## Child DOX Index

None.
