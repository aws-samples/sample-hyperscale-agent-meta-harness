# engine/plugins

## Purpose

The observer is code of this repository.

## Ownership

Owned by `engine/AGENTS.md`. The pins and the recipe of the goal plugin are in `engine/sources/` (`engine/sources/AGENTS.md`); `scripts/engine-fetch`
fetches, bundles and verifies it. The code that places the plugins and supervises the loop is the `goal` module of agentd
(`crates/agentd/src/direct/goal/`, `crates/agentd/src/direct/AGENTS.md`). The image copy is `images/worker-python/Dockerfile`
(`images/worker-python/AGENTS.md`).

## Local Contracts

- The goal plugin folder is the five files `index.js`, `package.json`, `LICENSE`, `NOTICE` and `PROVENANCE`, made by
  `scripts/engine-fetch build goal-plugin --dest <dir>` (the buildspec of the worker image runs it with the `build` directory of the checkout, then `verify`, before `docker build`):
  - `index.js` is the goal plugin of the Cline project (`engine/sources/goal-plugin.toml`: the repository cline/plugins, the file plugins/goal/index.ts at a pinned
    commit) bundled by esbuild 0.25.12 (`engine/sources/esbuild.toml`, the native binary pinned by hash) into one ES module, together with `createTool`
    of the Cline SDK, taken verbatim from the pinned Cline source (the file create.ts of its shared package) and two small stand-ins we wrote for the
    imports that function never reaches here (zod and the zod converter; `engine/sources/recipes/goal-plugin/`). The bundle needs no Node packages and
    no Node on the image's path; agentd sets the plugin mode explicitly to `in_process` (`CLINE_PLUGIN_MODE`, `crates/agentd/src/engine/goal.rs`), so
    it never depends on a bootstrap file.
  - `LICENSE` is the Apache-2.0 text of cline/plugins at the pinned commit (the build checks it is byte for byte the text of cline/cline, because the
    notice says they are the same). `NOTICE` and `package.json` are rendered from the templates of the recipe; `PROVENANCE` is rendered from the source
    files and the lock, in a fixed order with no time, host, path or architecture, so any build host makes the same bytes.
  - The build fails (exit 6, nothing published) when any of the five differs from `lock.json`, when one is missing or extra, or when esbuild bundles
    other files than the five expected inputs or writes a warning.
- `harness-rounds/` is the harness's own observer: `beforeRun` and `afterRun` append one JSON line each to
  `<data dir>/plugins/harness-rounds/rounds.jsonl` (`ev` start or end, `n`, `t`, and for an end `status`, `iterations`, the run's own token counts as the engine keeps them (`inputTokens` with both
  cache counts in it, `outputTokens`, `cacheReadTokens`, `cacheWriteTokens`; absent when the run reports none), `error` and the last 1,500 characters of the final text).
  Both lines carry the run's `runId`, and `messageIds` when the run's input held the marks agentd writes after a user message it sends while the engine
  works by itself (`[harness message <id>]`, issue 1410): the input is the user messages at the end of the conversation when the run starts (the snapshot
  both hooks receive) that came after the end of the same agent's run before it (a message a failed run left behind is no input of the resume), and marks are read from their text blocks only, never from the model's reply, a tool result or the output text (at most 32 ids).
  A sub-agent's run passes the same hooks (the engine hands its hooks to every agent it spawns, several at once), and its input is the task the model wrote, a user message: the model can copy into it only a mark it already read in a run's input, so a sub-agent's line that names a message never names one the engine did not take.
  The ids of a begun run are kept from its start to its end for at most `MAX_RUNS` = 64 runs open at once; when the map is full, the oldest entry without ids is dropped first, and an entry with ids only when every entry has ids. A dropped entry with ids makes its run's end line name nothing, so agentd sends that message again: a duplicate, never a loss.
  The length of the conversation at the end of each agent's last run is kept for at most 64 agents (the oldest is dropped). A hook that cannot read what it was
  handed writes `ev`, `n` and `t` alone and never throws. agentd's `messages` module reads a user message as read only from an end line that names it.
  agentd adds the runs that no answered prompt reported (a prompt that ended in an error, the goal plugin's own rounds) to the run's usage. Every write is inside try/catch and it calls nothing else. The goal plugin queues its follow-up prompts itself, so
  these runs have no `session/prompt` response and this file is the only place that shows where each begins and ends. The file steers and measures the
  loop; the done claim rests on the ACP stream, which the model cannot write.
- `lock.json` (version 1) holds the SHA-256 of every file of both folders under `files`, and under `sources.goal-plugin` the record of the bundle build:
  the bundler, the SHA-256 of the two inputs (the plugin source and `create.ts`), of esbuild's metafile and of the recipe files, and the bundle size.
  agentd reads only `version` and `files`: it checks the files in the image at startup and a mismatch switches the goal loop off for that run. Only
  `scripts/engine-fetch update goal-plugin` writes the goal entries and the record; `build/lock.py --write` rewrites the observer entries.
- `build/` is never copied into the image. `lock.py` checks the observer entries and the format of the goal entries; `plugin-unit.mjs` (the 15 checks of
  the goal plugin's state machine) and `observer-unit.mjs` drive the plugins by hand. The buildspec runs both against the shipped files inside the built
  image, with the image's own Node.
- No file here may hold a network call, a telemetry call or a child process; `node_modules` never appears.
- A pin bump of the Cline fork (`engine/cline/lock.toml`) goes through `engine/sources/cline.toml` (`engine-fetch check` holds the two together). The
  `createTool` input is pinned by git blob id at the Cline commit, so a bump that changes `create.ts` fails the fetch until the input is re-pinned; one
  that leaves it as it is needs nothing.

## Work Guidance

- Change a shipped file test first (`scripts/tests/test_goal_plugin.py`). For the observer run `build/lock.py --write`. To move the goal plugin to a new
  upstream commit run `scripts/engine-fetch update goal-plugin --to-head` (or `--to-tag`, `--to-commit`; `--dry-run` writes nothing) on a host with
  network access, review the diff of the source file and the lock, and run the 15 checks on the result. After a change of a recipe file run
  `scripts/engine-fetch update goal-plugin` (no reference) to refresh the lock.
- The observer changes only by a decision: agentd's supervisor and `messages` module read exactly the fields listed above.

## Verification

```bash
scripts/engine-fetch check                                                 # offline: the plugin lock against the sources, the recipe and the tree
python3 engine/plugins/build/lock.py                                       # GOAL-PLUGIN-LOCK PASS
python3 -m unittest scripts/tests/test_goal_plugin.py                      # needs docker for the observer's Node case (scripts/node.sh)
scripts/engine-fetch build goal-plugin --dest <new dir> && HAMH_GOAL_BUNDLE_DIR=<new dir> python3 -m unittest scripts/tests/test_goal_plugin.py   # network
```

## Child DOX Index

None.
