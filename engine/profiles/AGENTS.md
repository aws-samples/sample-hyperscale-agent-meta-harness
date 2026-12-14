# engine/profiles

## Purpose

One engine profile per engine, `<name>.toml`: launch argv per transport, environment, optional config emitters,
`hiddenPaths`, the binary pin, the qualification gate and its K rows with pass values. The profiles here are
`cline`, `codex`, `fake-acp` and `opencode`.

## Ownership

Owned by `engine/AGENTS.md`. The schema is `schemas/engine-profile.schema.json`, generated from
`crates/harness-protocol` (`engine_profile`); `crates/harness-core` (`engine_profile`) loads and
validates profiles.

## Local Contracts

- The file stem equals the profile `name`, and the name is the engine (`harness_protocol::common::
  Engine`, `^[a-z][a-z0-9-]{0,31}$`). The build bundles every profile here (harness-core `build.rs`),
  and `known_engine` refuses a name with no profile, so a new engine is this file and
  `fixtures/engines/<name>/` with no Rust or protocol change (`crates/ham-e2e/tests/fake_acp_engine.rs`
  runs `fake-acp` this way).
- `transports.acp` is required (the ACP seam); `transports.cli` is optional. ACP launches read stdin
  from a pipe; CLI launches read `/dev/null`.
- Strings may use only the placeholders `{workspace}`, `{dataDir}`, `{configDir}`, `{model}`,
  `{region}`, `{systemPromptFile}`, `{promptFile}` and `{fixtures}` (= `fixtures/engines/<name>`).
- `env` never sets AWS credentials or a Bedrock API key (root invariant 2).
- `transports.<t>.modelEnv` names the variable the engine reads its model from at ACP session start
  (`CLINE_MODEL` for the fork, patch 0004; `FAKE_ACP_MODEL` for the fake engine); agentd sets it to
  the run's model id when it launches the engine. It follows the env-key rule and is never a
  credential.
- The `cline` profile's ACP launch is `cline --acp --config {configDir} --data-dir {dataDir}` and
  carries no `--auto-approve`. The direct run adds `--auto-approve true` after `--acp` to its own
  launch (`agentd::engine::direct::direct_launch_argv`; the microVM is the boundary, no permission
  request reaches the client). `crates/harness-core/tests/real_profiles.rs` pins the profile's argv
  and `crates/agentd/tests/direct_launch.rs` the direct launch.
- `crates/harness-core/tests/real_profiles.rs` also pins the binary hashes: the `cline`,
  `opencode` and `codex` profiles carry the SHA-256 values of `engine/lock.toml`. `crates/harness-core/tests/b792_engine_pin.rs` holds the OpenCode release to one
  fact in four places
  and requires a release with the `/goal` command (2.2.1 or later).
- `hiddenPaths` are repo-relative; `agentd` hides the union across every profile.
- The optional `[mcp]` table says how the engine learns of the harness's tool server, which serves the `ham` tools (`code_search`
  today). `via = "file"` names the settings file the engine reads its tool servers from (`path`, under `{dataDir}` or `{configDir}`), the
  registration `template` (under `templates/` here) that agentd fills with `{toolsName}` and `{toolsUrl}` once it has bound the port, `maxResultChars`
  (1,000 to 16,000) and `shadow`, the engine built-ins to switch off once their use is counted. `via = "none"` takes nothing else. A profile with no
  table gets no tools. `cline.toml` has the table: `{dataDir}/settings/cline_mcp_settings.json`, `templates/mcp-cline.json`, 7,500 characters (Cline
  cuts a result at 8,000), `shadow = []`. The template says `streamableHttp` in the nested `transport` form and a timeout of 120 seconds
  (`crates/harness-protocol/tests/mcp_template.rs`). `harness-core` checks the table (`crates/harness-core/tests/profile_mcp.rs`).
  agentd's `tools` module reads the table through `StartupCtx::mcp()` and does the rest: it binds the server's port, fills the template, writes the file with
  the engine's user as its owner, puts it back when the engine damages it, and judges whether the engine connected (`crates/agentd/src/direct/AGENTS.md`, section
  "The tools module"). A profile with no table, or `via = "none"`, leaves a run exactly as it was.
- `opencode.toml` has the table too: `{dataDir}/settings/opencode-tools.json`, `templates/mcp-opencode.json` (an `mcp` member with one `remote` entry), 16,000
  characters. The engine does not read that file. agentd keeps it as the record of what was registered and hands the entry to the engine in its inline
  configuration (`OPENCODE_CONFIG_CONTENT`) once the modules ran, so no file the engine can write decides which tools it has
  (`crates/agentd/src/engine/opencode.rs`, `finalize_env`). Its `hiddenPaths` name every file the engine reads its project configuration from
  (`opencode.json`, `opencode.jsonc`, `.opencode/**`); the launch also closes project configuration in the engine itself.
- `codex.toml` launches Codex through its ACP adapter codex-acp: `[transports.acp] argv` is the image's pinned Node
  (`/opt/harness/gate-tools/lang/bin/node`) and the adapter's bundle (`/opt/harness/engine/codex-acp/index.js`, mode 0444). The pair has two
  artifacts and `[binary]` holds one path and one hash, so `[binary]` pins the bundle (the program the launch runs, `engine/lock.toml`
  `[codex-acp] bundleSha256`; `version` is the adapter's, which it reports as `agentInfo.version`), and `[env] CODEX_PATH` names the Codex binary
  the adapter starts, `/opt/harness/bin/codex`, whose hash is pinned in `engine/lock.toml` `[codex]`, `engine/sources/codex.toml` and the image's
  `sha256sum -c` line, not in the profile. `crates/harness-core/tests/i524c_codex_profile.rs` holds the profile to all of them and fails when one
  moves alone. `[env]` also sets `CODEX_HOME = {dataDir}/codex`, `NO_BROWSER = 1`, `INITIAL_AGENT_MODE = agent-full-access` and
  `CODEX_ACP_PROMPT_SUGGESTIONS = false` (the adapter's suggestions of a next prompt, a model call of its own, off),
  `CODEX_INTERNAL_APP_SERVER_REMOTE_CONTROL_DISABLED = 1` (issue 1337: the remote-control loop of every Codex app-server off; K0-X looks the name up
  in the pinned binary, so a release that renames it fails K0-X) and no credential;
  `envRemove` removes `AWS_BEARER_TOKEN_BEDROCK`, `OPENAI_API_KEY` and `CODEX_API_KEY`. Its `hiddenPaths` is `.codex/**`, the folder of a
  project's Codex layers; it joins the union, so it is hidden from the runs of every engine. Its `[mcp]` table names
  `{dataDir}/settings/codex-tools.json`, `templates/mcp-codex.json` (a Codex `mcp_servers` entry: `url`, `enabled`, `tool_timeout_sec = 120`)
  and 16,000 characters. The rows are QG-X: `K0-X`, `K1-X`, `K3-X`, `K5-X`, `K6-X`, `K7-X`, `K10-X`, `K13-X`, `K16-X`, with `K0-X` and `K5-X`
  local and `K16-X` live (issue 1310). The file makes `codex` a known engine name in every build, but Codex is not selectable until `engine/catalog/models.json`
  has Codex rows with passing smoke records (control-api `supported_engines`), and the client lists it as not available
  (`crates/ham-core/src/engines.rs`). agentd's Codex arm (`crates/agentd/src/engine/codex/`) writes the session's `config.toml` and its
  kill-switch table requires its keys (among them `features.plugins = false`), `CODEX_ACP_PROMPT_SUGGESTIONS=false` and
  `CODEX_INTERNAL_APP_SERVER_REMOTE_CONTROL_DISABLED=1` in every Codex launch.
- Neutrality: a profile and its template are where an engine word lives. No tool name, description or input type names an engine
  (`crates/harness-protocol/src/tools.rs`), and no agentd source outside `crates/agentd/src/engine/` does
  (`crates/agentd/tests/engine_neutral.rs`). A second engine gets a table and a template here with no change to the tool table.
- `templates/` holds the registration templates. The loaders read `*.toml` files of this directory only, and the image copies the whole directory
  (`images/worker-python/Dockerfile`), so a template reaches `/opt/harness/engine/profiles/templates/`.
- The commit that adds a fake engine profile touches only `engine/profiles/**` and
  `fixtures/engines/**`.

## Work Guidance

## Verification

```bash
scripts/cargo-slot.sh cargo nextest run -p harness-core --test all engine_profile:: real_profiles:: bundled_engines:: profile_mcp:: i524c_codex_profile::
scripts/cargo-slot.sh cargo nextest run -p harness-protocol --test all mcp_template:: engine_profile::
```

## Child DOX Index

None.
