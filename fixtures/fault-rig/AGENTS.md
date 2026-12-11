# fixtures/fault-rig

## Purpose

The case file of the failure-mode rig: `cases.json` lists failure modes of the engine that the fake Cline reproduces on demand, each with the
answer the harness must give. `crates/agentd/tests/i297_fault_rig.rs` runs every case through the whole agent in process and scores it. The rig scores
agentd's own stop classification and recovery today, and the analyzer of the recovery ladder is scored on the same cases when it exists.

## Ownership

Owned by `fixtures/AGENTS.md`. The scorer and its rules are in `crates/agentd/AGENTS.md`, and the `@fake{...}` members a case uses are in `crates/ham-e2e/AGENTS.md`
(the table is in the header of `crates/ham-e2e/src/fake_cline.rs`).

## Local Contracts

- `cases.json` is one object with `about` and `cases`, a list of cases. The scorer reads them in order. The first case is the dead engine (class `dead_engine`) and the second is
  the varied polling loop (class `polling_loop`). A class may have more than one case.
- A case has these members:
  - `id`: unique, and it starts with `i297_`.
  - `class`: one of the ten words above.
  - `what`: one sentence that says the fault.
  - `fake`: the object of `@fake{...}` that the run's prompt carries after the rig's task text.
  - `env` (optional): variables of the fake engine, each starting with `FAKE_ACP_`.
  - `settings` (optional): the run's `timeout_s` and `provider_silence_s`, and agentd's `tool_idle_s`.
  - `trigger`: proves that the fault happened, with one or more of three members: `log`, a part of a line the fake engine must have logged; `tool_calls`, the least number of tool calls the summary must count; and `distinct_titles`, the least number of different tool-call titles the run's `tool.summary` events must name.
  The rig refuses a member it does not read, in a case and in its `settings`, `trigger`, `expect`, `fake` (the members of the fake Cline's `@fake{...}` table in `crates/ham-e2e/src/fake_cline.rs`) and each entry of `fake.calls`, and a `settings` value that is no whole number.
  - `expected`: `settled` or `recorded`.
  - `why`: which code decides the answer.
  - `expect`: the answer.
- `expect` holds three members:
  - `outcome`: the `DirectOutcome` word of `summary.json`.
  - `shape`: the stop shape of the engine's own stop (`loop-guard`, `mistake-limit`, `unexplained`), read from the summary's fault hint, or `null`.
  - `recovery`: the recovery that the run's `turn.progress` events show, in order. The words are `retry:<class>` (a provider retry), `resume:<hint>`
    (an engine stop and its resume), `fresh-session:<reason>`, `switch` (a change of route or model) and `question:<reason>` (a question to the person).
  A case passes when all three members are equal and its trigger is present.
- `settled` is the answer the code is meant to give: a different answer fails the test. `recorded` is what today's code does where the right answer is not decided.
  It fails only when today's answer changes, so a change of behaviour comes with a decision and a reason. Today there are three recorded cases: the polling loop (no guard
  sees it), repeated timeouts (the idle-timeout bound applies only with failover routes) and the hung attempt (the Cline profile has no tool-idle limit by default, so the
  case sets agentd's `tool_idle_s` to 2 s).
- Every case finishes in seconds. Waits are shortened through the fake's `work_ms` and `step_ms` and the rig's configuration (`quick` in the scorer). No limit of agentd
  is lengthened to make a case pass, and no case reaches AWS or a real engine.

## Work Guidance

- To add a case, write the entry with `"expected": "recorded"` and the outcome you expect from the code. Run the scorer and read the case's `FAULT-RIG` line.
  Then settle the entry: give the answer and the `why` from the code that decides it, and mark it `settled` when that answer is the one the code is meant to give.
  A fault that the fake cannot make yet gets a new `@fake{...}` member, with its own failing test in `crates/ham-e2e/tests/` first.
- A resume or a fresh session sends a prompt without the case's script. A fault that must meet the resume uses `repeat`, and `gen` keeps a fault to the first engine
  process.
- Recorded real transcripts join this file as cases when they are recorded on a stage. This file holds no text of a real run.

## Verification

`cargo nextest run -p agentd --test all -E 'test(/^i297_fault_rig::/)' --success-output immediate`: one `FAULT-RIG <id> <class> expected=<..> got=<..> PASS|FAIL`
line per case and `FAULT-RIG SCORE <passed>/<cases>`.

## Child DOX Index

None.
