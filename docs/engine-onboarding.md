# Adding an engine

An engine is a coding-agent program that the harness starts for a run. Cline and OpenCode run today. Codex has a profile and is not selectable
yet. This page lists the steps a new engine takes. Each step names the file it changes and the test that holds it, with Cline, OpenCode and Codex
worked through as examples.

The harness builds each protection and each tool once, for every engine. A new engine adds a profile and a template, and adds Rust code only
where the engine differs. That code lives in `crates/agentd/src/engine/`, and [engine/PARITY.md](../engine/PARITY.md) names each such
difference. A profile file is compiled into the build (`crates/harness-core/build.rs`), so every boundary of the build knows the engine
with no change to the boundaries' code. Its template is read from `engine/profiles/templates/` when it is rendered. Steps 1 to 4 and 6 are
files of `engine/`. Step 5 adds the engine's row of kill switches to `crates/agentd/src/engine/layout.rs`, because a launch of an engine
with no row is refused. Steps 7 to 9 add the engine to the tables that judge a run: the parity test, the catalog, the client's table of
engines and the table of display names.

The profile conformance test, `crates/harness-core/tests/i524h_engine_onboarding.rs`, renders the tool-server template of every profile the way
agentd does and checks the result and the profile against the rules of steps 1 to 6. It runs for each profile of the build, the fake ACP engine
included, so a new profile is checked on the build that adds it.

## 1. Profile

One TOML file in `engine/profiles/`, named after the engine. It holds the launch of each transport (`[transports.acp]`: argv, stdin, the cancel
method), the variables of `[env]`, the variables `envRemove` takes out, the pinned `[binary]`, `hiddenPaths`, the optional `[mcp]` table, the gate and
its rows. `crates/harness-core/src/engine_profile.rs` loads and validates it, and `engine/profiles/AGENTS.md` has the rules of each field.

- Cline: `engine/profiles/cline.toml` starts the fork binary with `--acp`, `--config {configDir}` and `--data-dir {dataDir}`.
- OpenCode: `engine/profiles/opencode.toml` starts `opencode acp` and points the XDG folders at the session's folders.
- Codex: `engine/profiles/codex.toml` starts the adapter bundle codex-acp with the image's pinned Node, and names the Codex binary in `CODEX_PATH`.

## 2. Pins and fetch

The engine's source or release asset is pinned by commit or SHA-256 in `engine/sources/` and in `engine/lock.toml`, and `scripts/engine-fetch`
fetches it at build time. No engine source or binary is stored in this repository. The profile's `[binary] sha256` equals the lock.
`crates/harness-core/tests/real_profiles.rs` holds the Cline and OpenCode profiles to the lock, `crates/harness-core/tests/b792_engine_pin.rs`
the four places of the OpenCode pin, and `crates/harness-core/tests/i524_codex_pin.rs` the Codex pair.

- Cline: `engine/sources/cline.toml` pins the tag and the commit, and the patch series is in `engine/cline/`.
- OpenCode: `engine/sources/opencode.toml` pins the release assets.
- Codex: two artifacts move as a pair, `engine/sources/codex.toml` and `engine/sources/codex-acp.toml`.
  `crates/harness-core/tests/i524c_codex_profile.rs` fails when one moves alone.

## 3. Template of the tool server

The `[mcp]` table names a template under `engine/profiles/templates/`. agentd fills `{toolsName}` and `{toolsUrl}` once the harness's tool server
answers (`crates/agentd/src/direct/tools/register.rs`). The conformance test renders each template the same way. The result has to be one JSON
document with one table, one server under the harness's tool name and the address agentd named. It may hold no other host, no credential or
header, and no command to start in its place.

- Cline: `engine/profiles/templates/mcp-cline.json` uses the nested `transport` form with `streamableHttp` and a timeout of 120 seconds.
- OpenCode: `engine/profiles/templates/mcp-opencode.json` is a `remote` entry. agentd hands it to the engine in its inline configuration.
- Codex: `engine/profiles/templates/mcp-codex.json` is a `mcp_servers` entry with `tool_timeout_sec`. agentd writes the server into the
  session's `config.toml` (`crates/agentd/src/engine/codex/launch.rs`).

## 4. Hidden paths

`hiddenPaths` names every file and folder of a repository that the engine reads as its own configuration. Every run sets the union of all
profiles' paths aside, whatever engine runs. `crates/agentd/tests/engine_parity.rs` (row "hidden paths") and
`crates/delivery/src/validator.rs` hold them.

- Cline: `.cline/hooks/**`, `.cline/plugins/**`, `.cline/agents/**` and `.clinerules/hooks/**`.
- OpenCode: `opencode.json`, `opencode.jsonc` and `.opencode/**`.
- Codex: `.codex/**`.

## 5. Telemetry switches

Telemetry and self-update are off in every launch. The switches are variables of the profile, keys of a settings file that agentd locks, or keys
of the engine's own configuration file. `crates/agentd/src/engine/layout.rs` (`kill_switches`) lists them per engine, and a launch without one
does not start. The conformance test refuses a profile that keeps the Bedrock bearer token or names a credential in `[env]`.

- Cline: `CLINE_NO_AUTO_UPDATE` and the locked `telemetryOptOut` and `autoUpdateEnabled`.
- OpenCode: the `OPENCODE_DISABLE_*` variables of the profile.
- Codex: keys of the session's `config.toml` (`crates/agentd/src/engine/codex/config.rs`), the image's requirements file
  `images/worker-python/codex/requirements.toml` (among them `features.plugins = false` and `allow_remote_control = false`),
  `CODEX_ACP_PROMPT_SUGGESTIONS = false` for the adapter, and `CODEX_INTERNAL_APP_SERVER_REMOTE_CONTROL_DISABLED = 1` for Codex's remote-control loop.

## 6. Rows

The profile's `[[rows]]` are its qualification gate. The conformance test refuses a profile without a local gating handshake row.

- Cline: the gate QG-C, sixteen rows in `engine/profiles/cline.toml`, of which only the handshake row is local.
- OpenCode: the gate QG-O, nine rows in `engine/profiles/opencode.toml`: the handshake, cancel and command time limit rows are local, and
  the microVM smoke, model routes, rules and quarantine, reject-and-continue, egress capture and credential binding rows need a stage.
- Codex: the gate QG-X, the same nine rows for Codex, `K0-X` to `K16-X`, in `engine/profiles/codex.toml`.
  `crates/harness-core/tests/i524c_codex_profile.rs` holds the rows.

## 7. Parity column

The parity table in `crates/agentd/tests/engine_parity.rs` lists every protection and tool. A new engine profile fails the test until the table
has a column for it, and each row needs an assertion or a named exception for the engine. The engine also names where it reads the placed skills
and the DOX starter in `crates/agentd/tests/i524h_codex_skills_dox.rs`. `PARITY_WRITE=1` rewrites
[engine/PARITY.md](../engine/PARITY.md) from the test.

- Cline: every row is asserted except the command time limit by effect (the fork's own code) and three tools no engine has.
- OpenCode: every row is asserted except the same three tools; the DOX starter reaches it as the second entry of `instructions` in its inline
  configuration.
- Codex: every row is asserted except the command time limit (Codex 0.172.0 has no place for one), the delivery's list of engine
  configuration, provider data sharing and the same three tools.

## 8. Catalog rows

A model is a choice for the engine only with a row in `engine/catalog/models.json` that names the engine and has a passing smoke record. The
client lists the engine as not available until its row in `crates/ham-core/src/engines.rs` says it is available.

- Cline: a row with no `engine` member is a Cline row.
- OpenCode: its rows name `"engine": "opencode"`.
- Codex: no row yet. The rows come with their smoke records, and the client keeps Codex as not available (`crates/ham-core/src/engines.rs`).

## 9. Display name

The name a person reads is in `ENGINE_DISPLAY_NAMES` of `crates/harness-protocol/src/common.rs`. The outcome labels use it ("Codex reported
done"). agentd's own words name the engine through `crates/agentd/src/engine/direct.rs` (`engine_label`) and
`crates/agentd/src/engine/direct_words.rs`.

- Cline: `Cline`.
- OpenCode: `OpenCode`.
- Codex: `Codex`, in the table already.

## Planned engines

The harness can take more engines, and no work on these has started. Each needs the nine steps above. The questions below are still open.

### Pi

Pi is an open-source terminal coding agent. It has no ACP mode of its own.

Open questions:

- Which bridge would run it: pi-acp, which its README calls an MVP-style adapter, or a bridge of this project?
- Which files of a repository does Pi read as its own configuration, for `hiddenPaths`?
- Which variables or settings turn its telemetry and its update check off, and can a session's own files change them?
- Can it register an HTTP tool server from a file agentd renders, and with which keys?
- Where does it read rules, skills and the root `AGENTS.md`, and can that place be read-only for its user?

### Kiro CLI

Run without a person, it needs `KIRO_API_KEY`, a long-lived key made in the Kiro web app. The product allows no long-lived credential in the
microVM. Kiro supplies its own models, and Bedrock is the only model provider.

Open questions:

- Can Kiro CLI run with per-session STS credentials instead of `KIRO_API_KEY`?
- Can it use models on Bedrock only, with no model service of its own?
- Does it speak ACP, or which bridge would carry it?
- Which files of a repository, such as its own dot folder, does it read as its own configuration?
- Which switches turn its telemetry and its update check off?
