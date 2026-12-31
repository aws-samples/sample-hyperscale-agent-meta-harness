# crates/worker-api

## Purpose

The Lambda behind the private `/internal` API:
`/internal/creds` re-mints `harness-worker-session` credentials after the role-session, runtime
session, goal and nonce checks; `/internal/heartbeat`, `/internal/turn-complete` and
`/internal/events` record worker progress.

## Ownership

Owned by `crates/AGENTS.md`. Deployed by the control stack (`infra/lib/stacks/control.ts`) as
`hamh-<stage>-worker-api`, arm64, built with `cargo lambda build --release --arm64`.

## Local Contracts

- Issue 1527: a test report that runs after its turn-complete. `turn-complete` with `reportFollows` (kept only from a call that proved the run's completion key) sets `reportOpen` on the Agent item
  (`Store::open_report`) before the run machine is told. `POST /internal/report-complete` needs that key too; it writes the record and the end on the Turn item (`Store::end_report`) and only then
  looks for the token of the state that waits. run-session stores the token before it reads the end, so one of the two always sees the other: keep both orders. Heartbeats go to the report's token
  first. `creds::decide` mints for a delivered run only while `reportOpen` is set and the binding is not revoked, and the route refuses once the Turn item holds the end of the report (issue 1541): a
  wake-up that failed leaves the revocation to the 600 s of the wait.
- The caller is taken from the API Gateway IAM identity (`requestContext.identity.userArn`), never
  from the body; the body's run and agent must equal the caller's `<run>.<agent>` session name.
- Re-mint only for an unrevoked, bound agent whose `runtimeSessionId` matches, whose root goal is
  active (or delivered while its report is open, as above) and whose current nonce matches; the nonce rotates by a conditional write, so a replayed
  nonce fails. Tags, source identity, session policy and the 3600 s duration are reproduced.
- Denials return 403 with an `ApiError` that never echoes a nonce or credential.
- `/internal/events` stores the batch through its shard's one append point:
  a consistent GetItem of the shard head `#HEAD` (or, without one, `LAST` and `BASE` from the
  newest stored key), the stored ids among the offered ones (two range queries, an id or its `#MINT#` pointer), then one TransactWriteItems per
  chunk of at most 99 events: the head update conditioned on its `SEQ` and one create-only put per event carrying its store-assigned `SEQ`.
  A head that another writer moved is read again and the rest planned again. What a reader can see is always a prefix of the shard in `SEQ`
  order, and a failure stops the batch (agentd requeues all of it; a retry drops the stored prefix as duplicates). The whole batch is
  classified before the first chunk: a batch that holds an event below the shard's largest stored id and no stored event is refused whole
  with nothing written (`StoreError::Behind`, 409 `event-behind-shard`); once an event of the batch is stored (a retry, a later chunk after a
  race) the behind ones are re-minted with `#MINT#` pointers and the answer is success; a re-minted event whose inline payload names its
  offered id as `requestId` (a question) names the new id (`remint_request_id`), so control-api can admit an answer. The 200 answer then
  names the id each re-minted event of the batch is stored under, by the id agentd gave (the typed member `EventsBatchResponse::reminted`,
  protocol 1.91.0 or later, from `Store::put_events_reminted`; a retry finds an earlier re-mint by its pointer's `ID`), so agentd maps an
  answer to the stored id onto its open window; an answer that re-minted nothing is unchanged (so is the answer to a run on an image without the refusal's handling, below): the member is left out when it is empty. A run whose Run item
  records an image protocol up to `REFUSAL_AFTER_PROTOCOL`, or none (`run_takes_refusal`, issue 1247's `imageProtocol`; `REFUSAL_AFTER_PROTOCOL`
  is the protocol of release 5.75's images, and the images that handle the refusal have a newer one), gets no refusal: its behind events are stored without `SEQ`, one create-only PutItem each, and the rest appended, as the
  earlier release stored them; a run without a Run item keeps the refusal. A backlog of 2,000 events is 21 transactions. The
  earlier one-event-per-`BatchWriteItem` path and `SEQUENTIAL_EVENTS_MAX` are gone. `shard_tail` is bounded at
  `SK >= "0"`, so the head and the pointers are never the tail. Tests: `tests/i309_append.rs`, `tests/d309qfix_append.rs`, `tests/d309qfixfix_append.rs`, `tests/d309qfixfixfix_append.rs` (with the DynamoDB stand-in
  `tests/i309_support/`, which the run-session and control-api tests share), `tests/aws_adapters.rs`.
  After storing, it returns the agent's undelivered `CTRL#<agent>#` items;
  a
  batch with `takeControls: false` (a turn's final flush) takes none, and a control read failure
  leaves them queued and is logged (`handle_logged` diagnostics, one JSON line each). The role
  needs `dynamodb:Query` for it.
- Table actions: worker-api's table actions are GetItem, UpdateItem, BatchWriteItem, Query and PutItem. PutItem is on the event partitions only: IAM authorizes the event puts of the append point's transactions as PutItem,
  and `put_unsequenced` stores a behind event of a run on an older worker image with one create-only PutItem. The role has no other PutItem and no DeleteItem statement, but two of its actions also make items:
  BatchWriteItem can put and delete items in a batch, and UpdateItem creates an item when no item has its key. So IAM lets the role make any item of the table and remove one by a batch. The code no longer calls
  BatchWriteItem; the role keeps it for this release, because a worker-api of the earlier release stores events with it until the deploy replaces it. No route of worker-api creates a message item: what keeps agentd's side
  from making a message is the code of these routes, not IAM.
- Turn output: a turn-complete whose `bundleUri` is not exactly agentd's key for the caller and this
  turn, `s3://<HARNESS_BUCKET>/runs/<run>/agents/<agent>/turns/<turn>/bundle`, or that carries any `snapshotUri` (no
  producer writes one), is denied 403 `foreign_bundle` before anything is recorded or sent to Step Functions. The engine
  holds the session's credentials and can post turn-complete itself; a bundle at another key would become the run's head
  and reach delivery. A turn with no bundle passes. `HARNESS_BUCKET` is the stage's harness bucket
  (`infra/lib/stacks/control.ts`); an empty or missing value stops the Lambda at start.
- Completion key: the engine holds the session credentials and could post `/internal/events` and `/internal/turn-complete` itself, with the accepted bundle key after planting a bundle there. Both routes therefore need the header `x-hamh-completion-key` (`harness_protocol::store::COMPLETION_KEY_HEADER`, read by `lambda::to_internal` into `InternalRequest.completion_key`). The key is `CredsBinding::completion_key(first nonce)`: run-session and agentd derive it, the Agent item stores only `CredsBinding.completion_key_sha256`, and `handler::route_request` compares them (`CredsBinding::check_completion_key`, a comparison that does not stop at the first different byte) for the run and agent of the caller's IAM session, before the body is parsed, an event is written, a turn is recorded or `SendTaskSuccess` is called. A missing or wrong key, and a stored hash that is not a hash, are 403 `completion_key`. An item that names no hash (written before this version) and a run with no Agent item leave the route as it was. The heartbeat, the credential refresh and the message routes do not read the key. The key does not authenticate the objects agentd uploads: the engine's credentials can still overwrite them before delivery reads them. Tests: `tests/handler.rs` (`b593_*`), `crates/harness-protocol/tests/b593_completion_key.rs`.
- Output pins: the key check of `route_request` says whether the call proved the run's key for an Agent item whose `creds.outputPinsRequired` is true. `turn_complete` keeps `TurnCompleteRequest.outputPins` only then, after
  `OutputPins::validate`; a member that is not well formed is 400 `bad_output_pins` and changes nothing, and a member on any other call (a run that does not require it, an item with no key) is dropped before `SendTaskSuccess`, so the state
  never holds a record the engine could have written. A required run's call with no `outputPins` is accepted (agentd stored no object); `plan-delivery` reads that as a session with no record. `tests/handler.rs` (`b759_*`).
- Dispatched turns: when `TURN#<agent>#<n>` carries a task-token ciphertext and no
  `endedAt`, `/internal/turn-complete` decrypts it with KMS under the context `{run, agent, turn}`
  of the caller and calls `SendTaskSuccess` with the request as output (telemetry, no verdict),
  then sets `endedAt`; a repeat sends nothing. A closed task (TaskTimedOut, TaskDoesNotExist,
  InvalidToken, a ciphertext bound to another turn) is accepted and logged; any other callback
  failure is 503 and leaves the turn open. `/internal/heartbeat` sends `SendTaskHeartbeat` for the
  open turn and never fails on it. Without a token both only record.
- Shard tail: the answer of a
  plain heartbeat that worker-api records carries `shardTail`, the newest stored event id of the caller's own shard (`EVT#<run>#<shard>` with the
  shard of the caller's agent, both from the IAM session, never from the body). The read is one consistent `Query` of that partition, newest sort
  key first, `Limit` 1, projecting `SK`; the role's `dynamodb:Query` covers it. An empty shard leaves the member out (`{"ok":true}` as before); a
  failed read is a diagnostic and leaves it out; a heartbeat refused before it is recorded reads no shard. agentd seeds its event id
  generator with it before the first event of a session (`crates/agentd/AGENTS.md`, event ids). The cost is accepted: every plain heartbeat
  (agentd's flusher sends one every 60 s per session by default) runs this one-item Query, and a failed read logs one line, though only the
  first heartbeat of a session uses the answer (agentd's flusher drops the body). Reading only on request would need a request member and
  would change what `tests/i308_shard_tail.rs` asserts of every plain heartbeat.
- Live usage (issue 1335, protocol 1.90.0 or later; `Store::record_live_usage`, `DynamoStore::record_live_usage`; tests `tests/i1335_live_usage.rs`):
  a plain heartbeat that passed every check and carries `usage` is kept as the Turn item's `liveUsage`, after `record_heartbeat` and
  `turn_alive` and joined with the shard-tail read (`tokio::join!`), so it adds no step in series. The write is one conditional UpdateItem
  of `TURN#<agent>#<turn>` (`SET #l = :l`) that holds only while the item exists, has no `usage`, `endedAt` or `lostAt`, and has no
  `liveUsage` or one whose four counts are each at most the new one's (all four must be no lower: a per-count maximum would store a figure
  nobody reported); a failed condition is `Ok`. No bound or clamp on the counts. The ending path, a stale and a fenced generation write
  none; a failed write logs `heartbeat turn <n>: live usage not stored: <e>` and the answer is the same 200 body. The bound: at most one
  UpdateItem per plain heartbeat for this figure, and one for its sums by model (below). The trait's default keeps nothing, so the fakes need no change.
- Usage by model: the sums of a
  heartbeat that carries `usage`, and of a turn-complete, are written as the Turn item's `usageByModel`, one UpdateItem each. A heartbeat's are written
  together with its figure under the condition of `liveUsage` above (`aws::while_live`), so a heartbeat that lands late lowers neither. Sums out of `usage_by_model_ok` and a failed write are one line in the log and never fail
  the call. The turn-complete's output, the state of the run, does not carry them.
- Usage: a turn-complete that carries the engine-reported `usage` sets it on
  `TURN#<agent>#<n>` (`SET #u = :u` with `attribute_exists(PK)`; a turn without an item is left alone) after recording the turn as complete on the Agent item
  and before the callback; a failed write is a 503, so agentd's retry records it. control-api prices these for
  `GET /v1/runs/{runId}`.
- Store, STS, KMS and Step Functions sit behind traits; tests use fakes and never call AWS.
- The direct agent: agent `direct`, turn 1 (`tests/handler.rs`, the `the_direct_*` tests). Heartbeats and the turn result use the
  ciphertext the Turn item holds at that moment, so a retried `waitForTaskToken` state, whose `start-session` replaced the ciphertext with the
  newest token, is completed by `SendTaskSuccess` on the newest token; the output is the whole `TurnCompleteRequest` (agentd's summary is a preview of at
  most 32 KiB of JSON text, and the handler cuts a longer one the same way, so the state stays far inside the 256 KiB limit); a `bundleUri` other than `s3://<bucket>/runs/<run>/agents/direct/turns/1/bundle` and any
  `snapshotUri` are refused (403); a token Step Functions already closed is logged and the turn is still recorded as ended.
- A recorded cancel is told on every events answer. The user's keep-the-work cancel is the Run item's `cancelRequestedAt`, written by control-api. A queued Cancel control is handed out once and is marked delivered before the answer reaches the worker, so a session that took it and died, or an answer that was lost, lost the cancel. `events` therefore adds one `Cancel` to `pending` on every answer to the direct agent while the record is set (it is read, not taken, like the message notices; never a second one beside a queued control; none for a final flush with `takeControls: false`), and `message-claim` refuses (`cancel-queued`) while it is set. `DynamoStore::cancel_requested` is one consistent `GetItem` of the Run item that projects that one attribute; GetItem on the table is already granted. A failed read is one log line and no Cancel: the queued control still works. A repeated Cancel is harmless in the worker of this and earlier releases.
- Message control: Four more POST routes use flat names. The private API has one resource per route.
  `/internal/message-session` takes incarnation and session. `/internal/message-claim` claims pending messages. `/internal/message-seal` returns pending messages or closes admission. `/internal/message-outcome` reports message outcomes. These routes belong to the direct agent.
  The body's run and agent must match the caller's `<run>.<agent>` session. A mismatch returns 403. The agent must be `direct`; otherwise, return 403 `not_direct_agent`. An unknown member returns 400.
  `message-ledger`, the rules crate, supplies the rules. The `Store` trait gains `message_notices`, `cancel_queued`, `message_session`, `message_claim`, `message_seal` and `message_outcome`. Defaults are no notices, no Cancel, and "unavailable". `DynamoStore` implements these over `Ledger<DynamoTable>`.
  The Cancel check queries the agent's undelivered `CTRL#` items for a `cancel`. No IAM change is needed. GetItem, UpdateItem and Query already cover this. agentd's side changes a message's state through worker-api's routes; none of them creates a message item, and that, not IAM, keeps agentd's side from making one (the table actions bullet above).
  `message-session` takes `generation`, agentd's incarnation. This incarnation is a ULID made at startup. It also takes `epoch`, the engine's session id. It takes `number`, the session's ordinal within the incarnation. Numbers start at 1. A missing number or 0 returns 400. A lower number than this incarnation's last number is a late retry. That retry changes nothing. The same number with another session id returns 409 `bad-transition`. Messages pending in an older session become `held`. An unseen incarnation replaces the current incarnation unless its ULID is more than 60 seconds older. Within 60 seconds, ULID order does not decide the replacement. The control item's `retired` list records the replaced incarnation. That incarnation gets 409 `stale-generation` from then on. Messages it was dispatching become `delivery-unknown`.
  `message-claim` moves pending messages to `dispatching`. It uses one conditional write for each message. It claims interrupts first, then the oldest messages, at most 3. It returns each message's text and `attempt`, the claim number. The first claim of a message has attempt 1. Each release increases the next claim's attempt by one. The same incarnation's repeated claim returns its existing messages. Those messages have `redelivered: true` and the same attempt. A claim refuses to act with 503 when control and message items disagree.
  A queued run-level Cancel wins. The answer is `refused` `cancel-queued`. Open messages end `rejected` with `run-cancelled`. `message-seal` returns pending messages while admission stays open. Otherwise, it closes admission in the write that found nothing pending. A `normal` or `limit-reached` seal returns 409 `bad-transition` while agentd has a message `dispatching`. agentd posts the outcomes first. A `terminal` seal does not wait. `message-outcome` takes `messageId`, `attempt` and `outcome`, the claim result. The attempt identifies the claim being answered. Attempt 0 is allowed only for `rejected` messages agentd never claimed. Outcomes are `submitted` (turn), `failed`, `released` or `rejected`. Rejection allows only `engine-busy` and `continuation-limit`. The incarnation and attempt fence an outcome, not the session id. An earlier attempt returns 409 `stale-attempt` and settles nothing.
  No reported session returns 409 `no-session`. A retired or unknown incarnation returns 409 `stale-generation`. A claim or seal from another session returns 409 `stale-epoch`. That session differs from the current session. agentd stops acting on messages after `no-session` or `stale-generation`. It drops the call after `stale-attempt`.
  A refusal keeps its status and code. A store error returns 503 `store_unavailable`. Its reason goes only to the log, but for a throttle, whose sentence names DynamoDB in the answer (issue 1525; `handler::store_unavailable`; tests `tests/i1525_throttled_calls.rs`). The access line never carries message text.
  `message-outcome` takes `check-taken` (issue 1354, protocol 1.90.0 or later; `tests/i1354_check_taken_route.rs`): the claim's holder took a message that carries a check result without a prompt, and the ledger moves it to `delivered` with no turn and no detail. An older worker-api refuses the word with 400, so the server is deployed first.
  `/internal/events` appends `PendingControl::Message(MessageNotice)`, a notice without text, to `pending`. It does this for every message pending in the current session. Interrupts come first. A final flush with `takeControls: false` skips these notices. An agent other than `direct` also skips them.
  The answer reads the notices before it takes the controls (issue 1281; `handler::events`; tests `dnew_r45bfixfixfix_` of `tests/messages.rs`): control-api stores a message's `switchModel` control before the ledger admits the message, so such a switch is in the answer that first holds the message's notice or in an earlier one (a switch whose put fails stores no message). An answer whose controls could not be read leaves the notices out too, every one of them: a notice does not say whether its message has a switch. They come with those controls in a later answer, and the cancel record is still read.
  The hand-out reads one item. It changes nothing. It repeats until the message is claimed. A failed read produces a diagnostic. The post still succeeds. Withdrawn, held, claimed or settled messages are never handed out.
- The read of the delivered messages: `POST /internal/message-history` answers the messages of the caller's run that the ledger holds as `delivered` (`Ledger::delivered`: the order admitted, each with its id, the turn the worker reported and the text as it was stored when the user sent it, within 16,384 bytes of text, the oldest cut first and counted). The answer names apart, in `unconfirmed`, the messages the ledger holds as `dispatching` or `delivery-unknown`: a worker claimed them and no report of the delivery arrived. They share the bound, and the member is left out when there is none. A worker asks the route at the start of a session, for the first prompt of that session. The body names the run and the agent and takes no other member; a body that names another run or agent is 403 `caller_mismatch`, an agent other than `direct` is 403 `not_direct_agent`, and the read is made with the run of the caller's IAM session. The route reads: no generation, no session, no write, no control item, and it replaces no incarnation of agentd. The engine holds the same credentials and can ask; it reads what its own run was sent and can add nothing, because a worker's report names a message by its id and an outcome with a text member is 400. A read that fails is 503 `store_unavailable` and never an empty list; a store without a ledger answers the same. A fenced generation is refused like on the other message routes (409 `stale-generation`). No IAM change: the role's `HarnessTable` statement already allows the Query.
- Stored conversation summary: a turn-complete can carry `transcript`, the worker's conversation summary. Its value is `TranscriptSummary {lastTranscriptSeq, entries}`. `TranscriptSummary::validate` checks the summary. `Store::record_turn_transcript` stores valid summaries on `TURN#<agent>#<n>`. The DynamoDB UpdateItem uses `SET #t = :t`. Its names are `{"#t": "transcript"}`. Its condition is `attribute_exists(PK)`. A failed condition is not an error. A turn without an item is left alone. The stored value holds `lastTranscriptSeq`, `entries` and, when the worker declared it, `answeredTokens`. The summary is the worker's report. A process the engine can reach writes it. The stored state means "the worker reports no loss". This does not prove that no loss occurred. Invalid summaries and failed writes are logged. Neither fails turn-complete or the callback to Step Functions. The transcript is telemetry. `tests/handler.rs` has 4 tests. They cover storing a summary and ignoring an invalid summary. They also cover store failure leaving the turn successful. The remaining test checks that an absent summary writes nothing. `tests/aws_adapters.rs` tests the UpdateItem body.
- Generation fence: the heartbeat and `turn-complete` carry the `turn` of their session, which is the turn the Agent item's `sessionGeneration` names while that session is the one the run is in. A call for any other turn of the direct agent is answered `409 stale-generation` before it records anything, so a session that was thought lost cannot write over the one that replaced it. An item with no generation lets every call through, as before. Tests: `tests/handler.rs`.
- The fence of a stopped session and the worker's notice of its end. `route_request` reads the caller's Agent item once and takes the completion key, the fence and the generation from it. A generation is fenced while `fencedGeneration` equals `sessionGeneration`: run-session's `recover` op sets it before it stops a session that left no result, and worker-api sets it on the worker's notice. For a fenced generation `creds`, a plain `heartbeat`, `turn-complete` and the four message routes answer `409 stale-generation` before anything is recorded. `events` is different: the batch is stored (the completion key still guards the route) and answered 200 with no control and no message notice, and `take_controls` is not called, so a control that waits stays queued for the session the run goes on in; stored events move no run state. The notice is a heartbeat with `ending: true`. It acts only with a `CompletionKeyCheck::Valid` key (an item that names no key proves nothing), for the turn the item's generation names, for a run whose item does not say `recoverAfterStop: false`, and for a session whose item does not say `compute: instances` (a session on Instances compute has no storage that is read back, so nothing would wait for the stopped machine's last copy after an early end of the wait; test `b854_a_run_on_instances_compute_takes_an_ending_heartbeat_as_a_plain_one`); any other notice is a plain heartbeat, with one log line. A notice that acts and finds the turn open calls `Store::fence_agent` (one conditional write: `fencedGeneration`, the credential refresh revoked, the version raised, only while the item is at that generation) and then `Callbacks::turn_done` with the output `{"sessionEnded": {session, cause: "end-requested", at}}`, which is no turn-complete, and marks the turn ended. A turn that already ended is answered 200 with no effect. `CallbackError::Closed` is logged and answered 200; `Unavailable` is answered 503 with the fence in place, and a repeat of the notice from the fenced generation tries the callback again. The fence never clears the completion-key hash: an item without one reads as an item from before the key existed and would accept every request.
- Decision records (issue 1262, protocol 1.83.0 or later; `handler::newest_decisions`, `Store::put_decisions`; tests `tests/i1262_decision_item.rs`): a batch of `/internal/events` whose events hold a `decision.records` with an inline record set keeps the newest of them (largest `eventId`) as `DecisionsItem` (`RUN#<run>` / `DECISIONS#<agent>`) after the events are stored. The AWS store writes it with one `UpdateItem` conditioned on `attribute_not_exists(eventId) OR eventId < :event`, so a late batch never replaces a newer set (a failed condition is no error); the role holds `dynamodb:UpdateItem` on the table already. A failed write is a diagnostic; the events stay stored and the answer is the same. The event moves no run.
- The words of an AWS error (issue 1465; `aws::context_error`, `aws::sdk_context_error`, `StsMinter::mint`; tests `tests/i1465_error_text.rs`) come from the crate `aws-error-text`. `context_error(e)` keeps its signature and returns `error_text(&e)`, the short form with no HTTP status.
  `sdk_context_error(&e)` takes an `SdkError` and returns `sdk_error_text(&e)`; the four KMS and Step Functions callers use it, a failed call of the store takes `context_error` (issue 1525), and `closed_or_unavailable` still reads the code. The chunk write of the event append point uses it too for a refused `TransactWriteItems` that is no cancellation it reads (tests `i1465_a_refused_chunk_write_that_is_no_cancellation_reads_the_short_form`, `i1465_a_cancelled_chunk_write_whose_reasons_are_no_stored_event_reads_the_short_form`). The STS mint's `MintError` is `sdk_error_text`, so it names the STS code and its message once (AssumeRole models no AccessDenied: `unhandled error (AccessDenied): <message>`).
  Each returned error prints one `{"warning":"aws-error","detail":<whole text>}` line on standard output. Log-only sites: none; no `DisplayErrorContext` is left in `src`.

## Work Guidance

## Verification

```bash
cargo test -p worker-api
```

## Child DOX Index

None.
