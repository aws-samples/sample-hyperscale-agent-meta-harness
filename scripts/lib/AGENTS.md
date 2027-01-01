# scripts/lib

## Purpose

Helpers behind the `scripts/` wrappers: logic that is easier to test in Python than in bash.

## Ownership

Owned by `scripts/AGENTS.md`, which documents each wrapper's user-facing contract.

## Local Contracts

- `aws_target.py`: reads the root `accounts.json` (schemaVersion 1, selector
  `HAMH_AWS_PROFILE`; per entry `account`, `region`, `profile`, `role` active|history|test, `azs` and `azIds`
  per stage, `invocationLogging` enable-and-restore|read-only) and applies its rules (exactly
  one active entry (a `test` entry never counts), unique profiles and account-Region pairs, AZ names in the entry's Region paired one to
  one with AZ IDs). `select()` is the entry `HAMH_AWS_PROFILE` names, else the active one (`TargetError`
  otherwise); `module_target()` is `select()` for module-level constants (a refusal prints `aws_target:
  <reason>` and exits 2); `accounts()`, `is_known()`, `pinned_regions(home, inference)` (home first, then
  criteria order). Issue 1168: `stage_name(flag, env)` is the stage a deploy or a teardown acts on (`--stage`, else `HAMH_STAGE_NAME`, else `direct`; a word
  that is no stage name, or two different names, is a `TargetError`), `STAGE_NAME` its rule (a lowercase letter and at most 10 lowercase letters or digits, not
  `live` or `drill` and no word of `RESERVED_STAGE_WORDS`, refused with `RESERVED_STAGE_MESSAGE`; `infra/lib/config.ts`, `harness_protocol::accounts` and the shell checks of
  `setup.sh`, `scripts/codebuild-run.sh` and `scripts/setup/runner-build.sh` hold the same, tested with `scripts/tests/fixtures/stage-name-cases.json`), and `stage_azs(t, stage)` the zones of a stage (its own lists when the
  entry names the stage, else those of `direct`); an entry may name the zones of any stage name. CLI: `shell` (the four assignments bash evals), `get <field>` and `digest` (`committed`, or the SHA-256 of the file in use). The account-file
  override: `HAMH_ACCOUNTS_FILE` (`FILE_HOOK`), an absolute path read in place of the committed file by `accounts_path`; a relative path is a
  `TargetError`; `config_digest` is the deploy record's `deploymentConfigDigest`. Python 3.8+.
- `aws_target.tried(call, service, sleep, attempts, also)` (issue 1525; tests `scripts/tests/test_i1525_aws_tries.py`): the one rule of a repeated AWS CLI call of the tools named here. `PASSING` is the list of
  errors that may pass (`also` adds the one text of a caller), and a throttle that lasts ends with `<service> asked to slow down (too many requests at once); wait a minute, then try again`.
- `source_bundle.py`: `add-accounts-file <zip> [--expect <sha256>]` adds the file `HAMH_ACCOUNTS_FILE` names to the source zip of `codebuild-run.sh` as the member
  `.hamh-build/accounts.json` (fixed time and mode) and prints its digest. `child-build-env.sh` is sourced by the first command of every buildspec under
  `images/codebuild`: given `HAMH_ACCOUNTS_FILE_SHA256` it checks that member and exports `HAMH_ACCOUNTS_FILE` for the commands after it, else it does nothing. POSIX sh.
- `build_selection.py`: which accounts.json entry a Rust build was made for, and where a deploy
  builds. `target_dir(root, t)` is `<root>/target/deploy/<account>-<region>` (the `CARGO_TARGET_DIR` of a deploy) and
  `lambda_dir(root, t, stage)` its `lambda/<stage>`. `check_binary` (repo-gateway: the selected
  account id; any other name: `None`), `check_build_output` (the harness-protocol
  `aws_target.rs` files under a target directory name the selected entry; the newest of a build root decides) and
  `check_driver` (a live-run driver such as ham-e2e: the selected account id and no other entry's) raise `Mismatch` naming the binary
  and both selections. `deploy.py` and `agentd_build.py` check every build with the first two before any upload. Why only those binaries, and what the real builds embed, is in its docstring.
  CLI: `check-driver <binary>` (exit 0 silent, 1 with the reason on stderr, 2 on usage). Python 3.8+, standard library.
- `aws-target.sh`: sourced by wrappers after `python.sh`; exports `HAMH_ACCOUNT`, `HAMH_REGION`,
  `HAMH_PROFILE` and `AWS_PROFILE` from `aws_target.py shell`, or exits 2.
- `path-canon.sh` is sourced and never executed. It requires bash 3.2 or later and uses no `readlink -f` or `realpath`. `ham_canon_path <absolute path>` prints the physical path. It resolves `.` and `..`
  and follows every link, including the last component. A `..` after a link moves up from the link's target. A nonexistent path is resolved as far as it exists, as `os.path.realpath` does.
  It returns 1 for a relative path or more than 40 links. `ham_path_is_under <dir> <path>` returns 0 when the resolved path is below the resolved directory, 1 when it is outside, and 2 when either
  cannot be resolved. `ham_file_mount_args <checkout> <file>` sets `ham_file_canon` and the array `ham_mount_args`, which contains the docker `-v` arguments for a file the mount of the checkout does not show.
  `node.sh` uses it for `HAMH_ACCOUNTS_FILE`. A script that determines whether a path containing `..` or a link is inside or outside a directory calls it and never matches the path text.
  `<checkout>/../work/accounts.json` begins with the checkout's path and lies outside it. `../tests/test_path_canon.py` checks it against `os.path.realpath` and the paths of a failed runner build.
- `url_guard.py`: the one URL rule of the tooling's urlopen calls. `check_url(url, loopback_http=False, file_urls=False)` takes a string or a `urllib.request.Request` (its `full_url`) and raises
  `UrlRefused` (a `ValueError` whose message names the scheme and the rule, never the URL) unless the URL is https with a host, http to a literal loopback address (`ipaddress` loopback: 127.0.0.0/8,
  ::1; no name such as `localhost`) where `loopback_http` allows it, or file:// of this machine where `file_urls` allows it (the `--allow-file-urls` test mode of `tools_lock.py`); ftp, data, a bare
  path, a user part and every other scheme are refused. A redirect that urllib follows is not judged. Python 3.8+, standard library only.
- `tools_lock.py`: `tools.lock` reader and installer (`install`, `check`, `gate-tools`, `get <table.key>`, `list`); `load()` raises `LockError`, accepts either a flat asset or exact Linux x86_64/aarch64 rows, and reads an asset's `size` only where its `mirrors` names a source. A platform row has an exact `bytes` value; `selected_tool` never falls back across platforms, `_package` scopes package/state identity to the selected platform, and install/check verify the byte count, SHA-256, ELF machine and optional locked version probe before ready state. A GitHub release URL follows one redirect only to `release-assets.githubusercontent.com`. `gate-tools` builds the gate tool set from the `[gate_tools]` table: Linux aarch64 installs its exact one-platform `python_asset` through the generic installer and does not ask uv to resolve Python, while Linux x86_64 retains the uv-managed Python path. The asset has no cross-platform fallback. `dest_roots` lists the directories a destination may be in: the working directory and `TMPDIR`, or `TOOLS_LOCK_ROOTS` alone when it is set. Requires Python 3.11+ (`tomllib`). `download` takes a tool's archive from its sources, at most `SOURCE_TRIES` (2) of the `mirrors` of its entry and then its `url`: `draw_sources` draws the mirrors' order at random for each install (`install(..., draw=)` is the parameter by which the tests fix the order), `fetch_within` runs a mirror's download in a daemon
  thread, leaves it at `limit_s` seconds with the reason `not complete after <limit> s` (any download failure when the limit is over gets the same reason, including the download's own socket timeout of the same length) (`SOURCE_LIMIT_S`, 60; `install(..., limit_s=)` is the parameter the tests shorten) and at once when it sends more than the entry's `size` bytes, and `download` removes the file of a mirror it gave up before it asks the next source. No environment variable changes a mirror's limit, the number of mirrors tried or the draw. `one_line()` makes the reason of a mirror that was given up one line of at most `REASON_MOST` (300) characters of printable ASCII (every other character becomes a blank). `fetch` is the last source's download as it always was; `download` asks the `url` up to
  `HAMH_RETRY_ATTEMPTS` times (default 4) after a failed transfer (an `OSError` or an `http.client.HTTPException`, such as a body cut inside its chunks) or other bytes, with the pauses of `HAMH_RETRY_PAUSES` (default "5 15 45", the last repeats; `retry_settings`, the rule of `images/tools/fetch.sh`), removes the file of each failed attempt and prints `TOOL RETRY <name> <host> attempt <n> of <all>: <why>; fetching again in <s>s`; the last attempt's failure is the TOOL FAIL line and exit 5 or 4 of today, and a malformed setting exits 2 before any download. Mirrors keep one try each. `say()` prints a TOOL line flushed. Every source opens through `url_guard.py`: `load` returns a `LoadedLock` that keeps `allow_file_urls`, and `install` opens its sources https only, file:// only for a lock read with
  `allow_file_urls`; a lock a Python caller builds and a direct call of `fetch` or `fetch_within` (the tests) also open loopback http and file://. A refused source fails as any download (`TOOL SOURCE ... given up`, or `TOOL FAIL ... download` and exit 5) before any connection, and the SHA-256 check after the download is unchanged.
- `gomod_store.py`: implementation of `scripts/gomod-store.sh`: the pure parts (Go path escaping, semver order, pseudo-versions, `latest`, `merge_list`, the module-list reader and the refusals), `GoTool` (the fetch environment and the lock step's environment), the
  consumer resolve, the harvest and checksum-database check, the staged tree, the offline check, and `Aws`/`Bucket` (the aws CLI, assumed-role credentials in the child environment only, create-only and compare-and-swap puts). Python 3.8+, standard library only.
- `engine_source.py`, `engine_fetch.py`, `engine_recipes.py`: implementation of `scripts/engine-fetch` (contract and exit codes in `scripts/AGENTS.md`; the source files in `engine/sources/AGENTS.md`).
  Python 3.8+, standard library only (no `tomllib`: the CodeBuild host of the image has Python 3.9). `engine_source.py` reads a strict TOML subset (a repeated key, an unknown escape or any other syntax is an error, so a partial parse
  never passes), validates the three kinds (a pin is a full commit or a SHA-256, never a branch or "head") and rewrites one value in place for `update`. `engine_fetch.py` holds the adapters (`Fetcher.git_tag`, `git_path_bundle`,
  `release_asset`), `Git` (an isolated environment), `download` (https only, retried on a transport error including a cut or short answer and a bad status line, never on a hash mismatch), `member_bytes` (one archive member by name), `staged` (a destination
  filled beside itself, with the mode of a new directory), `verify_fetched` and `verify_checkout` (a git checkout against the series tree, the base commit and a clean tree), `run` (a program that cannot be started is a
  FetchError of the class of the caller), `resolve_ref` and the command line, whose last handler turns an unexpected error into one `ENGINE-FETCH FAIL internal` line and exit 11. `engine_recipes.py` holds the `esbuild-bundle` recipe (`build_goal_plugin`, `verify_goal_plugin`, the rendered NOTICE, manifest and PROVENANCE), the plugin lock reader and writer,
  `check_all` and `update_goal_plugin`. It deletes only the scratch directories it made itself (`tempfile.mkdtemp`). Tests: `scripts/tests/test_engine_source.py`, `test_engine_fetch.py`, `test_engine_recipes.py`.
- `third_party_scan.py`: the check that no third-party engine or plugin source is tracked: `scan` over `git ls-files -s` and the work tree, with the rules `forbidden-path`, `forbidden-hash`, `licence-file` (upper-case names with any suffix; in any case license, licence, copying, copyright, notice, provenance, unlicense and third-party-notices with no suffix, a text suffix or a licence name), `gitlink`, `symlink`, `vendor-dir` (in any case), `engine-layout`, `engine-size`, `bundle-comment`, `long-line`,
  `binary-file` and `rules-copy`, and the diagnostic `header_signals`. `ENGINE_ALLOWED` lists what `engine/` may hold; a new path is added there on purpose. CLI: `third_party_scan.py [ROOT]` prints `THIRD-PARTY-SCAN PASS|FAIL` (exit 0, 1, or 2 when ROOT is not a git work tree). Python 3.8+, standard library only.
- `image_key_guard.py`: implementation of `scripts/image-key-guard.sh` (contract in `scripts/AGENTS.md`);
  reads `engine/policy/image-key.pin` (one 64-hex line after `#` comments) and `digests.worker_image_key`.
  Python 3.8+, standard library only.
- `digests.py`: `source_tree`, `image_key`,
  `image_digest`, `template_hash` and `deployment_digest`, plus `STACK_NAMES` (the 9 stacks of
  stage `direct`). The one definition of `sourceTree`: `deploy.py` writes it.
- `deploy_preflight.py`: immutable composition and execution for `scripts/deploy-preflight.sh`. Issue 1168 review: the VPC range it checks is `HAMH_VPC_CIDR` (`VPC_SETTING`, `vpc_cidr_ok`: a private /16 to /24 written as its network address; another value is `USAGE target-config`), else the range of the stage's own VPC, else `VPC_CIDR` (`wanted_vpc_cidr`, which `deploy.py` `check_vpc_cidr` calls too); a stage whose VPC exists and a setting that names another range fail `VPC_RANGE_CHANGED`. `register` validates all common and future engine reads and checks before launch, then `AwsReader.read` rechecks the independent exact-operation policy immediately before its one AWS subprocess boundary. The reader maps the CLI error codes `NoSuchEntity`, `ParameterNotFound` and `ResourceNotFoundException` to `NOT_FOUND`, and `ValidationException` too for the two Bedrock reads only (`NOT_FOUND_CODES_OF`), and keeps no text of standard error. The copies `BOOTSTRAP_PARAM` and `read_min_bootstrap` of `deploy.py` (which this module cannot import) and `default_model_of` (the model of the stage's default engine, `_stage_default_model`: the entry's `defaultModel`, else the catalog default of `engine/catalog/models.json`, or for an entry whose `defaultEngine` is `opencode` its `opencodeDefaultModel`, else OpenCode's catalog default; the id of the other engine, when set, must be on that engine's own list, as the CDK app requires; `_entry_of` reads the entry again from the account file by profile, account, Region and role, because `aws_target.Target` does not carry these fields) are held by `../tests/test_i551_preflight.py` and `../tests/test_i551_review_fixes.py`; a check that does not pass prints one action line on standard error (`ACTIONS`). Evaluators receive only immutable context and declared read results. JSON parsing rejects named non-finite constants and finite-syntax numbers that overflow. The current command passes an empty engine sequence. The account check also applies the deploy's operator rule (`aws_target.operator_may_deploy`) to the ARN of the same answer, and halts later reads on any non-pass. VPC rows and CIDRs are validated before the owned-stage exemption. Output uses stable reason codes and masks account IDs. Issue 1425: `parse_arguments` takes `--stage <name>` and `--profile <AWS CLI profile>` in either order, each once (`_READ_PROFILE_FORM`: 1 to 128 letters, digits or `. _ - + = @`, not starting with `-`), and anything else is `USAGE arguments` before any read; `main` puts the `--profile` value in `Context.profile`, the `AWS_PROFILE` of every `AwsReader.read`, and changes nothing else: `aws_target.select` still selects the entry, `_entry_of` still finds it by the target's own profile, and the caller check still uses the entry's account and operator. A `TargetError` prints `USAGE target-config` and the fixed line `TARGET_CONFIG_HINT` on standard error, which names `--profile` and no path, profile or reason. Python 3.11+, standard library only.
- `deploy.py`: implementation of `scripts/deploy.sh`; flow and test hooks `DEPLOY_*` in its
  docstring. Right after the runtime checks, before the SSM digests, it looks up the control-stack endpoint (30 seconds a read, three reads when the stack gives no answer); its last step before the pass line is the read-only Go module store report. Every AWS JSON response rejects named non-finite constants and finite-syntax numbers that overflow. The AZ and VPC checks use the evaluators of `deploy_preflight.py`; an answer they cannot read is the refusal `azs unavailable` or `vpc-cidr unavailable`, whose line names the `aws ec2` call and what to do, and a VPC refusal names only VPCs that are not the stage's own. The endpoint must be the single `V1ApiUrl` output and the selected Region's lowercase HTTPS execute-api host at `/direct`, with no credentials, port, whitespace, query or fragment. The value is never printed. The deploy and settings records succeed before the safe readiness line. It deploys stage `direct`, or the stage `--stage` or `HAMH_STAGE_NAME` names (issue 1168), and targets the selected entry of the deployed tree's `accounts.json` (`HAMH_ACCOUNTS_FILE`
  names another file; the record then carries `deploymentConfigDigest` beside `sourceTree`, SSM `/hamh/<stage>/deployment-config-digest` keeps it, and a deploy whose digest differs from that record says so before it builds anything). Before any build it checks the caller's account, the AZ name against its AZ ID and the stage VPC CIDR 10.50.0.0/16 against the
  account's other VPCs; it checks the CDK bootstrap version after the synth and creates a missing bootstrap only after every check that can refuse. It builds the Lambdas, the Cline fork binary (present in the stage bucket, copied from the
  account that holds it, or built on CodeBuild ARM and promoted only on the lock's SHA-256), the worker image and the delivery image, runs one
  `cdk deploy` pass over every stack, checks the `live` and `v<N>` runtime endpoints, records invocation logging with its prior state, runs the keep step for an entry with
  role `test`,
  and writes
  digests to SSM and a deploy record. Issue 1329, part c: `control_environment` then keeps the control-api function's variable `HAMH_STAGE_DEPLOYED` (compact JSON
  `{"v":1,"digest","sourceTree","label","instances"}` from `deployment-digest`, `deployed-source-tree`, `release-version` and the Instances runtime parameter;
  `stage_deployed_value`) equal to those parameters: at step 7 after the parameters and the label and before the deploy record and the settings record `deployed`,
  at the end of `--relabel` (also when the label was already right) and after the label lowering. It writes only when the function's value differs: `lambda wait
  function-updated`, `get-function-configuration`, every other variable kept, the merged variables at most `LAMBDA_ENVIRONMENT_LIMIT` (4,096) UTF-8 bytes, an
  `update-function-configuration` with the revision id it read, read and merged again after `PreconditionFailedException` (`CONTROL_ENVIRONMENT_TRIES`), and a wait.
  A function that does not exist is skipped with one line; any other failure is `DEPLOY-FAIL control-environment <detail>`, so no `deployed` record follows a failed
  write and a `--relabel` exits 1. A stack update of the function replaces its environment with the template's, so the variable is gone from the control stack's
  deploy until this step writes it again. Issue 1436: `session_environment` writes the run-session function's variable of the same name with the same code
  (`function_environment`, which `control_environment` uses too) from the parameters the function's own variables name (`SESSION_PARAMETER_VARIABLES`) and the
  protocol parameters of the versions `live` serves (`session_deployed_value`, compact JSON `{"v":1,"runtimeArn","instancesRuntimeArn","capacityProvider","protocols"}`),
  right after the runtimes and orchestration stacks of `deploy_stack` and wherever `control_environment` runs; `deploy_stack` removes it right before the runtimes
  stack (`session_environment(remove=True)`, a `value_of` that answers None; `removed` or `unchanged`), so run-session reads the parameters while that stack may
  replace a runtime or the capacity provider, and a removal that fails stops the deploy before the stack changes. Its lines start with `session environment:` and a
  failure, a failed `live_versions` or `outputs` read included, is
  `DEPLOY-FAIL control-environment` naming the function (`scripts/tests/test_d1436_session_environment.py`). What it creates itself (its SSM parameters through `tag_param`, the `v<N>` endpoints through `project_tags`, a new bootstrap through
  `bootstrap_tags`) carries the keep tag `auto-delete=no` whenever the stage's `HAMH_KEEP_TAG` resolves to on (`keep_tag_on`), as the CDK app's tags do; both functions keep
  the four tags by default (`keep=False`). The worker image is the `BinaryImage` value `WORKER_IMAGE`, built from the zigbuild-cross-built `agentd`;
  `image_tag` and `build_binary_image` serve it. `resolve_tools_mode` (`TOOLS_MODES`, `DEFAULT_TOOLS_MODE`, `ToolsModeError`) resolves the stage setting `HAMH_TOOLS_MODE` by the same table as `infra/lib/config.ts`
  (`infra/test/fixtures/tools-mode.json`); the `Deployer` resolves it in its constructor (a bad word is a usage error from `main`), hands the resolved word to every cdk call, compares it with `AGENTD_TOOLS_MODE` of the worker runtime
  version the live endpoint serves (`current_tools_mode`, from the same `GetAgentRuntime` read as `current_image`) and asks the deploy guard once, before the Lambda build, when they differ. That live read happens before the build, so a `GetAgentRuntime` answer without a container image ends the deploy as `DEPLOY-FAIL live-runtime` and never as a traceback.
  The Instances compute type has the same shape: `resolve_compute_instances` (`COMPUTE_INSTANCES_MODES`, `ComputeInstancesError`, one table with `infra/lib/config.ts`: `infra/test/fixtures/compute-instances.json`), `compute_instances_state` (the runtimes stack has the output `InstancesCapacityProviderArn` or `WorkerPythonInstancesRuntimeId`), `refuse_instances_off` (a stage that has the part and a setting that resolves to off, an explicit `off` or `default` or a record that does not keep it, is refused with `instances-off` before the guard and before any cdk call; a deploy never removes the part, the stage teardown does) and the guard when the part is added; `provider_replacement` asks it again after the synth when the provider's name (a hash of its configuration) differs from the live one. `RUNTIME_WORDS` is the table of isolation words each worker runtime must serve (`AGENTD_ENGINE_SANDBOX`: `uid`, and `landlock` with `AGENTD_ENGINE_USER` set to the empty string on the Instances runtime; `SANDBOX_WORDS` is its sandbox column); `isolation_state` compares them with the live runtimes before the build (a lacking or different word is a runtime change that asks the guard, `inputs.isolationWords` in the record) and `check_runtimes` requires them after the deploy. Requires Python 3.11+ (`tomllib`).
  The stage settings: `load_settings` reads
  `stage-settings.tsv`; the constructor checks each explicit value against its pattern (`SettingError`, exit 2; an empty value is unset, `default` returns to the
  code default); `settle_settings` resolves each setting as explicit, else the `set.` line of SSM `/hamh/<stage>/settings`, else (a stage without a record) the
  live value (`live_setting`, which names the source of each row), else the default (`SETTING_DEFAULTS`; the utility model's from the catalog and the Region;
  the keep tag's and the stage kind's from the role of the account entry, `ROLE_DEFAULTS`, the table of `infra/lib/config.ts`, which `tools_mode_state` follows),
  prints one `DEPLOY-SETTING` line per setting and hands the values to every cdk call. The live value decides a setting only on a stage without a record, where
  a read that fails or is ambiguous refuses (`settings-read`); on a stage with a record the record decides, and such a read is said on a `deploy:` line and
  refuses nothing. `stage_log_group` is the rule of the retention reader: it reads the log groups whose literal name carries the stage's name and never a group
  that a CDK construct makes for itself (the provider function of AwsCustomResource, 731 days). A new code default of class replace, decrease or remove that a
  stage with a record would take only with consent is kept: the live value becomes `kept`, is recorded and gets the `new-default=` suffix and the
  `held_sentence` on its `DEPLOY-SETTING` line. `require_consent` and `require_provider_consent` refuse a change of class replace, decrease or remove that no
  explicit value asks for (the earlier intent of a deploy that did not finish counts: `earlier_intent`, the record's `explicit=` line, or each `set.` line of such a record that a release before that line wrote; for a setting that record has no line for, `legacy_deploying` keeps nothing by itself and the deploy asks); `consent_exports` words the action: each export with what it gives (the record's value, the
  live value, `default` and the value it comes to). `begin_changes` writes the record with `status=deploying` right before the first stack
  change (the bootstrap of an account that has none, else the first `cdk deploy`) and the deploy writes `status=deployed` before its pass line. The record
  always holds `set.HAMH_KEEP_TAG=` and `set.HAMH_STAGE_KIND=` with the resolved words (every other `set.` line is a user's choice, never a code default), so
  a deploy with an account entry of another role keeps them. The record's
  `commit=` is the commit the user asked to deploy (`source_commit`: `HAMH_SOURCE_COMMIT` when it holds 40 hex digits, which the setup runner exports because
  it deploys from a source archive with a commit of its own; else HEAD); the deploy record file keeps `codeSha`, the HEAD of the tree that was built. `take_lock` and
  `release_lock` hold SSM `/hamh/<stage>/deploy-lock` (create-only, `route=manual`) unless `HAMH_DEPLOY_LOCK_TOKEN` names the caller's lock. Issue 1329, part c: every
  write of the lock parameter goes through `lock_put` and every delete through `lock_delete` (`test_d1329c_deploy.py` scans for any other). `lock_put` reads the
  parameter back after the write and puts the harness table item `STAGE#deploy-lock` / `META` from that answer (`copy_lock_to_item`: `lockText` the text exactly,
  `writtenEpochS` the whole seconds of SSM's `LastModifiedDate` in either form the CLI prints, `ssmVersion` its Version, `lockToken` its token line), under
  `LOCK_ITEM_TAKE` for a take (it replaces a copy of another acquisition) and `LOCK_ITEM_KEEP` for every other write (only an older copy of the same acquisition);
  in both a copy whose Version or write time (`writtenEpochS < :w`) is later is the newer one, so the item follows a parameter made again with the same token
  (SSM starts it at Version 1) and a delayed copy of the same parameter still loses (a copy in the same whole second, or a delayed copy from before a
  re-creation, can leave the item behind until the next write copies it);
  `ConditionalCheckFailedException` is a newer copy and counts as done, a table that does not exist is skipped with one line, and the lock is copied once when a
  deploy starts under the caller's lock and right after the data stack, before the control stack. A take whose put fails or gets no answer in `LOCK_ITEM_TIMEOUT_S`
  deletes the item of its token and the parameter and refuses (`DEPLOY-REFUSED reason=lock`). `lock_delete` deletes the item (`lockToken = :t`) before the
  parameter, and every message that tells how to remove a lock by hand names `lock_item_delete_command` before `aws ssm delete-parameter`. The stage's API
  service reads the item at a run start (`crates/control-api/src/stage_values.rs`). While the deploy
  runs, `keep_lock` (a daemon thread, `renew_lock` every `LOCK_RENEW_S` seconds) writes a new `started` into the lock as long as it holds this deploy's token,
  and `release_lock` deletes it only then, so a lock that another deploy replaced is left alone. Under the caller's lock the same thread
  writes that lock again every `LOCK_RENEW_S` seconds (`renew_caller_lock`): the text as it read it and one last line `renewed=<UTC time>`, only while
  the lock holds the caller's token and has no `deploys=no` line. The stage's API service therefore keeps the stage closed to new runs while the deploy
  runs, also when the setup that holds the lock has stopped following its build. A lock that is gone is never written again, and the deploy never deletes
  the caller's lock. When the deploy has finished, right after the settings record says `deployed`, `open_caller_lock` writes the caller's lock once more:
  every line as it read it, without `renewed=`, and `deploys=no` last, so the stage starts runs again while the caller keeps the lock for what follows the deploy.
  The renewals stop first; a renewal and the open take turns (`lock_cycle`), and an open that waits longer than `LOCK_JOIN_S` for its turn writes nothing. After
  `LOCK_SETTLE_S` seconds (test hook `DEPLOY_LOCK_SETTLE_S`, which can only shorten it) the lock is read back and the line written once more when a write of
  the caller replaced it. A lock that is gone or holds another token is left alone, a call that fails is said and never fails the deploy (the line names the call: `could not be written`
  when nothing was written, `could not be read back after that write` when the line was written and only the read-back failed, `could not be written again` when the
  write that puts the line back failed), a deploy that fails
  or is refused never opens the lock, and a lock the deploy took itself is deleted, not opened (`scripts/tests/test_deploy_b843_lock_open.py`). A Fail of a step
  in `REFUSALS` before the first stack change prints `DEPLOY-REFUSED reason=<step> wait=<yes|no> stage=unchanged :: <action>` and exits 3; any other failure
  before it prints `DEPLOY-STAGE unchanged` on the line before its `DEPLOY-FAIL`. `--print-settings` runs the resolution alone and writes nothing.
  Tests: `scripts/tests/test_setup_deploy_settings.py`.
  The guard's report (issue 1247; `guard(report=True)` from the guard asks of the deploy, `report_pins`): before the `guard` refusal the deploy reads the Run item of each of the first 20
  running runs (`dynamodb get-item` on `<prefix>-harness`, consistent read, projection `runtimeEndpoint, runtimeVersion`) and prints one `deploy: run <id> ...` line each, worded by
  `runtime_pins.py`, then one line for the rest; a read that fails is that run's line with `pin unknown`. The refusal after them is unchanged, and `check_guard` (`--check-guard`)
  calls the guard without the report. Tests: the `test_i1247_` cases of `scripts/tests/test_deploy.py`.
- The rule of `--allow-active-runs` (issue 1247 part B; `allow_active` of `Deployer`, `LOCK_ACTIVE_LINE`, `guard_active`, `run_pin`, `tree_protocol`, `image_kept`, `write_protocol`,
  `make_version_before_live`, `older_protocol`): a manual deploy takes the flag `--allow-active-runs`, and a deploy under a caller's lock with the line `active=yes` (which
  `./setup.sh --update --allow-active-runs` writes) takes the same rule. The guard then reads each RUNNING run's Run item (projection `runtimeEndpoint, runtimeVersion,
  imageProtocol`) and refuses only a `v<N>` pin whose image is gone from the repository (`get-agent-runtime` of that version, then `ecr describe-images` by digest), whose
  image protocol it cannot learn (issue 1383, `learn_protocols`: a Run item without `imageProtocol` takes the parameter `/hamh/<stage>/<slug>-protocol/v<N>`, then the
  records the workers of the runs on that version wrote, `versions.protocol` of `turns/<N>/summary.json` and the header of the first `turns/1/transcript/<12 digits>.ndjson.gz`
  (`run_worker_protocols`); no record, records that disagree or a record that cannot be read refuse, and a failed read of the parameter refuses as `settings-read`; the deploy
  writes a learned protocol create-only with `write_protocol` before the first stack change, `record_learned_protocols`), or is older than `OLDEST_PROTOCOL` (the oldest row of `harness_protocol::image_rows`) or newer than the `version` of `crates/harness-protocol/Cargo.toml` of the tree (`reason=guard wait=yes`, `run <id>
  is pinned to v<N>, whose worker the stage can no longer serve; wait until it ends, then deploy again`; a refusal of several runs names each with its version and reason), and a Run item it cannot read (`reason=pin-unknown wait=no`); the
  `new-runs` refusal of a lock with `starts=yes` comes first and stays until the default flips. Every other run gets its pin line (with `worker protocol <P>` when the item
  records one). A new worker runtime version is then made in the two passes of `deploy_runtimes` (issue 1343, below): after the READY wait between them
  `write_protocol` writes `PROTOCOL_PARAM` (`/hamh/<stage>/<runtime>-protocol/v<N>`, create-only, tagged; another value already there stops
  the deploy, step `protocol`) and `v<N>` is made READY (`make_version_before_live`), then the second pass moves `live`. Every deploy (the first of a stage and a plain update too) writes the
  parameter of the version `live` serves in `version_endpoints` when no deploy wrote it (create-only), so every worker runtime version it makes has its record. The guard
  judges a pinned image on the runtime the run uses (`run_runtime`: the Agent item's `compute`, `instances` or else the microVM runtime). A plain deploy keeps its refusal, its lines and its reads.
- `runtime_pins.py` (issue 1247): the words of the deploy guard's report, what a new worker runtime version does to a running run's pin (`pin_line`: a `v<N>` pin stays on version N
  and the deploy keeps it, `live` and `DEFAULT` take the new version at the run's next session, no pin means no session yet, any other name is an endpoint the deploy does not keep;
  `unread_line`: pin unknown with a short reason that carries no `DEPLOY-` marker word; `more_line`; `pin_of` reads the two members of a `get-item` answer). It reads `v<N>` by the rule
  of `deploy.py` `VERSION_ENDPOINT`. Standard library only, no AWS call and no process: the reads stay in `deploy.py`. Tests: `scripts/tests/test_i1247_runtime_pins.py`.
- `stage-settings.tsv`: the registry of the stage settings an update keeps, one `NAME|KEPT|CHANGE|PATTERN|NOTE` row each (the header says how to read a
  pattern that holds `|`). Plain data, never sourced; `deploy.py` and setup read it. A pattern is an anchored POSIX extended regular expression with no
  backslash class, no look-around and no repetition count above 255, so Python and bash 3.2 answer alike; `scripts/tests/test_setup_deploy_settings.py` runs each
  through both and holds it to what `infra/lib/config.ts`, `infra/lib/stacks/network.ts` and the utility-model catalog accept. A new stage setting of the CDK
  app gets its row, its default in `stage-defaults.tsv` (or `ROLE_DEFAULTS` of `deploy.py` when the role of the account entry gives it, as for `HAMH_KEEP_TAG` and
  `HAMH_STAGE_KIND`) and its live reader in the same change. A row with KEPT `no` also gets its row in `PF_UNKEPT_READERS` of `scripts/setup/preflight.sh` and in
  `infra/test/fixtures/unkept-settings.json`: `scripts/tests/test_setup_unkept_settings.py` and `infra/test/unkept-settings.test.ts` fail until both name it.
- `stage-defaults.tsv`: the code defaults of the stage settings, one `NAME|DEFAULT` row each (empty for no value); `deploy.py` loads it into
  `SETTING_DEFAULTS` and setup reads it for the plan of an update. The utility model, its purposes, the keep tag and the stage kind have no row (their default
  comes from the catalog, the Region or the role). A changed default changes this file and `infra/lib/config.ts` together (the tests pin them).
- `bootstrap-min-version.txt`: one positive integer line, the CDK bootstrap version a deploy needs when the synthesized assembly names none.
  `deploy.py` reads it (`MIN_BOOTSTRAP`, `read_min_bootstrap`), and setup's preflight compares the account's bootstrap with it.
- The test switch of the storage notice: `HAMH_TEST_STORAGE_REFUSAL` is a row of `stage-settings.tsv` that no record keeps (default `off` in `stage-defaults.tsv`). `on` is taken only when the deploy states the kind `test` for the stage: the exported `HAMH_STAGE_KIND`, else the kind the settings record keeps. The live read of a stage without a record, the role of the account entry and the word `default` state no kind, and `on` is then refused with `DEPLOY-REFUSED reason=test-switch wait=no` right after the settings are resolved, in a deploy and in `--print-settings`. A word other than a live worker runtime's makes a new runtime version: one `deploy:` line names each runtime that differs and the deploy guard is asked before the Lambda build; the deploy record keeps the state as `inputs.testStorageRefusal`. The reader looks for `AGENTD_TEST_STORAGE_REFUSAL` under its one name, so a later rename of the variable must read both names on a stage that an older release deployed.
- The session limit: `HAMH_SLICE_DEADLINE_S` is a row of `stage-settings.tsv` that no record keeps. Every deploy prints one `deploy: session limit ...` line after the settings are resolved (the seconds or `full`, the live run-session function's value from the reader in `live_setting`, and SHORTENS, CHANGES, does not change or REMOVES), a deploy that leaves it shortened prints a reminder before the pass line, and the deploy record keeps `inputs.sliceDeadlineS` {setting, seconds, previous, change, stageKind}.
- A caller's lock with the line `starts=yes`: setup writes the line for `--update --allow-new-runs`, and the API service starts runs under such a lock. A run can then start at any moment of the deploy, so the deploy guard makes no look and refuses every new worker runtime version, with runs active or not: `DEPLOY-REFUSED reason=new-runs wait=no` (`REFUSAL_STEPS`). A deploy that keeps the worker runtime runs under the lock, and `renew_caller_lock` keeps the line as it keeps every line. `open_caller_lock` keeps it too: the lock of such a deploy ends with `starts=yes` and, last, `deploys=no`, and the deploy's line says that the stage kept starting runs under the lock, not that it starts runs again. A lock the deploy takes itself (route `manual`) never has the line.
- The seconds after its last write for which a deploy lock still counts as renewed are no file of this directory: the one integer line of
  `crates/control-api/deploy-lock-stale-seconds.txt` holds them, inside the paths of `DEPLOYABLE_PATHS`, so a release that changes the number alone deploys it.
  `scripts/setup/runner.sh` reads it (`RN_LOCK_STALE_SECONDS`; its fallback is the same number), and the stage's API service embeds it at build time
  (`crates/control-api/src/admission.rs`, `STALE_AFTER_S`): a lock written within that time closes the stage to new runs. `LOCK_RENEW_S` of `deploy.py` stays below it.
  `scripts/tests/test_b841_lock_number.py`, `scripts/tests/test_setup_b804_wait.py` and `crates/control-api/tests/b804_admit.rs` hold the readers to it.
  With `HAMH_DEPLOY_LOCK_TOKEN`, `deploy.py` also refuses (`lock`) under a caller's lock that has the line `deploys=no`: setup writes that line for a hold that changes
  nothing on the stage, and the API service starts runs under such a lock.
- `teardown.py`: implementation of `scripts/teardown.sh` (the selected entry of the tree's `accounts.json`;
  it restores the invocation logging deploy.sh recorded before enabling it); flow, ownership rules, the
  record (`write_record`) and test hooks `TEARDOWN_*` in its
  docstring. A change that may need time takes `act(..., retry_if=...)`: it repeats the call while the error text names one of the words, for up to `TEARDOWN_SETTLE_S` and every `TEARDOWN_SETTLE_POLL_S`; the AgentCore step (`agentcore`) uses it to delete a leftover Instances capacity provider only after the stage's runtimes are gone (`wait_runtimes_gone`) and reads the provider until it is gone (`wait_provider_gone`). Python 3.9+.
- `agentd_build.py`: the one recipe that builds the worker binaries (`cargo zigbuild --release -p agentd --target
  aarch64-unknown-linux-gnu.2.34`, the selection environment, a remap of `CARGO_HOME`, the zig, cargo-zigbuild and rustc pins).
  `deploy.py` builds through `zigbuild_args` and `build_env` and writes `recipe_digest` into the image-build record; `prove` builds
  root A in place and root B from a copy of the working tree with a fresh `CARGO_HOME`, compares the hashes and scans both binaries
  for host paths. The file is a worker image input (`digests.IMAGE_PATHS`). Python 3.11+.
- `arm64_sysroot.py`: runs the production aarch64 `agentd` on an x86_64 host: the glibc loader and libraries copied out of a
  created container of the pinned arm64 Amazon Linux 2023 image (`tools.lock` `containers.al2023_arm64`), each file checked
  against its SHA-256, and a QEMU binfmt registration decided by running the loader. Python 3.11+.
- `wait_scale.py` (stdlib, Python 3.8+): the rule of `HAMH_TEST_WAIT_SCALE`, the factor that the setup tests multiply their wait limits by: unset, empty or blank is no choice (1 for a test file run directly), a
  number from 1 to 8 is the factor, anything else is refused with a message (`parse`, `from_environment`); `choose(jobs)` says what the runner exports and why.
- `python.sh`: sourced, not executed; sets `$py` and defines `ham_pick_python [minor]`. COMPAT-CAH: `hamh_host_env_compat` runs when the file is sourced and exports the old-spelled host-level names (`CAH_PYTHON`, `CAH_TOOLS`, `CAH_TMP`, `CAH_DEVDOCS`)
  under `HAMH_` when the new name is unset or empty; the contract is in `../AGENTS.md`.
- Standard library only; no third-party imports.

## Work Guidance

## Verification

```bash
uv run --no-project --python 3.12 python -m unittest scripts/tests/test_tools_lock.py
```

## Child DOX Index

None.
