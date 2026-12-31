# fixtures

## Purpose

Test data shared across crates, scripts and the CDK app. `engines/` holds the transcripts the fake ACP engine replays, and `acp/` holds
recorded transcripts of the real engines. `python-calc` and `fanout-kata-24` hold the repositories, prompts and
oracle tests of the live acceptance, `rules-clash` holds the repository of a rules-name clash, and `ntier` holds the three sample projects `web`, `events` and `enterprise`.
`direct-probe` is the isolation probe. `replays` holds measured traces that a test replays through a module. `fanout-kata`, `load-kata` and `ts-lib` hold only oracle tests,
and `direct-input`, `direct-messages`, `lifecycle`, `research` and `rules` hold golden and recorded files. `setup/aws/` holds the canned answers and the expected account files of the tests of the full setup (`ec2-describe-availability-zones-<region>.json`, `accounts-expected-<region>.json`; read by `scripts/tests/setup_fake_aws.py` and `test_setup_full_units.py`). `aws-profiles`, the shared profile fixtures, holds AWS config and credentials files named `aws-config` and `aws-credentials` because the repository ignores files named `credentials*`, plus `kinds.tsv`, the expected kind of each profile, read by `crates/ham/tests/aws_profile_kinds.rs` and `scripts/tests/test_setup_script.py` so ham and `setup.sh` name profile kinds the same way.

## Ownership

Owned by the root contract. `engines/<name>/` is owned with the matching `engine/profiles/<name>.toml`. The oracle directories are read by `infra/lib/stacks/delivery.ts`.

## Local Contracts

- `setup/golden/` holds the golden transcripts of `setup.sh` with the default names (`help.txt`, `client-dry-run.txt`, `client-install.txt`, `client-failed-checks.txt`), each with the exit code, standard output and standard error, the temporary folder written `<TMP>` and the host's machine (`uname -m`) written `<machine>` in the platform line only, so one file holds on aarch64 and x86_64 (issue 1434); `scripts/tests/test_setup_messages.py` compares them byte for byte, and `HAMH_WRITE_GOLDEN=1` rewrites them.
- `setup/runner-failed-build.txt` contains the end of the CodeBuild log for a runner build that fails in its `deploy` phase because the CDK app cannot open the account file.
  It includes the CDK step's output, the runner's `DEPLOY-FAIL` and `SETUP-FAIL` lines, and CodeBuild's closing `[Container]` lines, with one log line per line.
  It contains no account id, build id, or host name. `scripts/tests/test_setup_failure_excerpt.py` reads it.
- `setup/accounts-generated.json`: the example of the account file `setup.sh` generates for the account it deploys into, read through `HAMH_ACCOUNTS_FILE` by the tests of the override (placeholder account `111122223333`, Region `us-east-1`).
- `toolchains/gnu-tar-root-long-name.tar.b64` (issue 1188): a tar that GNU tar 1.34 wrote (`--format=gnu --sort=name --owner=0 --group=0 --numeric-owner --mtime=@1600000000 -C <dir> -cf - .`): the root entry `./`, a name of 128 bytes in a GNU long-name header, a symlink, a hard link and the zero padding of one 10,240-byte record. It is kept as base64 text because the repository tracks no archive (`scripts/lib/third_party_scan.py`, rule `binary-file`). `toolchains/gnu-tar-root-long-name.json` holds its members, files, unpacked bytes, decoded bytes, bin directory and long name. `crates/agentd/tests/i1188_toolchains.rs` and `scripts/tests/test_toolchain_store.py` both read the bytes and both compare their counts with the JSON file, so the fill and agentd's unpack are held to one archive.
- `toolchains/fill-entry.txt` (issue 1252): the line to commit that `scripts/toolchain-store.sh fill --dry-run` prints for that archive (the zstd frame magic in front of the tar, as the fake decoder of the tests reads it) with `--name lean-4-mathlib`: the digest, two spaces, `# lean-4-mathlib` and a newline. `scripts/tests/test_toolchain_store.py` holds the fill's line to it byte for byte, and `crates/agentd/tests/i1252_toolchain_entry.rs` holds agentd's reader of .ham/toolchains to accept it, so the line the fill prints is a line a run reads.
- `release-label/cases.json`: the labels that the deploy writes into `/hamh/<stage>/release-version`, one case per state: the label, the source tree the stage runs, the version compiled into the backend, whether the label is well formed and the version the backend reports. `scripts/tests/test_setup_release_label.py` holds the form the deploy writes and the relabel reads to it, and `crates/control-api/tests/b839_release_label.rs` holds what the Lambda reports to it, so the two sides cannot drift apart.
- `engines/<name>/`: data a local fake engine reads. The commit that adds a fake engine touches
  only `engine/profiles/**` and `fixtures/engines/**`. Only `engines/fake-acp/` exists; `fake-acp-engine`
  (`crates/ham-e2e`), the tests of `crates/ham-e2e` and the tests of `crates/agentd` read it.
  - `engines/fake-acp/transcripts/*.jsonl`: one JSON object per line,
    `{"direction": "client"|"agent", "message": <JSON-RPC 2.0 message>}`, in wire order; a string
    such as `{workspace}` stands for the launch value. `handshake.jsonl` is the initialize and session/new exchange; turn transcripts
    are added by the fake engine's owner (ham-e2e).
    `turn-1-percent-change.jsonl` is the first prompt (two edits, `end_turn`);
    `turn-2-permission-refused.jsonl` (recorded prompt `Install the requests package with pip, then
    read src/calc.py`): a pending
    `run_commands: pip install requests` call, an agent request session/request_permission (id 1001,
    options `allow_once` and `reject_once`), the client's recorded rejection (a `client` entry with no
    `method`, the wait point), a failed update for that call, a further `read_files: src/calc.py`
    call, a message and `end_turn`. Each turn file runs once per engine process: a
    session/prompt is answered from the turn whose recorded prompt text equals its text, else from
    the first unused turn in name order (agentd starts a fresh engine per invocation, so a turn
    is reached as the first prompt of a process).
  - `engines/fake-acp/transcripts/direct/review_round_edits/`: the first turn of `nudge_done` (two edits the engine leaves uncommitted) and a review answer that writes
    a new page under `docs/` and a note under `.ham/` and ends with a message. The whole-run test of the delivered paths in `crates/agentd/tests/direct_review_run.rs` reads it.
  - `engines/fake-acp/transcripts/direct/review_round_edits_no_message/` (issue 1378): the work turn of `review_round_edits` (two edits left uncommitted, a message) and a review answer that writes
    a new page under `docs/` and ends `end_turn` with no message text, so the round fails after it changed files. `i1378_a_review_round_that_edits_and_ends_with_no_message_ends_stopped_no_message` in `crates/agentd/tests/direct_review_run.rs` reads it.
  - `engines/fake-acp/transcripts/direct/i1489_review_ends_after_a_tool_call/` (issue 1489): modelled on the facts the issue gives of a recorded run (the run's own transcript is in the stage's storage and is not in this repository). The work turn of `review_round_edits` (two edits left uncommitted) ends with a report (a table of checks and a NOT DONE item); the review answer writes working notes that name candidates 9 to 11, makes one read-only tool call and ends `end_turn` with no text after it, changing no file. `i1489_the_summary_keeps_the_report_when_the_round_ends_after_a_tool_call` in `crates/agentd/tests/i1489_review_round_run.rs` reads it.
  - `engines/fake-acp/transcripts/direct/review_round_records_only/` (issue 1293): a work turn that writes only a note under `.ham/` (its work notes) and ends with a message, and a review answer that writes only another note under `.ham/` (its review notes) and ends with a message, so no path outside `.ham/` differs from the head the round began at. `i1293_a_review_change_inside_ham_only_puts_no_goal_line_in_the_summary` and the `i1321_` test of the delivered-phase event in `crates/agentd/tests/direct_review_run.rs` read it.
  - `engines/fake-acp/transcripts/direct/review_round_records_after_work/` (issues 1293 and 1321): the first turn of `nudge_done` (it edits the calculator and its test, both outside `.ham/`, and leaves them uncommitted), and a review answer that writes only a note under `.ham/` (its review notes) and ends with a message, so two paths outside `.ham/` differ from the head the round began at and both are the work turn's own. `d1293fix_a_review_that_writes_only_ham_after_uncommitted_work_claims_no_goal_checks` in `crates/agentd/tests/direct_review_run.rs` reads it.
  - `engines/fake-acp/transcripts/direct/usage_calls_then_switch/` and `engines/fake-acp/transcripts/direct/usage_totals_after_switch/`: a run whose first route fails and that goes on with the second. The first streams a session figure after each model call: the four calls of the recorded helper trace, one above 272,000 prompt tokens, then the failure, then one long and one short call on the second route. The second streams none: two answered prompts, one with a total above the threshold and one below it. `crates/agentd/tests/i894_usage_by_model.rs` reads both, and `engines/fake-acp/transcripts/direct/goal_usage_two_models/`: a goal loop whose runs send the session figure (`session_usage` of its `goal.json`), with a switch of route after the first try and a last round that has no prompt. `engines/fake-acp/transcripts/direct/goal_usage_switch_in_round/`: a user message with another model arrives in a silent round of the loop (`crates/agentd/tests/b857_now_in_follow_up_rounds.rs`).
  - `engines/fake-acp/transcripts/direct/session_usage_streams/` and its siblings `session_usage_no_answer_usage`, `session_usage_dies_then_fresh` and `session_usage_fresh` (issue 1335): an engine that streams its
    session figure, a `usage_update` whose `_meta.harness.sessionUsage` holds four counts, tagged `fake-session-0001` (`fake-session-0002` in `session_usage_fresh`). `session_usage_streams` is the edit of
    `writes_files`, a figure, words, a higher figure and an answer whose `usage` differs from both; `session_usage_no_answer_usage` the same with an answer that reports no usage; `session_usage_dies_then_fresh`
    a read, a figure and words before `FAKE_ACP_DIE_ON_PROMPT` ends the process, and `session_usage_fresh` the restarted process's fresh session (`FAKE_ACP_RESTART_SCENARIO`): the edit, its own figure, words and
    an answer with usage. The held runs (`FAKE_ACP_STEP_FILE`) of modules `session_whole` and `session_collector` in `crates/agentd/tests/i1335_live_usage.rs` read them; with `FAKE_ACP_LOAD_SESSION=serve`
    the restarted process loads the first session and plays `session_usage_fresh` under its id (`i1335fix_after_a_restart_that_loaded_the_session_*`).
  - `engines/fake-acp/transcripts/direct/four_edits/`: `writes_files` with two more edits, each a new file under `docs/`, so four tool calls end one after the other. The whole-turn test
    `crates/agentd/tests/b860_no_wait.rs` steps the engine through them with `FAKE_ACP_STEP_FILE` while a look of the copy task is held.
  - `engines/fake-acp/transcripts/direct/goal_question_*/`: goal-loop scenarios whose first prompt is served by `gave_up_no_change` (a
    turn that ends with a message and changes no file), so a brake of the loop is a stop with no changed file: `goal_question_blocked` (two rounds that end with the same
    `BLOCKED: <question>` line, then the rounds after the person's message: one that edits the calculator file of the test repository, one that calls the completion tool), `goal_question_blocked_again` (the
    same line for ever, also after a message), `goal_question_plain` (the question in plain words in text-only rounds), `goal_question_no_progress` (the question with a read call
    each round), `goal_question_dead_loop` (one round with a read call and the question, then no round: the loop stops and the continues change nothing; issue 1439: after two continues and the checks of the goal card the rounds they start end the run on `no-progress`) and
    `goal_question_then_polling` (the two `BLOCKED:` rounds of `goal_question_blocked`, then after the message one round of the 60 varied calls of `goal_round_polling`).
    Issue 461 also has `goal_question_changed_max_tokens`, `goal_question_changed_refusal` and `goal_question_changed_max_turn_requests` (a scripted first run that writes the
    calculator file and answers the prompt `max_tokens`, `refusal` or `max_turn_requests`, then the two `BLOCKED:` rounds), `goal_question_max_tokens` (the same first run with
    no edit, answered `max_tokens`), `goal_question_restored` (a round writes the calculator file, the next puts it back as it was, then the two `BLOCKED:` rounds),
    `goal_question_changed_in_round` (a round writes the calculator file, then the two `BLOCKED:` rounds) and `goal_question_no_message` (the first prompt served by
    `end_turn_empty`, a turn that ends `end_turn` with no final message, then rounds that read the calculator file and say nothing until the `no-progress` brake).
  - `engines/fake-acp/transcripts/direct/i1439_*/` (issue 1439; `crates/agentd/tests/i1439_dead_loop_open_goal.rs`): goal-loop scenarios whose loop stops while the goal is open.
    `i1439_aborted_then_card` (first prompt served by `writes_files`): a round that writes `.ham/lifecycle/GOAL.md` with two numbered checks and ends aborted with an engine error, a round
    that ends aborted with none, then completed rounds with no change, each followed by a round that fails (one of them writes a small note file into the source folder, a change that gives the continues
    back: since the review of issue 1439 the aborted rounds get the open checks of the card, not plain continues, and the run still sends four plain continues before the card's checks), and last a round that calls the completion tool, so the prompt of the card's checks
    starts the round that ends the run on the engine's claim. `i1439_checks_then_held` (first prompt served by `gave_up_no_change`): a round that fails, then a round the engine holds for
    20 s, the round the checks of the card start, while the user's cancel ends the run. `i1439_abort_after_card` (first prompt served by `writes_files`; `crates/agentd/tests/i1439_d1439fix_review.rs`):
    a round that writes the goal card, a round that ends aborted with an engine error, one that ends aborted with none, a completed round with no change and a round that calls
    the completion tool, so each aborted round is answered with the open checks of the card and the run ends on the claim. `i1439_cause_at_the_end` (the same first prompt): a
    round that ends aborted with an engine error after 2 s, then a round that calls the completion tool, so the run ends before the spacing of round events passes.
    `i1439_cause_at_the_brake` (the same first prompt): that aborted round, then two rounds that end with the same `BLOCKED:` line, so a brake ends the run before the spacing passes.
    `i1439_checks_dropped` (the same first prompt, scripted: it writes the goal card, then a helper call that never answers holds it until the module cancels it;
    `swallow_after_cancel` 3): the engine drops the next prompts at once, the open checks of the card among them, then a round and one that calls the completion tool.
  - `engines/fake-acp/transcripts/direct/goal_decision_*/` (issue 1338; `crates/agentd/tests/i1338_goal_decision.rs`): goal-loop scenarios whose first prompt is served by
    `writes_files` (a turn that changes the calculator file and ends with a message), all but `goal_decision_no_changes`, so a brake of the loop is a stop after a changed file: `goal_decision_record` (a round
    that writes a decision record into the records folder of the test repository, then two rounds that end with the same `BLOCKED:` line naming that record and `either ... or`, then
    after the person's message a round that edits the shared gate test of the scenario and one that calls the completion tool), `goal_decision_labels` (two rounds with the same line
    naming `option A` and `option B`), `goal_decision_no_options` (a round that writes a decision record, then two rounds with the line `BLOCKED: need the API key`, which
    names no options), `goal_decision_no_changes` (the two rounds of `goal_decision_labels` after the first prompt of
    `gave_up_no_change`, which changes no file) and `goal_decision_late_record` (two rounds with the line of `goal_decision_record`; the second writes the record after its text, so the record is
    written in the last round; run with `AGENTD_GOAL_SETTLE_MS=0`).
  - `engines/fake-acp/transcripts/direct/oc_goal_*/`: the scenarios of the goal loop the harness drives. Each is a handshake and one `turn-N.jsonl` per prompt, in the shape
    OpenCode v2.2.6 puts on the wire (tool calls with `name`, shell calls titled by their command, the helper tool `subagent`); the claim lines carry the nonce `TESTNONCE0000000` that the test gives the module.
    `oc_goal_hand_over_2` is the scenario of the restarted process (session `fake-session-0002`).
  - `engines/fake-acp/transcripts/direct/mcp_*/` and `engines/fake-acp/transcripts/direct/mcp_fresh_done/`: the scenarios of the tool hook. Their tool calls are
    played by the fake engine's MCP client (`crates/ham-e2e/src/fake_mcp.rs`) and are never relayed as written: `mcp_call` (one call of `code_search`), `mcp_connect_none`,
    `mcp_connect_handshake_only` and `mcp_connect_full` (the same call after a `mcp-connect:` directive), `mcp_delete_settings` (the engine deletes its registration file after it connected),
    `mcp_two_calls_edit_settings` (two calls, the engine rewrites its file), and `mcp_stuck_then_fresh` with `mcp_fresh_done` (the loop-guard scenario of `stuck_engine_stop_then_done`
    with a call and a rewrite of the file in the first session, then a fresh session with a call of its own).
- `direct-probe/` and `containers/`: the scripts of the isolation probe, and the Testcontainers probe project of the in-session container
  smoke; each has its own `AGENTS.md`.
- `fanout-kata/oracle/`, `load-kata/oracle/` and `ts-lib/oracle/`: oracle tests with no repository beside them (pytest files in `fanout-kata`;
  pytest files, `cards.json` and a checker module in `load-kata`; vitest files in `ts-lib`). `infra/lib/stacks/delivery.ts` bundles each as a
  CDK asset: the PR-check build reads `oracle_fanout_kata`, `oracle_load_kata` and `oracle_ts_lib` as its secondary sources.
- Fixture repositories (directories below `fixtures/` with their own package manifest, such as `python-calc/repo/` and `containers/tcprobe/`)
  are data: they carry no `AGENTS.md`, and `scripts/dox_lint.py` exempts them.
- Recorded data only: no secrets, session tokens, cookies, customer data or real credentials;
  transcripts carry placeholder IDs only. Synthetic entries carry `"synthetic": true` or say so in
  their child `AGENTS.md`.

- `replays/<name>/`: a trace measured on a real job, kept as data and read by `crates/agentd/tests/direct_goal_command_replay.rs`, which writes each row as a `/proc` for the real probe.

## Work Guidance

## Verification

```bash
cargo nextest run -p agentd --test all direct_invocation::
uv run --no-project --python 3.12 python -m unittest
python3 -m unittest discover -s scripts/tests -p
```

## Child DOX Index

| Path | Covers |
| --- | --- |
| `acp/AGENTS.md` | Real-engine ACP transcripts: handshakes and synthetic turns |
| `python-calc/AGENTS.md` | Calculator fixture: repo, oracle tests, the CodeCommit PR-check buildspec and pins |
| `fanout-kata-24/AGENTS.md` | Sample project whose oracle files the delivery stack carries |
| `rules-clash/AGENTS.md` | Name-clash fixture: the `hamh-e2e-rules-clash` repo whose managed rule in `.cline` takes the name of the user's canary rule, PR-check buildspec and pins |
| `ntier/AGENTS.md` | See that file. |
| `direct-probe/AGENTS.md` | Isolation probe sources that the agentd sandbox tests read |
| `adr-repo/AGENTS.md` | See that file. |
| `direct-input/AGENTS.md` | The golden files of the user correction path: the `needs-input` question, its acknowledgements, the answer, the `instruct` control, the run-list member and the summary members |
| `direct-messages/AGENTS.md` | The golden files of message control: the send request and answers, the messages page, the hand-out notice, the session report, the claim, seal and outcome calls and the stored message items |
| `fault-rig/AGENTS.md` | See that file. |
| `containers/AGENTS.md` | See that file. |
| `lifecycle/AGENTS.md` | The live lifecycle validation: the baseline arm's rule files and the real output of the research judges that the driver's parser is tested on |
| `research/AGENTS.md` | Row DIRECT-RESEARCH: the prompt of both arms (the pinned is-plain-obj repository and commit, the `ham-research` steps, one `curl` and `limits`) and the record-directory contract the judges read (`record.json`, the stored research objects, the placement listing, the delivered trees) |
| `rules/AGENTS.md` | The earlier texts of the default rules file (`fixtures/rules/default-earlier/`, from git), whose hashes `crates/ham-core/assets/default-rules.history.json` lists, and every text the default review file has had (`fixtures/rules/review-defaults.json`, from git), whose earlier hashes `crates/ham-core/assets/default-review.history.json` lists; the tests of `ham rules init` read them |
