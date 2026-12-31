# engine

## Purpose

The pins of every third-party engine and plugin, the patch series of our Cline fork, the engine profiles, and the static model list. The harness
builds the Cline engine from an upstream commit plus patches, never from a floating release, and runs the result with telemetry off (root
invariant 3).

## Ownership

Owned by the root contract. `cline/` owns the Cline fork's lock, patches, rebase script and fork documentation. `profiles/` holds one
profile per engine (`cline`, `codex`, `fake-acp`, `opencode`). `catalog/` holds the static list of the supported models. `policy/` holds the
pinned worker image key. `rules/deps/` holds recorded dependency data. `PARITY.md` is the parity table of the engines. `sources/` holds the source declarations (one file per engine or plugin). `plugins/` holds the observer plugin the
worker image ships, the lock of both plugin folders and the helpers that check them; the goal plugin folder itself is fetched at build. The build entry points live in `scripts/` and
read the locks and the source files from here.

## Local Contracts

- `cline/` holds a lock file, patch files (the series and, under `cline/patches/tdd/`, the exported test-only commits) and the rebase
  script; no vendored upstream source.
- A lock pins the upstream URL, tag, commit, the SHA-256 of every patch file, and the tree hash
  after the series applies. The build fails on any mismatch.
- Patches are `git format-patch` output, numbered from `0001` with no gaps, stored byte for byte.
- `sources/` is the one place a third-party pin is declared (`sources/AGENTS.md`). The Cline tag and commit are pinned in `sources/cline.toml`, and
  `cline/lock.toml` and `lock.toml` carry the same values; `scripts/engine-fetch check` fails when they differ.
- `lock.toml` (this directory): the promoted Cline binary, the OpenCode release pins and the Codex pair: `[codex]`, the Codex 0.172.0
  linux-arm64 musl release asset and its binary, and `[codex-acp]`, the npm tarball of its ACP adapter codex-acp 2.13.0 and its bundle, with
  `codexVersion`, the Codex the adapter declares; the two move together, never one alone (`sources/AGENTS.md`). The worker image installs the Codex
  binary at `/opt/harness/bin/codex` (mode 0755) and the adapter bundle at `/opt/harness/engine/codex-acp/index.js` (mode 0444), for `profiles/codex.toml`, which launches the bundle and names the binary in `CODEX_PATH`
  (`crates/harness-core/tests/i524c_codex_profile.rs`); a run chooses Codex like the other engines. The
  profiles in `profiles/` and `images/codebuild/worker-python.yml` carry the same values
  (`crates/harness-core/tests/real_profiles.rs`; `crates/harness-core/tests/i524_codex_pin.rs` for the Codex pair).
  Its `[cline] tree` is the series tree of `cline/lock.toml`; between a series change and the next
  promotion the binary fields name the previous build (`cline/AGENTS.md`, "Promoting a series").
- Reasoning under ACP is off in this series unless the engine profile's ACP argv carries `--thinking` (and optionally `--reasoning-effort
  low|medium|high|xhigh`). `profiles/cline.toml` carries neither, on purpose: direct run leaves Cline as it is.
  A profile gets the flags only with a measurement (`cline/AGENTS.md`, "ACP reasoning at 3.0.71"). agentd adds `--thinking <level>` to each direct run's launch itself (the user's level, else the model's catalog level); the profile stays flagless.
- `PARITY.md` (this directory) lists every protection and tool built for engines and how each applies to each engine the build has a profile for (Cline, OpenCode and Codex): asserted, a named exception, or owed by another lane. `crates/agentd/tests/engine_parity.rs` renders the table between the `parity:begin` and `parity:end` markers and fails when the file differs (`PARITY_WRITE=1` rewrites it); a new engine profile fails that test until the table has a column for it. The rows `skills reach the engine` and `DOX starter reaches the engine` run `crates/agentd/tests/i524h_codex_skills_dox.rs`, which fails for an engine that does not name where it reads the placed skills and the DOX starter; the row `memory guard` holds both Codex processes, the Node adapter and the Codex app server, as the engine's own.
- `docs/engine-onboarding.md` is the checklist of a new engine: profile, pins and fetch, the template of the tool server, hidden paths, telemetry switches, rows, the parity column, catalog rows and the display name, with Cline, OpenCode and Codex worked through and Pi and Kiro CLI planned. `crates/harness-core/tests/i524h_engine_onboarding.rs` holds its steps and is the profile conformance test: it renders every profile's tool-server template as agentd does (the fake ACP engine included) and checks the rendered file and the profile against the profile rules.
- Build scratch and outputs go only under the scratch directory that `TMPDIR` names.

## Codex

- The pins: the ACP adapter `@agentclientprotocol/codex-acp` 2.13.0 (Apache-2.0) and `@openai/codex` 0.172.0 with its platform package
  `@openai/codex-linux-arm64` (the version the adapter's range resolves to). The two move together.
- Codex's own retries cannot be set for Bedrock: 0.172.0 refuses a `config.toml` that names `request_max_retries` or `stream_max_retries` under
  `model_providers.amazon-bedrock`. Its defaults hold (4 and 5), and HTTP 429 is not among what they repeat unless the answer names a wait; agentd retries the turn (issue 1531).

## Work Guidance

- Change a lock and its patch files in the same commit, then run the engine's verify-only check.

## Verification

```bash
python3 scripts/dox_lint.py .
scripts/engine-fetch check                  # ENGINE-FETCH-CHECK PASS: the source files, their pins against the older locks, the plugin lock, the repository scan
scripts/build-cline-fork.sh --verify-only   # needs CLINE_FORK_WORK_DIR; see engine/cline/AGENTS.md
```

## Child DOX Index

| Path | Covers |
| --- | --- |
| `cline/AGENTS.md` | Cline fork: upstream pin, patch series 0001-0022 on cli-v3.0.71, lock, rebase procedure, promotion of a series, telemetry rule |
| `profiles/AGENTS.md` | Engine profiles: launch per transport, env, hidden paths, binary pin, K rows; `cline`, `codex` (the codex-acp bundle over ACP, QG-X), `fake-acp`, `opencode` |
| `rules/AGENTS.md` | `rules/deps/`, the recorded dependency data (the Go approved module list and the Maven notes) |
| `policy/AGENTS.md` | `image-key.pin`, the pinned worker image key that `scripts/image-key-guard.sh` checks |
| `sources/AGENTS.md` | The pins of every third-party engine and plugin the product fetches (`cline`, `goal-plugin`, `esbuild`, `opencode`, `codex`, `codex-acp`): kind, URL, commit or SHA-256, build recipe id, SPDX licence; the pair rule of Codex and its ACP adapter; the authored recipe files; the rules for moving a pin (`scripts/engine-fetch update`) |
| `plugins/AGENTS.md` | The goal plugin's lock and rules (the folder is fetched and bundled at image build), the harness-rounds observer plugin, the lock of both and the helpers that check them |
| `catalog/AGENTS.md` | `models.json`, the static list of the supported models with their smoke records, and the smoke record files |
