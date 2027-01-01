# engine/catalog

## Purpose

The static model list of a direct run (invariant 6): `models.json` names the owner's supported models, the one Bedrock
route each runs on, its context window, its output limit and its smoke record. A model is selectable only with a passing smoke
record. `smoke-us.zai.glm-5.3.json` and `smoke-global.anthropic.claude-fable-5-2.json` are the committed smoke records behind the GLM 5.3 and Claude Fable 5.2 rows.
`smoke-us.openai.gpt-6.2-sol.json` and `smoke-us.openai.gpt-6.2-astra.json` are the committed smoke records of GPT-6.2 Sol and GPT-6.2 Astra on the Cline engine.
`smoke-us.anthropic.claude-opus-5-6.json` and `smoke-opencode-us.anthropic.claude-opus-5-6.json` are the committed smoke records of Claude Opus 5.6 on the Cline and the OpenCode engine (issue 1490).
`smoke-codex-openai.gpt-6.2-sol.json` and `smoke-codex-openai.gpt-6.2-astra.json` are the committed smoke records of the same two models on the Codex engine (issue 1332).
`reasoning-levels.json` is the committed live table behind the `reasoning` object of every row.

## Ownership

Owned by `engine/AGENTS.md`. `crates/ham-core/src/models.rs` compiles `models.json` in (`include_str!`) and is the one parser:
`crates/control-api/src/direct_models.rs` re-exports it for control-api, and `ham` and the TUI read the same list.

## Local Contracts

- `models.json` lists the Cline models (the rows with no `engine`) in this order, each with one Cline route: Claude Opus 5.5 (`us.anthropic.claude-opus-5-5`),
  Claude Sonnet 5.5 (`global.anthropic.claude-sonnet-5-5`), GPT-6.1 Sol (`us.openai.gpt-6.1-sol`), GPT-6 Astra
  (`us.openai.gpt-6-astra`), GLM 5.3 (`us.zai.glm-5.3`), Claude Fable 5.2 (`global.anthropic.claude-fable-5-2`), GPT-6.2 Sol (`us.openai.gpt-6.2-sol`), GPT-6.2 Astra (`us.openai.gpt-6.2-astra`) and Claude Opus 5.6 (`us.anthropic.claude-opus-5-6`). File order is also the order of failover targets, so a new model is appended, never inserted (`crates/control-api/tests/direct_models.rs` pins the list). All of them run on Bedrock Converse. The GLM 5.3 profile exists only as `us.`
  and `global.`, and the Mantle list has no GLM 5.3. Ids outside the list (for example `zai.glm-5` and `us.zai.glm-5`) are refused.
- Each row has `id`, `name`, `vendor`, `alias`, `baseModelId`, `protocol`, `region`, `contextTokens`, `maxOutputTokens`,
  `smokeRecordId` and `smokedAt`. Each row but the two of Claude Opus 5.6 also has `tpmQuotaCode` (issue 1212): the Service Quotas code (service code `bedrock`) of the tokens-per-minute quota of the row's own
  route in the row's Region, read with ListServiceQuotas (codes are the same in every account; an alternate route carries none): Converse for a Converse row, and for a row
  on the Mantle Responses route the Mantle input tokens-per-minute quota (issue 1332: GPT-6.2 Sol L-90349BF7, GPT-6.2 Astra L-5A84392F, read in us-east-1). Mantle splits
  input and output and a row holds one code; a coding session's calls are mostly input (the Codex records' turns read 9,499 to 29,286 cached input tokens against 76 to
  117 output tokens), so input is the quota a burst meets first. The Mantle output quotas (L-E07C0CD5 and L-3ECC9A1D) are not read by the stage. `Models::from_rows` refuses a code that is
  not `L-` and 8 characters 0-9 and A-F, and `Catalog::parse` two rows of one id with different codes; `crates/ham-core/tests/i1212_quota_codes.rs` pins the codes. The rows of Claude Opus 5.6 (issue 1490) carry no
  `tpmQuotaCode` because Service Quotas lists no tokens-per-minute quota for that model; a code is never made up, so the stage reads nothing for them and
  the model list shows no quota state for them (`NO_SERVICE_QUOTA` of the same test lists them, with the reason). control-api
  reads the quota in the stage's own account before it creates a run and for the model list (`crates/control-api/src/quota.rs`). `contextTokens` is required because the Cline fork compacts context only when the window is known
  (patch 0010).
- A row may carry `moreRegions` (issue 1502): the model's other inference Regions, each `region`, `smokeRecordId` and `smokedAt`; `region` stays the first, the default.
  A run may name one with a record. `Models::from_rows` refuses a blank or repeated Region and `moreRegions` on a row that needs AWS data review.
- The Cline rows of GPT-6.1 Sol and GPT-6 Astra carry `contextTokens` 920,000. The Cline fork reads the figure as the most input it may send and compacts at
  nine tenths of it. Bedrock accepted an input of 921,663 tokens for both models, with the output limit the engine asks for, and refused an input of 921,993 tokens
  (Converse calls of plain repeated text on both routes of each model; the measurement is filed with the project's evidence, outside this repository, and the rows'
  own smoke record ids did not change). The rows said 1,000,000 and 1,050,000, so the engine would have compacted at 900,000 and at 945,000 tokens: a long run on
  GPT-6 Astra was refused before that point. Their OpenCode rows carry 900,000: agentd declares a row's window and output limit to OpenCode as
  two figures (`limit.context` and `limit.output`), and the OpenCode rows of all four OpenAI models follow the rule below. `crates/ham-core/tests/b864_window.rs` pins the figures; a row's window is changed only with a measurement.
  The Cline rows of GPT-6.2 Sol and GPT-6.2 Astra carry 920,000 for the same reason: Bedrock accepted an input of 921,553 tokens for them and refused 921,663 (their record
  files hold both figures, and `crates/ham-core/tests/b862_rows.rs` holds each row at or below the measured figure). Their OpenCode rows carry 900,000 and the measured
  output limit of 128,000; 131,072 as the output limit makes every OpenCode turn fail.
  The Cline and OpenCode rows of Claude Opus 5.6 carry 990,000, below the 999,855 tokens Bedrock accepted on both of its routes (999,874 was refused; the S6
  record holds both figures), and the OpenCode record of that row declared the same window (`declaredLimit.context`).
- The OpenCode rows of the four OpenAI models carry `contextTokens` 900,000. The pinned OpenCode 2.2.6 budgets with the smaller of `limit.context` and the input limit of its own model list (922,000 for
  GPT-6.1 Sol and GPT-6 Astra; none for the GPT-6.2 models), shortens a conversation when its count of the input reaches that figure less the larger of 15 percent of it and 16,000 tokens (765,000 of
  900,000; the output limit does not move it). Its summary request carries the whole conversation as the turn that crossed the point left it, also past the window (shown by the fault probe for a small
  transcript only); only its output cap shrinks, down to 1,024 tokens. So the room is the point plus one turn: with 900,000 a turn may add up to 156,553 tokens past 765,000 before Bedrock refuses the
  summary request (921,553 accepted for GPT-6.2 Sol and GPT-6.2 Astra). When Bedrock refuses it, OpenCode retries with a cut transcript (case `ocrefuse_summary_*`). With the maker's 1,050,000 GPT-6.2
  Sol and GPT-6.2 Astra shortened at 892,500, 29,053 below the accepted input, less than a whole turn; the four rows share 900,000. The same probe showed that the Cline fork shortens at nine tenths of
  `contextWindow` whatever `maxTokens` is (8,192, 128,000 or 131,072).
- Claude Fable 5.2 and Claude Opus 5.6 (issue 1490, on both engines) carry `requiresProviderSharing: true`, an optional boolean that is false when absent. A model that needs it needs AWS data review: it runs only in an account whose Bedrock data retention mode is `aws_review` or the legacy `provider_data_share`, and only for a run that agrees that AWS keeps its prompts and answers inside AWS for up to 30 days and may review them (nothing is sent to the provider): `ham` refuses it while `run.provider_sharing` is off, control-api refuses a request without `providerSharing: true` (400 `provider-sharing-required`), and a run on any other model never gets it as a failover route. The row has its live record (the S6 smoke of both routes and the reasoning table, run in one test account and Region while its data retention mode was `provider_data_share` for the length of the calls and `inherit` again afterwards), so it is selectable; a row without a record stays pending and is refused (422 `model-not-smoked`, invariant 6). Its id is written once, as the row's `id` in `models.json`; the second profile is its one `alternateRoutes` entry. `crates/ham-core/tests/b803_catalog_sharing.rs` pins the row.
- `alias` (`opus`, `sonnet`, `sol-6.1`, `astra-6`, `glm`, `fable`, `sol`, `astra`, `opus-5.6`) is the short name that `ham --model`, `HAMH_MODEL`, `ham config set default_model` and
  the TUI accept. The row with `"default": true` is Claude Opus 5.5 on Cline and OpenCode, the model a run uses when the user sets
  nothing. The row with `"defaultWithReview": true` is Claude Opus 5.6, the model such a run uses when it agrees to AWS data review (issue 1490): one row of an engine at most,
  smoked, with `requiresProviderSharing`, and served only while the stage's operator chose no default for the engine. Codex has no such row. Both cost more per token than Claude
  Sonnet 5.5 (`crates/control-api/src/cost/prices.json`). `crates/ham-core/tests/i1490d_default_model.rs` pins the mark. `crates/ham-core/tests/models.rs` pins the aliases and the default. A name is 1 to 24 characters of lower-case letters, digits, `-` and `.`;
  it starts and ends with a letter or a digit and holds no two dots in a row, so it can carry a version (`sol-6.1`). A name is used once in an engine's list and is never a
  model id or an alternate route id of that list (`ham_core::models`, `crates/ham-core/tests/b862_names.rs`).
- A row has one name. `sol` and `astra` are the names of GPT-6.2 Sol and GPT-6.2 Astra. GPT-6.1 Sol and GPT-6 Astra keep their rows, records and ids and are `sol-6.1` and
  `astra-6` in the rows of both engines; their Cline rows carry a `note` that says so (`An earlier Sol model. The name sol now selects GPT-6.2 Sol; sol-6.1 selects this model.`,
  and the same for Astra), with no release number and no date. `crates/ham-core/tests/b862_rows.rs` pins the names, the notes, the order of the rows and each new row to its
  record files.
- `latest` is reserved: `ham_core::models` refuses it, in any case, as the id, alias or alternate route id of a row of any engine's list. Typed to
  `--model`, `HAMH_MODEL` or `default_model`, it names the model a run on that engine gets when nothing is set: the stage's default model of the engine
  when the stage serves one, else the row of that engine marked `"default": true`. `ham config set default_model latest` stores the word. Re-evaluate the default
  row of an engine's list whenever a row is added to that list or a smoke record changes: moving the mark changes the model of every user who sets
  nothing or sets `latest`. `ham` resolves `latest` at each new start and sends the concrete id; it never reads the word from a run record
  (`Models::find` and `Models::check` do not know it). `crates/ham-core/tests/i518_latest.rs` holds these rules.
- A row may carry `note`, one line that `ham models` prints under the table and `GET /v1/direct/models` returns. The GLM 5.3 row has
  one: it reasons at high effort by default, a long reasoning turn can take many minutes at high and can end without an answer at xhigh, and it
  stays selectable but is not recommended for a first run. `crates/ham-core/tests/models.rs` pins which rows have a note and what it says.
- A row may carry `engine`: the name of the engine profile it was smoked with, `cline` when absent. The same `id` may be listed once for each engine, each row with its own route, window, reasoning record and smoke record; aliases and the `default` row are per engine (`ham_core::models::Catalog`; `Models::parse` reads the Cline rows only, so a caller that predates the dimension keeps its list). A start request is accepted for an (engine, model) pair only with a row of that engine that has a passing smoke record. Rows of another engine are added by copying the Cline row of the model, setting `engine`, removing `default` and `alternateRoutes` unless that engine has smoked them, and replacing the smoke record ids with that engine's own; no existing row changes. Rows of another engine are added in the release that deploys that engine's worker image and Lambdas: until a row with a passing smoke record exists, no request can name the engine, so the catalog is the gate that keeps a stage with older readers from accepting a run it cannot start. `crates/ham-core/tests/b787_catalog.rs` pins the rules.
- control-api refuses every id that is not listed (422 `unknown-model`) and a listed id without a smoke record (422 `model-not-smoked`).
  `ham` and the TUI show a row without a smoke record as pending and cannot pick it.
- `smoke-us.zai.glm-5.3.json` is a copy of the audit record: Converse, `mantle: false`, `us-east-1` and `us-west-2` pass,
  window 1,048,576 tokens, 128,000 output tokens. `crates/control-api/tests/direct_models.rs` compares the GLM 5.3 row with the file.
- A row of Claude Opus 5.5, Claude Sonnet 5.5, GPT-6.1 Sol, GPT-6 Astra, Claude Fable 5.2, GPT-6.2 Sol, GPT-6.2 Astra or Claude Opus 5.6 also carries `alternateRoutes`: the model's other
  inference profile (`global.` for a `us.` model, `us.` for Sonnet's `global.`), each with its own `id`, `region`, `smokeRecordId` and `smokedAt`. A run never
  names it; the control plane lists it after the chosen route in the start request, the session credentials cover it, and agentd switches to it when the model's
  own route fails. Its window and output limit are the model's. GLM 5.3 has none (no smoked second profile). `crates/control-api/tests/direct_models.rs`
  compares each alternate with this file.
- A row may carry `contentFilterNext`: the `id` of the row of the next vendor's similar-class model, a row of the same engine and of another vendor (`Catalog::parse` refuses any other name). The Claude Opus 5.5, Claude Sonnet 5.5 and Claude Opus 5.6 rows of both engines name `us.openai.gpt-6.2-sol`. When the provider's content filter blocked a run's model and every other model of its vendor that the run may use, the run moves to that model (`Models::content_filter_chain_for` follows the names from the chosen model, skips a model that is not selectable for the engine, needs AWS data review the run may not use, or forms an unmeasured pair with the chosen model or an earlier member, and ends at a vendor it already holds). A model of a third vendor joins the chain with its rows, their smoke records and one name on the row before it; the failover lists keep their order. The tests `crates/ham-core/tests/i277v_chain.rs` and `crates/run-session/tests/i277v_chain.rs` pin it.
- Every Cline row with a smoke record carries `reasoning`: `default`, the launch level the model reasons at when the user keeps `reasoning.effort = default`
  (`low`, `medium`, `high` or `xhigh`); `accepted`, the launch levels whose coding turn through the pinned engine passed; `smokeRecordId` and `smokedAt`, the
  live table it stands on. `default` is one of `accepted`; `Models::parse` refuses a row that breaks that, an unknown or repeated level or a blank record.
  run-session copies `default` into `DirectModelSpec.defaultReasoningEffort` of the model and of its routes; control-api refuses an explicit level a row does
  not accept (422 `reasoning-level-not-accepted`). Today: GPT-6.1 Sol, GPT-6 Astra, GPT-6.2 Sol and GPT-6.2 Astra `xhigh`; Claude Opus 5.5, Claude Sonnet 5.5, Claude Fable 5.2, GLM 5.3 and Claude Opus 5.6 `high`, because
  xhigh can run into the engine's idle limit on the two older Claude models and can end without an answer on GLM 5.3, none of the xhigh long-reasoning turns of Claude Fable 5.2 finished, and the one xhigh long-reasoning turn of Claude Opus 5.6 finished but went 279.7 s without a stream event, 77 percent of the idle limit measured on its build (see below). A default moves with a one-line
  edit and a deploy of the Lambdas, not of the worker image.
- `reasoning-levels.json` is the table: `cells` of kind `route` (one Converse call on each route at low, medium, high, xhigh, max, minimal and none, with the
  request fields the pinned engine sends) and of kind `launch` (one coding turn through the engine launched with `--thinking <level>`, with the word it sent),
  `hardRuns` (one long no-tool prompt at xhigh and high, with the longest silent stretch against `idleLimitS`) and `earlierRuns` (an earlier sample). It names no
  account, profile or host. `crates/ham-core/tests/model_reasoning.rs` holds the rows of `models.json` to it.
- Engine facts behind the defaults. agentd launches the engine with `--thinking <level>` per run; the levels per model are in `engine/catalog/models.json` (`reasoning`) and the live table behind them in `engine/catalog/reasoning-levels.json`. The engine ends a turn that goes without a stream event for its idle limit ("The operation timed out."): about 360 s on its own, and in a direct run the limit the harness sets, the run's silence limit less 120 s (`CLINE_MODEL_IDLE_TIMEOUT_MS`, 780,000 ms by default, issue 1195); a Claude route sends no event while it thinks at the wire word `max` (what `--thinking xhigh` sends), which is why the two Claude models default to `high`. A direct streaming probe of the two Claude models showed that a `thinking` block with `display: "summarized"` streams reasoning text continuously (gaps of a few seconds), while the block the engine sends today can stay silent for the whole idle limit at native xhigh. A fork change that sends `display: "summarized"` for Claude is therefore the lever for a Claude xhigh default; it moves the fork series and the worker image (not built).
- `smoke-opencode-<model id>.json` is the smoke record of one model on the OpenCode engine (a model is offered on an engine only with a passing record for that engine). A record is `pass` when two prompts in one session
  both end `end_turn`, complete a tool call and end with a message, and the file they edit holds the two asked lines. Present for Claude Opus 5.5, Claude Sonnet 5.5, GPT-6.1 Sol, GPT-6 Astra and Claude Fable 5.2 on the
  pinned release. GLM 5.3 has none: Bedrock answered every call to it with a throttling error (`Too many tokens`) in all test accounts and routes at the time of the run, so it is not offered on OpenCode until a record
  passes.
- `models.json` lists a row with `"engine": "opencode"` for each of those eight records, after the Cline rows: the route facts of the Cline row of the same model, the
  `smokeRecordId`, `smokedAt` and Region of the record file, no `alternateRoutes` and no `reasoning` (OpenCode has smoked no second route and has no reasoning record). The Claude Opus 5.5 row is `default` for OpenCode and the Claude Opus 5.6 row is `defaultWithReview`, as for the default engine: the default is per engine and the live drivers read the default of the engine they run.
  GLM 5.3 has no OpenCode row. The start check reads these rows: a pair without one is 422 `model-not-smoked` with the pair named.
  `crates/ham-core/tests/b787_opencode_rows.rs` pins the rows to the files. A row is bound to its record by the model id, the record id, the time, the Region and the
  engine release. The record's `model.alias` is the name the model had on the day of the record and is not compared: a record file is evidence and is never edited
  when a name moves to a newer model.
- The Claude Fable 5.2 row of OpenCode and the Claude Opus 5.6 row of OpenCode (issue 1490) carry `requiresProviderSharing: true` like their Cline rows: the agreement is about the model and its provider, so the
  start check (400 `provider-sharing-required`) and `ham` read the same mark on every engine. `Catalog::parse` refuses a list whose rows of one model disagree on it, and
  `crates/ham-core/tests/b805_opencode_catalog_row.rs` and `b805_opencode_sharing.rs` pin the row and the rule. OpenCode takes no reasoning level (its rows carry no
  `reasoning` object and agentd places no `--thinking` argument), so the row has none of the Cline row's reasoning table or alternate route.
- Claude Fable 5.2 (measured with the same pinned engine, 5 launch samples per level). All four launch levels ended `end_turn` with the file written in every sample (low 6.5 to 9.8 s, medium 9.7 to 10.3 s, high 7.8 to 12.5 s, xhigh 25.7 to 58.5 s; `--thinking xhigh` reaches the wire as `max`, as on the other Claude models), and its two Converse routes take `low` to `max` and refuse `minimal` and `none` with the same message as Claude Opus 5.5. Its reasoning is not streamed: a direct ConverseStream of the long counting prompt at `high` and at `max` sent one reasoning block in two events and then nothing for 306 s and 273 s, until the 32,000-token cap with no answer. Through the engine the 8 by 8 form of that prompt ended in the provider's content filter ("Model returned no content because the response was blocked by a content filter") in all six runs, after 17 to 67 s. The 6 by 6 form finished at `high` in 73 s with a longest silent stretch of 60.5 s, and ended in the filter at `xhigh` after 25 s. So no xhigh long-reasoning turn of the row finished, and `default` is `high`, the level of the other Claude rows; `hardRuns` in `reasoning-levels.json` holds the eight runs (rows of model `fable`, with their `prompt`).
- GPT-6.2 Sol and GPT-6.2 Astra (the cells of models `sol` and `astra`, the names of their rows; the cells of GPT-6.1 Sol and GPT-6 Astra are labelled `sol-6.1` and `astra-6`; measured with the linux-x64 development build of the 16-patch series that `engineByModel` names, three samples of each launch level and of each long-reasoning turn). Both routes of each model take `low` to `max` as `reasoning.effort`, the field of the other GPT rows, and refuse `minimal` and `none`. The engine sends the two ids what it sends GPT-6.1 Sol and GPT-6 Astra: no reasoning field without `--thinking`, the level as `reasoning.effort`, and `max` for `--thinking xhigh`; the patch series needs no change for them. All four launch levels ended `end_turn` with the file written in every sample (GPT-6.2 Sol 3.9 to 16.2 s, GPT-6.2 Astra 6.3 to 20.6 s). The long counting prompt finished in every sample: GPT-6.2 Sol at `high` in 6 to 11 s and at `xhigh` in 44 to 75 s, GPT-6.2 Astra at `high` in 25 to 52 s and at `xhigh` in 187 to 275 s. The longest stretch without a message of the engine was 69.7 s for GPT-6.2 Sol and 269.0 s for GPT-6.2 Astra, against the idle limit of 361.8 s measured on that build (`idleLimitSByModel`). On the wire both models send a redacted reasoning block every few seconds while they reason (a direct ConverseStream of the same prompt at `max`: at most 4.7 s and 7.9 s without a stream event), as GPT-6.1 Sol and GPT-6 Astra do, so the engine's idle limit does not count that time. The table supports `default` `xhigh` and `accepted` `low` to `xhigh` for a row of either model.
- Claude Opus 5.6 (issue 1490; the cells of model `opus-5.6`, the time of their sweep in `recordedAtByModel`). Both routes take `low` to `max` as `output_config.effort` with
  adaptive thinking, the fields of the other Claude rows, and refuse `minimal` and `none` ("The provided request is not valid"). All four launch levels ended `end_turn`
  with the file written (low, medium and high in about 4 s, xhigh, which goes out as `max`, in 13.1 s). One long-reasoning turn per level (`hardRuns`, prompt `matrices-8x8`): `high` finished in
  193.7 s with a longest silent stretch of 180.5 s and `xhigh` in 294.4 s with 279.7 s, against the idle limit of 361.6 s measured on that build (`idleLimitSByModel`);
  so `default` is `high`, the level of the other Claude rows, and `accepted` is `low` to `xhigh`. The launch cells and the two long-reasoning turns ran on the November linux-x64
  development build of the 16-patch series (tree 62d51afae34a; `engineByModel` names it), while the pinned series has 22 patches (tree 63d3bca6a956), so no cell
  of this model was measured on the pinned engine. `crates/ham-core/tests/model_reasoning.rs` pins the default.
- A `smoke-opencode-<model id>.json` that the recorder writes from now on also holds, inside `turn`, `modelConfirmed` (the ACP model value the engine
  named as current before the first prompt) and, when the run declared the model's limits, `declaredLimit` {`context`, `output`}. The recorder sends no
  prompt and writes `fail` unless `modelConfirmed` is `amazon-bedrock/<the asked id>`: an engine that refuses a pick answers with its own default model,
  and such a run says nothing about the model of the record. Record a model that the engine's own list lacks with `--context-tokens` and
  `--max-output-tokens` set to the values its row will carry; the engine asks that many output tokens, so the smoke also proves the row's output limit.
  The members outside `turn` are unchanged, and a record file is never edited: a model is smoked again and the new file replaces the old one.
- The records of Claude Opus 5.5, Claude Sonnet 5.5, GPT-6.1 Sol, GPT-6 Astra and Claude Fable 5.2 are records of that recorder, with the row's window and output limit of that time declared: each names its own model in `modelConfirmed` and passes, and the
  turns ran on the linux-arm64 binary of the pin (the binary of the worker image) in place of the build host's linux-x64 binary, so `engineBinarySha256` is one of the two `member_sha256` values of `engine/sources/opencode.toml`.
- To add a route, copy a passing row and its smoke id; do not invent either.
- Codex rows are `engine: "codex"` with `protocol` `mantle-responses` (the Responses API on
  Mantle). The parser refuses a Codex row whose vendor is not `openai` or whose model is no `openai.gpt-` model, and a Codex alias that holds the word of
  another vendor's family (`ham_core::engines::models_only_of`, the table `ALIAS_FAMILIES` of `models.rs`), so no Codex row, alias or default names another
  vendor's model. A Codex row, and every row on the `mantle-responses` route, has the id `aws-mantle/<base id>` (GPT-6.2 Sol is the prefix `aws-mantle` and a slash before `openai.gpt-6.2-sol`, with
  `baseModelId` the bare id): the session policy grants Mantle only for that form (`crates/dispatcher/src/policy.rs`) and agentd maps it to the bare id Codex takes and
  back (`agentd::engine::codex::launch`), so the parser refuses another form (`ham_core::models::names_mantle_route`). Codex rows carry their own smoke records and quota codes. The parser and control-api hold the rules on a test catalog, the shipped list without its Codex rows plus
  rows of their own (`crates/ham-core/tests/i524g_codex_catalog.rs`, `crates/control-api/tests/i524g_codex_catalog.rs`, with a stand-in quota code of the right form):
  a row without a smoke record is pending and refused (`model-not-smoked`), a smoked one is a choice of the Codex list only (the Codex profile ships, so a smoked Codex row
  passes control-api, and the client's table of engines, `crates/ham-core/src/engines.rs`, offers Codex), and no Codex row is a
  failover target of a Cline or OpenCode run.
- The Codex rows of `models.json` (issue 1332) follow the OpenCode rows: GPT-6.2 Sol (alias `sol`, the Codex default) and GPT-6.2 Astra (alias `astra`), each with the id `aws-mantle/<base id>` and `baseModelId` the bare id (`openai.gpt-6.2-sol`,
  `openai.gpt-6.2-astra`), `protocol` `mantle-responses`, `us-east-1`. A record is evidence and is never edited. Each row's `smokeRecordId` and `smokedAt` are the record's; the record's `engineVersion` and `engineBinarySha256` are the release and
  bundle digest of `engine/profiles/codex.toml`, and its `codexBinarySha256` the `[codex]` `binarySha256` of `engine/lock.toml`. The rows carry no `alternateRoutes`, `reasoning` (Codex has no reasoning record), `contentFilterNext` or
  `requiresProviderSharing`. Their `contextTokens` 920,000 and `maxOutputTokens` 128,000 are the figures of the Cline rows of the same models (Bedrock accepted 921,553 input tokens on Converse); the input limit of the Mantle route was not measured.
  No switch between the two has been measured, so they are an `UNMEASURED_SWITCH_PAIRS` pair and a Codex run gets no failover route.
- This directory is outside the worker image key (`scripts/lib/digests.py` `IMAGE_EXCLUDED`): the image never reads it.

## Work Guidance

- Edit `models.json` by hand only to add a smoked route or to refresh a smoke record. Change the list and the pins in
  `crates/ham-core/tests/models.rs` and `crates/control-api/tests/direct_models.rs` in one change.
- A model added to the list becomes a failover target and a home (`Models::failover_routes_for` in `crates/ham-core/src/models.rs`). Measure its
  switches with the other models before the row ships. A pair that could not be measured in both directions goes to `UNMEASURED_SWITCH_PAIRS` in
  that file, which keeps it out of every failover list of every engine, and leaves it when its switch has passed (the two Codex rows are such a pair, issue 1332). `crates/ham-core/tests/model_routes.rs`
  pins the lists of both engines.

## Verification

```bash
scripts/cargo-slot.sh cargo nextest run -p ham-core --test all models:: model_reasoning::
scripts/cargo-slot.sh cargo nextest run -p control-api --test all direct_models:: direct::
```

## Child DOX Index

None.
