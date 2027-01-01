# crates/message-ledger

## Purpose

- This crate holds rules for user messages sent to running Cline.
- These rules move each message through its states.
- The rules are written once.
- control-api uses `admit`, `withdraw`, `list`, and `get`.
- control-api closes messages on cancel.
- worker-api uses session report, claim, seal, outcome, the hand-out, and the read of the delivered messages.
- run-session closes messages at finalize.
- `harness_protocol::messages` holds wire and item types.

## Ownership

- `crates/AGENTS.md` owns this crate.
- This is a library crate.
- It has no binary.
- It has no Lambda.
- It depends on harness-protocol, aws-error-text and aws-sdk-dynamodb.
- It uses no other new third-party crate.

## Local Contracts

- `table` provides the ledger's table calls.
  - `Table::get` consistently reads one item.
  - `query` consistently reads items with a sort-key prefix.
  - `transact` applies all operations or none.
  - `Cond` defines transaction conditions: Exists, NotExists, Eq, And, Or.
  - `WriteOp::Put` puts an item.
  - `WriteOp::Update` updates an item with set and remove.
  - `check_transaction` checks DynamoDB transaction limits.
  - A transaction must contain 1 to 100 operations.
  - Two operations cannot target the same item.
  - String keys must stay within 2,048 and 1,024 bytes.
  - An item cannot exceed 400 KB.
  - An update cannot change a key attribute.
  - An update cannot be empty.
  - The table contract also includes `diff`.
  - `compile` builds DynamoDB expressions.
  - It converts a condition and an update into those expressions.
  - The expressions use placeholders `#a0` and `:v0`.

- `mem::MemTable` is the tests' table.
  - It checks every condition against the stored item.
  - It writes nothing unless all conditions hold.
  - It refuses everything that `check_transaction` refuses.
  - `before_next_transact` runs a competing writer.
  - That writer runs between a read and the write.
  - It also offers `fail_next`, `stats`, and `put_raw`.
  - Control-api, worker-api, and run-session use it.
  - The ham stand-in stage also uses it.

- `dynamo::DynamoTable` is the real table.
  - It uses one `TransactWriteItems` call.
  - `TableError::ConditionFailed` reports a cancelled transaction.
  - It includes the index of the first failed condition.
  - `Contended` reports a conflict with another write. A throttle is `Unavailable`: the client has repeated it by the one policy (issue 1525), so the ledger makes no further round.
  - Those failures are retried.
  - `Invalid` reports a validation error.
  - `transact` decides `Invalid` from the code (`e.code() == Some("ValidationException")`) before it builds a text (issue 1465). A header or a message that names the word makes no `Invalid`.
  - The words of an error come from the crate `aws-error-text` (issue 1465; tests `tests/i1465_table_error_text.rs`): `sdk_error_text`, the message once with its code, the HTTP status of a reply with no modeled code, no debug view.
  - A returned `Unavailable` or `Invalid` prints one `{"warning":"aws-error","detail":<whole text>}` line on standard output (`sdk_unavailable`). A `Contended` error, which callers retry, prints none.
  - Log-only sites: none; no `DisplayErrorContext` is left in `src`.
  - A Put needs `dynamodb:PutItem`.
  - An Update needs `dynamodb:UpdateItem`.
  - The first control item write is an Update.
  - `attribute_not_exists(PK)` guards that write.
  - worker-api and run-session need no `PutItem`.
  - run-session needs `Query` on `RUN#*` for a finalize, which reads the run's message items (statement `RunMessages`).
  - Only control-api creates a message item or an owner counter.
  - It creates those items with a Put.

- `Ledger<T, C>` applies message rules.
  - Every operation reads the run's `MSGCTL`, the control item.
  - It also reads the message items it will change.
  - It applies a rule to copies of those items.
  - It writes the copies in one transaction.
  - The transaction checks the control item's `version`.
  - It checks each message item's `version` and `state`.
  - An intervening write causes a condition to fail.
  - That failed transaction writes nothing.
  - The operation starts again from the read.
  - `LedgerError::Unavailable` ends retries after 8 attempts.
  - A withdrawal and a claim of one message cannot both win.
  - A late message and the seal cannot both win.

- What becomes of a message (issue 1525; `fate.rs`; tests `tests/i1525_every_state_and_event.rs`):
  - `decide` is the one place. It takes what is stored of the message (`Seen`), what happened (`Event`) and the control item, and answers a `Fate` or a refusal.
  - Every operation that changes the state of a message calls it, for one message or through `settle` for all open ones. `apply` writes the answer. `interrupts_again` alone gives a waiting message its `now` back without it.
  - A stored item that cannot be read goes through the same function: `Seen::of_bad` reads its legible parts, `bad_attributes` names what is written.
  - A new event or a new state is a new arm of `decide` and a row or a column of the table test, never a condition in an operation.

- Operations:
  - `admit` is idempotent by the client's message id.
  - `Refusal` values carry refusal HTTP statuses and codes. `Refusal::message` is the words for a run of Cline; `message_for(engine)` takes the display name of the run's engine for the two refusals that name it.
  - `bad-input` returns 400.
  - `not-found` returns 404.
  - `run-sealed` returns 409.
  - `too-many-pending` returns 409.
  - `run-limit` returns 409.
  - `idempotency-conflict` returns 409.
  - `not-held` returns 409.
  - `epoch-changed` returns 409.
  - `confirm-mismatch` returns 409.
  - `rate-limited` returns 429.
  - The operations include `withdraw`, `get_message`, and `list`.
  - `notices` uses one read of one item.
  - `delivered` reads the run's message items once and writes nothing.
  - It returns the messages in state `delivered`, in the order admitted, with id, order number, reported turn and stored text.
  - It names apart, as `unconfirmed`, the messages in state `dispatching` or `delivery-unknown`, in the order admitted, with id, order number and stored text: a worker claimed them and no report of the delivery arrived.
  - It keeps both parts together within `MAX_HISTORY_TEXT_BYTES` (`bound_history_with`): whole messages, the oldest of either part cut first and counted.
  - It takes no generation and no session, makes no control item and replaces no incarnation.
  - A message whose `submitted` report never arrived is never among the delivered ones: it is `dispatching`, then `delivery-unknown`, and unconfirmed in both states. A confirmed copy makes it `superseded`, and it leaves the answer.
  - A pending, held, withdrawn, rejected, superseded or failed message is in neither part.
  - The operations include `report_session`, `claim`, `seal`, and `outcome`.
  - run-session starts a later session with `next_session`.
  - `close` takes `CloseReason::Finalize` or `Cancel`.

- Admission and confirmation:
  - Admission gives a message the `pending` state.
  - It assigns the next `seq` and the current session.
  - At most 20 messages are outstanding (`MAX_OUTSTANDING_MESSAGES`); a claim still takes at most 3 (`MAX_CLAIM_BATCH`).
  - The byte total of a run counts the bytes JSON writes for each text (`harness_protocol::direct::json_len`), so the list of a full run fits one Lambda answer whatever the characters are.
  - Outstanding states are pending, held, and dispatching.
  - Confirming a held or delivery-unknown message sends a copy.
  - The same write supersedes the original.
  - That write frees the original's slot.

- Sessions and incarnations:
  - agentd reports `report_session(run, generation, epoch, number)`.
  - `generation` identifies an incarnation.
  - `number` is the session ordinal within that incarnation.
  - Session numbering starts from 1.
  - A lower number in the same incarnation is a late retry.
  - That retry changes nothing.
  - The same number with another session id gets `bad-transition`.
  - A higher number for the current session changes only the number.
  - A new session id makes old-session pending messages `held`.
  - The first session adopts messages sent before it.
  - An unseen incarnation replaces the current one, subject to clock skew.
  - `GENERATION_CLOCK_SKEW_MS` is the allowed clock skew: 60 s.
  - An unseen incarnation's ULID can exceed that margin behind the current one.
  - Such a report is a delayed first report.
  - Its incarnation was already replaced.
  - It gets `stale-generation`.
  - Within the margin, ULID order does not decide replacement.
  - A replacement microVM with a slow clock remains the new agentd.
  - `retired` lists replaced incarnations on the control item.
  - It holds at most 32 incarnations.
  - The oldest entry is dropped.
  - Listed incarnations get `stale-generation` from then on.
  - Their dispatching messages become `delivery-unknown`.

- Claim and attempt:
  - A claim moves pending messages to dispatching.
  - It claims for the current incarnation and session.
  - It returns interrupts in mode now first.
  - It then returns the oldest messages.
  - `attempt` numbers a message's claims.
  - The first claim has attempt 1.
  - Each release increases the next claim's attempt by one.
  - A repeated claim by the same incarnation returns its held messages.
  - `redelivered` marks those returned messages.
  - Their attempt stays the same.
  - This also applies when the session changed since the claim.
  - Claim does not filter by the message's original session.
  - agentd can always find what it holds.
  - A queued Cancel wins.
  - It rejects open messages as `run-cancelled`.

- Control item agreement:
  - The control item lists every open message.
  - Each entry includes the message's state and session.
  - A differing message makes a claim refuse to act.
  - It also blocks close, seal, outcome, withdrawal, and confirmation.
  - An unlisted open message blocks those operations too.
  - These refusals report the store as unavailable.
  - They write nothing.
  - The ledger reads the control item again after finding disagreement.
  - A changed version means a transition raced between the reads.
  - The ledger reads again in that case.
  - An unchanged version means the disagreement is real.

- Outcome:
  - The call is `outcome(run, generation, epoch, message_id, attempt, outcome)`.
  - The incarnation fences the outcome.
  - The attempt also fences the outcome.
  - The session id is informative.
  - An earlier attempt than the current claim gets `stale-attempt`.
  - That refusal returns 409.
  - It settles nothing.
  - Repeating an applied outcome returns an answer without a write.
  - This includes a release that ended `rejected` after closure.
  - Rejecting a pending message accepts attempt 0.
  - Attempt 0 means "reject it as it is".
  - It also accepts the attempt of that message's last claim.
  - Any other attempt is stale.
  - A release returns the message to pending in mode next.
  - A changed session since the claim instead sends it to held.
  - A run closed meanwhile instead sends it to `rejected`.
  - That rejection uses `run-cancelled`.
  - `not-read` (review of issue 1325) marks a `delivered` message the engine never reached.
  - The message stays `delivered` in its turn, because its prompt went out.
  - `detail` takes the run's sentence, cut to `MAX_DETAIL_CHARS`; a blank one (empty or only white space) is refused with `bad-input` (400) before any read (tests `tests/i1325_blank_not_read.rs`).
  - Only the claim's holder may post it, with the claim's attempt; another incarnation gets `stale-attempt`.
  - A message in any other state gets `bad-transition`.
  - A delivered message that holds a `detail` answers it again without a write.
  - `delivered` lists such a message as unconfirmed, so a later session keeps the user's words.
  - Tests: `tests/d1325bfix_not_read.rs`.
  - `check-taken` (issue 1354, protocol 1.90.0 or later) marks a message that carries a check result agentd took without a prompt: `dispatching` to
    `delivered`, with no `deliveredTurn` and no `detail`. Only the claim's holder may post it, with the claim's attempt. The item stores the
    message's `check` and counts its bytes; a claim hands it on. `delivered` leaves such a message out of the history: no engine read it.
  - Tests: `tests/i1354_check_taken.rs`.

- The start of a later session (issue 1507; `next_session`, `worker`; tests `tests/i1507_next_session.rs`):
  - run-session calls it before the next worker exists. `seen` is the worker it read first; another one answers `NewerWorker`.
  - It retires the current incarnation and clears the session. The retired one gets `stale-generation` on every route.
  - `dispatching` becomes `delivery-unknown`. Held messages stay held.
  - Pending messages lose their session and become mode `next`. The next first report takes them.
  - It opens a seal with reason `run-sealed` or `continuation-limit`. It is the one operation that opens admission.
  - It never opens a cancel, or a run whose Run item is not `active` or names `cancelRequestedAt`. The same transaction holds that condition.
  - It settles from the message items, as a finalize does.
  - Between two sessions `admit` stores a `now` message as `next`.
  - A message sent as `now` keeps that wish in `detail` (`INTERRUPT_WISH`) from `next_session` or `admit` on, also after a release.
  - A claim makes it `now` again and clears the detail. A claim without an id does so for every waiting message and takes those first.
  - A message that ends or is delivered loses that detail. On a delivered message a detail means not read.

- Seal:
  - `normal` and `limit-reached` wait for agentd's dispatching messages.
  - They get `bad-transition` while agentd still has such messages.
  - This applies on open runs and cancelled runs.
  - The refusal names the message ids.
  - agentd posts the outcomes first.
  - Only the current incarnation is asked to wait.
  - Other callers on a closed run get the closed answer.
  - `terminal` does not wait.
  - A normal seal can return pending messages and leave admission open.
  - Or it rejects held messages and closes admission together.

- Close:
  - `close` creates the control item when none exists.
  - A later admitted message then finds admission closed.
  - Finalize settles messages from their items regardless of the control list.
  - It uses one consistent query of the run's messages.
  - That query covers at most 100 messages.
  - Finalize turns `dispatching` into `delivery-unknown`.
  - It rejects pending and held messages with `run-sealed`.
  - It never touches a delivered message.
  - It rebuilds the control item's list.
  - `Closed.repaired` marks a wrong list.
  - Cancel trusts the list.
  - It refuses when a listed message differs from its entry.
  - That refusal exposes the fault.
  - Cancel rejects pending and held messages with `run-cancelled`.
  - It leaves `dispatching` messages to agentd.
  - Closing an already closed run still settles open messages.
  - Finalize after cancel turns unanswered messages into `delivery-unknown`.
  - Close keeps the first reason the run closed for.
  - It writes nothing when nothing is open.
  - The current incarnation's terminal seal does the same on closed runs.

- A stored message item that cannot be read (issue 1510; tests `tests/i1510_unreadable_item.rs`):
  - It costs its own message only.
  - `close`, `seal`, `claim`, `report_session`, `next_session` and `list` go on with the other messages.
  - Each operation logs the item once by its key (`message-item-unreadable`), never its content. `list` logs nothing.
  - An error text names the key and leaves out the parser's words, which can quote the content.
  - `list` shows the message as `failed` with `UNREADABLE_DETAIL`, or with the end its stored state names.
  - A claim that names it answers `not-pending` with the state `failed`.
  - `next_session` skips it while the run is open. It opens no seal over one; nothing waits then, and the session starts all the same.
  - An item that names a worker was taken: it reads `dispatching`, then `delivery-unknown`, never `failed`.
  - The end `list` shows stands (issue 1525): a later outcome of the worker is refused and changes nothing. That holds for a waiting one too, which `list` shows as `failed` at once.
  - `get_message` stays strict.
  - A waiting message whose item is gone or is not what the list says makes a claim fail only when the claim reaches it (issue 1525).
    A message sent as `now` behind it goes out first; among the messages the claim asks for, one the store could not read at this moment, wherever it stands, ends the claim before any goes out (issue 1541).
  - On an open run a claim by id of a pending message the list does not name answers `not-pending` with the state `pending` (issue 1541): no claim of this session takes it, the message behind it goes out, and `next_session` or the finalize reads it from its item.
  - `delivered`, the history of a later session, leaves it out and logs it (issue 1515; tests `tests/i1515_settle_unreadable.rs`).
  - `outcome` settles it (issue 1515; `fate::decide`): it writes the state by attribute and takes the message off the open list.
  - The legible parts keep the fence: another worker's claim or another attempt gets `stale-attempt`; the steps count the claims when the number is not legible.
  - One that left the open list and has no legible state is answered `delivery-unknown` without a write.
  - A `released` one ends `failed`, or `rejected` on a closed run. `fetch-staged` of the claim that holds it is answered without a write.
  - `closed_at` tells when the run was closed; control-api compares it with the start that missed the ledger.

- Keys:
  - Message items use `RUN#<runId>` / `MSG#<messageId>`.
  - Control items use `RUN#<runId>` / `MSGCTL`.
  - Rate counters use `MSGRATE#<principalArn>` / the clock minute.
  - Each rate counter has a DynamoDB ttl.
  - The owner limit is 30 a minute across runs.

## Work Guidance

- Write the failing test first.
- Test races with `MemTable::before_next_transact`.
- It runs a rival request between a read and the write.
- The result does not depend on timing.

## Verification

- Run `cargo nextest run -p message-ledger`.
- Run `cargo clippy -p message-ledger --all-targets -- -D warnings`.

## Child DOX Index

None.
