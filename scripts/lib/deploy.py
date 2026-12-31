"""scripts/deploy.sh: deploy the committed HEAD to stage `direct`, stack by stack.

Target: the entry of the deployed tree's accounts.json that HAMH_AWS_PROFILE names by
profile, else the active one (scripts/lib/aws_target.py); an unknown profile is a usage error (exit 2).
Its account, home Region and profile reach every AWS call (AWS_PROFILE is always its profile), bucket,
ECR URI, ARN and record; the deploy record's inputs.target names it.

The account file: HAMH_ACCOUNTS_FILE, an absolute path, replaces the tree's accounts.json for the whole deploy: this
program, every cargo build (harness-protocol's build script), every cdk call (scripts/node.sh mounts the file into the container) and every
CodeBuild image build (scripts/codebuild-run.sh puts it into the source bundle as a member of its own) read it. Unset or empty, the tree's
committed accounts.json is read and nothing below changes. The file in use is a separate input from the source: `sourceTree` is still the hash
of the committed deployable paths, and the deploy record and every image-build record carry `deploymentConfigDigest` beside it (`committed`, or
the SHA-256 of the file in use), also kept in SSM /hamh/<stage>/deployment-config-digest. A deploy whose digest differs from that earlier record
says so before it builds anything (`deploy: deployment config <new> differs from the earlier record <old> ...`); it reports, it does not stop.

Flow (every step prints `deploy: ...`; failures end with `DEPLOY-FAIL <step> <detail>`, exit 1; a refusal before the first stack change ends with
`DEPLOY-REFUSED reason=<id> wait=<yes|no> stage=unchanged :: <action>`, exit 3, see "Refusals" below):
1. Refuse bad flags, a stage setting whose value its registry pattern does not take, and uncommitted tracked changes (exit 2) before any AWS
   call; the caller must be the
   target account (`account`) and, when the entry names an `operator`, that identity or the setup
   runner's role (`caller`: the refusal reads `<arn> is not <kind>/<name>...` and names both; an entry without the field is checked
   by account alone, as it always was); the stage AZ name must map to its accounts.json AZ ID in this account
   (`azs`, DescribeAvailabilityZones); the stage's VPC CIDR (10.50.0.0/16) must overlap no other VPC of the account
   (`vpc-cidr`). Each of the four is a refusal: `DEPLOY-REFUSED reason=account|caller|azs|vpc-cidr ...`, exit 3 ("Refusals" below). Nothing is built
   before these pass. Right after these checks and the owner (1a) the deploy takes the deploy lock or checks the
   caller's, before it reads the stage's records and settings.
1a. The owner of the stage (`settle_owner`, right after the AZ and VPC checks, before the first record of the stage is read): the `owner` tag of the network stack, else of the control stack (a stack that rolled back on its
   first create is ignored) is the owner of this deploy unless HAMH_OWNER or the entry's `owner` names one. A named owner that differs, or a tag that is no owner value, is refused
   (`DEPLOY-REFUSED reason=owner ...`, exit 3) before anything is built or changed, because a changed `owner` tag replaces the network stack's DNS query logging configuration and the
   update rolls back (AWS::Route53Resolver::ResolverQueryLoggingConfig, Tags: "Update requires: Replacement"). Without a named owner the stage's own is kept and
   `deploy: owner <value> kept from the stage` is printed; a stage that does not exist gets the derived or named value. The result reaches every cdk call as HAMH_OWNER, and the
   resources this deploy tags by hand.
1b. The stage settings: each setting of scripts/lib/stage-settings.tsv is resolved, printed on a
   `DEPLOY-SETTING` line and handed to every cdk call, before anything is built.
2. Build the Lambdas (LAMBDAS: worker-api, control-api, run-session, research-api, research-job, plus the delivery package, one cargo lambda arm64 call)
   for the selection, in its own directories: CARGO_TARGET_DIR is
   <repo>/target/deploy/<account>-<region> and the bootstraps go to <that>/lambda/<stage> (`--lambda-dir`);
   HAMH_LAMBDA_DIR points there. The builds also get HAMH_AWS_PROFILE=<the selected profile>, which the Rust build
   compiles in (harness-protocol's build script), whatever the caller exported. The Lambda build's environment
   has none of agentd_build.STRIPPED or a CARGO_TARGET_<triple>_RUSTFLAGS of the caller, has
   CARGO_INCREMENTAL=0, and has CARGO_BUILD_RUSTFLAGS with the checkout remapped to /src and CARGO_HOME to /cargo-home, so the
   Rust code of one tree gives the same bootstraps in another root (C code that a dependency compiles is not remapped); a path with whitespace is not remapped and the deploy says so. Before anything is uploaded or handed to
   CDK, every build is checked (`deploy: build selection ok <sel>: lambda bytes=<binaries> outputs=<n>`): repo-gateway
   must embed the selected account id, agentd the selected Region, and the harness-protocol build script output in the
   target directory must name the selected entry; else `DEPLOY-FAIL build-selection <binary> built for <sel>, target is
   <sel>: ...` (exit 1) with nothing published. Install infra/ dependencies from the lockfile (`pnpm install
   --frozen-lockfile`), so a fresh checkout deploys.
3. Stack order: `cdk synth`, then cdk.out/manifest.json dependencies, ties broken by DEPLOY_PRIORITY.
3a. CDK bootstrap (`bootstrap`): SSM /cdk-bootstrap/hnb659fds/version at or above the assembly's highest
   requiresBootstrapStackVersion (MIN_BOOTSTRAP when none) is used unchanged; a lower one is refused, since an
   existing CDKToolkit is never modified; none: `cdk bootstrap aws://<account>/<region>` with the tags
   project, stage=shared, owner and managed-by=deploy.sh, then the version is read again. The version is read after the synth; the
   bootstrap is created only after every check that can refuse (the image guard and the fork pointer below) has passed.
   and the IMAGE_PATHS of lib/digests.py; digests.image_key computes it):
   reused when ECR has the tag. Otherwise: a fresh stage (no ECR repository) first gets a phase-1 pass of every stack without
   an image (the runtimes stack holds the image-build project). Then agentd is cross-built in one zigbuild through
   scripts/lib/agentd_build.py (its argv, the CARGO_HOME remap and the selection environment; the image-build record carries
   the recipe digest; CARGO_TARGET_DIR as in step 2: the binary is read from <target dir>/aarch64-unknown-linux-gnu/release),
   checked as in step 2 (agentd must embed the selected Region; `deploy: build selection ok <sel>: worker...`), uploaded to
   builds/out/agentd/<sha>/agentd, and scripts/codebuild-run.sh builds the image with its SHA-256 (AGENTD_SHA256) and
   LANG_FAMILY=direct.
   Before the first image that COPYs the Cline fork (CLINE_SHA256), the fork binary is settled by
   `--fork-source auto|build|copy` (default auto), and the image is built with the SHA-256 of the fork that was settled:
   - the lock's object: s3://<bucket>/engine/cline/<lock binarySha256>/cline with that SHA-256 (its sha256 metadata, or the hash of
     its bytes when it has none), used in auto and copy mode when present;
   - the pointer of a source build of this stage, s3://<bucket>/engine/cline/by-tree/<series tree>-<toolchain digest>.json, which names
     the fork a source build recorded for the same series tree and toolchain pins (auto and build mode); a pointer that names a missing
     or other object is fatal, and a deploy of a changed image reuses the recorded fork and never builds it again;
   - the engine/lock.toml `artifact`, copied with the profile of the accounts entry whose stage bucket holds it, in auto mode only when
     that profile is configured on this host (`aws configure list-profiles`) and in copy mode always; a copy that fails is fatal, never
     a build, and a copy with another SHA-256 is fatal;
   - a build on CodeBuild ARM from the pinned upstream source (images/codebuild/cline-fork-arm64.yml), in build mode, and in auto
     mode when nothing above answered. Builds are not bit-reproducible, so it is accepted on the evidence of the build itself, not on
     equality with the lock's SHA-256: the metadata and the record the build computed must show the locked commit, series tree and
     toolchain pins, an aarch64 ELF, telemetry off, leaks 0, a frozen lockfile and the suites run; the smoke test names the locked
     version; the CodeBuild build id equals the id this deploy started; and the SHA-256 the build computed equals the SHA-256 of the
     bytes downloaded. The binary is promoted to engine/cline/<its SHA-256>/cline with a create-only put and the pointer is written
     create-only; a lost pointer race uses the winner's fork. The deploy record names the lock's SHA-256 as a reference
     (`forkBinary.lockBinarySha256`, `matchesLock`) next to the SHA-256 that was built.
   The delivery image (images/delivery/Dockerfile: the three delivery binaries, git, gitleaks), tagged
   `dl-<delivery key>`: reused when ECR has the tag. Otherwise a stage without hamh-<stage>-delivery first
   deploys the delivery stack's phase 1 (repository and roles), then the bootstraps are uploaded to
   builds/out/delivery/<sha>/<bin> and scripts/codebuild-run.sh builds images/codebuild/delivery.yml.
5. One pass over every stack (`cdk deploy <stack> --exclusively`) with HAMH_WORKER_IMAGE and HAMH_DELIVERY_IMAGE,
   so each producer publishes the outputs its consumers read. A pass never omits a running worker image: until the new
   one exists, a pass carries the image the runtime serves.
6. The runtime's `live` endpoint version (runtimes stack outputs `<Name>RuntimeId`) must be READY,
   VPC mode, the stage's platform version,
   the stage's size (issue 1418: the resourceConfigurations of the microVM runtime equal HAMH_RUNTIME_SIZE, none
   unless a size is set; a mismatch is `DEPLOY-FAIL runtime-flags` with one sentence that names both values),
   requireMMDSV2 true and run the deployed image. Before the runtimes stack the deploy waits while an operation on each runtime or its `live` endpoint is in
   progress (a FAILED status does not stop it: a stack update that changes the runtime's configuration repairs or rolls back), and after it for each to be READY
   (a V2 create or update takes minutes: RUNTIME_READY_TIMEOUT_S, `DEPLOY-FAIL runtime-ready`), and a ConflictException of its own AgentCore writes waits for
   READY and is retried (CONFLICT_RETRIES, `DEPLOY-FAIL runtime-conflict`). Issue 1343: AgentCore refuses to move an endpoint to a version that is not READY
   (409), so the runtimes stack with a worker image runs in two passes (`deploy_runtimes`). Pass 1 holds each runtime's `live` where it is (the CDK context
   liveVersions: the version it serves, or `none` for a runtime without `live`, which leaves the endpoint out). Each runtime whose made version (its
   `<Name>Version` output, else DEFAULT) differs from the held one is read with GetAgentRuntime of that version until READY (`wait_version_ready`, the
   bounds above, a progress line); FAILED or the bound prints one sentence (runtime, version, status, the version `live` still serves, the next step) and
   ends with `DEPLOY-FAIL runtime-ready`, before any pass moves `live`. Under --allow-active-runs the protocol parameter and `v<N>` come next
   (`make_version_before_live`). Pass 2, only when a runtime has a new version, pins `live` to it. The hold is on every such deploy, not only on a change the
   deploy detects: the change flags read the image, the platform, the revision, the tools mode and the words of the environment, not every property of the
   custom resource's call, and a fresh stage has no live runtime to compare with; the version CloudFormation made decides instead. Next, before anything records the deployment, the
   control stack's `V1ApiUrl` output must be the stage's execute-api URL in its Region, ending in `/<stage>` (`/direct`; `endpoint_ready`;
   30 s a lookup, three lookups when the stack gives no answer; `DEPLOY-FAIL endpoint missing|invalid|unavailable`; the URL is never printed).
6a. Version endpoints. AgentCore's qualifier is an endpoint name,
   never a bare version, so a run pins `v<N>`, the endpoint on the worker version N its first dispatch
   found behind `live`. The worker runtime gets `v<N>` for the version `live` serves, tagged, and READY
   serving N before the digests (`deploy: endpoint v<N> on <runtime id> serves version <N>
   (created|present)`; otherwise `DEPLOY-FAIL version-endpoint <runtime id> v<N> <status>`). Older
   `v<M>` are deleted unless M is the highest version below N (the rollback target) or a RUNNING execution of hamh-<stage>-run
   is pinned to it (its Run item's `runtimeEndpoint`).
6b. Invocation logging: set is read and never overwritten; unset,
   a `read-only` entry (ham-acct-b02) records `unset-read-only` and writes nothing, and an
   `enable-and-restore` entry (acct-a01) first writes the prior state to SSM
   /hamh/<stage>/invocation-logging-prior (tagged, never overwritten), then enables it to
   /hamh/<stage>/bedrock-invocations; teardown.sh restores the recorded state.
6c. The keep step. For an accounts.json entry with role `test` whose stage's HAMH_KEEP_TAG resolves to on, `<python> -B scripts/keep_tag.py
   apply --stage <stage>` and then `verify --stage <stage>` give auto-delete=no to what no code of this repository creates: the AgentCore runtime log groups,
   the AgentCore managed-instance Auto Scaling groups (the keep tag alone, propagated at launch) and the other project resources without it (the DNS query
   logging configuration, KMS keys, the workload identity). The tool gets the entry's profile (HAMH_AWS_PROFILE), the account file the entry came from
   (HAMH_ACCOUNTS_FILE) and this deploy's aws program (KEEP_AWS_BIN), never KEEP_REGION; each line it prints is shown as `deploy: keep tag: <line>`. A
   non-zero exit is `DEPLOY-FAIL keep-tag <mode> exited <n>: <its last line>`: no digest and no deploy record, and the settings record stays `deploying`,
   so the next deploy runs the step again. With HAMH_KEEP_TAG off the step prints one line and runs nothing; an entry of another role runs nothing and
   prints nothing. The record keeps `measurements.keepTag` ({state: applied, apply, verify: the tool's last lines}, {state: off} or {state: not-test}).
   What the deploy creates itself (its SSM parameters, the `v<N>` endpoints, a new CDK bootstrap) carries auto-delete=no from creation whenever the
   stage's HAMH_KEEP_TAG is on, as the CDK app's tags do, for an entry of any role (`keep_tag_on`, `project_tags`, `bootstrap_tags`, `tag_param`).
3b. The first stack change (the `cdk bootstrap` of an account that has none, else the first `cdk deploy`: `begin_changes`) is preceded by the
   settings record with `status=deploying`. Before it, the worker image that must be built has its fork binary looked up read-only
   (`lookup_fork`), so a pointer to a missing fork is refused before any stack changes.
7. Digests (scripts/lib/digests.py) to SSM /hamh/<stage>/{deployment-digest,deployed-source-tree,
   image-digest}, plus /hamh/<stage>/worker-revision and /hamh/<stage>/deployment-config-digest, tagged; the CDK asset objects to s3://<harness bucket>/deploy/<stage>/cdk-assets.json
   for teardown; an 11.6 evidence record to DEPLOY_RECORD_DIR. Before the record: the control-api variable HAMH_STAGE_DEPLOYED is written from those parameters
   (`control_environment`, issue 1329; DEPLOY-FAIL control-environment when it cannot be written).
7a. The Go module store. The packages stack creates the bucket hamh-<stage>-gomod-<account> empty and nothing in the deploy fills it, so a stage in a fresh
   account fails the events sample on 404s for every Go module. One `s3api list-objects-v2 --max-items 1` says whether the bucket holds an object and prints one line,
   always before the pass line: `GOMOD-STORE OK ...`, `GOMOD-STORE EMPTY ...` (with the fill command and the check command of scripts/gomod-store.sh) or
   `GOMOD-STORE UNKNOWN ...` (the bucket cannot be read). It is a report, never a failure, and it writes nothing; the deploy record carries it as
   `measurements.gomodStore` {bucket, state: filled|empty|unknown}. The release gate stops on an empty store before the events sample.
7b. The control stack must expose exactly one valid `V1ApiUrl`. Its lookup is bounded to 30 seconds and runs after the Go module store report. The value is never retained or printed.
8. The deploy and settings records succeed, then the safe readiness line names only the stack and Region, followed by `DEPLOY-PASS stage=<s> digest=<12> sourceTree=<12>`.

HAMH_WORKER_REVISION (SSM /hamh/<stage>/worker-revision, default 0) reaches every cdk call and the
runtime's environment; --bump-worker-version adds 1, a CloudFormation environment change that
makes a new runtime version from the same source tree. A plain deploy keeps it.

HAMH_TOOLS_MODE is the stage setting of the tool layer. It becomes the worker runtime's AGENTD_TOOLS_MODE, always as a concrete off or on
(infra/lib/config.ts `resolveToolsMode`, infra/lib/stacks/runtimes.ts). Any other word is a usage error (exit 2) before any AWS call. Every cdk call gets the
resolved word. The deploy says the mode on a `deploy: tools mode ...` line, names the live runtime's AGENTD_TOOLS_MODE (before any build) and records
`inputs.toolsMode` {setting, mode, previous, liveRuntime, change, stageKind}. A mode that differs from the live runtime's (a missing variable differs) is a
runtime environment change, so a new runtime version: it meets the deploy guard like a bump does, before the Lambda build.

HAMH_COMPUTE_INSTANCES is the stage setting of the
Instances compute type. Off, the stage keeps the one microVM worker runtime. On, the runtimes stack also holds an Instances capacity provider and a
second worker runtime (`WorkerPythonInstances`) on the same image, and the security stack its operator role (infra/lib/config.ts
`resolveComputeInstances`, one table: infra/test/fixtures/compute-instances.json). Any other word is a usage error (exit 2) before any AWS call.
Every cdk call gets the resolved word. The deploy says the setting on a `deploy: compute instances ...` line, compares it with the live stage (the
runtimes stack has the capacity provider output or the Instances runtime's id output) and records `inputs.computeInstances`. Adding the part (the stage has
none and the setting is on) meets the deploy guard (below) before the Lambda build, like a bump. A deploy never removes the part: a stage that has it and a
setting that resolves to off (an explicit off or `default`, or a record that does not keep it) is refused (`instances-off`) before any cdk call, build or run listing, because removing it ends every
machine and session on the provider and cannot finish in CloudFormation (the security stack deletes the operator role first, then the runtimes update is
refused); removal is a separate, explicit step, for now the stage teardown. Each runtime must serve its own
isolation words (RUNTIME_WORDS: AGENTD_ENGINE_SANDBOX `uid` on the microVM runtime, `landlock` and an empty AGENTD_ENGINE_USER on the Instances runtime) and the
Instances runtime must run on the capacity provider, else the deploy fails (`runtime-flags`).

Deploy guard: a deploy
that makes a new worker runtime version (a bump, a worker image other than the one the live
endpoint serves, a tools mode other than the live runtime's, an isolation word the live runtime lacks or carries another way, adding the Instances part, or a
changed Instances machine configuration, which replaces the capacity provider: its name ends in a hash of the configuration, compared after the synth) first lists the RUNNING executions of hamh-<stage>-run; any is
a refusal, `DEPLOY-REFUSED reason=guard wait=yes stage=unchanged:: <n> running run(s) on hamh-<stage>-run pin the worker runtime: <ids>. Wait until
they end, then deploy again.` (exit 3), before a build or a deploy (a bump is checked before the Lambda build).
Before that refusal the deploy prints one line per running run, the first 20 (issue 1247; `report_pins`, worded by lib/runtime_pins.py): its Run item's
`runtimeEndpoint` and `runtimeVersion` are read (`dynamodb get-item`, consistent read), and the line says what a new version would do to the pin:
`deploy: run <id> is pinned to v<N> (version <N>): it stays on version <N>, and the deploy keeps v<N> while the run runs`, `live` takes the new version at
the run's next session, `DEFAULT` the newest version of its runtime, a run without a pin has no session yet, and a read that fails gives the run's line with
`pin unknown` and the reason; past 20 runs one line counts the rest. The lines are a report: the refusal after them is unchanged.
Under a caller's lock with the line `starts=yes` the guard
makes no look: a run can start at any moment of such a deploy, so every new worker runtime version is refused, with runs active or not, `DEPLOY-REFUSED reason=new-runs
wait=no`. A deploy that keeps the worker runtime runs under such a lock, and its renewals keep the line, as they keep every line of the caller's lock. So does
the write that opens the lock when the deploy has finished: the lock then carries `starts=yes` and `deploys=no`, and the deploy says that the stage kept
starting runs under it.
The mode `--check-guard` checks the account and the guard only and keeps its own two answers: `DEPLOY-GUARD PASS stage=<s> running=0` (exit 0), or `DEPLOY-FAIL guard <the same sentence>` (exit 1); it prints no per-run line and reads no Run item.

Previous names: the previous spellings of the variables this program reads (the earlier prefix and the same suffix) work
after the current ones, with one notice on stderr (lib/aws_target.py `env_get`), and the children get the selectors under the new names only (`fold_previous`). A VPC of the
account that carries the previous project tag and this stage is the old stage's: an overlap with it stops the deploy with the reason (`./setup.sh --teardown` removes the old
stage). The artifact of the engine pin may sit in a bucket of the retired live stage of the previous names (`artifact_owner`).

Stage settings. scripts/lib/stage-settings.tsv (beside this file; `load_settings`) lists them: NAME|KEPT|CHANGE|PATTERN|NOTE. A value is trimmed
of the six ASCII whitespace characters; empty is unset; `default` returns to the code default; any other value must match PATTERN (`SettingError`, exit 2,
before any AWS call). Each setting resolves, in this order: the explicit value of the environment (the previous spelling counts); the `set.` line of the
stage's settings record (KEPT rows); on a stage that exists and has no record yet (an earlier release deployed it), the live value read from the stage
(KEPT rows; a live value equal to today's default counts as the default); the code default (SETTING_DEFAULTS; the utility model's from the catalog
crates/ham-core/assets/utility-models.json and the stage Region; the keep tag's and the stage kind's from the role of the account entry, ROLE_DEFAULTS, as
infra/lib/config.ts KEEP_TAG_OF_ROLE and STAGE_KIND_OF_ROLE give them). Each setting prints one line before anything is built:
`DEPLOY-SETTING HAMH_X=<value or default> source=<explicit|kept|live|default>[ change=<old> -> <new> (<CHANGE>)]` (old is the live value of a stage that
exists; `none` is no value), and the resolved values reach every cdk call (a default leaves the variable out; HAMH_TOOLS_MODE and HAMH_COMPUTE_INSTANCES are
always a concrete off or on). The deploy record carries them as `inputs.stageSettings`. The live value decides a setting only on a stage without a record,
and there a read that fails or is ambiguous refuses with `settings-read` (a KEPT row, or a row whose change needs consent). On a stage with a record the
record decides: the live value is read only to show a change and to ask for consent, and a read that fails or is ambiguous is said on a line
`deploy: the live value of HAMH_X is not known (<why>); the settings record decides it` and refuses nothing. The live readers (`live_setting`):
- HAMH_COMPUTE_INSTANCES: the outputs of hamh-<stage>-runtimes (InstancesCapacityProviderArn or WorkerPythonInstancesRuntimeId), DescribeStacks;
- HAMH_INSTANCES_TYPES, _ROOT_FREE_GIB, _WORKSPACE_GIB, _LIFETIME_S, _IDLE_S: the AWS::BedrockAgentCore::CapacityProvider of the runtimes template
  (GetTemplate): AllowedInstanceTypes, RootVolume.FreeSpaceGiB, Volumes[0].EbsConfiguration.SizeGiB, LifecycleConfiguration.MaxLifetime and .IdleInstanceTimeout;
- HAMH_TOOLS_MODE: AGENTD_TOOLS_MODE of the worker runtime version the live endpoint serves (GetAgentRuntime, the read `current_tools_mode` makes);
- HAMH_UTILITY_MODEL, HAMH_UTILITY_PURPOSES, HAMH_RESEARCH_PROVIDER, HAMH_PROVIDER_SILENCE_S, HAMH_SLICE_DEADLINE_S: the environment of the function
  hamh-<stage>-run-session in the orchestration template (UTILITY_MODEL, UTILITY_PURPOSES, RESEARCH_PROVIDER, HAMH_PROVIDER_SILENCE_S, HAMH_SLICE_DEADLINE_S);
- HAMH_RESEARCH_ALARM_TOPIC_ARN, HAMH_TAVILY_ALARMS, HAMH_TAVILY_KEY_MAX_AGE_DAYS: the alarms hamh-<stage>-research-tavily-* of the control template (their
  AlarmActions; off when none exists while the function hamh-<stage>-research-api is there and the provider can call Tavily; the Threshold of key-age);
- HAMH_LOG_RETENTION_DAYS: RetentionInDays of the AWS::Logs::LogGroup resources of the nine templates whose retention the stage sets (`stage_log_group`: the
  CDK app gives each of them a literal LogGroupName that carries the stage's name, /hamh/<stage>/... or /aws/<service>/hamh-<stage>-...; a group that a CDK
  construct makes for itself, such as the one of the AwsCustomResource provider function, has a name made by an intrinsic function or none and keeps the
  construct's own days, so it is not read); two values among the stage's groups are ambiguous;
- HAMH_PR_CHECK_MINUTES, HAMH_PR_CHECK_COMPUTE: the CodeBuild project hamh-<stage>-prcheck of the delivery template (TimeoutInMinutes, Environment.ComputeType);
- HAMH_PR_CHECK_THROTTLE_WAIT_S: `budgetS` of the input template of the rule hamh-<stage>-prcheck in the delivery template (issue 1471; 480 when the rule's
  target holds no such member, the rule of a stage deployed before it; none when the template has no such rule);
- HAMH_RELEASE_LABEL_READ_MS: RELEASE_LABEL_READ_MS of the function hamh-<stage>-control-api in the control template;
- HAMH_DELIVERY_WORKFLOW_FILES: HAMH_DELIVERY_WORKFLOW_FILES of the function hamh-<stage>-control-api in the control template (issue 1319; off when the function has
  no such variable, none when the template has no such function);
- HAMH_DELIVERY_THROTTLE_WAIT_S: HAMH_DELIVERY_THROTTLE_WAIT_S of the function hamh-<stage>-repo-gateway in the delivery template (issue 1413; 480 when the
  function has no such variable, none when the template has no such function);
- HAMH_SECRET_REPAIR_HISTORY: HAMH_SECRET_REPAIR_HISTORY of the function hamh-<stage>-bundle-validator in the delivery template (issue 1340; keep when the function
  has no such variable, none when the template has no such function; `live_secret_repair_history`);
- HAMH_AGENTCORE_STORAGE_ACCOUNTS: the statement AgentCoreSessionStorage of the S3 gateway endpoint policy of the network template (aws:ResourceAccount);
- HAMH_KEEP_TAG: the stack tags of every stack of the stage but hamh-<stage>-network, which never carries it (KEEP_TAG_EXCEPTION_STACKS; DescribeStacks): on when
  they carry auto-delete=no, off when they do not (stacks that differ are ambiguous);
- HAMH_STAGE_KIND: HAMH_STAGE_KIND of the functions hamh-<stage>-research-api and hamh-<stage>-research-job in the control template (no research function: none,
  so the role's word; a function without the variable, or two values, is ambiguous). tools_mode_state's stageKind is the resolved kind;
- HAMH_TEST_STORAGE_REFUSAL: AGENTD_TEST_STORAGE_REFUSAL of the worker runtime version the live endpoint serves (GetAgentRuntime, the read `current_tools_mode`
  makes): on when it carries the variable with 1, off when it does not, none when the stage has no runtime. The reader looks for the variable under its one name.
- HAMH_RUNTIME_PLATFORM (issue 1317): platformVersion of the microVM worker runtime version the live endpoint serves (GetAgentRuntime, the read `platform_state`
  makes), none when the stage has no runtime. The resolved value is the platform the CDK app builds (infra/lib/config.ts `resolveRuntimePlatform` takes the
  setting, then the entry, then V1) and the one `check_runtimes` wants.
- HAMH_RUNTIME_SIZE (issue 1418): the minimumMemoryInMiB of the resourceConfigurations of the microVM worker runtime version the live endpoint serves
  (`runtime_size_of`), `none` when that version has none, none when the stage has no runtime. Unset and `default` are none: a size is sent only when the
  setting names one. A size on V1 is refused right after the settings are resolved (`runtime-size`, `refuse_size_on_v1`); a change of the size makes a new
  runtime version, so a `deploy: runtime size` line names it and the deploy guard is asked before the Lambda build (`size_state`, `inputs.runtimeSize`).
- HAMH_WORK_TREE_EFS (issue 1049): AGENTD_WORKSPACE_ROOT of the microVM worker runtime version the live endpoint serves (GetAgentRuntime): on when it is
  /mnt/durable, off when it is not, none when the stage has no runtime.
The EFS work tree of a test stage (issue 1049). HAMH_WORK_TREE_EFS is a kept row: a deploy without it keeps the stage's word, and an explicit off deletes the
file system with every tree on it. on is taken only when this deploy states the kind test (`stated_kind`) and the selected account entry has the role test; any
other case, a kept on included, is refused (`work-tree-efs`) right after the settings are resolved (`refuse_work_tree`). A word other than the live microVM
runtime's makes a new runtime version: `work_tree_state` compares them, a `deploy:` line says what changes, and `refuse_work_tree_change` refuses it
while runs are active, also under --allow-active-runs (a run's pinned version mounts the file system), before the Lambda build.
The deploy record keeps the state as `inputs.workTreeEfs`.
The test switch of the storage notice. HAMH_TEST_STORAGE_REFUSAL=on is taken only when this deploy states the kind test for the stage: the exported
HAMH_STAGE_KIND, else the kind the settings record keeps (`stated_kind`). The live read of a stage without a record, the role of the account entry and the word
`default` state no kind, and on is then refused (`test-switch`) right after the settings are resolved. off, default and no word are never refused by it. The row
is not kept: a deploy without the word hands the CDK app none, so the runtime it asks for has no variable. A word other than a live worker runtime's makes a new
runtime version: `test_switch_state` compares the word with every live worker runtime, a `deploy:` line names each one that differs, and the deploy guard is asked
before the Lambda build. The deploy record keeps the state as `inputs.testStorageRefusal`.
The session limit. HAMH_SLICE_DEADLINE_S is a row that no record keeps: it shortens the prompt deadline of every session of every run of the stage. Right
after the settings are resolved, one line `deploy: session limit <seconds> s (...)` or `deploy: session limit full (...)` names what this deploy gives and what the live
run-session function has (SHORTENS, CHANGES, does not change, REMOVES); a deploy that leaves the limit shortened says so once more before the pass line. The deploy record
keeps `inputs.sliceDeadlineS` {setting, seconds, previous, change, stageKind} (`slice_deadline_state`).
Consent (C12): a change of class replace, decrease (a lower value) or remove (to no value or off) whose source is not explicit (a kept value that differs from
the live stage) is refused (`consent`); so is a synthesized capacity provider whose
name differs from the live one while no Instances machine setting (INSTANCES_SETTINGS) is consented to. A new code default that would need consent is not taken:
on a stage that has a record with no `set.` line for a KEPT row and a known live value, the deploy keeps the live value as the stage's own (`source=kept`,
written to the record like a value the user chose) and prints `DEPLOY-SETTING HAMH_X=<kept> source=kept new-default=<default> (<CHANGE>):: <held_sentence>`,
which names `HAMH_X=default`, the export that takes the default; a default that needs no consent is taken, and a stage without a live value (a new stage, a
stage without the Instances part) gets the default. A record whose deploy did not finish (`status=deploying`) names on its `explicit=` line the settings that
deploy got from its environment (`earlier_intent`): for those, what the record holds (a `set.` line, or none after `default`) is the earlier explicit intent,
needs no new consent and keeps nothing; a kept value of another setting is no consent. A record of a deploy that did not finish written by a release
before that line (`legacy_deploying`) keeps the rule of that release: each `set.` line it holds is the earlier explicit intent, and for a setting it has no
line for, which that deploy may have been given as `default`, the deploy keeps no value by itself, says so on a `deploy:` line and asks for consent. The refusal names what each export gives (Addendum 4, A4.12; `consent_exports`): `export HAMH_X=<record value> to keep what you chose,
HAMH_X=<live value> to keep what the stage has now, or HAMH_X=default for <the default>`, without the record's value when the record holds none, and without an
export that gives the same value as one named before it.

The settings record: SSM /hamh/<stage>/settings, written through `put_param` (tagged) with `status=deploying` right before the first stack change
and `status=deployed` at the end: schema=1, status, commit (the commit the user asked to deploy, `source_commit`: HAMH_SOURCE_COMMIT when it holds 40 hex
digits, else HEAD. The setup runner deploys from a source archive, in a repository with one commit of its own that no clone holds, and exports the user's
commit in that variable, so the next update can compare the record with its clone; a manual deploy and the local route deploy a clone and leave it unset.
The deploy record file is unchanged: its `codeSha`, like the `sha=` of the first `deploy:` line and the keys of the uploaded binaries, stays the HEAD of the
tree that was built), tree (the sourceTree of /hamh/<stage>/deployed-source-tree), version (VERSION),
accounts (the value of /hamh/<stage>/deployment-config-digest), operator (the principal ARN the entry's `operator` names, empty when none), azs (the
stage's AZ IDs), updated (UTC), explicit,
and `set.HAMH_X=<value>` for each KEPT setting whose source is explicit, kept or live (never a code default; `default`
writes no line). The keep tag and the stage kind are the exception (Addendum 4, A4.7): `set.HAMH_KEEP_TAG=` and `set.HAMH_STAGE_KIND=` are always
written, with the resolved word, also when the role of the account entry gave it. Their default depends on the entry in use, and a later deploy may come
with an entry of another role (setup always generates role active), so only a recorded word lets the stage keep them. A `set.` line of a setting this
release does not know is kept as it is. A record whose schema is newer than 1 is refused (`record-downgrade`).

Release label: SSM /hamh/<stage>/release-version, `<VERSION> <source tree>` (tagged, written through `put_param`). control-api reports it as the version of the
backend when it is no older than the version compiled into it and names the source tree the stage runs; otherwise it reports the compiled version. Step 7 writes it
with the digests (a deploy that did not finish leaves the label of the last one that did, except that a label above this deploy's VERSION is lowered to it before the first
stack change, so a deploy that goes back to an older version never leaves a label above the code it changed). `--relabel` writes it alone for a stage that already runs this source tree
(an update whose release changes no deployed file): the record must say `status=deployed` for this tree and the account file in use, and the stage's
`deployed-source-tree` and `deployment-config-digest` must agree with it, else `DEPLOY-REFUSED reason=not-deployed` (exit 3). It takes the deploy lock as a deploy does,
with the line `deploys=no`, and it runs under a caller's lock that carries that line
(the lock of an update that builds only the client), which it neither renews nor writes. It
never lowers the label (the label to beat is the stage's own label for this tree, else the `version=` of the record), writes nothing when the label is already right, puts the tags
again on a label that exists (a run that stopped after the put is finished by the next one), builds nothing and changes no stack. The last line is `DEPLOY-LABEL stage=<s>
version=<v> was=<old>` (written), `... unchanged` or `... kept: <why>`; a failure is `DEPLOY-FAIL <step> ...` (exit 1), and `version` fails first when VERSION is not N.NN.

Deploy lock: SSM /hamh/<stage>/deploy-lock (`token`, `holder`, `identity`, `route`, `started`, `commit`, `inputs`, `build` lines; `commit` is the
commit of the settings record). With
HAMH_DEPLOY_LOCK_TOKEN set the deploy reads the lock and is refused (`lock`, wait=yes) unless its `token` line matches; it neither takes nor deletes the
lock. It is refused the same way under a lock with the line `deploys=no`: setup writes that line for a hold that changes nothing on the stage, and the
stage's API service, which starts no new runs while a deploy holds the lock, starts them under such a lock. The release label alone (`--relabel`) is the one mode that
runs under such a lock. Without it the deploy takes the lock itself with a create-only put (`route=manual`, tagged; a lock that exists is refused, naming its holder),
renews it while it runs and deletes it when it ends, after a failure or a refusal too. Issue 1329: every write of the parameter is read back and copied into
the harness table item STAGE#deploy-lock / META (`lock_put`), and every delete removes that item first (`lock_delete`); the stage's API service reads the item.
The caller's lock is renewed too: the API service takes a lock that nobody wrote for 30 minutes for abandoned and starts runs again, and the setup that
holds the lock may have stopped following its build (Ctrl-C, a closed terminal, a sign-in that ran out, a laptop that sleeps) while this deploy still changes
the stage. So every LOCK_RENEW_S seconds the deploy reads the caller's lock and writes it again: every line as it read it, in its order, and one last line
`renewed=<UTC time>` (the value changes, so the time SSM records for the parameter moves; setup reads lines by key and ignores this one, and its own next
write drops it). It writes only while the lock still holds the caller's token and has no `deploys=no` line. A lock that is gone is the caller's to take again:
the deploy writes nothing and stops renewing, so deleting the parameter stays the operator's way to open the stage. The renewals stop when the deploy ends;
the lock stays where it is. SSM has no conditional write: a write of setup between this read and this write is replaced by the older text, which setup's
next write (at least every 10 minutes, and its read-back when it shares the lock) puts right.
The caller's lock is opened when the deploy has finished: right after the settings record says `deployed`, the deploy writes the caller's lock once more,
every line as it read it, without the `renewed=` line and with one last line `deploys=no` (`open_caller_lock`). Nothing changes the stage after that point, so the
stage starts runs again while the caller still holds the lock for what follows the deploy (the build of setup's runner makes the client, and setup installs it and
removes the runner). The renewals have stopped by then: a renewal and the open take turns (`lock_cycle`), and a renewal that waited for its turn writes nothing.
After LOCK_SETTLE_S seconds the lock is read back, and the line is written once more when a write of the caller, made from a read before the open, replaced it. A
lock that is gone or holds another token is left alone, and a call that fails is said in one line and never fails the deploy: the caller writes the line itself
when it sees its build end. That line names the call that failed: the write that opens the lock (`could not be written`: nothing was written), the read-back
(`could not be read back after that write`: the line was written) or the write that puts the line back (`could not be written again`). A deploy that fails or is
refused never opens the lock.
Renewal and release (Addendum 4, A4.3): setup and teardown take a lock that records no build for abandoned once its `started` is 30 minutes old, and a
deploy that builds the worker image or the Cline fork runs longer. So a daemon thread (`keep_lock`) writes a new `started` into the deploy's own lock
every LOCK_RENEW_S seconds (300: at least every 10 minutes, with room for a slow call), through the long waits in cdk, cargo and CodeBuild too. It writes
only while the lock still holds this deploy's token: a lock that another deploy replaced is left alone and the renewals stop; a lock that is gone is taken
again, create-only. `release_lock` stops the thread, then deletes the lock only when its `token` is the one this deploy wrote; a lock that another deploy
holds by then is left alone, and a `deploy:` line says so.

Refusals: a Fail of a step in REFUSALS raised before the first stack change prints exactly one line, `DEPLOY-REFUSED reason=<step> wait=<yes|no>
stage=unchanged :: <detail and action>`, and exits 3: guard and lock (wait=yes), instances-off, owner, caller, account, azs, vpc-cidr, bootstrap,
fork-pointer, settings-read, record-downgrade, consent, new-runs, test-switch, runtime-size (wait=no). Every other failure, and any failure after the first stack change, keeps
`DEPLOY-FAIL <step> <detail>` and exit 1; a failure before the first stack change prints `DEPLOY-STAGE unchanged` on the line before its DEPLOY-FAIL line.

`--print-settings` runs the settings resolution alone and writes nothing (`print_settings` names its read calls): the DEPLOY-SETTING lines and exit 0,
or a refusal line and exit 3. It needs no clean tree and checks the caller's account, not the operator. MIN_BOOTSTRAP is the one integer line of
scripts/lib/bootstrap-min-version.txt.

Test hooks: DEPLOY_ROOT, DEPLOY_AWS_BIN, DEPLOY_CARGO_BIN, DEPLOY_CARGO_SLOT (empty: no slot),
DEPLOY_NODE_BIN, DEPLOY_CODEBUILD_BIN, DEPLOY_KEEP_TAG_BIN (the keep tool of step 6c, default scripts/keep_tag.py), HAMH_ACCOUNTS_FILE, DEPLOY_RECORD_DIR,
DEPLOY_CRITERIA, DEPLOY_ENDPOINT_POLL_S
(default 5) and DEPLOY_ENDPOINT_TIMEOUT_S (default 600), the wait for a new version endpoint. DEPLOY_LOCK_RENEW_S shortens the interval of the
lock renewal (seconds; a value above LOCK_RENEW_S or no number is ignored), and DEPLOY_LOCK_SETTLE_S the pause before the read-back of the
caller's lock that the deploy opened (seconds, 0 for none; a value above LOCK_SETTLE_S or no number is ignored). DEPLOY_AWS_CALL_LOG names a file that gets one
JSON line {argv, profile} for every call this program makes to the aws CLI (not the calls of codebuild-run.sh, cdk or the keep tool of step 6c); the fresh-account
dry run reads it to show that no call named a bucket of another account.
"""

from __future__ import annotations

import argparse
import contextlib
import datetime as dt
import gzip
import hashlib
import io
import json
import os
import re
import secrets
import shlex
import shutil
import socket
import subprocess  # nosec B404: starts programs with argument lists, never through a shell
import sys
import tempfile
import threading
import time
import tomllib
import urllib.parse
from dataclasses import dataclass
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import agentd_build  # noqa: E402
import aws_target  # noqa: E402
import build_selection  # noqa: E402
import deploy_preflight  # noqa: E402
import digests  # noqa: E402
import gomod_store  # noqa: E402
import runtime_pins  # noqa: E402

# The generations of names a stage can have been deployed under: the current project tag, then the frozen value of the
# previous names. This deploy only ever writes the current one; it reads the previous one to tell the old stage's VPC from a stranger's.
PROJECT = "hyperscale-agent-meta-harness"
LEGACY_PROJECT = "cline-agentcore-harness"  # COMPAT-CAH-STAGE: the project tag of a stage deployed under the previous names
# Every stage name (issue 1168, aws_target.stage_name) has the layout of stage direct: one AZ and the CIDR below. The tables keep the key `direct`.
AZS = {"direct": 1}
# The default VPC CIDR of a stage (infra/lib/config.ts DEFAULT_VPC_CIDR; scripts/tests/test_deploy_direct.py pins the two together). Issue 1168 review, finding 2:
# HAMH_VPC_CIDR (a row of stage-settings.tsv of the class fixed) names another range, so a second stage of the account deploys beside the first; a deployed
# stage keeps the range of its VPC (`check_vpc_cidr`). A deploy refuses a CIDR that overlaps any other VPC of the account.
VPC_CIDRS = {"direct": "10.50.0.0/16"}
VPC_SETTING = deploy_preflight.VPC_SETTING
# The stage deploys five Lambdas: worker-api, control-api and run-session, and the research route's research-api and research-job
# (infra/lib/config.ts DIRECT_LAMBDAS); the delivery functions come from the delivery image. The cargo packages are four: the package
# `research-api` builds two binaries, so one `-p research-api` yields the bootstraps of both functions.
LAMBDA_PACKAGES = ("worker-api", "control-api", "run-session", "research-api")
LAMBDAS = ("worker-api", "control-api", "run-session", "research-api", "research-job")
# The endpoint a run pins on worker version N (run-session).
VERSION_ENDPOINT = re.compile(r"v([1-9][0-9]*)")
# The result line of scripts/codebuild-run.sh on success: `CODEBUILD PASS id=<project>:<uuid> sha=<sha7> seconds=<n>`.
CODEBUILD_RESULT = re.compile(r"^CODEBUILD PASS id=(\S+)")
# The order of one pass where the manifest leaves a choice. The delivery stack comes before the runtimes stack: the worker image writes saved copies
# of the work that need the bundle the run started from, and the bundle validator reads such a copy as the source of a delivery, so the reader is live before
# the writer. With the runtimes stack first, a run that started on the new image and was cancelled or lost before the delivery stack changed met the earlier
# validator, which refuses such a copy (scripts/tests/test_deploy.py, test_b860_the_delivery_stack_deploys_before_the_runtimes_stack).
DEPLOY_PRIORITY = ("network", "security", "data", "packages", "control", "delivery", "runtimes", "orchestration", "observability")
# The stacks whose `owner` tag is the owner of a stage that exists, in the order they are read: the network stack first (it holds the DNS query logging configuration,
# which CloudFormation replaces when its tags change, and the replacement fails), then the control stack. A stack in one of the states below holds nothing: its first create
# rolled back and the deploy makes it again.
OWNER_STACKS = ("network", "control")
EMPTY_STACK_STATUSES = ("ROLLBACK_COMPLETE", "CREATE_FAILED", "DELETE_COMPLETE", "REVIEW_IN_PROGRESS")
AGENTD_TARGET = agentd_build.TRIPLE
# The Rust binaries the worker image carries, with the build argument that pins each one.
WORKER_BINARIES = (("agentd", "AGENTD_SHA256"),)
# The delivery container-image functions (infra/lib/config.ts DELIVERY_FUNCTIONS): package `delivery`,
# one binary each, shipped in the hamh-<stage>-delivery image rather than as zip Lambdas.
DELIVERY_PACKAGE = "delivery"
DELIVERY_BINS = ("repo-gateway", "bundle-validator", "packager")
# Delivery image inputs besides the delivery crate closure; throttle.rs is compiled in with #[path], which is no edge of the closure (issue 1525).
DELIVERY_IMAGE_PATHS = ("Cargo.toml", "Cargo.lock", "accounts.json", "images/delivery", "images/codebuild/delivery.yml", "crates/harness-core/src/throttle.rs")


@dataclass(frozen=True)
class BinaryImage:
    """A runtime image built on CodeBuild ARM from workspace binaries cross-built in one zigbuild."""

    name: str
    """Record and log name: the record carries `<name>ImageTag` and `<name>Image`."""
    repo: str
    """ECR repository `hamh-<stage>-<repo>`."""
    tag_prefix: str
    binaries: tuple[tuple[str, str], ...]
    """(package and binary, the build argument carrying its SHA-256)."""
    paths: tuple[str, ...]
    """Tag inputs besides the binaries' crate closures."""
    buildspec: str
    runtime: str
    """The runtimes stack names the runtime's id in output `<runtime>RuntimeId`."""
    env: str | None
    """The CDK entry variable that carries the image (None: the worker's explicit argument)."""
    steps: tuple[str, str, str]
    """Failure step names: cross-build, upload, image build."""
    cline: bool = False
    """The build takes the promoted Cline fork (CLINE_SHA256): a worker image."""
    worker: bool = False
    """A worker runtime: runs pin its versions, so a new image is guarded."""


WORKER_IMAGE = BinaryImage(
    name="worker", repo="worker-python", tag_prefix="in", binaries=WORKER_BINARIES, paths=digests.IMAGE_PATHS,
    buildspec="images/codebuild/worker-python.yml", runtime="WorkerPython", env=None,
    steps=("agentd-build", "agentd-upload", "image-build"))
# Every worker runtime a run pins, with the family whose Run item entry holds the pin.
WORKER_RUNTIMES = {WORKER_IMAGE.runtime: "python"}
IMAGE_ENV = ("HAMH_WORKER_IMAGE", "HAMH_DELIVERY_IMAGE")
# The tool layer's stage setting: infra/lib/config.ts TOOLS_MODES and DEFAULT_TOOLS_MODE, pinned together with the words of
# infra/test/fixtures/tools-mode.json by scripts/tests/test_deploy_direct.py. TOOLS_MODE_VAR is the worker runtime's environment variable.
TOOLS_MODES = ("off", "on")
DEFAULT_TOOLS_MODE = "off"
# The only characters HAMH_TOOLS_MODE is trimmed of (infra/lib/config.ts `TOOLS_SPACE`): Python's strip() and JavaScript's trim() differ on
# U+001C to U+001F, U+0085 and U+FEFF, so neither resolver uses them and both accept the same words.
TOOLS_SPACE = " \t\n\r\f\v"
TOOLS_MODE_VAR = "AGENTD_TOOLS_MODE"
# The test switch of the storage notice. The stage setting is a row of the registry that no settings record keeps; the variable is what a worker runtime
# carries, with the value 1, while the switch is on (infra/lib/config.ts TEST_STORAGE_REFUSAL_VAR).
TEST_SWITCH_SETTING = "HAMH_TEST_STORAGE_REFUSAL"
TEST_SWITCH_VAR = "AGENTD_TEST_STORAGE_REFUSAL"
# Issue 1049: the EFS work tree of a test stage, a kept row of the registry. The CDK app gives the microVM worker runtime AGENTD_WORKSPACE_ROOT=/mnt/durable with it
# (infra/lib/config.ts WORK_TREE_EFS_MOUNT), and no such variable without it; that variable is the live reading.
WORK_TREE_SETTING = "HAMH_WORK_TREE_EFS"
WORK_TREE_VAR = "AGENTD_WORKSPACE_ROOT"
WORK_TREE_MOUNT = "/mnt/durable"
# Issue 781: the stage's shortened session limit, a row of the registry that no settings record keeps (the variable of the run-session function has the same name).
SLICE_SETTING = "HAMH_SLICE_DEADLINE_S"
# The Instances compute type's stage setting: infra/lib/config.ts COMPUTE_INSTANCES_MODES and DEFAULT_COMPUTE_INSTANCES, pinned together with the words of
# infra/test/fixtures/compute-instances.json by scripts/tests/test_deploy_direct.py. It trims the same ASCII whitespace as the tool layer's setting.
COMPUTE_INSTANCES_MODES = ("off", "on")
DEFAULT_COMPUTE_INSTANCES = "off"
# The second worker runtime (runtimes stack output `<name>RuntimeId`) and the stack output that says the capacity provider exists.
INSTANCES_RUNTIME = "WorkerPythonInstances"
INSTANCES_PROVIDER_OUTPUT = "InstancesCapacityProviderArn"
# `capacity-provider/<name>-<id>` (a name has no hyphen) and the type of the provider in a synthesized template.
PROVIDER_ARN_NAME = re.compile(r"capacity-provider/([^-/]+)-")
PROVIDER_TYPE = "AWS::BedrockAgentCore::CapacityProvider"
# The runtime environment words of the engine's isolation each worker runtime must serve: the microVM has a second user (`uid`), an Instances container
# a Landlock sandbox (`landlock`). In landlock mode agentd runs the engine as its own user and refuses to start it while AGENTD_ENGINE_USER names another one, so the Instances
# runtime sets the variable to the empty string (the worker image sets it to `agent`, which the microVM runtime keeps). infra/lib/stacks/runtimes.ts sets these words and
# scripts/tests/test_deploy_direct.py pins the two together. A live runtime that lacks a word or carries another is a runtime change (the deploy guard) before the deploy and an
# error after it (`check_runtimes`).
SANDBOX_VAR = "AGENTD_ENGINE_SANDBOX"
ENGINE_USER_VAR = "AGENTD_ENGINE_USER"
RUNTIME_WORDS = {WORKER_IMAGE.runtime: {SANDBOX_VAR: "uid"}, INSTANCES_RUNTIME: {SANDBOX_VAR: "landlock", ENGINE_USER_VAR: ""}}
SANDBOX_WORDS = {name: words[SANDBOX_VAR] for name, words in RUNTIME_WORDS.items()}
RECORDS = os.path.join(os.environ.get("XDG_STATE_HOME") or os.path.join(os.environ.get("HOME", "/nonexistent"), ".local", "state"), "ham")
# A fresh account.
BOOTSTRAP_PARAM = "/cdk-bootstrap/hnb659fds/version"
# The bootstrap version `cdk deploy` needs when the synthesized assembly names none: the one integer line of scripts/lib/bootstrap-min-version.txt, which
# setup's preflight compares with the account's bootstrap as well.
BOOTSTRAP_MIN_FILE = Path(__file__).resolve().parent / "bootstrap-min-version.txt"


def read_min_bootstrap(path: Path = BOOTSTRAP_MIN_FILE) -> int:
    """The one positive integer line of the file; anything else is a ValueError."""
    text = path.read_text(encoding="utf-8")
    if not re.fullmatch(r"[1-9][0-9]*\n?", text):
        raise ValueError(f"{path.name} must hold one positive integer line, got {text[:40]!r}")
    return int(text)


MIN_BOOTSTRAP = read_min_bootstrap()
def bootstrap_tags(owner: str, keep: bool = False) -> tuple[str, ...]:
    """Tags of a bootstrap deploy.sh creates: shared by both stages, so no stage's teardown inventory holds it. `owner` is the owner of the entry (aws_target.owner_of).
    `keep` adds the keep tag auto-delete=no."""
    return (f"project={PROJECT}", "stage=shared", f"owner={owner}", "managed-by=deploy.sh") + ((f"{KEEP_TAG_KEY}={KEEP_TAG_VALUE}",) if keep else ())


def project_tags(owner: str, stage: str, keep: bool = False) -> dict[str, str]:
    """The four project tags of a resource deploy.sh creates in a stage. `owner` is the owner of the entry (aws_target.owner_of). `keep` (the stage's keep word
    is on, issue 494) adds the keep tag auto-delete=no."""
    return {"project": PROJECT, "stage": stage, "owner": owner, "managed-by": "deploy.sh", **({KEEP_TAG_KEY: KEEP_TAG_VALUE} if keep else {})}


# The refusals of settle_owner: one line each, read by a person who runs setup.sh or scripts/deploy.sh.
OWNER_CHANGE_REFUSED = (
    "Stage {stage} already has the owner tag {have}; this run would set {want} through {named}. Changing the owner tag of a deployed stage replaces the network "
    "stack's DNS query logging configuration, and CloudFormation rolls the update back; nothing was changed. You can keep HAMH_OWNER={have} (or unset it), or remove "
    "the stage with ./setup.sh --teardown and deploy it again.")
OWNER_TAG_REFUSED = (
    'Stage {stage} has the owner tag "{have}", which is not a valid owner value (1 to 64 letters, digits or + = . @ _ -). A deploy cannot keep it; changing the tag '
    "of a deployed stage replaces the network stack's DNS query logging configuration, so nothing was changed. You can remove the stage with ./setup.sh --teardown "
    "and set it up again.")
FORK_SPEC = "images/codebuild/cline-fork-arm64.yml"
# --fork-source: where the Cline fork binary of a stage comes from.
FORK_SOURCES = ("auto", "build", "copy")
FORK_OUT = "builds/out/cline-fork"
FORK_POINTER_DIR = "engine/cline/by-tree"
S3_MISSING = ("(404)", "Not Found", "NoSuchKey", "does not exist")
S3_EXISTS = ("PreconditionFailed", "(412)")
HEX64 = re.compile(r"^[0-9a-f]{64}$")
# Where deploy.sh records the invocation-logging state it found before it enabled logging (teardown restores it).
PRIOR_LOGGING_PARAM = "/hamh/{stage}/invocation-logging-prior"
ENDPOINT_LOOKUP_TIMEOUT_S = 30
# A lookup of the control stack that gets no answer (the time limit, a failed call) is tried ENDPOINT_LOOKUP_ATTEMPTS times, ENDPOINT_LOOKUP_WAIT_S
# seconds after the first try and twice that after the second. An answer that names no endpoint, or a malformed one, is final.
ENDPOINT_LOOKUP_ATTEMPTS = 3
ENDPOINT_LOOKUP_WAIT_S = 5
# Issue 774: AgentCore Runtime V2 prepares and snapshots the environment on every create and update, so a runtime stays CREATING or UPDATING for minutes; the
# AgentCore developer guide (runtime-how-it-works, "Platform versions": "allow several minutes for a V2 runtime to reach READY") gives no number, so the deploy
# allows 15 minutes and reads the status every 10 s (`wait_runtime_ready`; DEPLOY_RUNTIME_TIMEOUT_S and DEPLOY_RUNTIME_POLL_S shorten them in tests). Issue 1343:
# version 149 (V2) of a live stage read READY 9 min 8 s after it was made, so the bound keeps at least 10 minutes; a wait prints a line every
# RUNTIME_PROGRESS_READS reads (a minute at the 10 s poll) while it lasts.
RUNTIME_READY_TIMEOUT_S = 900
RUNTIME_READY_POLL_S = 10
RUNTIME_PROGRESS_READS = 6
# Issue 774 review: the statuses of a runtime or endpoint while an operation on it is in progress. The wait before the runtimes stack waits only while one of
# these holds (`wait_runtimes_settled`); READY and a status ending in FAILED end it, so a stack update that changes the runtime's configuration can repair or roll back a failed runtime.
RUNTIME_IN_PROGRESS = ("CREATING", "UPDATING", "DELETING")
# Issue 774: the same guide: an update or delete "before the runtime reaches a terminal state ... returns ConflictException". A write of the deploy that meets one
# waits for READY and is tried again, at most CONFLICT_RETRIES times, after a pause of CONFLICT_PAUSE_S that doubles each time (10, 20, 40, 80, 160 s: about
# five minutes in all, beside the wait for READY; DEPLOY_CONFLICT_PAUSE_S shortens it in tests).
CONFLICT_RETRIES = 5
CONFLICT_PAUSE_S = 10
CONFLICT_ERROR = "ConflictException"


# The registry of the stage settings (beside this file, so the deploy reads the rows of its own release), the stage record and the deploy lock.
SETTINGS_FILE = Path(__file__).resolve().parent / "stage-settings.tsv"
# The code defaults of the stage settings, one NAME|DEFAULT row each, read by this program (SETTING_DEFAULTS) and by setup.sh for the plan of an update.
DEFAULTS_FILE = Path(__file__).resolve().parent / "stage-defaults.tsv"
SETTINGS_PARAM = "/hamh/{stage}/settings"
SETTINGS_SCHEMA = "1"
LOCK_PARAM = "/hamh/{stage}/deploy-lock"
# Issue 1329, part c: the copy of the deploy lock in the stage's harness table, which the stage's API service reads at a run start with one consistent GetItem
# (crates/control-api/src/stage_values.rs holds the same key and attribute names, and scripts/setup/runner.sh writes the same item). Every write of the lock
# parameter is followed by a read-back and a put of the item from SSM's answer (`lock_put`); every delete removes the item first (`lock_delete`). A take replaces
# a copy of another acquisition; every other put replaces only an older copy of the same acquisition, so a delayed copy never replaces a newer one. A whole-number
# Version orders the writes of one existence of the parameter only: a parameter made again starts at 1, also with the same token (a renewal that takes a lock
# someone deleted). Both conditions therefore also take a copy whose write time is later (`writtenEpochS < :w`, :w the whole seconds of the read-back's
# LastModifiedDate): SSM's time only moves forward, so a delayed copy of the same parameter still loses and the item does not stay behind a re-created one. A copy
# in the same whole second as the one it would replace, or a delayed copy from before a re-creation, can leave the item behind until the next write copies it.
LOCK_ITEM_PK = "STAGE#deploy-lock"
LOCK_ITEM_SK = "META"
LOCK_ITEM_TAKE = "attribute_not_exists(PK) OR lockToken <> :t OR ssmVersion < :v OR writtenEpochS < :w"
LOCK_ITEM_KEEP = "attribute_not_exists(PK) OR (lockToken = :t AND (ssmVersion < :v OR writtenEpochS < :w))"
LOCK_ITEM_MINE = "lockToken = :t"
# How long one DynamoDB call of the copy may take; a call that gets no answer in time counts as a failure whose outcome is unknown.
LOCK_ITEM_TIMEOUT_S = 60
# Issue 1329, part c: the control-api function's variable of the values that change only at a deploy (crates/control-api/src/stage_values.rs). The deploy keeps it
# equal to the parameters (`control_environment`); Lambda limits the variables of a function to 4,096 bytes in all.
STAGE_DEPLOYED_VARIABLE = "HAMH_STAGE_DEPLOYED"
LAMBDA_ENVIRONMENT_LIMIT = 4096
CONTROL_ENVIRONMENT_TRIES = 4
# Issue 1436: the run-session function has a variable of the same name (crates/run-session/src/stage_values.rs): the values of the parameters these variables
# of the function name, and the protocols of the versions `live` serves (`session_environment`).
SESSION_PARAMETER_VARIABLES = ("RUNTIME_ARN_PARAMETER", "INSTANCES_RUNTIME_ARN_PARAMETER", "CAPACITY_PROVIDER_ID_PARAMETER")
# A runtime version run-session names a protocol parameter for (dispatcher::endpoints::version_endpoint: digits, no leading zero, at most 19).
VERSION_NUMBER = re.compile(r"[1-9][0-9]{0,18}")
INSTANCES_RUNTIME_PARAM = "/hamh/{stage}/worker-python-instances-runtime-arn"
LOCK_ITEM_TIME = re.compile(r"([0-9]{4}-[0-9]{2}-[0-9]{2})T([0-9]{2}):([0-9]{2}):([0-9]{2})(?:\.[0-9]+)?(Z|[+-][0-9]{2}:?[0-9]{2})?")


def lock_written_epoch(value) -> int | None:
    """The whole Unix seconds of a LastModifiedDate as the AWS CLI prints it: ISO 8601 (the default) or Unix seconds (`cli_timestamp_format = wire`). None for
    anything else."""
    if isinstance(value, bool):
        return None
    if isinstance(value, (int, float)):
        return int(value // 1)
    text = str(value or "").strip()
    if re.fullmatch(r"[0-9]+(\.[0-9]+)?", text):
        return int(text.split(".", 1)[0])
    m = LOCK_ITEM_TIME.fullmatch(text)
    if not m:
        return None
    day, hh, mm, ss, zone = m.groups()
    at = dt.datetime.strptime(f"{day} {hh}:{mm}:{ss}", "%Y-%m-%d %H:%M:%S").replace(tzinfo=dt.timezone.utc)
    shift = 0
    if zone and zone != "Z":
        digits = zone[1:].replace(":", "")
        shift = (int(digits[:2]) * 3600 + int(digits[2:]) * 60) * (1 if zone[0] == "+" else -1)
    return int(at.timestamp()) - shift


def lock_item_delete_command(table: str) -> str:
    """The command that removes the lock item by hand (named before the parameter's in every message that tells how to remove a lock)."""
    key = json.dumps({"PK": {"S": LOCK_ITEM_PK}, "SK": {"S": LOCK_ITEM_SK}}, separators=(",", ":"))
    return f"aws dynamodb delete-item --table-name {table} --key '{key}'"


class LockCopyFailed(Exception):
    """The lock item could not be written or deleted, or the call got no answer in time (issue 1329, part c)."""


class ControlEnvironmentMoved(Exception):
    """An update of the control-api function's configuration that named a revision another writer had replaced (PreconditionFailedException)."""
# The release label of the stage, `N.NN <source tree>` (the VERSION of the release the stage was given and the source tree it runs). control-api reports it when it is
# a version no older than the one compiled into it and its tree is the one the stage runs (crates/control-api/src/version.rs). A deploy writes it with the digests; a
# release that changes no file the stage runs writes it alone (`--relabel`).
RELEASE_LABEL_PARAM = "/hamh/{stage}/release-version"
VERSION_WORD = re.compile(r"[0-9]+\.[0-9]{2}")
LABEL_VALUE = re.compile(r"([0-9]+\.[0-9]{2}) ([0-9a-f]{64})")
LOCK_CALLER_VARIABLE = "HAMH_DEPLOY_LOCK_TOKEN"
LOCK_FIELDS = ("token", "holder", "identity", "route", "started", "commit", "inputs", "build")
# The line a deploy under the caller's lock adds when it writes that lock again (`renew_caller_lock`). No reader decides anything by it.
LOCK_RENEWED_KEY = "renewed"
# Addendum 4 (A4.3): how often the deploy writes a new `started` into the lock it took. Setup and teardown take a lock that records no build for abandoned when
# its `started` is older than 30 minutes (crates/control-api/deploy-lock-stale-seconds.txt, read by scripts/setup/runner.sh as RN_LOCK_STALE_SECONDS and embedded by the
# stage's API service, which starts no new runs while the lock was written within that time), so this stays at or below 10 minutes; 5 leaves room for a slow call.
LOCK_RENEW_S = 300
LOCK_RENEW_VARIABLE = "DEPLOY_LOCK_RENEW_S"
# How long `release_lock` waits for a renewal that is under way before it reads the lock.
LOCK_JOIN_S = 120
# How long `open_caller_lock` waits after it wrote `deploys=no` into the caller's lock before it reads the lock back. SSM has no conditional write: a
# renewal of the caller that read the lock before that write and wrote after it has replaced the line by then, and it is written once more.
LOCK_SETTLE_S = 5
LOCK_SETTLE_VARIABLE = "DEPLOY_LOCK_SETTLE_S"
# The line of a lock whose holder changes nothing on the stage; the stage's API service starts runs under a lock that has it (crates/control-api/src/admission.rs).
LOCK_OPEN_LINE = "deploys=no"
# The line of a caller's lock under which the stage's API service starts runs while the deploy runs (`./setup.sh --update --allow-new-runs`).
LOCK_STARTS_LINE = "starts=yes"
# Issue 1247 part B: the line of a caller's lock under which the guard takes the rule of "What the guard's refusal becomes" (the design of issue 1247):
# `./setup.sh --update --allow-active-runs` writes it, and a manual deploy names the same rule with the flag `--allow-active-runs`.
LOCK_ACTIVE_LINE = "active=yes"
# Issue 1247 part B: the protocol version of the image of each worker runtime version, written once per version this deploy makes, before `live` moves to it
# (`/hamh/<stage>/<runtime slug>-protocol/v<N>`, beside the runtime ARN parameter; infra/lib/config.ts protocolParameterPrefix, run-session `protocol_parameter`).
PROTOCOL_PARAM = "/hamh/{stage}/{slug}-protocol/v{version}"
RUNTIME_SLUGS = {"WorkerPython": "worker-python", "WorkerPythonInstances": "worker-python-instances"}
# The oldest protocol version the services answer (harness_protocol::image_rows::OLDEST; the first fixture of crates/harness-protocol/tests/fixtures/image-rows).
OLDEST_PROTOCOL = "1.76.0"
PROTOCOL_WORD = re.compile(r"([0-9]+)\.([0-9]+)\.([0-9]+)")
# Issue 1383: where the worker of a run writes the protocol of its own image (harness_protocol::direct::s3): `versions.protocol` of the `summary.json` of each
# ended session under `runs/<run>/agents/direct/turns/<n>/`, and `protocol` of the header (the first line) of each transcript chunk under `turns/1/transcript/`.
# A stage whose release recorded no protocol (5.54) has these and nothing else. The guard reads at most RECORD_TURNS summaries and the first chunk of each run,
# an object of at most RECORD_MAX_BYTES (MAX_DIRECT_SUMMARY_BYTES and the chunk's MAX_OBJECT_BYTES) and a header of at most CHUNK_HEADER_BYTES.
RUN_TURNS_PREFIX = "runs/{run}/agents/direct/turns/"
RECORD_TURNS = 50
RECORD_MAX_BYTES = 1 << 20
CHUNK_HEADER_BYTES = 8 * 1024
# Issue 1383: the word of `learn_protocols` for a protocol it found in the parameter of the version (nothing to write).
PARAMETER_SOURCE = "parameter"
# Addendum 4 (A4.1): the commit the user asked to deploy, for a deploy whose tree is no clone of it. The setup runner sets it; 40 hex digits, else it is ignored.
SOURCE_COMMIT_VARIABLE = "HAMH_SOURCE_COMMIT"
HEX40 = re.compile(r"[0-9a-fA-F]{40}")
CHANGE_CLASSES = ("free", "replace", "decrease", "remove", "refuse-off", "fixed")
CONSENT_CLASSES = ("replace", "decrease", "remove")


def load_defaults(path: Path = DEFAULTS_FILE) -> dict[str, str]:
    """The rows of scripts/lib/stage-defaults.tsv: NAME|DEFAULT, one per setting, an empty DEFAULT for no value; a comment line starts with #."""
    out: dict[str, str] = {}
    for n, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        name, sep, value = line.partition("|")
        if not sep or not re.fullmatch(r"HAMH_[A-Z0-9_]+", name) or "|" in value or name in out:
            raise ValueError(f"{path.name}:{n}: not a NAME|DEFAULT row")
        out[name] = value
    return out


# The code defaults of the CDK app (infra/lib/config.ts; scripts/tests/test_setup_deploy_settings.py pins them to it), from scripts/lib/stage-defaults.tsv. "" is
# no value. The utility model and its purposes are left out: their default comes from the catalog and the stage Region (`utility_default`); so are the keep tag
# and the stage kind (ROLE_DEFAULTS).
SETTING_DEFAULTS = load_defaults()
# What taking a new default of a consent class does, in the sentence of a value the deploy keeps instead (`held_sentence`; setup's plan prints the same
# words, scripts/setup/full.sh full_held_cost). Every setting of the class replace is an Instances machine setting (a test holds that).
HELD_COST = {"replace": "replaces the machines of the Instances part", "decrease": "deletes what is older than the new value",
             "remove": "removes what the setting holds now"}
INSTANCES_SETTINGS = ("HAMH_INSTANCES_TYPES", "HAMH_INSTANCES_ROOT_FREE_GIB", "HAMH_INSTANCES_WORKSPACE_GIB", "HAMH_INSTANCES_LIFETIME_S", "HAMH_INSTANCES_IDLE_S")
NUMBER_SETTINGS = (*INSTANCES_SETTINGS[1:], "HAMH_TAVILY_KEY_MAX_AGE_DAYS", "HAMH_LOG_RETENTION_DAYS", "HAMH_PR_CHECK_MINUTES", "HAMH_PROVIDER_SILENCE_S",
                   "HAMH_SLICE_DEADLINE_S", "HAMH_RELEASE_LABEL_READ_MS", "HAMH_DELIVERY_THROTTLE_WAIT_S", "HAMH_PR_CHECK_THROTTLE_WAIT_S")
LOWER_SETTINGS = ("HAMH_COMPUTE_INSTANCES", "HAMH_TOOLS_MODE", "HAMH_TAVILY_ALARMS", "HAMH_PR_CHECK_COMPUTE", "HAMH_UTILITY_MODEL", "HAMH_UTILITY_PURPOSES",
                  "HAMH_KEEP_TAG", "HAMH_STAGE_KIND", "HAMH_TEST_STORAGE_REFUSAL", "HAMH_DELIVERY_WORKFLOW_FILES", "HAMH_SECRET_REPAIR_HISTORY",
                  "HAMH_WORK_TREE_EFS")
# Issue 1317: the platform version of the stage's microVM worker runtime (V1 or V2, the words of AgentCore and of infra/lib/config.ts RUNTIME_PLATFORMS), written in upper case.
PLATFORM_SETTING = "HAMH_RUNTIME_PLATFORM"
UPPER_SETTINGS = (PLATFORM_SETTING,)
# Issue 1418: the V2 resource configuration of the stage's microVM worker runtime: minimumMemoryInMiB 1024, 2048, 4096 or 8192, or none (infra/lib/config.ts
# RUNTIME_SIZE_PEAK_VCPUS and resolveRuntimeSize). A size is sent only when the setting names one; unset, `default` and none send no resource configuration.
SIZE_SETTING = "HAMH_RUNTIME_SIZE"
# Addendum 3 (A3.1): the keep tag and the stage kind default to what the role of the selected account entry gives (infra/lib/config.ts KEEP_TAG_OF_ROLE and
# STAGE_KIND_OF_ROLE; scripts/tests/test_setup_deploy_settings.py pins both tables to it), so a stage keeps the words it was deployed with when the account file of
# an update gives its entry another role. The keep tag is infra/lib/keep-tag.ts KEEP_TAG; the network stack never carries it (config.ts KEEP_TAG_EXCEPTIONS).
ROLE_DEFAULTS = {
    "HAMH_KEEP_TAG": {"active": "off", "history": "off", "test": "on"},
    "HAMH_STAGE_KIND": {"active": "official", "history": "test", "test": "test"},
}
KEEP_TAG_KEY, KEEP_TAG_VALUE = "auto-delete", "no"
KEEP_TAG_EXCEPTION_STACKS = ("network",)
KEEP_SETTING = "HAMH_KEEP_TAG"
RESEARCH_FUNCTIONS = ("research-api", "research-job")
LIST_SETTINGS = ("HAMH_INSTANCES_TYPES", "HAMH_UTILITY_PURPOSES", "HAMH_AGENTCORE_STORAGE_ACCOUNTS")
# The settings the deploy hands to the CDK app as a concrete word, never left out (the tool layer and the Instances part).
CONCRETE_SETTINGS = ("HAMH_TOOLS_MODE", "HAMH_COMPUTE_INSTANCES")
UTILITY_CATALOG = Path("crates") / "ham-core" / "assets" / "utility-models.json"
# The purposes in catalog order, then the switch of risk scoring, as infra/lib/config.ts resolves them.
UTILITY_PURPOSE_WORDS = ("run-name", "run-tags", "prompt-help", "tag-synonyms", "risk-score")
TAVILY_PROVIDERS = ("tavily", "auto")
# The steps whose failure before the first stack change is a refusal (DEPLOY-REFUSED, exit 3), with whether waiting cures it.
# Waiting cures the first two (wait=yes); the others need an action (wait=no).
REFUSAL_STEPS = ("guard", "lock", "instances-off", "owner", "caller", "account", "azs", "vpc-cidr", "bootstrap", "fork-pointer", "settings-read",
                 "record-downgrade", "consent", "not-deployed", "new-runs", "test-switch", "pin-unknown",
                 "runtime-size", "work-tree-efs")
WAIT_CURES = ("guard", "lock")
REFUSALS = {step: "yes" if step in WAIT_CURES else "no" for step in REFUSAL_STEPS}


@dataclass(frozen=True)
class Setting:
    """One row of scripts/lib/stage-settings.tsv."""

    name: str
    kept: bool
    change: str
    pattern: str
    note: str


def load_settings(path: Path = SETTINGS_FILE) -> tuple[Setting, ...]:
    """The rows of the registry: NAME, KEPT and CHANGE are the first three fields, NOTE the last, PATTERN everything between (it may hold `|`)."""
    rows = []
    for n, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        parts = line.split("|")
        if len(parts) < 5 or not re.fullmatch(r"HAMH_[A-Z0-9_]+", parts[0]) or parts[1] not in ("yes", "no") or parts[2] not in CHANGE_CLASSES:
            raise ValueError(f"{path.name}:{n}: not a NAME|KEPT|CHANGE|PATTERN|NOTE row")
        pattern = "|".join(parts[3:-1])
        re.compile(pattern)
        rows.append(Setting(parts[0], parts[1] == "yes", parts[2], pattern, parts[-1]))
    return tuple(rows)


def canonical(name: str, value: str) -> str:
    """The one spelling of a value the setting's pattern took: whole numbers without leading zeros, case-free words in lower case (the platform words in upper
    case), lists without the spaces around their commas (and without the empty items the storage accounts reader drops). The CDK app reads every one the same way."""
    if name in NUMBER_SETTINGS:
        return str(int(value))
    if name in LOWER_SETTINGS:
        value = value.lower()
    if name in UPPER_SETTINGS:
        value = value.upper()
    if name in LIST_SETTINGS:
        value = ",".join(p for p in (part.strip(TOOLS_SPACE) for part in value.split(",")) if p)
    return value


def runtime_size_of(runtime: dict) -> str:
    """Issue 1418: the size a GetAgentRuntime answer runs: the minimumMemoryInMiB of its one resource configuration, `none` without one (V1, or V2 without a
    size), and the values joined by commas when the answer holds more than one (AgentCore takes at most one, so that never equals a stage's size)."""
    configs = runtime.get("resourceConfigurations") or []
    return ",".join(str(c.get("minimumMemoryInMiB")) for c in configs if isinstance(c, dict)) or "none"


def shown(value: str) -> str:
    return value if value else "none"


def live_secret_repair_history(env: dict | None) -> str | None:
    """Issue 1340: the live value of HAMH_SECRET_REPAIR_HISTORY from the environment of the bundle-validator function: keep when the variable is
    absent or empty (the CDK app gives it only for flatten), the word it holds otherwise, None when the stage has no such function."""
    if env is None:
        return None
    value = env.get("HAMH_SECRET_REPAIR_HISTORY")
    return "keep" if value in (None, "") else value


def held_sentence(name: str, kept: str, default: str, change: str) -> str:
    """The sentence of a setting whose new default this deploy does not take because taking it needs consent (the end of its DEPLOY-SETTING line, and
    of the line of setup's plan): the value kept, the default and the export that takes it."""
    return f"the stage keeps {kept}; this release's default is {shown(default)}, and taking it {HELD_COST[change]}: export {name}=default to take it"


class SettingError(ValueError):
    """A stage setting's value that its pattern does not take: a usage error, raised before any AWS call."""


class LiveUnknown(Exception):
    """A live value the stage does not answer with one value (two log retentions, two alarm topics): the deploy cannot keep it by itself."""


class Fail(Exception):
    """A step that failed: `DEPLOY-FAIL <step> <detail>`. A refusal (REFUSALS) adds what to do (`action`); `refusal` replaces the detail on the
    DEPLOY-REFUSED line when the detail alone is no sentence (the caller's account)."""

    def __init__(self, step: str, detail: str = "", action: str = "", refusal: str = "") -> None:
        super().__init__(f"{step} {detail}".strip())
        self.step, self.detail, self.action, self.refusal = step, detail, action, refusal


def refusal_line(e: Fail) -> str:
    """The one line of a refusal before the first stack change: what was found, a full stop, what to do."""
    text = " ".join((e.refusal or e.detail).split())
    action = " ".join(e.action.split())
    if action:
        if text and not text.endswith((".", "!", "?")):
            text += "."
        text = f"{text} {action}".strip()
    return f"DEPLOY-REFUSED reason={e.step} wait={REFUSALS[e.step]} stage=unchanged :: {text}"


def unreadable(step: str, operation: str) -> Fail:
    """The refusal of the AZ or the VPC check when its EC2 answer has a shape the check cannot read (deploy_preflight's MALFORMED_RESPONSE):
    the detail is `unavailable`, and the refusal line says what was read and what to do."""
    return Fail(step, "unavailable", refusal=f"the answer of `aws ec2 {operation}` has a shape this deploy cannot check",
                action=f"Check that the AWS CLI of this machine answers `aws ec2 {operation}` as the EC2 API documents it, then deploy again.")


class ToolsModeError(ValueError):
    """HAMH_TOOLS_MODE is neither off nor on: a usage error, raised before any AWS call."""


def resolve_tools_mode(setting: str | None) -> str:
    """The concrete mode HAMH_TOOLS_MODE names: unset, empty or blank is the default; `off` or `on` in any letter case, surrounding ASCII whitespace ignored.
    Any other word raises ToolsModeError. infra/lib/config.ts `resolveToolsMode` resolves the same words (one table: infra/test/fixtures/tools-mode.json)."""
    word = (setting or "").strip(TOOLS_SPACE).lower()
    if word == "":
        return DEFAULT_TOOLS_MODE
    if word in TOOLS_MODES:
        return word
    raise ToolsModeError(f'HAMH_TOOLS_MODE="{setting}" is not one of {", ".join(TOOLS_MODES)} (unset or empty means {DEFAULT_TOOLS_MODE})')


class ComputeInstancesError(ValueError):
    """HAMH_COMPUTE_INSTANCES is neither off nor on: a usage error, raised before any AWS call."""


def resolve_compute_instances(setting: str | None) -> str:
    """The concrete word HAMH_COMPUTE_INSTANCES names: unset, empty or blank is the default; `off` or `on` in any letter case, surrounding ASCII whitespace ignored.
    Any other word raises ComputeInstancesError. infra/lib/config.ts `resolveComputeInstances` resolves the same words (one table: infra/test/fixtures/compute-instances.json)."""
    word = (setting or "").strip(TOOLS_SPACE).lower()
    if word == "":
        return DEFAULT_COMPUTE_INSTANCES
    if word in COMPUTE_INSTANCES_MODES:
        return word
    raise ComputeInstancesError(
        f'HAMH_COMPUTE_INSTANCES="{setting}" is not one of {", ".join(COMPUTE_INSTANCES_MODES)} (unset or empty means {DEFAULT_COMPUTE_INSTANCES})')


def older_protocol(a: str, b: str) -> bool:
    """Issue 1247: whether protocol version `a` is older than `b` (N.N.N each); a word of another form is no version and compares as neither."""
    ma, mb = PROTOCOL_WORD.fullmatch(a or ""), PROTOCOL_WORD.fullmatch(b or "")
    return bool(ma and mb) and tuple(map(int, ma.groups())) < tuple(map(int, mb.groups()))


def summary_protocol(body: bytes, run: str) -> str | None:
    """Issue 1383: `versions.protocol` of a `summary.json` that the worker of `run` wrote, when it is a version N.N.N; None for any other object."""
    try:
        doc = json.loads(body.decode("utf-8"))
    except (UnicodeDecodeError, ValueError):
        return None
    if not isinstance(doc, dict) or doc.get("runId", run) != run or not isinstance(doc.get("versions"), dict):
        return None
    word = doc["versions"].get("protocol")
    return word if isinstance(word, str) and PROTOCOL_WORD.fullmatch(word) else None


def chunk_protocol(body: bytes) -> str | None:
    """Issue 1383: `protocol` of the header of a transcript chunk (a gzip stream whose first line is the header, format version 1), when it is a version
    N.N.N; None for any other object. At most CHUNK_HEADER_BYTES are inflated."""
    try:
        with gzip.GzipFile(fileobj=io.BytesIO(body)) as f:
            head = f.read(CHUNK_HEADER_BYTES)
        doc = json.loads(head.split(b"\n", 1)[0].decode("utf-8"))
    except (OSError, EOFError, UnicodeDecodeError, ValueError):
        return None
    word = doc.get("protocol") if isinstance(doc, dict) and doc.get("v") == 1 else None
    return word if isinstance(word, str) and PROTOCOL_WORD.fullmatch(word) else None


def protocol_order(word: str) -> tuple[int, ...]:
    m = PROTOCOL_WORD.fullmatch(word)
    return tuple(map(int, m.groups())) if m else ()


def say(msg: str) -> None:
    print(f"deploy: {msg}", flush=True)


# Issue 734: where the Lambda build maps the checkout. CARGO_HOME goes to agentd_build.CARGO_HOME_REMAP, as in the agentd recipe.
CHECKOUT_REMAP = "/src"


def lambda_build_env(env: dict[str, str], root: Path) -> tuple[dict[str, str], list[str]]:
    """The environment of `cargo lambda build`: `env` without the variables that change what the compiler emits
    (agentd_build.STRIPPED and every CARGO_TARGET_<triple>_RUSTFLAGS), with CARGO_INCREMENTAL=0 and CARGO_BUILD_RUSTFLAGS holding
    `--remap-path-prefix=<checkout>=/src` and `--remap-path-prefix=<CARGO_HOME>=/cargo-home`. rustc embeds the paths of the
    registry sources and of the build scripts' output (under the target directory, inside the checkout) in panic locations, so
    without the remaps one tree gives other bootstraps in another root, and CDK sees new assets. Not RUSTFLAGS: cargo lambda
    hands its `target-cpu` to cargo as the config value `build.rustflags`, which RUSTFLAGS replaces and CARGO_BUILD_RUSTFLAGS
    joins. CARGO_BUILD_RUSTFLAGS is split on whitespace, so a path that holds any is left out; the second value names those."""
    out = {k: v for k, v in env.items()
           if k not in agentd_build.STRIPPED and not (k.startswith("CARGO_TARGET_") and k.endswith("_RUSTFLAGS"))}
    # The checkout under the deploy's spelling (CARGO_TARGET_DIR and every OUT_DIR under it) and its physical path (cargo reads the sources there).
    spellings = dict.fromkeys((str(Path(root).absolute()), str(Path(root).resolve())))
    pairs = [*(("the checkout", path, CHECKOUT_REMAP) for path in spellings),
             ("CARGO_HOME", agentd_build.cargo_home(env), agentd_build.CARGO_HOME_REMAP)]
    left_out = list(dict.fromkeys(name for name, path, _ in pairs if not path or any(c.isspace() for c in path)))
    # rustc applies the last remap that matches: the longer prefix goes last, so a CARGO_HOME inside the checkout keeps its own.
    kept = sorted((p for p in pairs if p[0] not in left_out), key=lambda p: len(p[1]))
    out["CARGO_BUILD_RUSTFLAGS"] = " ".join(f"--remap-path-prefix={path}={to}" for _, path, to in kept)
    out["CARGO_INCREMENTAL"] = "0"
    return out, left_out


def utc_now() -> dt.datetime:
    """The time of the deploy's clock (`Deployer.clock`), for the times it writes into its lock."""
    return dt.datetime.now(dt.timezone.utc)


class Deployer:
    def __init__(self, stage: str, bump: bool = False, fork_source: str = "auto", allow_active: bool = False) -> None:
        self.stack_deps: dict[str, set[str]] = {}
        # Issue 1247 part B: the guard takes the new rule (`--allow-active-runs` of a manual deploy, or the line active=yes of the caller's lock).
        self.allow_active = allow_active
        # Issue 1247 part B: the version of `live` the runtimes stack holds while it makes a new version (the CDK context liveVersions), by runtime output name.
        self.hold_live: dict[str, str] = {}
        here = Path(__file__).resolve().parent
        self.root = Path(os.environ.get("DEPLOY_ROOT") or here.parents[1])
        # The accounts.json entry of the tree being deployed that HAMH_AWS_PROFILE selects
        # (else the active one); aws_target.TargetError is a usage error.
        # COMPAT-CAH: the previous spellings of the selectors are folded into the new ones, so the children (cargo, the CDK container) get one spelling of each.
        environ = aws_target.fold_previous(os.environ)
        env = dict(environ)
        env.setdefault(aws_target.FILE_HOOK, str(self.root / "accounts.json"))
        self.target = aws_target.select(env)
        self.account, self.region, self.profile = self.target.account, self.target.region, self.target.profile
        # Issue 1168: the stage name, checked here before any AWS call (a bad one is a usage error from `main`); every name below is derived from it.
        stage = aws_target.stage_name(stage, environ)
        self.azs, self.az_ids = aws_target.stage_azs(self.target, stage)
        # The value of the `owner` tag of every resource this deploy creates by hand: the entry's, as the CDK app tags the stacks with it (infra/lib/owner.ts).
        self.owner = aws_target.owner_of(self.target)
        # Issue 774: the platform version of the stage's microVM worker runtime. Issue 1317: until `settle_settings` resolves HAMH_RUNTIME_PLATFORM it is the
        # entry's `runtimePlatform`, else V1; then it is the resolved setting (infra/lib/config.ts RUNTIME_PLATFORM gives the CDK app the same answer).
        self.platform = aws_target.runtime_platform_of(self.target)
        # Issue 1418: none until `settle_settings` resolves HAMH_RUNTIME_SIZE.
        self.size = "none"
        self.entries = aws_target.accounts(env)
        # `committed`, or the SHA-256 of the account file HAMH_ACCOUNTS_FILE names. Read from the caller's environment, not from `env`
        # above, which holds the tree's own accounts.json by default.
        self.config_digest = aws_target.config_digest(environ)
        self.accounts_file = environ.get(aws_target.FILE_HOOK, "")
        # The stage settings of the registry. An explicit value is checked here, before any AWS call (a bad one is a usage error from `main`); the
        # record and the live stage are read in `settle_settings`, which resolves every setting and hands the result to the cdk calls.
        self.settings = load_settings()
        self.explicit: dict[str, str] = {}
        for st in self.settings:
            raw = aws_target.env_get(st.name)
            word = (raw or "").strip(TOOLS_SPACE)
            if not word:
                continue
            if word != "default":
                # The two words the deploy compares with the live stage keep their own messages (tools-mode.json, compute-instances.json).
                if st.name == "HAMH_TOOLS_MODE":
                    resolve_tools_mode(word)
                if st.name == "HAMH_COMPUTE_INSTANCES":
                    resolve_compute_instances(word)
                if not re.fullmatch(st.pattern, word):
                    raise SettingError(f'{st.name}="{raw}" is not a value of this setting. {st.note} Unset keeps the stage\'s value, and {st.name}=default '
                                       "returns to the default.")
                word = canonical(st.name, word)
            self.explicit[st.name] = word
        self.setting_by_name = {st.name: st for st in self.settings}
        self.settings_state: dict[str, dict] = {}
        self.record: dict | None = None
        self.changed = False
        self.lock_owned = False
        # The token of the caller's lock (HAMH_DEPLOY_LOCK_TOKEN) while this deploy runs under it; empty for a lock the deploy took itself.
        self.lock_caller = ""
        # With: True while the lock this process took itself is a hold that changes nothing the stage runs (the release label alone); it then carries `deploys=no`.
        self.lock_idle = False
        # True while this deploy runs under a caller's lock that lets the stage start runs (the line `starts=yes` of `./setup.sh --update --allow-new-runs`).
        self.lock_starts = False
        self.lock_fields: dict[str, str] = {}
        self.lock_stop = threading.Event()
        self.lock_thread: threading.Thread | None = None
        # The environment of the keeper's aws calls: a copy made when the thread starts, so the thread never reads `self.env` while the deploy changes it.
        self.lock_env: dict | None = None
        self.lock_renew_s = self.renew_interval()
        # A renewal and the open of the caller's lock take turns, so a renewal that is under way never writes over the line that opens the stage.
        self.lock_cycle = threading.Lock()
        self.lock_settle_s = self.settle_interval()
        # The deploy's clock, for the times of the lock; a test moves it by hand.
        self.clock = utc_now
        self.caller_arn = ""
        self.sha = self.tree = self.commit = ""
        # The tool layer's stage setting; a bad word is a usage error before any AWS call. The resolved word, not the caller's spelling, reaches every
        # cdk call, so the word compared with the live runtime is the word the CDK app writes into it. `settle_settings` replaces the explicit-or-default
        # word below with the resolved one (explicit, kept, live or default).
        raw = aws_target.env_get("HAMH_TOOLS_MODE") or None
        self.tools_setting = (raw or "").strip(TOOLS_SPACE) or None
        self.tools_mode = resolve_tools_mode(None if self.tools_setting in (None, "default") else self.tools_setting)
        self.tools_state: dict = {}
        # The Instances compute type's stage setting, resolved in the same way; the resolved word reaches every cdk call.
        raw_instances = aws_target.env_get("HAMH_COMPUTE_INSTANCES") or None
        self.instances_setting = (raw_instances or "").strip(TOOLS_SPACE) or None
        self.compute_instances = resolve_compute_instances(None if self.instances_setting in (None, "default") else self.instances_setting) == "on"
        self.instances_state: dict = {}
        self.isolation: dict = {}
        self.stage = stage
        self.prefix = f"hamh-{stage}"
        self.bucket = f"{self.prefix}-harness-{self.account}"
        self.repo_name = f"{self.prefix}-{WORKER_IMAGE.repo}"
        self.delivery_repo = f"{self.prefix}-delivery"
        self.delivery_uri = f"{self.account}.dkr.ecr.{self.region}.amazonaws.com/{self.delivery_repo}"
        self.delivery_image: str | None = None
        self.aws_bin = os.environ.get("DEPLOY_AWS_BIN", "aws")
        self.cargo = shlex.split(os.environ.get("DEPLOY_CARGO_BIN", "cargo"))
        slot = os.environ.get("DEPLOY_CARGO_SLOT", str(self.root / "scripts" / "cargo-slot.sh"))
        self.slot = [slot] if slot else []
        self.node = os.environ.get("DEPLOY_NODE_BIN", str(self.root / "scripts" / "node.sh"))
        self.codebuild = os.environ.get("DEPLOY_CODEBUILD_BIN", str(self.root / "scripts" / "codebuild-run.sh"))
        # Issue 494: the tool of the keep step (step 6c), started with this interpreter.
        self.keep_tool = os.environ.get("DEPLOY_KEEP_TAG_BIN", str(self.root / "scripts" / "keep_tag.py"))
        # The account file the entry was selected from, as the keep tool must read it to select the same entry.
        self.accounts_path = str(aws_target.accounts_path(env))
        # Builds go to this selection's own directories: the cargo
        # target directory keyed by account and Region, the Lambda bootstraps CDK zips keyed by stage as well.
        self.target_dir = build_selection.target_dir(self.root, self.target)
        self.lambda_dir = build_selection.lambda_dir(self.root, self.target, stage)
        # The variables this deploy sets itself for the CDK app (the image references, the Lambda folder, the worker revision, the stage name, the owner, the settings) are given
        # under their current names only; a previous spelling in the caller's environment is not handed on next to them.
        own = (*IMAGE_ENV, "HAMH_LAMBDA_DIR", "HAMH_WORKER_REVISION", aws_target.STAGE_NAME_ENV, *(st.name for st in self.settings))
        self.env = {k: v for k, v in environ.items() if k not in (*IMAGE_ENV, "HAMH_LAMBDA_DIR") and k not in map(aws_target.previous_name, own)}
        # The deploy's cargo builds go ahead of helper builds waiting for a slot (cargo-slot.sh).
        self.env["CARGO_SLOT_PRIORITY"] = "high"
        self.env["HAMH_TOOLS_MODE"] = self.tools_mode
        self.env["HAMH_COMPUTE_INSTANCES"] = "on" if self.compute_instances else "off"
        # Issue 1168: the CDK app builds the stage of this name (it also gets the name as the context `stage` of every cdk call).
        self.env[aws_target.STAGE_NAME_ENV] = self.stage
        # The selected entry's profile always: an inherited AWS_PROFILE never picks the account.
        self.env["AWS_PROFILE"] = self.profile
        # A cargo build compiles the selection in (harness-protocol's build script reads HAMH_AWS_PROFILE): the
        # selected profile and the selection's target directory, whatever the caller exported.
        self.build_env = dict(self.env, CARGO_TARGET_DIR=str(self.target_dir), HAMH_AWS_PROFILE=self.profile)
        # The fork binary's outcome, once per deploy, before the first image that COPYs it.
        self.fork: dict | None = None
        self.fork_source = fork_source
        self.assets: dict[str, set] = {"files": set(), "images": set()}
        self.bump = bump
        self.revision = 0
        # Binaries this deploy cross-built and uploaded: the package sets built, and each binary's
        # SHA-256 as last uploaded to builds/out/<binary>/<sha>/.
        self.built_sets: set[tuple[str, ...]] = set()
        self.uploaded: dict[str, str] = {}

    # ---- process helpers --------------------------------------------------------------------

    def run(self, cmd: list[str], cwd: Path | None = None, env: dict | None = None, stream: bool = False,
            timeout: float | None = None):
        log = os.environ.get("DEPLOY_AWS_CALL_LOG")
        if log and cmd and cmd[0] == self.aws_bin:
            with open(log, "a", encoding="utf-8") as f:
                f.write(json.dumps({"argv": cmd[1:], "profile": (env or self.env).get("AWS_PROFILE")}) + "\n")
        if stream:
            return subprocess.run(cmd, cwd=cwd or self.root, env=env or self.env, text=True, encoding="utf-8", errors="strict", timeout=timeout)  # nosec B603: argument list built here, no shell, program is git, the interpreter or a configured binary  # nosemgrep: dangerous-subprocess-use-audit -- argument list built here from its own options and paths, no shell
        return subprocess.run(cmd, cwd=cwd or self.root, env=env or self.env, capture_output=True, text=True, encoding="utf-8", errors="strict", timeout=timeout)  # nosec B603: argument list built here, no shell, program is git, the interpreter or a configured binary  # nosemgrep: dangerous-subprocess-use-audit -- argument list built here from its own options and paths, no shell

    def run_codebuild(self, cmd: list[str]) -> tuple[int, str | None]:
        """Runs scripts/codebuild-run.sh with its output on this console. Returns its exit code and the id of the CodeBuild build its
        success line names (`CODEBUILD PASS id=<project>:<uuid> ...`; the last such line), None when it printed none. The build id goes
        into the image-build record (R21 reads the build back). A byte of the build log that is no UTF-8 is replaced, not an error."""
        build_id = None
        with subprocess.Popen(cmd, cwd=self.root, env=self.env, text=True, encoding="utf-8", errors="replace",  # nosec B603: argument list built here, no shell, program is git, the interpreter or a configured binary  # nosemgrep: dangerous-subprocess-use-audit, python36-compatibility-Popen1, python36-compatibility-Popen2 -- argument list built here from its own options and paths, no shell; scripts run on Python 3.8 or newer as scripts/lib/python.sh picks it, so the errors and encoding arguments of Popen exist
                              stdout=subprocess.PIPE) as proc:
            for line in proc.stdout:  # type: ignore[union-attr]
                sys.stdout.write(line)
                sys.stdout.flush()
                m = CODEBUILD_RESULT.match(line)
                if m:
                    build_id = m.group(1)
        return proc.returncode, build_id

    def aws(self, *args: str, ok_missing: tuple[str, ...] = (), env: dict | None = None,
            timeout: float | None = None) -> dict | None:
        def once() -> tuple[int, str, str]:
            proc = self.run([self.aws_bin, *args, "--region", self.region, "--output", "json"], env=env, timeout=timeout)
            return proc.returncode, proc.stdout, proc.stderr

        # A read is asked again (issue 1525), but for a caller that sets a time limit and has tries of its own; a write may not be safe twice.
        again = timeout is None and args[1].startswith(("get-", "list-", "describe-", "head-"))
        try:
            rc, out, err = aws_target.tried(once, args[0], time.sleep, 5 if again else 1)
        except subprocess.TimeoutExpired:
            raise Fail("aws", "timeout") from None
        if rc != 0:
            if any(m in err for m in ok_missing):
                return None
            raise Fail("aws", f"{' '.join(args[:2])}: {err.strip().splitlines()[-1] if err.strip() else rc}")
        return json.loads(
            out,
            parse_constant=deploy_preflight._reject_json_constant,
            parse_float=deploy_preflight._finite_json_float,
        ) if out.strip() else {}

    def git(self, *args: str) -> str:
        return subprocess.run(["git", "-C", str(self.root), *args], capture_output=True, text=True).stdout.strip()  # nosec B603: argument list built here, no shell, program is git, the interpreter or a configured binary; B607: bare name of a standard tool such as git, bash, tar or aws looked up on the PATH of the host running this tool

    def cdk(self, *args: str, image: str | None) -> int:
        env = dict(self.env, HAMH_LAMBDA_DIR=str(self.lambda_dir), HAMH_WORKER_REVISION=str(self.revision))
        if image:
            env["HAMH_WORKER_IMAGE"] = image
        if self.delivery_image:
            env["HAMH_DELIVERY_IMAGE"] = self.delivery_image
        # Issue 1247 part B: the version each runtime's `live` stays on while the runtimes stack makes a new version (infra/lib/stacks/runtimes.ts liveVersions).
        held = ["-c", "liveVersions=" + json.dumps(self.hold_live, sort_keys=True, separators=(",", ":"))] if self.hold_live else []
        rc = self.run([self.node, "cdk", *args, "-c", f"stage={self.stage}", *held], cwd=self.root / "infra", env=env, stream=True).returncode
        self.collect_assets()
        return rc

    # ---- steps ------------------------------------------------------------------------------

    def check_account(self, operator: bool = True) -> None:
        """The caller must be the target account and, for a deploy (`operator`), the entry's operator or the setup runner role."""
        doc = self.aws("sts", "get-caller-identity") or {}
        result = deploy_preflight.evaluate_account(doc, self.account)
        got = doc.get("Account", "") if isinstance(doc, dict) else ""
        self.caller_arn = doc.get("Arn", "") if isinstance(doc, dict) else ""
        if result.state != "PASS":
            raise Fail("account", got or "none", action="Sign in to that account, then deploy again.",
                       refusal=f"the caller is in account {got or 'none'}, not in account {self.account} of the selected entry ({self.profile})")
        op = self.target.operator
        if operator and op is not None:
            # The entry names the identity that operates its stage; the stage trusts that identity, so a deploy made as another one would leave a stage that
            # refuses its operator. The setup runner of the account deploys with its own role and passes (aws_target.operator_may_deploy).
            arn = doc.get("Arn", "")
            if not aws_target.operator_may_deploy(self.account, op, arn):
                where = "the committed accounts.json" if self.config_digest == "committed" else f"HAMH_ACCOUNTS_FILE={self.accounts_file}"
                raise Fail("caller", f"{arn or 'no identity'} is not {op.label}, the operator that {where} names for account {self.account}. "
                                     f"Sign in as {op.label} (the account's setup runner role {aws_target.SETUP_RUNNER_ROLE} may deploy as well), or correct \"operator\" in that file")

    def stage_owner(self) -> str | None:
        """The value of the `owner` tag of the stage that exists in the account: the tag of the network stack, else of the control stack. None when the stage has no
        such stack (a stage that is new, or whose first create rolled back) or its stacks carry no `owner` tag."""
        for short in OWNER_STACKS:
            doc = self.aws("cloudformation", "describe-stacks", "--stack-name", f"{self.prefix}-{short}", ok_missing=("does not exist",))
            stack = ((doc or {}).get("Stacks") or [{}])[0]
            if not stack or stack.get("StackStatus") in EMPTY_STACK_STATUSES:
                continue
            for tag in stack.get("Tags", []):
                if tag.get("Key") == "owner":
                    return tag.get("Value", "")
        return None

    def settle_owner(self) -> None:
        """The owner of this deploy, before anything is built or changed. A change of the `owner` tag is a change of the tag of every resource of the stage, and
        CloudFormation replaces the network stack's DNS query logging configuration when its tags change (AWS::Route53Resolver::ResolverQueryLoggingConfig, Tags:
        "Update requires: Replacement"); the replacement fails and the stack rolls back. So a stage that exists keeps its owner: without a named owner (HAMH_OWNER or
        the entry's `owner`) the owner is the stage's own, and a named owner that differs is refused (`DEPLOY-REFUSED reason=owner`). A stage that does not exist gets the
        derived or named owner. The value reaches the CDK app and the resources this deploy tags by hand as HAMH_OWNER, so the two cannot disagree."""
        have = self.stage_owner()
        if have is not None:
            try:
                aws_target.parse_owner(have, "owner tag")
            except aws_target.TargetError:
                raise Fail("owner", OWNER_TAG_REFUSED.format(stage=self.prefix, have=have)) from None
            if aws_target.owner_is_named(self.target):
                if self.owner != have:
                    named = "HAMH_OWNER" if aws_target.env_get(aws_target.OWNER_ENV) else "the owner of the account file"
                    raise Fail("owner", OWNER_CHANGE_REFUSED.format(stage=self.prefix, have=have, want=self.owner, named=named))
            else:
                self.owner = have
                say(f"owner {have} kept from the stage")
        self.env[aws_target.OWNER_ENV] = self.owner
        self.build_env[aws_target.OWNER_ENV] = self.owner

    def check_azs(self) -> dict[str, str]:
        """Each configured AZ name must map to the configured ID in this account."""
        expected = tuple(zip(self.azs, self.az_ids))
        document = self.aws("ec2", "describe-availability-zones", "--zone-names", *(name for name, _ in expected)) or {}
        result = deploy_preflight.evaluate_az_mapping(document, expected)
        if result.state != "PASS":
            rows = document.get("AvailabilityZones", []) if isinstance(document, dict) else []
            found = {
                row.get("ZoneName"): row.get("ZoneId")
                for row in rows
                if isinstance(row, dict) and isinstance(row.get("ZoneName"), str)
            } if isinstance(rows, list) else {}
            bad = [(name, zone_id) for name, zone_id in expected if found.get(name) != zone_id]
            if not bad:
                # Every zone has its ID and the answer is still not one row per zone: nothing to name, so no guess either.
                raise unreadable("azs", "describe-availability-zones")
            raise Fail(
                "azs",
                " ".join(f"{name}={found.get(name) or 'missing'}" for name, _ in bad)
                + f" (accounts.json: {' '.join(zone_id for _, zone_id in bad)})",
                action="Correct the zones of the stage (azs and azIds) in the account entry so the name maps to its zone ID in this account, then deploy again.",
            )
        mapping = dict(result.facts["mapping"])
        say("azs " + " ".join(f"{name}={zone_id}" for name, zone_id in expected))
        return mapping

    def check_vpc_cidr(self) -> dict:
        """Validate every VPC row, then refuse overlaps except the current stage's owned VPC. The range is HAMH_VPC_CIDR, else the range of the stage's own
        VPC, else the default (deploy_preflight.wanted_vpc_cidr); a stage whose VPC exists keeps its range, and another one is refused (class fixed)."""
        document = self.aws("ec2", "describe-vpcs") or {}
        owned = {"project": PROJECT, "stage": self.stage}
        own = deploy_preflight.owned_vpc_ranges(document, owned)
        if own is None:
            raise unreadable("vpc-cidr", "describe-vpcs")
        setting = self.explicit.get(VPC_SETTING, "")
        cidr = deploy_preflight.wanted_vpc_cidr(setting, own)
        if own and cidr not in [c for _v, c in own]:
            vpc_id, have = own[0]
            raise Fail(
                "vpc-cidr",
                f"the VPC {vpc_id} of stage {self.stage} has the range {have} and {VPC_SETTING}={setting} names another",
                action=f"A deployed stage keeps its range: export {VPC_SETTING}={have}, or leave it unset. To move the stage to another range, tear it down "
                       f"(scripts/teardown.sh --stage {self.stage}) and deploy it again with {VPC_SETTING}=<range>.",
            )
        # The range of the stage's own VPC: `settle_settings` keeps it as the stage's value (class fixed) and hands it to the CDK app.
        self.own_vpc_cidr = cidr if own else None
        result = deploy_preflight.evaluate_vpc_overlap(document, cidr, owned)
        if result.state == "UNKNOWN":
            raise unreadable("vpc-cidr", "describe-vpcs")
        if result.state == "FAIL":
            details = deploy_preflight.vpc_overlap_details(document, cidr)
            if details is None:
                raise unreadable("vpc-cidr", "describe-vpcs")
            wanted, overlaps = details
            # The stage's own VPC is never a clash (the exemption evaluate_vpc_overlap applies), so the refusal names the other VPCs only.
            clashes = [(vpc_id, cidr, tags) for vpc_id, cidr, tags in overlaps
                       if not all(dict(tags).get(key) == value for key, value in owned.items())]
            previous = [
                vpc_id
                for vpc_id, _cidr, tags in clashes
                if dict(tags).get("project") == LEGACY_PROJECT and dict(tags).get("stage") == self.stage
            ]
            overlap = " ".join(f"{vpc_id}={cidr}" for vpc_id, cidr, _tags in clashes)
            if previous:
                raise Fail(
                    "vpc-cidr",
                    f"{wanted} overlaps {overlap}: this account still has the stage under the previous names "
                    f"({' '.join(dict.fromkeys(previous))} carries the tag of the previous project). "
                    "This version does not deploy over it. `./setup.sh --teardown` removes it before you deploy again.",
                )
            raise Fail(
                "vpc-cidr",
                f"{wanted} overlaps {overlap}",
                action=f"The stage needs {wanted} for its own VPC ({VPC_SETTING}, default {VPC_CIDRS[aws_target.DEFAULT_STAGE]}). Choose a private range "
                       f"of /16 to /24 that no VPC of this account uses and export {VPC_SETTING}=<range> (for example {VPC_SETTING}=10.51.0.0/16), or "
                       "free that range in this account, then deploy again.",
            )
        say(f"vpc cidr {result.facts['cidr']} overlaps no other VPC of the account")
        return {"cidr": result.facts["cidr"], "overlaps": []}

    def required_bootstrap(self) -> int:
        manifest = json.loads((self.root / "infra" / "cdk.out" / "manifest.json").read_text())
        found = [(a.get("properties") or {}).get("requiresBootstrapStackVersion") for a in manifest.get("artifacts", {}).values()]
        return max((v for v in found if isinstance(v, int)), default=MIN_BOOTSTRAP)

    def bootstrap_version(self) -> int | None:
        doc = self.aws("ssm", "get-parameter", "--name", BOOTSTRAP_PARAM, ok_missing=("ParameterNotFound",))
        return int(doc["Parameter"]["Value"]) if doc else None

    def check_bootstrap(self) -> dict:
        """An existing CDKToolkit is used unchanged when it meets the synthesized assembly's version and never
        modified, so a lower version is refused here, before any stack change. `outcome` is `existing`, or `missing` for an account and Region with none,
        which `create_bootstrap` gets after every other check."""
        need, have = self.required_bootstrap(), self.bootstrap_version()
        if have is None:
            return {"outcome": "missing", "version": None, "required": need}
        if have < need:
            raise Fail("bootstrap", f"version {have} is below the required {need}; the existing CDKToolkit is never modified",
                       action=f"Upgrade the CDK bootstrap of aws://{self.account}/{self.region} to version {need} or later (cdk bootstrap), then deploy again.")
        say(f"bootstrap version {have} used unchanged (required {need})")
        return {"outcome": "existing", "version": have, "required": need}

    def ensure_bootstrap(self) -> dict:
        boot = self.check_bootstrap()
        return self.create_bootstrap(boot) if boot["outcome"] == "missing" else boot

    def create_bootstrap(self, boot: dict) -> dict:
        """An account and Region with no CDKToolkit get one, with the project tags: the first change of the deploy, so the settings record comes first."""
        need = boot["required"]
        say(f"bootstrap: none in {self.account} {self.region}; creating it with the project tags")
        self.begin_changes()
        tags = [a for tag in bootstrap_tags(self.owner, keep=self.keep_tag_on()) for a in ("--tags", tag)]
        if self.cdk("bootstrap", f"aws://{self.account}/{self.region}", *tags, image=None) != 0:
            raise Fail("bootstrap", "cdk bootstrap failed")
        have = self.bootstrap_version()
        if have is None or have < need:
            raise Fail("bootstrap", f"version {have} after cdk bootstrap (required {need})")
        say(f"bootstrap version {have} created")
        return {"outcome": "created", "version": have, "required": need}

    def artifact_owner(self, uri: str):
        """The accounts entry whose stage bucket holds `uri`: another account's, or this account's retired stage
        (the lock's artifact may sit in a `cah-live-harness-<account>` or `cah-drill-harness-<account>` bucket of the project's
        history). This stage's own bucket has nothing to copy. The stage buckets of the previous names are the first alternative of the pattern
        and the current direct bucket the second: the current names never had a live or drill stage (COMPAT-CAH-STAGE)."""
        m = re.fullmatch(r"s3://((?:cah-(?:live|drill|direct)|hamh-direct)-harness-([0-9]{12}))/.+", uri or "")  # COMPAT-CAH-STAGE: the alternative of the previous names
        if not m or m.group(1) == self.bucket:
            return None
        return next((t for t in self.entries if t.account == m.group(2)), None)

    # ---- the Cline fork binary -----------------------------------------------

    def cline_series(self) -> dict:
        """The series pin of engine/cline/lock.toml: what a source build must show, and what a recorded fork is keyed by (the series tree and
        the first 12 hex characters of the SHA-256 of the [toolchain] entries as `key=value` lines (no quotes, no spaces), sorted by key and joined
        by newlines, so a new toolchain pin is a new key)."""
        try:
            lock = tomllib.loads((self.root / "engine" / "cline" / "lock.toml").read_text())
            tree, commit, tag, tc = lock["series"]["tree"], lock["upstream"]["commit"], lock["upstream"]["tag"], dict(lock["toolchain"])
        except (OSError, KeyError, tomllib.TOMLDecodeError) as e:
            raise Fail("fork-binary", f"engine/cline/lock.toml cannot be read: {e}") from None
        digest = hashlib.sha256("\n".join(f"{k}={v}" for k, v in sorted(tc.items())).encode()).hexdigest()[:12]
        return {"tree": tree, "commit": commit, "tag": tag, "toolchain": tc, "toolchainDigest": digest, "pointerKey": f"{FORK_POINTER_DIR}/{tree}-{digest}.json"}

    def s3_head(self, key: str) -> dict | None:
        return self.aws("s3api", "head-object", "--bucket", self.bucket, "--key", key, ok_missing=S3_MISSING)

    def s3_text(self, uri: str) -> str | None:
        """The text of a small object of the stage bucket, None when it is not there."""
        proc = self.run([self.aws_bin, "s3", "cp", uri, "-", "--region", self.region, "--only-show-errors"])
        if proc.returncode != 0:
            if any(m in proc.stderr for m in S3_MISSING):
                return None
            raise Fail("fork-binary", f"{uri}: {proc.stderr.strip()[-200:]}")
        return proc.stdout

    def s3_download(self, uri: str, dest: Path) -> None:
        proc = self.run([self.aws_bin, "s3", "cp", uri, str(dest), "--region", self.region, "--only-show-errors"])
        if proc.returncode != 0 or not dest.is_file():
            raise Fail("fork-binary", f"{uri}: {proc.stderr.strip()[-200:]}")

    def s3_put_once(self, key: str, body: Path, sha256: str | None = None) -> bool:
        """A create-only put into the stage bucket: True when created, False when the key exists (the 412)."""
        cmd = [self.aws_bin, "s3api", "put-object", "--bucket", self.bucket, "--key", key, "--body", str(body), "--if-none-match", "*"]
        if sha256:
            cmd += ["--metadata", f"sha256={sha256}"]
        proc = self.run([*cmd, "--region", self.region, "--output", "json"])
        if proc.returncode == 0:
            return True
        if any(m in proc.stderr for m in S3_EXISTS):
            return False
        raise Fail("fork-binary", f"s3://{self.bucket}/{key}: {proc.stderr.strip()[-200:]}")

    def profile_configured(self, profile: str) -> bool:
        """Whether the AWS CLI of this host has the profile (`aws configure list-profiles`: local, no network)."""
        proc = self.run([self.aws_bin, "configure", "list-profiles"])
        return proc.returncode == 0 and profile in proc.stdout.split()

    def fork_present(self, want: str, work: Path) -> dict | None:
        """The lock's object in the stage bucket, verified by its sha256 metadata or else by its bytes (a promotion without metadata)."""
        key = f"engine/cline/{want}/cline"
        dest = f"s3://{self.bucket}/{key}"
        head = self.s3_head(key)
        if head is None:
            return None
        got = (head.get("Metadata") or {}).get("sha256")
        how = "sha256 metadata"
        if got is None:
            # A promotion without metadata (ham-acct-b02's c07af1c8 object): its bytes decide.
            local = work / "present"
            self.s3_download(dest, local)
            got, how = hashlib.sha256(local.read_bytes()).hexdigest(), "sha256 of its bytes"
        if got != want:
            raise Fail("fork-binary", f"{dest} has sha256 {got[:12]}, the lock pins {want[:12]}")
        say(f"fork binary {want[:12]} present at {dest} ({how})")
        return {"outcome": "present", "uri": dest, "sha256": want, "verifiedBy": how}

    def fork_from_doc(self, doc: dict, series: dict, uri: str, lock_sha: str, pointer_outcome: str) -> dict:
        """The fork a pointer document names, after the document is held to this series tree and toolchain and the object is found with its sha256."""
        want = doc.get("sha256") if isinstance(doc, dict) else None
        fix = f"Delete the pointer {uri}, then deploy again: the deploy then builds the Cline binary from the pinned source and records it anew."
        if (not isinstance(want, str) or not HEX64.match(want) or doc.get("schema") != 1 or doc.get("seriesTree") != series["tree"]
                or doc.get("toolchainDigest") != series["toolchainDigest"] or doc.get("upstreamCommit") != series["commit"]):
            raise Fail("fork-pointer", f"pointer {uri} does not describe this series tree and toolchain", action=fix)
        key = f"engine/cline/{want}/cline"
        head = self.s3_head(key)
        if head is None or (head.get("Metadata") or {}).get("sha256") != want:
            raise Fail("fork-pointer", f"pointer {uri} names a missing or other object (s3://{self.bucket}/{key})", action=fix)
        return {"outcome": doc.get("outcome") or "built-from-source", "uri": f"s3://{self.bucket}/{key}", "sha256": want, "lockBinarySha256": lock_sha,
                "matchesLock": want == lock_sha, "seriesTree": series["tree"], "upstreamCommit": series["commit"], "toolchainDigest": series["toolchainDigest"],
                "codebuildBuildId": doc.get("codebuildBuildId"), "pointer": uri, "pointerOutcome": pointer_outcome,
                "verifiedBy": "pointer of this series tree and toolchain, sha256 metadata of the object"}

    def fork_from_pointer(self, series: dict, lock_sha: str) -> dict | None:
        uri = f"s3://{self.bucket}/{series['pointerKey']}"
        text = self.s3_text(uri)
        if text is None:
            return None
        try:
            doc = json.loads(text)
        except ValueError:
            raise Fail("fork-pointer", f"pointer {uri} is not JSON", action=f"Delete the pointer {uri}, then deploy again.") from None
        found = self.fork_from_doc(doc, series, uri, lock_sha, "read")
        say(f"fork binary {found['sha256'][:12]} recorded by an earlier source build of this stage (series tree {series['tree'][:12]}, toolchain {series['toolchainDigest']})")
        return found

    def fork_copy(self, lock: dict, want: str, owner, work: Path, hint: str) -> dict:
        """The lock's artifact, copied with the profile of the account that owns it and checked against the lock's SHA-256."""
        src = lock.get("artifact") or ""
        if not owner:
            raise Fail("fork-binary", f"no copy source in reach for s3://{self.bucket}/engine/cline/{want}/cline: the object is not there and the lock's artifact "
                                      f"({src or 'none'}) is held by no account of accounts.json; {hint}")
        local = work / "cline"
        proc = self.run([self.aws_bin, "s3", "cp", src, str(local), "--profile", owner.profile, "--region", owner.region, "--only-show-errors"])
        if proc.returncode != 0 or not local.is_file():
            raise Fail("fork-binary", f"{src} unreadable with profile {owner.profile}: {proc.stderr.strip()[-200:]}; {hint}")
        got = hashlib.sha256(local.read_bytes()).hexdigest()
        if got != want:
            raise Fail("fork-binary", f"{src} has sha256 {got[:12]}, the lock pins {want[:12]}")
        say(f"fork binary {want[:12]} copied from {src} (profile {owner.profile})")
        dest = f"s3://{self.bucket}/engine/cline/{want}/cline"
        up = self.run([self.aws_bin, "s3", "cp", str(local), dest, "--metadata", f"sha256={want}", "--region", self.region, "--only-show-errors"])
        if up.returncode != 0:
            raise Fail("fork-binary", up.stderr.strip()[-200:])
        return {"outcome": "copied", "source": src, "sourceProfile": owner.profile, "verifiedBy": "sha256 of the copied bytes", "uri": dest, "sha256": want}

    def check_fork_build(self, series: dict, build_id: str, listed_id: str, docs: dict, got: str) -> None:
        """The evidence the build itself computed (build-cline-fork.sh's metadata and record, the smoke test of the build spec) against the lock and
        the bytes downloaded. A log line is not read. Every difference is fatal and nothing is promoted."""
        meta, rec, smoke = docs["build-metadata.json"], docs["build-record.json"], docs["smoke-acp-initialize.json"]
        tc = series["toolchain"]
        sect = lambda d, k: d.get(k) if isinstance(d.get(k), dict) else {}  # noqa: E731
        binary, up, ser, tool, gate = sect(meta, "binary"), sect(meta, "upstream"), sect(meta, "series"), sect(meta, "toolchain"), sect(meta, "gate")
        mrec = sect(rec, "measurements")
        version = str(series["tag"]).removeprefix("cli-v")
        checks = [
            (listed_id == build_id, f"build id {listed_id or 'missing'} in the build output is not the build id this deploy started ({build_id}): stale or other output"),
            (meta.get("mode") == "build" and meta.get("target") == "linux-arm64", "build metadata is not a linux-arm64 build (mode, target)"),
            (up.get("commit") == series["commit"], f"build metadata upstream.commit {str(up.get('commit'))[:12]} is not the lock's {series['commit'][:12]}"),
            (ser.get("tree") == series["tree"], f"build metadata series.tree {str(ser.get('tree'))[:12]} is not the lock's {series['tree'][:12]}"),
            (tool.get("bun_zip_sha256") == tc.get("bun_linux_aarch64_zip_sha256"), "build metadata toolchain.bun_zip_sha256 is not the lock's bun_linux_aarch64_zip_sha256"),
            (tool.get("bun_version") == tc.get("bun_version") and tool.get("build_image") == tc.get("build_image"), "build metadata toolchain bun_version or build_image is not the lock's"),
            ("--frozen-lockfile" in str(tool.get("build_command")), "build metadata toolchain.build_command lacks --frozen-lockfile (frozen lockfile)"),
            (gate.get("ran") is True, "build metadata gate.ran is not true: the suites did not run (gate)"),
            (meta.get("telemetry") == "off", f"build metadata telemetry is {meta.get('telemetry')!r}, not 'off' (telemetry)"),
            (binary.get("elf_machine") == "aarch64", f"build metadata binary.elf_machine is {binary.get('elf_machine')!r}, not 'aarch64' (ELF machine)"),
            (binary.get("sha256") == got, f"build metadata binary.sha256 {str(binary.get('sha256'))[:12]} is not the SHA-256 of the downloaded bytes {got[:12]}"),
            (rec.get("result") == "pass" and mrec.get("binarySha256") == got and mrec.get("seriesTree") == series["tree"],
             "build record is not a pass for these bytes and this series tree"),
            (mrec.get("telemetry") == "off" and mrec.get("leaks") == 0, f"build record measurements.leaks is {mrec.get('leaks')!r} and telemetry {mrec.get('telemetry')!r}, not 0 and 'off' (leaks)"),
            (str(mrec.get("lastLine", "")).startswith("FORK-BUILD PASS "), "build record has no FORK-BUILD PASS line"),
            (((smoke.get("result") or {}).get("agentInfo") or {}).get("version") == version,
             f"smoke initialize of the built binary does not report version {version} (smoke)"),
        ]
        for ok, message in checks:
            if not ok:
                raise Fail("fork-binary", message)

    def fork_build(self, sha: str, series: dict, lock_sha: str, work: Path) -> dict:
        """Builds the fork from the pinned upstream source on CodeBuild ARM and accepts it on the evidence of the build (`check_fork_build`): builds
        are not bit-reproducible, so equality with the lock's SHA-256 is no test. The binary is promoted under its own SHA-256 and recorded by a
        pointer, both create-only."""
        say(f"fork binary: building {series['tag']} with its series from the pinned source on CodeBuild ARM ({FORK_SPEC})")
        rc, build_id = self.run_codebuild([self.codebuild, "--buildspec", FORK_SPEC, "--stage", self.stage, "--env", f"HARNESS_BUCKET={self.bucket}"])
        if rc != 0:
            raise Fail("fork-binary", f"codebuild-run {FORK_SPEC} exit {rc}")
        if not build_id:
            raise Fail("fork-binary", "codebuild-run printed no build id")
        prefix = f"s3://{self.bucket}/{FORK_OUT}/{sha}/"
        docs: dict = {}
        for name in ("build-metadata.json", "build-record.json", "smoke-acp-initialize.json"):
            text = self.s3_text(prefix + name)
            if text is None:
                raise Fail("fork-binary", f"{prefix}{name}: the build left no such file")
            try:
                docs[name] = json.loads(text)
            except ValueError:
                raise Fail("fork-binary", f"{prefix}{name} is not JSON") from None
        listed = (self.s3_text(prefix + "build-id.txt") or "").strip()
        local = work / "cline"
        self.s3_download(prefix + "cline", local)
        got = hashlib.sha256(local.read_bytes()).hexdigest()
        self.check_fork_build(series, build_id, listed, docs, got)
        key = f"engine/cline/{got}/cline"
        dest = f"s3://{self.bucket}/{key}"
        if not self.s3_put_once(key, local, got):
            head = self.s3_head(key)
            if head is None or (head.get("Metadata") or {}).get("sha256") != got:
                raise Fail("fork-binary", f"{dest} exists and is not this build ({got[:12]})")
        pointer_uri = f"s3://{self.bucket}/{series['pointerKey']}"
        body = {"schema": 1, "sha256": got, "seriesTree": series["tree"], "upstreamCommit": series["commit"], "toolchainDigest": series["toolchainDigest"],
                "outcome": "built-from-source", "codebuildBuildId": build_id, "sourceSha": sha}
        pfile = work / "pointer.json"
        pfile.write_text(json.dumps(body, sort_keys=True, indent=1) + "\n")
        if self.s3_put_once(series["pointerKey"], pfile):
            found = self.fork_from_doc(body, series, pointer_uri, lock_sha, "created")
            found["verifiedBy"] = "evidence of the build (metadata, record, smoke test, build id) and the SHA-256 of the downloaded bytes"
            say(f"fork binary {got[:12]} built from source (series tree {series['tree'][:12]}, toolchain {series['toolchainDigest']}); "
                f"the lock's {lock_sha[:12]} is kept as a reference and {'equals' if got == lock_sha else 'differs from'} it -> {dest}")
            return found
        text = self.s3_text(pointer_uri)
        try:
            doc = json.loads(text or "")
        except ValueError:
            raise Fail("fork-pointer", f"pointer {pointer_uri} is not JSON", action=f"Delete the pointer {pointer_uri}, then deploy again.") from None
        found = self.fork_from_doc(doc, series, pointer_uri, lock_sha, "lost-race" if doc.get("sha256") != got else "read")
        say(f"another deploy recorded the fork first; using {found['sha256'][:12]} (this build's {got[:12]} stays as an unreferenced object)")
        return found

    def ensure_fork(self, sha: str) -> dict:
        """The fork binary every worker image COPYs, settled once per deploy by `--fork-source` (module docstring, step 4).
        The result names the SHA-256 the image is built with (`sha256`); for a fork built from source that is the SHA-256 of that build, with the
        lock's kept as a reference."""
        if self.fork is not None:
            return self.fork
        found = self.lookup_fork()
        if found is not None:
            return found
        lock = tomllib.loads((self.root / "engine" / "lock.toml").read_text())["cline"]
        want = lock["binarySha256"]
        mode = self.fork_source
        work = Path(tempfile.mkdtemp(prefix="deploy-fork-"))
        try:
            owner = self.artifact_owner(lock.get("artifact") or "")
            hint = "rerun with --fork-source build to build from the pinned source"
            if mode == "build":
                use_copy = False
            elif mode == "copy":
                use_copy = True
            elif owner and self.profile_configured(owner.profile):
                say(f"fork-source auto -> copy (profile {owner.profile} of the account that holds the lock's artifact is configured here)")
                use_copy = True
            else:
                why = (f"profile {owner.profile} of the artifact account is not configured here" if owner
                       else "no account of accounts.json holds the lock's artifact")
                say(f"fork-source auto -> build ({why})")
                use_copy = False
            found = self.fork_copy(lock, want, owner, work, hint) if use_copy else self.fork_build(sha, self.cline_series(), want, work)
        finally:
            # This deploy's own mkdtemp directory.
            shutil.rmtree(work, ignore_errors=True)
        self.fork = found
        return self.fork

    def lookup_fork(self) -> dict | None:
        """The read-only half of `ensure_fork`, once per deploy: the lock's object in the stage bucket (auto, copy) or the pointer of an earlier source build
        (auto, build). A pointer that names a missing or other object is refused here (`fork-pointer`), which the deploy asks before its first stack change.
        None: nothing found, so `ensure_fork` copies or builds the binary."""
        if getattr(self, "_fork_looked", False):
            return self.fork
        self._fork_looked = True
        want = tomllib.loads((self.root / "engine" / "lock.toml").read_text())["cline"]["binarySha256"]
        mode = self.fork_source
        if mode == "build":
            # said before the pointer lookup: a rerun that finds the pointer of an earlier source build makes no build and must still show the choice
            say("fork-source build (the lock's object and the copy source are not used)")
        work = Path(tempfile.mkdtemp(prefix="deploy-fork-"))
        try:
            found = self.fork_present(want, work) if mode in ("auto", "copy") else None
            if found is None and mode in ("auto", "build"):
                found = self.fork_from_pointer(self.cline_series(), want)
        finally:
            # This deploy's own mkdtemp directory.
            shutil.rmtree(work, ignore_errors=True)
        self.fork = found
        return found

    def build_lambda(self) -> None:
        packages = [a for name in (*LAMBDA_PACKAGES, DELIVERY_PACKAGE) for a in ("-p", name)]
        # The target directory goes by CARGO_TARGET_DIR (self.build_env), never --target-dir: cargo lambda 1.9.2 passes
        # its arguments on to `cargo metadata`, which rejects it. Issue 734: the environment remaps the paths rustc embeds.
        env, left_out = lambda_build_env(self.build_env, self.root)
        for name in left_out:
            say(f"lambda build: {name} holds whitespace, so its path is not remapped and the bootstraps can depend on it")
        proc = self.run([*self.slot, *self.cargo, "lambda", "build", "--release", "--arm64", "--lambda-dir", str(self.lambda_dir),
                         *packages], env=env, stream=True)
        if proc.returncode != 0:
            raise Fail("lambda-build", f"cargo lambda exit {proc.returncode}")
        for name in (*LAMBDAS, *DELIVERY_BINS):
            boot = self.lambda_dir / name / "bootstrap"
            if not boot.is_file():
                raise Fail("lambda-build", f"{name} has no bootstrap")
            say(f"lambda {name} bootstrap sha256={hashlib.sha256(boot.read_bytes()).hexdigest()[:12]}")
        self.verify_build("lambda", {name: self.lambda_dir / name / "bootstrap" for name in (*LAMBDAS, *DELIVERY_BINS)})

    def verify_build(self, what: str, files: dict[str, Path]) -> None:
        """Before anything built is uploaded or handed to CDK: each file must have been built for this deploy's
        selection (`DEPLOY-FAIL build-selection <binary> built for <sel>, target is <sel>: ...`). The binaries that
        embed their selection are read; the harness-protocol build output under the target directory, where every
        binary's selection comes from, is checked for all (lib/build_selection.py)."""
        checked = []
        try:
            for name, path in files.items():
                if build_selection.check_binary(path, name, self.target, self.entries):
                    checked.append(name)
            outputs = build_selection.check_build_output(self.target_dir, self.target, self.entries)
        except build_selection.Mismatch as e:
            raise Fail("build-selection", f"{e.binary} {e.detail}") from None
        say(f"build selection ok {build_selection.label(self.target)}: {what} bytes={','.join(checked) or 'none'} "
            f"outputs={len(outputs)}")

    def install_infra(self) -> None:
        # A fresh checkout has no infra/node_modules; the lockfile pins every package.
        rc = self.run([self.node, "pnpm", "install", "--frozen-lockfile"], cwd=self.root / "infra", stream=True).returncode
        if rc != 0:
            raise Fail("infra-install", f"pnpm install exit {rc}")

    def stack_order(self) -> list[str]:
        if self.cdk("synth", "--quiet", image=self.current_image) != 0:
            raise Fail("synth", "cdk synth failed")
        manifest = json.loads((self.root / "infra" / "cdk.out" / "manifest.json").read_text())
        arts = manifest.get("artifacts", {})
        stacks = {n: a for n, a in arts.items() if a.get("type") == "aws:cloudformation:stack" and n.startswith(self.prefix + "-")}
        deps = {n: {d for d in a.get("dependencies", []) if d in stacks} for n, a in stacks.items()}
        self.stack_deps = {n: set(d) for n, d in deps.items()}
        rank = {f"{self.prefix}-{n}": i for i, n in enumerate(DEPLOY_PRIORITY)}
        order: list[str] = []
        while deps:
            ready = sorted((n for n, d in deps.items() if not d), key=lambda n: (rank.get(n, len(rank)), n))
            if not ready:
                raise Fail("synth", "stack dependency cycle")
            order.append(ready[0])
            deps.pop(ready[0])
            for d in deps.values():
                d.discard(ready[0])
        return order

    def deploy_stack(self, name: str, image: str | None, *, ready: bool = True) -> None:
        self.begin_changes()
        delivery = f" delivery={self.delivery_image.rsplit(':', 1)[-1][:12]}" if self.delivery_image else ""
        say(f"stack {name}{' image=' + image.rsplit(':', 1)[-1][:12] if image else ' (no worker image)'}{delivery}")
        # Issue 774: the runtimes stack's custom resource updates the runtime, which a V2 runtime answers with ConflictException while an earlier operation is
        # unfinished, and a V2 update keeps it UPDATING for minutes. Before the stack the deploy waits only while an operation is in progress (a runtime whose
        # last update FAILED is what this stack repairs or rolls back when it changes the runtime's configuration); after it, it waits for READY and a FAILED status fails the deploy.
        # Issue 1343: pass 1 of `deploy_runtimes` (`ready=False`) does its own wait after the stack, on the version the stack made.
        runtimes = name == f"{self.prefix}-runtimes"
        if runtimes:
            self.wait_runtimes_settled()
            # Issue 1436 review: the runtimes stack may replace a runtime or the capacity provider, so run-session reads their parameters while it
            # deploys: the variable is removed first, and a removal that fails stops the deploy before the stack changes (DEPLOY-FAIL control-environment).
            self.session_environment(remove=True)
        if self.cdk("deploy", name, "--exclusively", "--require-approval", "never", "--progress", "events", image=image) != 0:
            raise Fail("stack", name)
        # Issue 1436: the run-session variable is written again after the stacks that change what it copies: the runtimes stack (the runtime ARN, provider
        # id and protocol parameters) and the orchestration stack, whose update of the function replaces its environment with the template's
        if runtimes or name == f"{self.prefix}-orchestration":
            self.session_environment()
        if name == f"{self.prefix}-data" and (self.lock_owned or self.lock_caller):
            # Issue 1329, part c: the harness table exists from here on, so the lock is copied into its item before the control stack deploys
            self.copy_lock_soft()
        if runtimes and ready:
            self.wait_runtimes_ready()

    def collect_assets(self) -> None:
        out = self.root / "infra" / "cdk.out"
        for f in out.glob(f"{self.prefix}-*.assets.json") if out.is_dir() else []:
            doc = json.loads(f.read_text())
            for asset in doc.get("files", {}).values():
                for d in asset.get("destinations", {}).values():
                    self.assets["files"].add((d["bucketName"], d["objectKey"]))
            for asset in doc.get("dockerImages", {}).values():
                for d in asset.get("destinations", {}).values():
                    self.assets["images"].add((d["repositoryName"], d["imageTag"]))

    def outputs(self, stack: str, *, timeout: float | None = None) -> dict[str, str]:
        doc = self.aws(
            "cloudformation", "describe-stacks", "--stack-name", stack,
            ok_missing=("does not exist",), timeout=timeout,
        )
        if not doc:
            return {}
        stacks = doc.get("Stacks") if isinstance(doc, dict) else None
        if not isinstance(stacks, list) or len(stacks) != 1 or not isinstance(stacks[0], dict):
            raise ValueError("invalid stack response")
        rows = stacks[0].get("Outputs", [])
        if not isinstance(rows, list):
            raise ValueError("invalid stack outputs")
        outputs: dict[str, str] = {}
        for row in rows:
            if not isinstance(row, dict):
                raise ValueError("invalid stack output")
            key, value = row.get("OutputKey"), row.get("OutputValue")
            if not isinstance(key, str) or not isinstance(value, str) or key in outputs:
                raise ValueError("invalid stack output")
            outputs[key] = value
        return outputs

    def endpoint_ready(self) -> bool:
        """Require a bounded, valid control endpoint without retaining or printing its value. A lookup that gets no answer is tried again:
        it follows the stack changes, so one slow or throttled describe-stacks must not fail a deploy whose stacks are in place."""
        for attempt in range(ENDPOINT_LOOKUP_ATTEMPTS):
            try:
                return self._endpoint_ready_once()
            except Fail as e:
                if e.detail != "unavailable" or attempt + 1 >= ENDPOINT_LOOKUP_ATTEMPTS:
                    raise
            time.sleep(ENDPOINT_LOOKUP_WAIT_S * 2 ** attempt)
        raise Fail("endpoint", "unavailable")

    def _endpoint_ready_once(self) -> bool:
        try:
            outputs = self.outputs(f"{self.prefix}-control", timeout=ENDPOINT_LOOKUP_TIMEOUT_S)
        except (Fail, OSError, UnicodeDecodeError):
            raise Fail("endpoint", "unavailable") from None
        except Exception:
            raise Fail("endpoint", "invalid") from None
        if "V1ApiUrl" not in outputs:
            raise Fail("endpoint", "missing")
        value = outputs["V1ApiUrl"]
        if any(ord(char) <= 32 or ord(char) == 127 or char.isspace() for char in value):
            raise Fail("endpoint", "invalid")
        try:
            parsed = urllib.parse.urlsplit(value)
            host = parsed.hostname
            port = parsed.port
            user = parsed.username
            password = parsed.password
        except (ValueError, UnicodeError):
            raise Fail("endpoint", "invalid") from None
        host_pattern = rf"[a-z0-9]+\.execute-api\.{re.escape(self.region)}\.amazonaws\.com"
        if (
            parsed.scheme != "https"
            or not host
            or not re.fullmatch(host_pattern, host)
            or parsed.netloc != host
            or user is not None
            or password is not None
            or port is not None
            or parsed.path != f"/{self.stage}"  # issue 1168: the API stage of the control stack is the stage name
            or parsed.query
            or parsed.fragment
        ):
            raise Fail("endpoint", "invalid")
        return True

    def live_versions(self) -> list[dict]:
        """Every runtime's live endpoint version, as GetAgentRuntime returns it, with the output name
        (`<runtime>RuntimeId`) that identifies it."""
        out = []
        for key, rid in sorted(self.outputs(f"{self.prefix}-runtimes").items()):
            m = re.fullmatch(r"(\w+)RuntimeId", key)
            if not m:
                continue
            ep = self.aws("bedrock-agentcore-control", "get-agent-runtime-endpoint", "--agent-runtime-id", rid,
                          "--endpoint-name", "live", ok_missing=("ResourceNotFoundException",))
            if not ep or not ep.get("liveVersion"):
                out.append({"name": m.group(1), "runtimeId": rid, "endpoint": None})
                continue
            rt = self.aws("bedrock-agentcore-control", "get-agent-runtime", "--agent-runtime-id", rid,
                          "--agent-runtime-version", ep["liveVersion"]) or {}
            out.append({"name": m.group(1), "runtimeId": rid, "endpoint": ep, "runtime": rt})
        return out

    @property
    def current_runtimes(self) -> dict[str, dict]:
        """Each runtime's live version as GetAgentRuntime returns it, by runtime output name, before this deploy (a runtime with no live endpoint is absent)."""
        if not hasattr(self, "_current_runtimes"):
            self._current_runtimes = {v["name"]: v["runtime"] for v in self.live_versions() if v.get("endpoint")}
        return self._current_runtimes

    @property
    def current_images(self) -> dict[str, str]:
        """The image each runtime's live endpoint serves, by runtime output name, before this deploy."""
        out = {}
        for name, rt in self.current_runtimes.items():
            try:
                out[name] = rt["agentRuntimeArtifact"]["containerConfiguration"]["containerUri"]
            except (KeyError, TypeError):
                # The live read now happens before the Lambda build: an answer without an image ends the deploy by name, never in a traceback.
                raise Fail("live-runtime", f"{name}: GetAgentRuntime of the live version names no container image") from None
        return out

    @property
    def current_image(self) -> str | None:
        return self.current_images.get(WORKER_IMAGE.runtime)

    @property
    def current_tools_mode(self) -> str | None:
        """AGENTD_TOOLS_MODE of the worker runtime version the live endpoint serves (the version `current_image` reads); None when that runtime has
        no such variable, or when there is no runtime yet."""
        env = (self.current_runtimes.get(WORKER_IMAGE.runtime) or {}).get("environmentVariables") or {}
        return env.get(TOOLS_MODE_VAR)

    def tools_mode_state(self) -> dict:
        """The tool layer's stage setting against the live worker runtime, before anything is built. `change`: the mode differs from the live
        runtime's (a runtime without the variable differs), so this deploy makes a new runtime version. The deploy record keeps it as `inputs.toolsMode`."""
        live = self.current_image is not None
        previous = self.current_tools_mode
        return {"setting": self.tools_setting, "mode": self.tools_mode, "previous": previous, "liveRuntime": live,
                "change": live and previous != self.tools_mode,
                "stageKind": self.stage_kind()}

    def platform_state(self) -> dict:
        """Issue 774: the stage's platform version against the live microVM worker runtime, before anything is built. `change`: the live version runs another
        platform, so the custom resource's update makes a new runtime version on the other platform (and meets the deploy guard). A stage without a live runtime,
        or one whose runtime names no platform, has nothing to change. The deploy record keeps it as `inputs.runtimePlatform`."""
        previous = (self.current_runtimes.get(WORKER_IMAGE.runtime) or {}).get("platformVersion")
        return {"platform": self.platform, "previous": previous, "change": previous is not None and previous != self.platform}

    def say_platform(self, st: dict) -> None:
        source = (self.settings_state.get(PLATFORM_SETTING) or {}).get("source", "default")
        if source != "default":
            # Issue 1317: the stage setting gave the platform (exported, kept from the settings record or from the live stage).
            how = self.setting_how(PLATFORM_SETTING, self.explicit.get(PLATFORM_SETTING))
        else:
            how = "runtimePlatform of the account entry" if self.target.runtime_platform else "the default: the account entry names no runtimePlatform"
        if st["previous"] is None:
            after = "the stage has no live worker runtime yet"
        else:
            after = f"the live worker runtime runs {st['previous']}"
            after += ", so this deploy CHANGES it and makes a new runtime version" if st["change"] else ", so this deploy does not change it"
        say(f"runtime platform {st['platform']} ({how}); {after}")

    def refuse_size_on_v1(self) -> None:
        """Issue 1418: a resource configuration applies to platform V2 only, so a size (not none, not unset) with the platform V1 is refused (`runtime-size`), right
        after the settings are resolved: before the guard, before anything is built and before the record is written. infra/lib/config.ts resolveRuntimeSize
        refuses the same at synth."""
        if self.size != "none" and self.platform != "V2":
            raise Fail("runtime-size", f"{SIZE_SETTING}={self.size} needs the runtime platform V2: the stage runs {self.platform}.",
                       action=f"Set {PLATFORM_SETTING}=V2, or {SIZE_SETTING}=none for no size, then deploy again.")

    def size_state(self) -> dict:
        """Issue 1418: the stage's size against the live microVM worker runtime, before anything is built. `change`: the live version runs another size, so the custom
        resource's update makes a new runtime version (and meets the deploy guard). The deploy record keeps it as `inputs.runtimeSize`."""
        runtime = self.current_runtimes.get(WORKER_IMAGE.runtime)
        previous = None if runtime is None else runtime_size_of(runtime)
        return {"size": self.size, "previous": previous, "change": previous is not None and previous != self.size}

    def say_size(self, st: dict) -> None:
        how = self.setting_how(SIZE_SETTING, self.explicit.get(SIZE_SETTING))
        if st["previous"] is None:
            after = "the stage has no live worker runtime yet"
        else:
            after = f"the live worker runtime runs {st['previous']}"
            after += ", so this deploy CHANGES it and makes a new runtime version" if st["change"] else ", so this deploy does not change it"
        say(f"runtime size {st['size']} ({how}); {after}")

    def stage_kind(self) -> str:
        """The kind of the stage as the CDK app gets it: the resolved HAMH_STAGE_KIND (explicit, kept, live or the role's word)."""
        return (self.settings_state.get("HAMH_STAGE_KIND") or {}).get("new") or self.default_of("HAMH_STAGE_KIND")

    def keep_tag_on(self) -> bool:
        """Issue 494: whether what this deploy creates by hand gets the keep tag auto-delete=no: the stage's resolved HAMH_KEEP_TAG, as the CDK app gets it (`on`
        in any letter case). Before the settings are resolved (the deploy lock is taken first) it is the explicit word, else the role's word."""
        word = (self.settings_state.get(KEEP_SETTING) or {}).get("new")
        if not word:
            given = self.explicit.get(KEEP_SETTING)
            word = given if given and given != "default" else self.default_of(KEEP_SETTING)
        return word.strip(TOOLS_SPACE).lower() == "on"

    def say_tools_mode(self, st: dict) -> None:
        how = self.setting_how("HAMH_TOOLS_MODE", st["setting"])
        if not st["liveRuntime"]:
            after = "the stage has no live runtime yet"
        else:
            had = f"{TOOLS_MODE_VAR}={st['previous']}" if st["previous"] else f"no {TOOLS_MODE_VAR}"
            after = f"the live runtime has {had}"
            if st["change"]:
                after += ", so this deploy CHANGES it and makes a new runtime version"
                if st["setting"] is None and st["previous"] == "on":
                    # A deploy that only forgot the setting says what it does to a stage that runs the layer.
                    after += "; HAMH_TOOLS_MODE is not set, so the layer goes from on to off (export HAMH_TOOLS_MODE=on to keep it)"
        say(f"tools mode {st['mode']} ({how}); {after}")
        if st["mode"] == "on" and st["stageKind"] == "official":
            say("tools mode is on at this stage; keep it on only when the sample projects pass with the layer on")

    def compute_instances_state(self) -> dict:
        """The Instances compute type's stage setting against the live stage, before anything is built. `live`: the runtimes stack already holds the capacity
        provider. `change`: the setting differs from the live stage, so this deploy adds or removes the provider and the second runtime. The deploy record
        keeps it as `inputs.computeInstances`."""
        outputs = self.outputs(f"{self.prefix}-runtimes")
        # The provider or the second runtime: a half-removed part still counts, and a deploy does not finish the removal either.
        live = INSTANCES_PROVIDER_OUTPUT in outputs or f"{INSTANCES_RUNTIME}RuntimeId" in outputs
        return {"setting": self.instances_setting, "mode": "on" if self.compute_instances else "off", "live": live,
                "change": live != self.compute_instances}

    def setting_how(self, name: str, setting: str | None) -> str:
        """How a setting got its word, for the `deploy:` line of the tool layer and of the Instances part."""
        source = (self.settings_state.get(name) or {}).get("source", "explicit" if setting else "default")
        if source == "explicit":
            return f"{name}={setting}"
        return {"kept": f"{name} not set, kept from the stage's settings record", "live": f"{name} not set, kept from the live stage"}.get(
            source, f"{name} not set, the default")

    def say_compute_instances(self, st: dict) -> None:
        how = self.setting_how("HAMH_COMPUTE_INSTANCES", st["setting"])
        after = "the stage has the Instances part" if st["live"] else "the stage has no Instances capacity provider"
        if st["change"]:
            if st["mode"] == "on":
                after += ", so this deploy CREATES the capacity provider, its operator role and the second worker runtime"
            else:
                after += ", which a deploy does not remove"
        say(f"compute instances {st['mode']} ({how}); {after}")

    def isolation_state(self) -> dict:
        """The isolation words (RUNTIME_WORDS) against the live worker runtimes, before anything is built. `differs`: per runtime, each word the live version lacks (None)
        or carries another way, with the word it wants. A runtime with no live version has nothing to differ from. `change`: any differs, so this deploy makes a new
        runtime version (the environment is part of it) and meets the deploy guard. The deploy record keeps it as `inputs.isolationWords`."""
        differs: dict[str, dict] = {}
        for name, words in RUNTIME_WORDS.items():
            live = self.current_runtimes.get(name)
            if live is None:
                continue
            env = live.get("environmentVariables") or {}
            bad = {var: {"live": env.get(var), "want": want} for var, want in words.items() if env.get(var) != want}
            if bad:
                differs[name] = bad
        return {"change": bool(differs), "differs": differs}

    def say_isolation(self, st: dict) -> None:
        shown = lambda v: "''" if v == "" else str(v)  # noqa: E731
        for name, bad in sorted(st["differs"].items()):
            parts = [(f"no {var}" if d["live"] is None else f"{var}={shown(d['live'])}") + f" (wants {shown(d['want'])})" for var, d in sorted(bad.items())]
            say(f"isolation words: the live {name} runtime has {', '.join(parts)}, so this deploy changes its environment and makes a new runtime version")

    def stated_kind(self) -> str | None:
        """The kind this deploy states for the stage: the exported HAMH_STAGE_KIND, else the kind the stage's settings record keeps (the sources `explicit`
        and `kept` of the resolved setting). The live read of a stage without a record, the role of the account entry and the word `default` state no kind."""
        got = self.settings_state.get("HAMH_STAGE_KIND") or {}
        value = got.get("value")
        return value if got.get("source") in ("explicit", "kept") and value in ("official", "test") else None

    def refuse_test_switch(self) -> None:
        """HAMH_TEST_STORAGE_REFUSAL=on is for a test stage. It is taken only when this deploy states the kind test (`stated_kind`); a stated official and no
        stated kind refuse it (`test-switch`), right after the settings are resolved: before the guard, before anything is built and before the record is written.
        off, default and no word are never refused here."""
        if (self.settings_state.get(TEST_SWITCH_SETTING) or {}).get("new") != "on":
            return
        kind = self.stated_kind()
        if kind != "test":
            raise Fail("test-switch", f"{TEST_SWITCH_SETTING}=on is for a test stage, and stage {self.stage} is not one (its kind: {kind or 'not stated'}).",
                       action=f"Unset {TEST_SWITCH_SETTING}, then deploy again.")

    def test_switch_state(self) -> dict:
        """The test switch of the storage notice against every live worker runtime, before anything is built. `live`: for each worker runtime with a live
        version, the value of AGENTD_TEST_STORAGE_REFUSAL it carries (None: no such variable). A runtime differs when the wanted word is on and it has not the
        variable with 1, or the wanted word is off and it has the variable at all. `change`: a runtime differs, so this deploy makes a new runtime version (the
        environment is part of it) and meets the deploy guard. A stage without a live runtime has nothing to differ from. The deploy record keeps the state as
        `inputs.testStorageRefusal`."""
        word = (self.settings_state.get(TEST_SWITCH_SETTING) or {}).get("new") or "off"
        live = {name: (runtime.get("environmentVariables") or {}).get(TEST_SWITCH_VAR) for name, runtime in sorted(self.current_runtimes.items())
                if name in RUNTIME_WORDS}
        differs = [name for name, value in live.items() if (value != "1" if word == "on" else value is not None)]
        return {"setting": self.explicit.get(TEST_SWITCH_SETTING), "word": word, "stageKind": self.stated_kind(), "live": live, "differs": differs,
                "change": bool(differs)}

    def say_test_switch(self, st: dict) -> None:
        """One line for each live worker runtime whose environment this deploy changes; with the word on and nothing to change, one line that says so. A deploy
        without the word on a stage whose runtimes carry no variable says nothing."""
        how = self.setting_how(TEST_SWITCH_SETTING, st["setting"])
        for name in st["differs"]:
            value = st["live"][name]
            had = f"no {TEST_SWITCH_VAR}" if value is None else f"{TEST_SWITCH_VAR}={value!r}" if value == "" else f"{TEST_SWITCH_VAR}={value}"
            say(f"test switch {st['word']} ({how}); the live {name} runtime has {had}, so this deploy changes its environment and makes a new runtime version")
        if st["word"] == "on" and not st["differs"]:
            after = (f"every live worker runtime has {TEST_SWITCH_VAR}=1, so this deploy does not change it" if st["live"]
                     else "the stage has no live runtime yet")
            say(f"test switch on ({how}); {after}")

    def refuse_work_tree(self) -> None:
        """Issue 1049: HAMH_WORK_TREE_EFS=on is for a test stage in an account entry of the role test, because one file system serves every run of the stage (and the
        engine is the same user in every session). It is taken only when this deploy states the kind test (`stated_kind`) and the selected entry has the role test;
        anything else refuses it (`work-tree-efs`) right after the settings are resolved, before the guard and before anything is built, in a deploy and in
        --print-settings. A word the stage's record keeps is judged the same way. off, default and no word are never refused here (infra/lib/config.ts
        `resolveWorkTreeEfs` holds the same rule)."""
        if (self.settings_state.get(WORK_TREE_SETTING) or {}).get("new") != "on":
            return
        kind, role = self.stated_kind(), self.target.role
        if kind != "test" or role != "test":
            raise Fail("work-tree-efs", f"{WORK_TREE_SETTING}=on is for a test stage in an account entry of the role test: one file system serves every run of the "
                                        f"stage. Stage {self.stage} is not one (its kind: {kind or 'not stated'}; the entry's role: {role}).",
                       action=f"Unset {WORK_TREE_SETTING} or export {WORK_TREE_SETTING}=off, then deploy again.")

    def refuse_work_tree_change(self) -> None:
        """Issue 1049: a change of HAMH_WORK_TREE_EFS while runs are active is refused (`guard`, wait=yes), also under --allow-active-runs: the version a running
        run is pinned to mounts the file system that off deletes, and on moves the root where the run's next session looks for its tree. The caller's lock that
        lets the stage start runs (`starts=yes`) gets the same `new-runs` refusal as every new runtime version."""
        if self.lock_starts:
            self.guard()
        runs = self.running_runs()
        if runs:
            shown = " ".join(runs[:20]) + (f" (+{len(runs) - 20} more)" if len(runs) > 20 else "")
            raise Fail("guard", f"{len(runs)} running run(s) on {self.prefix}-run keep their work trees where {WORK_TREE_SETTING} now puts them, and this deploy "
                                f"turns it {self.work_tree['word']}: {shown}",
                       action="Wait until they end, then deploy again (--allow-active-runs does not cover this change).")

    def work_tree_state(self) -> dict:
        """Issue 1049: the EFS work tree against the live microVM worker runtime, before anything is built. `live`: on when that runtime's version carries
        AGENTD_WORKSPACE_ROOT=/mnt/durable, off when it does not, None when the stage has no runtime yet. `change`: the word differs from the live runtime's, so this
        deploy makes a new runtime version (the mount and the environment are part of it) and meets the deploy guard; off then also deletes the file system with every
        tree on it. The deploy record keeps the state as `inputs.workTreeEfs`."""
        got = self.settings_state.get(WORK_TREE_SETTING) or {}
        word = got.get("new") or "off"
        runtime = self.current_runtimes.get(WORKER_IMAGE.runtime)
        live = None if runtime is None else ("on" if (runtime.get("environmentVariables") or {}).get(WORK_TREE_VAR) == WORK_TREE_MOUNT else "off")
        return {"setting": self.explicit.get(WORK_TREE_SETTING), "word": word, "source": got.get("source"), "stageKind": self.stated_kind(),
                "role": self.target.role, "live": live, "change": live is not None and live != word}

    def say_work_tree(self, st: dict) -> None:
        """One line when the word differs from the live microVM runtime's, or when it is on; nothing on a stage that never had the file system."""
        how = self.setting_how(WORK_TREE_SETTING, st["setting"])
        if st["change"]:
            what = ("CREATES the EFS file system and mounts it at " + WORK_TREE_MOUNT if st["word"] == "on"
                    else "DELETES the EFS file system and every work tree on it (the copies in the stage's bucket stay)")
            say(f"work tree efs {st['word']} ({how}); the live WorkerPython runtime has it {st['live']}, so this deploy {what} and makes a new runtime version")
        elif st["word"] == "on":
            after = "the live WorkerPython runtime has it on, so this deploy does not change it" if st["live"] == "on" else "the stage has no live runtime yet"
            say(f"work tree efs on ({how}); {after}")

    def slice_deadline_state(self) -> dict:
        """Issue 781: the stage's session limit (HAMH_SLICE_DEADLINE_S, not kept) against the live run-session function, after the settings are resolved.
        `setting`: the word this deploy was given (None: not set); `seconds`: the limit it gives every session (None: the full limit); `previous`: the
        function's live value (None: none, or not known); `change`: the deploy gives another limit than the function's (False when the live value is not
        known). The deploy record keeps it as `inputs.sliceDeadlineS`."""
        got = self.settings_state.get(SLICE_SETTING) or {}
        new, old, live = got.get("new"), got.get("old"), got.get("live")
        return {"setting": self.explicit.get(SLICE_SETTING), "seconds": int(new) if new else None, "previous": int(live) if live else None,
                "change": old is not None and old != new, "stageKind": self.stage_kind(), "known": old is not None}

    def say_slice_deadline(self, st: dict) -> None:
        """One line: the limit this deploy gives every session, the live function's value and what the deploy does to it."""
        setting = st["setting"]
        how = f"{SLICE_SETTING}={setting}" if setting is not None else f"{SLICE_SETTING} not set"
        if not st["known"]:
            had = ("the stage has no run-session function yet" if getattr(self, "settled_exists", None) is False
                   else "the live value of the run-session function is not known")
        elif st["previous"] is None:
            had = f"the live run-session function has {'no ' + SLICE_SETTING if st['seconds'] else 'none'}"
        else:
            had = f"the live run-session function has {SLICE_SETTING}={st['previous']}"
        if st["seconds"]:
            s = st["seconds"]
            line = f"session limit {s} s ({how}): every session of every run of the stage ends its prompt after {s} s, not the full limit; {had}"
            if st["change"]:
                line += ", so this deploy " + ("SHORTENS it" if st["previous"] is None else "CHANGES it")
            elif st["known"]:
                line += ", so this deploy does not change it"
            line += f" (the stage does not keep it: a deploy without {SLICE_SETTING} returns the full limit)"
        else:
            line = f"session limit full ({how}); {had}"
            if st["change"]:
                line += ", so this deploy REMOVES the shortened limit"
        say(line)

    def say_slice_reminder(self, st: dict) -> None:
        """Before the pass line of a deploy that leaves the stage's sessions shortened: the release gate and the 8-hour resume proof need the full limit."""
        if st["seconds"]:
            say(f"stage {self.stage} runs a shortened session limit of {st['seconds']} s ({SLICE_SETTING}={st['seconds']}); deploy without {SLICE_SETTING} to "
                "return to the full limit before the release gate or the 8-hour resume proof")

    def provider_replacement(self) -> tuple[str, str] | None:
        """(live name, synthesized name) of the Instances capacity provider when they differ, else None. The provider's name ends in a hash of its configuration
        (infra/lib/config.ts `instancesProviderShape`), and AgentCore edits nothing of a provider but its description, so a different name is a replacement:
        CloudFormation creates the new provider, moves the runtime to it (a new runtime version) and deletes the old one with the machines on it. The synthesized
        name is read from the template of the runtimes stack that `stack_order` wrote, so this comes after the synth. A stage without the provider, or a synth without it, has nothing to compare."""
        m = PROVIDER_ARN_NAME.search(self.outputs(f"{self.prefix}-runtimes").get(INSTANCES_PROVIDER_OUTPUT, ""))
        manifest = json.loads((self.root / "infra" / "cdk.out" / "manifest.json").read_text())
        template_file = (manifest.get("artifacts", {}).get(f"{self.prefix}-runtimes", {}).get("properties") or {}).get("templateFile")
        if not m or not template_file:
            return None
        template = json.loads((self.root / "infra" / "cdk.out" / template_file).read_text())
        names = [r.get("Properties", {}).get("Name") for r in (template.get("Resources") or {}).values() if r.get("Type") == PROVIDER_TYPE]
        return (m.group(1), names[0]) if names and names[0] and names[0] != m.group(1) else None

    def refuse_instances_off(self, st: dict) -> None:
        """A stage that has the Instances part and a setting that resolves to off: removing the part ends every machine and session on the provider, and CloudFormation
        cannot finish it (the security stack deletes the operator role first, then the runtimes update fails). The removal is its own step, so the deploy stops here."""
        if not (st["live"] and not self.compute_instances):
            return
        source = (self.settings_state.get("HAMH_COMPUTE_INSTANCES") or {}).get("source")
        word = f"is {st['setting']}" if source == "explicit" else "is not set and the stage's settings record does not keep it on"
        raise Fail("instances-off", f"the stage has the Instances part (the capacity provider and the second worker runtime) and HAMH_COMPUTE_INSTANCES {word}, which is off. "
                                    "Removing the part ends every machine and session on the provider, so a deploy does not do it; removal is a separate, explicit step, "
                                    'and for now that step is the stage teardown. '
                                    "To deploy this stage as it is, export HAMH_COMPUTE_INSTANCES=on.")

    def find_image(self, tag: str, repo: str | None = None) -> str | None:
        repo = repo or self.repo_name
        doc = self.aws("ecr", "describe-images", "--repository-name", repo, "--image-ids", f"imageTag={tag}",
                       ok_missing=("ImageNotFoundException", "RepositoryNotFoundException"))
        if not doc or not doc.get("imageDetails"):
            return None
        return f"{self.account}.dkr.ecr.{self.region}.amazonaws.com/{repo}@{doc['imageDetails'][0]['imageDigest']}"

    def repo_exists(self, repo: str | None = None) -> bool:
        return self.aws("ecr", "describe-repositories", "--repository-names", repo or self.repo_name,
                        ok_missing=("RepositoryNotFoundException",)) is not None

    def image_tag(self, spec: BinaryImage, metadata: dict) -> str:
        """`<prefix>-<key>`: digests.image_key over the binaries' crate closures and the spec's paths."""
        crates = sorted({d for name, _ in spec.binaries for d in digests.local_crate_closure(metadata, name)})
        # One definition with the guard (digests.worker_image_key): paths an image never reads
        # (digests.image_excluded: engine/catalog, engine/policy and each crate's tests/) stay out of its key.
        return f"{spec.tag_prefix}-" + digests.image_key(self.root, crates, paths=spec.paths)

    def build_binary_image(self, spec: BinaryImage, sha: str, tag: str, extra: dict[str, str] | None = None) -> str:
        """Cross-builds the spec's binaries in one zigbuild, uploads each to builds/out/<binary>/<sha>/, and
        builds hamh-<stage>-<repo>:<tag> on CodeBuild ARM with their SHA-256s."""
        build, upload, image_step = spec.steps
        if extra and "CLINE_SHA256" in extra:
            # The image is built with the SHA-256 of the fork that was settled: the lock's for a present or copied one, the build's own for a source build.
            extra = {**extra, "CLINE_SHA256": self.ensure_fork(sha)["sha256"]}
        repo = f"{self.prefix}-{spec.repo}"
        envs = {"HARNESS_BUCKET": self.bucket, "REPO_URI": f"{self.account}.dkr.ecr.{self.region}.amazonaws.com/{repo}",
                **(extra or {}), "IMAGE_TAG": tag}
        names = tuple(name for name, _ in spec.binaries)
        if names in self.built_sets:
            # Another image of this deploy cross-built and uploaded these binaries already.
            say(f"{spec.name}: reusing {', '.join(names)} from this deploy's cross-build")
        else:
            # The recipe module owns the argv, the remap of CARGO_HOME and the variables that change the compiler's
            # output, so the fake-acp CI step builds the binary this deploy ships the same way.
            cross_env = agentd_build.build_env(self.build_env, target_dir=self.target_dir, profile=self.profile)
            proc = self.run([*self.slot, *self.cargo, *agentd_build.zigbuild_args(names)], env=cross_env, stream=True)
            release = self.target_dir / AGENTD_TARGET / "release"
            missing = [name for name in names if not (release / name).is_file()]
            if proc.returncode != 0 or missing:
                raise Fail(build, f"cargo zigbuild exit {proc.returncode} missing {','.join(missing) or 'none'}")
            self.verify_build(spec.name, {name: release / name for name in names})
            for name in names:
                binary = release / name
                digest = hashlib.sha256(binary.read_bytes()).hexdigest()
                say(f"{name} sha256={digest[:12]}")
                up = self.run([self.aws_bin, "s3", "cp", str(binary), f"s3://{self.bucket}/builds/out/{name}/{sha}/{name}",
                               "--region", self.region, "--only-show-errors"])
                if up.returncode != 0:
                    raise Fail(upload, up.stderr.strip()[-200:])
                self.uploaded[name] = digest
            self.built_sets.add(names)
        for name, env in spec.binaries:
            envs[env] = self.uploaded[name]
        cmd = [self.codebuild, "--buildspec", spec.buildspec, "--stage", self.stage]
        for k, v in envs.items():
            cmd += ["--env", f"{k}={v}"]
        rc, build_id = self.run_codebuild(cmd)
        if rc != 0:
            raise Fail(image_step, f"codebuild-run exit {rc}")
        if not build_id:
            raise Fail(image_step, "codebuild-run printed no build id")
        image = self.find_image(tag, repo)
        if not image:
            raise Fail(image_step, f"no image tagged {tag} after the build")
        self.write_image_record(spec.name, spec.buildspec, repo, tag, image, envs, build_id=build_id,
                                recipe=agentd_build.recipe_digest(self.root, self.profile))
        return image

    def cline_sha256(self) -> str:
        return tomllib.loads((self.root / "engine" / "lock.toml").read_text())["cline"]["binarySha256"]

    def build_image(self, sha: str, tag: str) -> str:
        # The stage's one worker runs any language a prompt names, so its image also carries Go, the JDK and Maven.
        extra = {"CLINE_SHA256": self.cline_sha256(), "LANG_FAMILY": "direct"}
        return self.build_binary_image(WORKER_IMAGE, sha, tag, extra)

    def build_delivery_image(self, sha: str, tag: str) -> str:
        """Uploads the three delivery bootstraps and builds hamh-<stage>-delivery:<tag> on CodeBuild ARM."""
        envs = {"HARNESS_BUCKET": self.bucket, "REPO_URI": self.delivery_uri, "IMAGE_TAG": tag}
        for b in DELIVERY_BINS:
            boot = self.lambda_dir / b / "bootstrap"
            envs[f"{b.upper().replace('-', '_')}_SHA256"] = hashlib.sha256(boot.read_bytes()).hexdigest()
            up = self.run([self.aws_bin, "s3", "cp", str(boot), f"s3://{self.bucket}/builds/out/delivery/{sha}/{b}",
                           "--region", self.region, "--only-show-errors"])
            if up.returncode != 0:
                raise Fail("delivery-upload", up.stderr.strip()[-200:])
        cmd = [self.codebuild, "--buildspec", "images/codebuild/delivery.yml", "--stage", self.stage]
        for k, v in envs.items():
            cmd += ["--env", f"{k}={v}"]
        rc, build_id = self.run_codebuild(cmd)
        if rc != 0:
            raise Fail("delivery-image-build", f"codebuild-run exit {rc}")
        if not build_id:
            raise Fail("delivery-image-build", "codebuild-run printed no build id")
        image = self.find_image(tag, self.delivery_repo)
        if not image:
            raise Fail("delivery-image-build", f"no image tagged {tag} after the build")
        self.write_image_record("delivery", "images/codebuild/delivery.yml", self.delivery_repo, tag, image, envs, build_id=build_id)
        return image

    def resolve_delivery_image(self, sha: str, tag: str, order: list[str], worker_image: str | None) -> str:
        found = self.find_image(tag, self.delivery_repo) if self.repo_exists(self.delivery_repo) else None
        if found:
            say(f"delivery image {tag[:15]} found {found.rsplit(':', 1)[-1][:12]}")
            return found
        stack = f"{self.prefix}-delivery"
        if stack in order and not self.repo_exists(self.delivery_repo):
            say("delivery phase-1: the stage has no delivery repository yet")
            self.deploy_stack(stack, worker_image)
        say(f"delivery image {tag[:15]} missing: building")
        return self.build_delivery_image(sha, tag)

    def expected_images(self, image: str | None) -> dict[str, str | None]:
        """The runtimes this deploy must leave serving `image`: the microVM worker runtime, and with HAMH_COMPUTE_INSTANCES=on the Instances one."""
        out: dict[str, str | None] = {WORKER_IMAGE.runtime: image}
        if self.compute_instances:
            out[INSTANCES_RUNTIME] = image
        return out

    def check_runtimes(self, images: dict[str, str | None]) -> list[dict]:
        """Every runtime's live version against its own deployed image; `images` maps each runtime
        output name (`WorkerPython`) to the image it must serve."""
        checks, bad, sizes = [], [], []
        versions = self.live_versions()
        seen = {v["name"] for v in versions}
        bad += [f"{name}:no-runtime" for name, image in sorted(images.items()) if image and name not in seen]
        for v in versions:
            rid = v["runtimeId"]
            if v["name"] not in images:
                bad.append(f"{rid}:no-deployed-image")
                continue
            if not v.get("endpoint"):
                bad.append(f"{rid}:no-live-endpoint")
                continue
            rt, ep = v["runtime"], v["endpoint"]
            on_instances = v["name"] == INSTANCES_RUNTIME
            c = {"runtime": v["name"], "runtimeId": rid, "liveVersion": ep["liveVersion"], "endpointStatus": ep.get("status"),
                 "status": rt.get("status"), "networkMode": rt.get("networkConfiguration", {}).get("networkMode"),
                 "platformVersion": rt.get("platformVersion"), "size": runtime_size_of(rt),
                 "requireMMDSV2": rt.get("metadataConfiguration", {}).get("requireMMDSV2"),
                 "image": rt.get("agentRuntimeArtifact", {}).get("containerConfiguration", {}).get("containerUri"),
                 # Where the runtime runs and which isolation word its environment carries (agentd refuses to start the engine without the right one).
                 "capacityProvider": (rt.get("capacityProviderConfiguration") or {}).get("capacityProviderArn"),
                 "sandbox": (rt.get("environmentVariables") or {}).get(SANDBOX_VAR),
                 "engineUser": (rt.get("environmentVariables") or {}).get(ENGINE_USER_VAR)}
            checks.append(c)
            # A microVM runtime is in VPC mode with a network of its own; an Instances runtime has no network configuration (its network is the provider's) and names the provider.
            # Issue 774: the microVM runtime runs the stage's platform version (issue 1317: the resolved HAMH_RUNTIME_PLATFORM, else `runtimePlatform` of the entry,
            # V1 when absent); the Instances runtime keeps AgentCore's V1.
            want = {"endpointStatus": "READY", "status": "READY", "networkMode": None if on_instances else "VPC",
                    "platformVersion": "V1" if on_instances else self.platform,
                    "requireMMDSV2": True, "image": images[v["name"]], "sandbox": SANDBOX_WORDS.get(v["name"])}
            if ENGINE_USER_VAR in RUNTIME_WORDS.get(v["name"], {}):
                want["engineUser"] = RUNTIME_WORDS[v["name"]][ENGINE_USER_VAR]
            bad += [f"{rid}:{k}={c[k]}" for k, w in want.items() if c[k] != w]
            # Issue 1418: the microVM runtime runs the stage's size (the resolved HAMH_RUNTIME_SIZE, none unless a size is set); the Instances runtime has none.
            want_size = "none" if on_instances else self.size
            if c["size"] != want_size:
                sizes.append(f"{rid} runs the size {c['size']}, but the stage's {SIZE_SETTING} is {want_size}.")
            if on_instances and not c["capacityProvider"]:
                bad.append(f"{rid}:capacityProvider=None")
            if not on_instances and c["capacityProvider"]:
                bad.append(f"{rid}:capacityProvider={c['capacityProvider']}")
        if not checks and not bad:
            bad.append("no-runtimes")
        if bad:
            raise Fail("runtime-flags", " ".join(bad))
        if sizes:
            # Issue 1418: the size mismatch is a runtime flag, as the platform is; `runtime-size` is the refusal of a size on V1 before any stack change.
            raise Fail("runtime-flags", " ".join(sizes))
        for c in checks:
            where = "capacity-provider" if c["capacityProvider"] else "vpc"
            user = f" {ENGINE_USER_VAR}={c['engineUser']!r}" if ENGINE_USER_VAR in RUNTIME_WORDS.get(c["runtime"], {}) else ""
            say(f"runtime {c['runtimeId']} live={c['liveVersion']} {where}=ok platform={c['platformVersion']} requireMMDSV2=true {SANDBOX_VAR}={c['sandbox']}{user}"
                + ("" if c["capacityProvider"] else f" size={c['size']}"))
        return checks

    def endpoint_state(self, rid: str, name: str) -> dict | None:
        return self.aws("bedrock-agentcore-control", "get-agent-runtime-endpoint", "--agent-runtime-id", rid,
                        "--endpoint-name", name, ok_missing=("ResourceNotFoundException",))

    def wait_runtime_ready(self, rid: str) -> dict:
        """Issue 774: until runtime `rid` is READY (its newest version, as GetAgentRuntime without a version answers). A V2 create or update prepares a snapshot
        and keeps the runtime CREATING or UPDATING for minutes; the wait reads every RUNTIME_READY_POLL_S up to RUNTIME_READY_TIMEOUT_S. A status that ends in
        FAILED, or the time running out, fails the deploy (`runtime-ready`). Returns the READY answer."""
        return self.wait_ready(self.runtime_reader(rid), f"runtime {rid}", rid)

    def runtime_reader(self, rid: str):
        return lambda: self.aws("bedrock-agentcore-control", "get-agent-runtime", "--agent-runtime-id", rid) or {}

    def endpoint_reader(self, rid: str, name: str):
        return lambda: self.endpoint_state(rid, name) or {}

    def wait_ready(self, read, what: str, detail: str) -> dict:
        """Issue 774: `read()` until its `status` is READY (returned), with the bounds of `wait_runtime_ready`; `what` names it in the lines, `detail` in the failure.
        A status that ends in FAILED fails the deploy (`runtime-ready`). An answer without a status (an endpoint that is not there) is returned as it is: the
        caller's check names it."""
        return self.poll_status(read, what, detail, failed_ends_the_deploy=True)

    def wait_while_in_progress(self, read, what: str, detail: str) -> dict:
        """Issue 774 review: `read()` while an operation is in progress (a status of RUNTIME_IN_PROGRESS: CREATING, UPDATING, DELETING), with the bounds of
        `wait_runtime_ready`. READY, a status that ends in FAILED (the last operation failed and none runs now) or any other status is returned, so the update that
        follows can repair the runtime or roll it back; only an operation still in progress when the time runs out fails the deploy (`runtime-ready`)."""
        return self.poll_status(read, what, detail, failed_ends_the_deploy=False)

    def poll_status(self, read, what: str, detail: str, *, failed_ends_the_deploy: bool) -> dict:
        poll = float(os.environ.get("DEPLOY_RUNTIME_POLL_S", RUNTIME_READY_POLL_S))
        limit = float(os.environ.get("DEPLOY_RUNTIME_TIMEOUT_S", RUNTIME_READY_TIMEOUT_S))
        deadline = time.monotonic() + limit
        said = False
        while True:
            doc = read()
            status = doc.get("status")
            if status == "READY" or status is None:
                if said:
                    say(f"{what} READY")
                return doc
            if status.endswith("FAILED"):
                if failed_ends_the_deploy:
                    raise Fail("runtime-ready", f"{detail} {status}")
                say(f"{what} is {status}; no operation is in progress, so the runtimes stack may update it")
                return doc
            if not failed_ends_the_deploy and status not in RUNTIME_IN_PROGRESS:
                return doc
            if time.monotonic() >= deadline:
                raise Fail("runtime-ready", f"{detail} {status} after {limit:g} s")
            if not said:
                say(f"{what} is {status}; waiting for READY (up to {limit:g} s)")
                said = True
                start, reads = time.monotonic(), 0
            reads += 1
            if reads % RUNTIME_PROGRESS_READS == 0:
                # issue 1343: a V2 version took 9 min 8 s to READY on a live stage; a line a minute (at the 10 s poll) says the wait goes on
                say(f"{what} is still {status} after {time.monotonic() - start:.0f} s (read {reads}; up to {limit:g} s)")
            time.sleep(poll)  # nosemgrep: arbitrary-sleep -- bounded poll of an AgentCore status until READY, a failed status or the deadline

    def runtime_ids(self) -> list[str]:
        return [rid for key, rid in sorted(self.outputs(f"{self.prefix}-runtimes").items()) if re.fullmatch(r"(\w+)RuntimeId", key)]

    def wait_runtimes_settled(self) -> None:
        """Issue 774 review: before the deploy changes the runtimes stack, every runtime of it, and its `live` endpoint when it has one, has no operation in
        progress (an update that meets an unfinished operation fails with ConflictException). A runtime or endpoint whose last update FAILED does not stop the
        deploy: a stack update that changes the runtime's configuration (the platform, the image, the worker revision) is what repairs it or rolls it back. A stage without a runtime waits for nothing."""
        for rid in self.runtime_ids():
            self.wait_while_in_progress(self.runtime_reader(rid), f"runtime {rid}", rid)
            self.wait_while_in_progress(self.endpoint_reader(rid, "live"), f"endpoint live on {rid}", f"{rid} live")

    def wait_runtimes_ready(self) -> None:
        """Issue 774: after the runtimes stack, every runtime of it READY, and its `live` endpoint READY when it has one, before the runtime check reads them; a
        status that ends in FAILED fails the deploy (`runtime-ready`). A stage without a runtime waits for nothing."""
        for rid in self.runtime_ids():
            self.wait_runtime_ready(rid)
            self.wait_ready(self.endpoint_reader(rid, "live"), f"endpoint live on {rid}", f"{rid} live")

    def agentcore_write(self, service: str, operation: str, *args: str) -> dict | None:
        """Issue 774: an AgentCore write of the deploy (`<service> <operation> <args>`, always bedrock-agentcore-control) on the runtime that `--agent-runtime-id`
        names. The service and the operation are written out at every call, as with `self.aws`, so the scan of the setup runner policy reads the call
        (scripts/tests/setup_runner_support.py `scan_calls`). A ConflictException (an operation on the runtime is unfinished, as a V2 update is for minutes)
        waits for the runtime READY and tries again after a pause of CONFLICT_PAUSE_S that doubles each time, at most CONFLICT_RETRIES times; then the deploy
        fails (`runtime-conflict`). Any other failure is the call's own, as before."""
        rid = args[args.index("--agent-runtime-id") + 1]
        pause = float(os.environ.get("DEPLOY_CONFLICT_PAUSE_S", CONFLICT_PAUSE_S))
        for attempt in range(CONFLICT_RETRIES + 1):
            try:
                return self.aws(service, operation, *args)
            except Fail as e:
                if CONFLICT_ERROR not in e.detail:
                    raise
                if attempt == CONFLICT_RETRIES:
                    raise Fail("runtime-conflict", f"{rid} {operation} still conflicts after {CONFLICT_RETRIES} retries") from None
                say(f"runtime {rid}: an operation on it is unfinished ({CONFLICT_ERROR}); waiting for READY, then retry")
                self.wait_runtime_ready(rid)
                time.sleep(pause * 2 ** attempt)  # nosemgrep: arbitrary-sleep -- bounded, doubling pause between the retries of a conflicting AgentCore write
        return None

    def wait_endpoint(self, rid: str, name: str, version: str) -> None:
        """Until `name` is READY and serves `version`; a FAILED status or the timeout fails the deploy."""
        poll = float(os.environ.get("DEPLOY_ENDPOINT_POLL_S", "5"))
        deadline = time.monotonic() + float(os.environ.get("DEPLOY_ENDPOINT_TIMEOUT_S", "600"))
        while True:
            ep = self.endpoint_state(rid, name) or {}
            status = ep.get("status") or "absent"
            if status == "READY":
                if ep.get("liveVersion") != version:
                    raise Fail("version-endpoint", f"{rid} {name} serves {ep.get('liveVersion')}")
                return
            if status.endswith("FAILED") or status == "absent" or time.monotonic() >= deadline:
                raise Fail("version-endpoint", f"{rid} {name} {status}")
            time.sleep(poll)

    def pinned_endpoints(self) -> set[str]:
        """The endpoints the RUNNING runs of hamh-<stage>-run are pinned to on the worker runtime (their Run items' runtimeEndpoint)."""
        pins = set()
        for run in self.running_runs():
            key = json.dumps({"PK": {"S": f"RUN#{run}"}, "SK": {"S": "META"}})
            doc = self.aws("dynamodb", "get-item", "--table-name", f"{self.prefix}-harness", "--key", key,
                           "--consistent-read", "--projection-expression", "runtimeEndpoint") or {}
            pinned = doc.get("Item", {}).get("runtimeEndpoint", {}).get("S")
            if pinned:
                pins.add(pinned)
        return pins

    def version_endpoints(self, checks: list[dict]) -> list[dict]:
        """Step 6a: `v<N>` on the worker runtime for the version `live` serves; older `v<M>` pruned. Issue 1247 part B (review): the protocol
        parameter of version N is written first (create-only) when no deploy wrote it, so a plain deploy and the first deploy of a stage record
        every version they make, and a stage last updated without it gets the record of the version it serves."""
        out = []
        protocol = None
        for c in (c for c in checks if c["runtime"] in (*WORKER_RUNTIMES, INSTANCES_RUNTIME)):
            rid, n = c["runtimeId"], c["liveVersion"]
            name = f"v{n}"
            # check_runtimes has held version N to the image this tree builds (the image tag hashes the crate closure of agentd, the harness-protocol
            # crate with its version included), so version N's image protocol is this tree's.
            protocol = protocol or self.tree_protocol()
            slug = RUNTIME_SLUGS[c["runtime"]]
            if self.read_param(PROTOCOL_PARAM.format(stage=self.stage, slug=slug, version=n)) != protocol:
                self.write_protocol(slug, n, protocol)
            listed = self.aws("bedrock-agentcore-control", "list-agent-runtime-endpoints", "--agent-runtime-id", rid) or {}
            names = [e["name"] for e in listed.get("runtimeEndpoints", [])]
            created = name not in names
            if created:
                tags = project_tags(self.owner, self.stage, keep=self.keep_tag_on())
                self.agentcore_write("bedrock-agentcore-control", "create-agent-runtime-endpoint", "--agent-runtime-id", rid,
                                     "--name", name, "--agent-runtime-version", n, "--description",
                                     f"{self.prefix} worker version {n}: runs pinned to it stay on it", "--tags", json.dumps(tags))
            self.wait_endpoint(rid, name, n)
            say(f"endpoint {name} on {rid} serves version {n} ({'created' if created else 'present'})")
            others = sorted(int(m.group(1)) for e in names if e != name and (m := VERSION_ENDPOINT.fullmatch(e)))
            below = [v for v in others if v < int(n)]
            keep = [name] + ([f"v{max(below)}"] if below else [])
            candidates = [f"v{v}" for v in others if f"v{v}" not in keep]
            pinned = self.pinned_endpoints() if candidates else set()
            kept = keep + sorted((e for e in candidates if e in pinned), key=lambda e: -int(e[1:]))
            deleted = [e for e in candidates if e not in pinned]
            for e in deleted:
                self.agentcore_write("bedrock-agentcore-control", "delete-agent-runtime-endpoint", "--agent-runtime-id", rid, "--endpoint-name", e)
                say(f"endpoint {e} deleted (no running run pins it)")
            if kept[1:]:
                say("endpoints kept " + " ".join(kept))
            out.append({"runtime": c["runtime"], "runtimeId": rid, "endpoint": name, "version": n, "created": created,
                        "kept": kept, "deleted": deleted})
        return out

    def write_protocol(self, slug: str, version: str, protocol: str, source: str = "") -> None:
        """Issue 1247 part B: the protocol of the image of runtime version `version`, written once (create-only) and tagged; a parameter that exists keeps
        its value (a rerun of the same version), and one that holds another protocol stops the deploy, because a version's image never changes. Issue 1383:
        `source` says where a protocol the deploy did not build came from (the guard learned it from the records of the runs' workers)."""
        name = PROTOCOL_PARAM.format(stage=self.stage, slug=slug, version=version)
        written = self.aws("ssm", "put-parameter", "--name", name, "--value", protocol, "--type", "String", ok_missing=("ParameterAlreadyExists",))
        if written is None:
            held = self.read_param(name)
            if held != protocol:
                raise Fail("protocol", f"{name} holds {held}, and " + (source or f"this deploy built version {version} with protocol {protocol}"))
        self.tag_param(name)
        say(f"worker protocol {protocol} recorded for version {version} ({name})")

    def make_version_before_live(self, moved: dict[str, tuple[str, str]]) -> None:
        """Issue 1247 part B (design (c), step 3), between the two passes of `deploy_runtimes` under `--allow-active-runs`: for each runtime whose new version
        `moved` names (output name -> (runtime id, version)), already READY, the deploy writes the version's protocol parameter and makes `v<N>` READY on it,
        so every first session pins a `v<N>` whose protocol is recorded; pass 2 then moves `live`."""
        protocol = self.tree_protocol()
        for name, (rid, made) in sorted(moved.items()):
            if name not in RUNTIME_SLUGS:
                continue
            self.write_protocol(RUNTIME_SLUGS[name], made, protocol)
            vname = f"v{made}"
            if self.endpoint_state(rid, vname) is None:
                self.agentcore_write("bedrock-agentcore-control", "create-agent-runtime-endpoint", "--agent-runtime-id", rid, "--name", vname,
                                     "--agent-runtime-version", made, "--description",
                                     f"{self.prefix} worker version {made}: runs pinned to it stay on it", "--tags",
                                     json.dumps(project_tags(self.owner, self.stage)))
            self.wait_endpoint(rid, vname, made)
            say(f"endpoint {vname} on {rid} serves version {made} before live moves to it")

    def wait_version_ready(self, rid: str, version: str, was: str) -> dict:
        """Issue 1343: until version `version` of runtime `rid` reads READY (GetAgentRuntime of that version), with the bounds of `wait_runtime_ready`. A status
        that ends in FAILED, or the time running out, prints one sentence (the runtime, the version, its status, the version `live` still serves, the next
        step) and fails the deploy (`runtime-ready`). `was` is the version `live` serves, `none` for a runtime without `live`."""
        read = lambda: self.aws("bedrock-agentcore-control", "get-agent-runtime", "--agent-runtime-id", rid, "--agent-runtime-version", version) or {}  # noqa: E731
        try:
            return self.poll_status(read, f"runtime {rid}", rid, failed_ends_the_deploy=True)
        except Fail as e:
            if e.step != "runtime-ready":
                raise
            status = e.detail[len(rid):].strip()
            serves = "the runtime does not have yet" if was == "none" else f"still serves version {was}"
            runs = "no run starts on this runtime until it has live" if was == "none" else f"runs keep starting on version {was}"
            if status.endswith("FAILED"):
                # The retry words of the person who started the deploy: under the lock that setup holds (`lock_caller`, the token `./setup.sh --update` gives
                # on its runner and on this machine) that person runs setup, which has no --bump-worker-version; the settings record still says `deploying`,
                # so the next update deploys again. A deploy run by hand took its own lock and keeps the scripts/deploy.sh words.
                retry = ("fix the cause, then run ./setup.sh --update again: the stage's record says this deploy did not finish, so setup deploys again"
                         if self.lock_caller else
                         "fix the cause and deploy again, or deploy with --bump-worker-version (scripts/deploy.sh) to retry with nothing changed")
                say(f"runtime {rid} version {version} is {status}, so this deploy did not move live, which {serves}. Read why with aws bedrock-agentcore-control "
                    f"get-agent-runtime --agent-runtime-id {rid} --agent-runtime-version {version}, {retry}; {runs}.")
            else:
                say(f"runtime {rid} version {version} is still {status}, so this deploy did not move live, which {serves}. "
                    f"Deploy again once it reads READY; {runs}.")
            raise

    def deploy_runtimes(self, stack: str, image: str, versioning: bool) -> None:
        """Issue 1343: the runtimes stack with a worker image, in two passes, so `live` never moves to a version that is not READY (AgentCore refuses that with
        a 409, and CloudFormation cannot roll the stack back while the version is UPDATING). Pass 1 holds each runtime's `live` where it is (the context
        liveVersions: the version it serves, `none` for a runtime without `live`, which leaves the endpoint out). Each runtime whose version the stack made
        differs from the held one is waited for READY on that version (`wait_version_ready`); under `--allow-active-runs` its protocol parameter and `v<N>`
        follow (`make_version_before_live`). Pass 2, only when a runtime has a new version, pins `live` to it. A deploy that makes no new version runs once."""
        before = {v["name"]: v["endpoint"]["liveVersion"] for v in self.live_versions() if v.get("endpoint")}
        held = {name: before.get(name, "none") for name in sorted({*self.expected_images(image), *before})}
        self.hold_live = held
        try:
            self.deploy_stack(stack, image, ready=False)
        finally:
            self.hold_live = {}
        outputs = self.outputs(stack)
        moved: dict[str, tuple[str, str]] = {}
        for key, rid in sorted(outputs.items()):
            m = re.fullmatch(r"(\w+)RuntimeId", key)
            if not m:
                continue
            name = m.group(1)
            was = held.get(name, "none")
            made = outputs.get(f"{name}Version") or (self.endpoint_state(rid, "DEFAULT") or {}).get("liveVersion")
            if made and made != was:
                self.wait_version_ready(rid, made, was)
                say(f"runtime {rid} version {made} READY; " + ("live is made on it (the runtime had no live endpoint)" if was == "none"
                                                                 else f"live moves to it from version {was}"))
                moved[name] = (rid, made)
            else:
                self.wait_runtime_ready(rid)
            self.wait_ready(self.endpoint_reader(rid, "live"), f"endpoint live on {rid}", f"{rid} live")
        if not moved:
            return
        if versioning:
            self.make_version_before_live(moved)
        self.hold_live = {**held, **{name: made for name, (_, made) in moved.items()}}
        try:
            self.deploy_stack(stack, image)
        finally:
            self.hold_live = {}

    def template_hashes(self) -> dict[str, str | None]:
        out = {}
        for n in digests.STACK_NAMES:
            doc = self.aws("cloudformation", "get-template", "--stack-name", f"{self.prefix}-{n}", "--template-stage", "Original",
                           ok_missing=("does not exist",))
            out[n] = digests.template_hash(doc["TemplateBody"]) if doc else None
        return out

    def asl_versions(self) -> dict[str, str]:
        return {k: v for k, v in self.outputs(f"{self.prefix}-orchestration").items() if k.endswith("StateMachineVersionArn")}

    def report_gomod_store(self) -> dict:
        """Say whether the stage's Go module store holds anything (see step 7a of the module docstring). A report, never a failure."""
        bucket = f"{self.prefix}-gomod-{self.account}"
        check = gomod_store.check_command(self.stage)
        try:
            doc = self.aws("s3api", "list-objects-v2", "--bucket", bucket, "--expected-bucket-owner", self.account, "--max-items", "1")
        except Fail as exc:
            print(f"GOMOD-STORE UNKNOWN stage={self.stage} bucket={bucket}: the store could not be read ({exc}); look at it with: {check}", flush=True)
            return {"bucket": bucket, "state": "unknown"}
        if (doc or {}).get("Contents"):
            print(f"GOMOD-STORE OK stage={self.stage} bucket={bucket} holds objects; audit it with: {check}", flush=True)
            return {"bucket": bucket, "state": "filled"}
        print(f"GOMOD-STORE EMPTY stage={self.stage} bucket={bucket}: The deploy leaves this S3 bucket for Go modules (libraries) empty. "
              f"While it is empty, every Go module download in a run fails with HTTP 404; runs in other languages do not use it. "
              f"On a machine with Go, you fill it once with {gomod_store.fill_command(self.stage)} and check it with {check}", flush=True)
        return {"bucket": bucket, "state": "empty"}

    def invocation_logging(self) -> dict:
        """Home-Region model invocation logging is enabled only for
        an `enable-and-restore` entry (acct-a01), only when it is unset, and only after the prior state is
        written to SSM /hamh/<stage>/invocation-logging-prior (never overwritten; teardown.sh restores it).
        A `read-only` entry (ham-acct-b02) is read and recorded, never written; a destination that is set is
        read and never overwritten. The outcome goes into the deploy record."""
        group = f"/hamh/{self.stage}/bedrock-invocations"
        cur = (self.aws("bedrock", "get-model-invocation-logging-configuration") or {}).get("loggingConfig")
        if cur:
            existing = (cur.get("cloudWatchConfig") or {}).get("logGroupName") or (cur.get("s3Config") or {}).get("bucketName")
            if existing == group:
                say(f"invocation logging already ours: {group}")
                return {"outcome": "ours", "logGroup": group}
            say(f"invocation logging points at {existing}; not overwritten")
            return {"outcome": "foreign", "logGroup": existing}
        if self.target.invocation_logging == "read-only":
            say(f"invocation logging unset; {self.profile} is read-only (never written)")
            return {"outcome": "unset-read-only", "logGroup": None}
        prior = PRIOR_LOGGING_PARAM.format(stage=self.stage)
        if self.aws("ssm", "get-parameter", "--name", prior, ok_missing=("ParameterNotFound",)):
            say(f"invocation logging prior state already recorded at {prior}")
        else:
            self.put_param(prior, json.dumps({"loggingConfig": None}), overwrite=False)
            say(f"invocation logging prior state (unset) recorded at {prior}")
        config = {
            "cloudWatchConfig": {"logGroupName": group, "roleArn": f"arn:aws:iam::{self.account}:role/{self.prefix}-bedrock-logging"},
            "textDataDeliveryEnabled": True, "imageDataDeliveryEnabled": False,
            "embeddingDataDeliveryEnabled": False, "videoDataDeliveryEnabled": False,
        }
        self.aws("bedrock", "put-model-invocation-logging-configuration", "--logging-config", json.dumps(config))
        got = (self.aws("bedrock", "get-model-invocation-logging-configuration") or {}).get("loggingConfig") or {}
        if (got.get("cloudWatchConfig") or {}).get("logGroupName") != group:
            raise Fail("invocation-logging", "the configuration did not take")
        say(f"invocation logging enabled: {group}")
        return {"outcome": "enabled", "logGroup": group, "prior": None}

    def keep_step(self) -> dict:
        """Step 6c: for an entry with role test, the stage's resources that no code of this repository creates (the runtime log groups, the AgentCore
        managed-instance groups, the DNS query logging configuration and the other children the services make) get the keep tag through scripts/keep_tag.py:
        `apply --stage <stage>`, then `verify --stage <stage>`. The tool gets the entry's profile, the account file the entry came from and this deploy's aws
        program, and no KEEP_REGION, so it works on the same entry, account and Region. A non-zero exit of either call fails the deploy before the digests, so
        the next deploy runs the step again. An entry of another role runs nothing and says nothing; HAMH_KEEP_TAG off runs nothing and says so."""
        if self.target.role != "test":
            return {"state": "not-test"}
        if not self.keep_tag_on():
            say(f"keep tag: the keep step did not run: {KEEP_SETTING} is off for this stage")
            return {"state": "off"}
        env = dict(self.env, HAMH_AWS_PROFILE=self.profile, **{aws_target.FILE_HOOK: self.accounts_path}, KEEP_AWS_BIN=self.aws_bin)
        env.pop("KEEP_REGION", None)
        out = {"state": "applied"}
        for mode in ("apply", "verify"):
            proc = self.run([sys.executable, "-B", self.keep_tool, mode, "--stage", self.stage], env=env)
            lines = [ln for ln in (proc.stdout + proc.stderr).splitlines() if ln.strip()]
            for ln in lines:
                say(f"keep tag: {ln}")
            last = lines[-1].strip() if lines else "(no output)"
            if proc.returncode != 0:
                raise Fail("keep-tag", f"{mode} exited {proc.returncode}: {last}")
            out[mode] = last
        return out

    def running_runs(self) -> list[str]:
        """Names of the RUNNING executions of hamh-<stage>-run (one per run, named by the run id)."""
        arn = f"arn:aws:states:{self.region}:{self.account}:stateMachine:{self.prefix}-run"
        doc = self.aws("stepfunctions", "list-executions", "--state-machine-arn", arn, "--status-filter", "RUNNING",
                       ok_missing=("StateMachineDoesNotExist",))
        return sorted(e["name"] for e in (doc or {}).get("executions", []))

    def guard(self, report: bool = False) -> None:
        """Every run pins the worker runtime version it started on; a new version waits.: under a caller's lock that lets the stage start runs (the line
        `starts=yes`) a run can start at any moment of the deploy, so a look that finds no run decides nothing: the new version is refused (`new-runs`, wait=no).
        The read of a stopped session's storage is the state `Recover` of the run's own execution, and the decision after it is made in that
        execution too. A run whose session is being read back is a running run: the guard refuses a new worker runtime version until it ends.
        Issue 1247: with `report` (the deploy's own asks; `--check-guard` leaves it off) the guard first prints one `deploy: run <id> ...` line per running run,
        the first 20, saying what a new version would do to its pin (runtime_pins.py), then refuses as before."""
        if self.lock_starts:
            raise Fail("new-runs", "this deploy would make a new worker runtime version, and the update lets the stage start runs while it deploys (the deploy lock says "
                       "starts=yes): a run that starts during the deploy would be pinned to a runtime version that goes.",
                       action="Run ./setup.sh --update --wait-for-runs MINUTES instead: the stage then starts no new runs, and the update waits for the active ones.")
        # The switch is read with the plain update's value as its default: a caller that predates it (a reader of the guard that carries only
        # `running_runs`, `lock_starts` and `prefix`) gets the plain refusal.
        if getattr(self, "allow_active", False):
            # Issue 1247 part B: the rule of "What the guard's refusal becomes" (the design of issue 1247); the plain update keeps the refusal below. The `new-runs`
            # refusal above stays until the default flips after the maintainers' live check (the design drops it then).
            self.guard_active(report)
            return
        runs = self.running_runs()
        if runs:
            if report:
                self.report_pins(runs)
            shown = " ".join(runs[:20]) + (f" (+{len(runs) - 20} more)" if len(runs) > 20 else "")
            raise Fail("guard", f"{len(runs)} running run(s) on {self.prefix}-run pin the worker runtime: {shown}",
                       action="Wait until they end, then deploy again.")

    def run_pin(self, run: str) -> tuple[str | None, str | None, str | None]:
        """Issue 1247: the pin of a RUNNING run, from its Run item (consistent read): runtimeEndpoint, runtimeVersion and imageProtocol (None for a member it
        lacks). A read that fails raises Fail or ValueError."""
        key = json.dumps({"PK": {"S": f"RUN#{run}"}, "SK": {"S": "META"}})
        doc = self.aws("dynamodb", "get-item", "--table-name", f"{self.prefix}-harness", "--key", key,
                       "--consistent-read", "--projection-expression", "runtimeEndpoint, runtimeVersion, imageProtocol")
        endpoint, version = runtime_pins.pin_of(doc)
        member = ((doc or {}).get("Item") or {}).get("imageProtocol")
        protocol = member.get("S") if isinstance(member, dict) else None
        if member is not None and not isinstance(protocol, str):
            raise ValueError("imageProtocol is no string")
        return endpoint, version, protocol

    def run_runtime(self, run: str) -> str:
        """Review of issue 1247 part B: the output name of the worker runtime a RUNNING run's sessions use, from its Agent item (consistent read): the
        Instances runtime for `compute` = instances, else the microVM runtime (an item written before the member, or no item yet: start-session pins
        a microVM run on the microVM runtime). A read that fails raises Fail or ValueError, and the caller refuses as for its Run item."""
        key = json.dumps({"PK": {"S": f"RUN#{run}"}, "SK": {"S": "AGENT#direct"}})
        doc = self.aws("dynamodb", "get-item", "--table-name", f"{self.prefix}-harness", "--key", key,
                       "--consistent-read", "--projection-expression", "compute") or {}
        if not isinstance(doc, dict) or not isinstance(doc.get("Item", {}), dict):
            raise ValueError("the Agent item is no object")
        member = (doc.get("Item") or {}).get("compute")
        word = member.get("S") if isinstance(member, dict) else None
        if member is not None and not isinstance(word, str):
            raise ValueError("compute is no string")
        return INSTANCES_RUNTIME if word == "instances" else WORKER_IMAGE.runtime

    def tree_protocol(self) -> str:
        """Issue 1247: the protocol version of the worker image this tree builds, the `version` of crates/harness-protocol/Cargo.toml."""
        path = self.root / "crates" / "harness-protocol" / "Cargo.toml"
        try:
            m = re.search(r'(?m)^version\s*=\s*"([^"]+)"', path.read_text(encoding="utf-8"))
        except OSError:
            m = None
        if not m or not PROTOCOL_WORD.fullmatch(m.group(1)):
            raise Fail("protocol", f"{path.relative_to(self.root)} names no protocol version of the form N.N.N")
        return m.group(1)

    def image_kept(self, rid: str, version: str) -> bool:
        """Issue 1247: whether the image of runtime version `version` is still in the worker image repository (KEEP_IMAGES of infra/lib/stacks/runtimes.ts
        keeps the newest 30). A version whose image cannot be named counts as kept: AgentCore serves it until a read says otherwise."""
        rt = self.aws("bedrock-agentcore-control", "get-agent-runtime", "--agent-runtime-id", rid, "--agent-runtime-version", version,
                      ok_missing=("ResourceNotFoundException",)) or {}
        uri = ((rt.get("agentRuntimeArtifact") or {}).get("containerConfiguration") or {}).get("containerUri") or ""
        if "@" not in uri:
            return True
        repo, digest = uri.split("/", 1)[-1].split("@", 1)
        doc = self.aws("ecr", "describe-images", "--repository-name", repo, "--image-ids", f"imageDigest={digest}",
                       ok_missing=("ImageNotFoundException", "RepositoryNotFoundException"))
        return bool(doc and doc.get("imageDetails"))

    def guard_active(self, report: bool) -> None:
        """Issue 1247 part B: the guard of `--allow-active-runs` ("What the guard's refusal becomes" of the design of issue 1247). It reads every RUNNING run's pin and
        refuses only where a running run would be broken: its Run item cannot be read (`pin-unknown`, wait=no: the deploy cannot tell which endpoint to keep);
        it is pinned to a `v<N>` whose image is gone from the repository, whose image protocol is not recorded and cannot be learned, older than the oldest the
        services answer, or newer than the protocol of the tree this deploy builds (the deploy would roll the services back below it): wait=yes. Every other run
        is kept, and with `report` each gets its line. The `new-runs` refusal of a lock with `starts=yes` comes before this rule and stays until the default flips.
        Issue 1383: a `v<N>` pin whose Run item records no protocol (a run of a release before the record, 5.54) gets the protocol of its version from the
        stage's records (`learn_protocols`). Every run is judged before the guard refuses, and the refusal names each run it cannot serve with its pin and the
        reason (`runtime_pins.refusal`). The guard only reads: a protocol it learned from a worker's records is kept in `learned_protocols`, which the deploy
        writes create-only before `live` moves (`record_learned_protocols`); `--check-guard` and the dry run of setup write nothing."""
        runs = self.running_runs()
        mine = self.tree_protocol() if runs else ""
        outputs = self.outputs(f"{self.prefix}-runtimes") if runs else {}
        pins = []
        for run in runs:
            try:
                endpoint, version, protocol = self.run_pin(run)
                pinned = runtime_pins.VERSION_ENDPOINT.fullmatch(endpoint or "")
                # Review of issue 1247 part B: a pinned image is judged on the runtime the run uses (its Agent item's `compute`), never on the other one.
                runtime = self.run_runtime(run) if pinned else ""
            except (Fail, ValueError) as e:
                raise Fail("pin-unknown", runtime_pins.unread_line(run, e.detail if isinstance(e, Fail) else str(e)),
                           action="Deploy again when the Run item can be read.") from None
            pins.append((run, endpoint, version, protocol, runtime, pinned.group(1) if pinned else ""))
        learned = self.learn_protocols(pins)
        refused, lines, kept_images = [], [], {}
        for run, endpoint, version, protocol, runtime, n in pins:
            why = None
            if n:
                if not protocol:
                    protocol, why, _ = learned[(runtime, n)]
                rid = outputs.get(f"{runtime}RuntimeId")
                if why:
                    pass
                elif older_protocol(protocol, OLDEST_PROTOCOL):
                    why = runtime_pins.reason_older(protocol, OLDEST_PROTOCOL)
                elif older_protocol(mine, protocol):
                    why = runtime_pins.reason_newer(protocol, mine)
                elif rid and not self.image_kept_once(kept_images, rid, n):
                    why = runtime_pins.reason_image_gone(n)
            if why:
                refused.append((run, endpoint, why))
                lines.append(runtime_pins.refused_line(run, endpoint, why))
            else:
                lines.append(runtime_pins.pin_line(run, endpoint, version, protocol))
        if report:
            for (runtime, n), (protocol, why, where) in sorted(learned.items()):
                if protocol and not why:
                    say(runtime_pins.learned_line(f"v{n}", runtime, protocol, where))
            for line in lines[:runtime_pins.SHOWN]:
                say(line)
            if len(runs) > runtime_pins.SHOWN:
                say(runtime_pins.more_line(len(runs) - runtime_pins.SHOWN))
        if refused:
            raise Fail("guard", runtime_pins.refusal(refused))
        self.learned_protocols = {key: protocol for key, (protocol, why, where) in learned.items() if protocol and not why and where != PARAMETER_SOURCE}
    def image_kept_once(self, seen: dict, rid: str, version: str) -> bool:
        """`image_kept`, asked once per runtime version of a guard: many runs pin one version."""
        if (rid, version) not in seen:
            seen[(rid, version)] = self.image_kept(rid, version)
        return seen[(rid, version)]

    def learn_protocols(self, pins: list[tuple]) -> dict[tuple[str, str], tuple[str | None, str | None, str]]:
        """Issue 1383: the protocol of each worker runtime version `v<N>` that a running run pins while its Run item records none, by (runtime output name, N):
        (protocol, None, where it was found), or (None, the reason, "") when it cannot be learned. In this order: the parameter /hamh/<stage>/<slug>-protocol/v<N>
        (the one run-session reads, `PARAMETER_SOURCE`); else the records the worker of each such run wrote (`run_worker_protocols`). A version's image never
        changes, so one protocol covers every run pinned to it, and the records of those runs must agree: two that differ, or none, leave it unlearned. Never
        from the settings record, a release number, the image tag or the image label. Reads only."""
        groups: dict[tuple[str, str], list[str]] = {}
        for run, _endpoint, _version, protocol, runtime, n in pins:
            if n and not protocol:
                groups.setdefault((runtime, n), []).append(run)
        out: dict[tuple[str, str], tuple[str | None, str | None, str]] = {}
        for (runtime, n), runs in sorted(groups.items()):
            slug = RUNTIME_SLUGS.get(runtime)
            held = self.read_param(PROTOCOL_PARAM.format(stage=self.stage, slug=slug, version=n)) if slug else None
            if held and PROTOCOL_WORD.fullmatch(held):
                out[(runtime, n)] = (held, None, PARAMETER_SOURCE)
                continue
            found: dict[str, list[str]] = {}
            try:
                for run in runs:
                    for protocol, kind in self.run_worker_protocols(run):
                        found.setdefault(protocol, []).append(kind)
            except Fail as e:
                out[(runtime, n)] = (None, runtime_pins.reason_unread(e.detail), "")
                continue
            if len(found) > 1:
                out[(runtime, n)] = (None, runtime_pins.reason_disagree(f"v{n}", sorted(found, key=protocol_order)), "")
            elif found:
                ((protocol, kinds),) = found.items()
                out[(runtime, n)] = (protocol, None, f"{len(kinds)} record(s) of its runs' workers ({', '.join(sorted(set(kinds)))})")
            else:
                out[(runtime, n)] = (None, runtime_pins.reason_not_recorded(), "")
        return out
    def run_worker_protocols(self, run: str) -> list[tuple[str, str]]:
        """Issue 1383: (protocol, kind) of each record the worker of `run` wrote into the stage bucket that names its own protocol: `versions.protocol` of the
        `summary.json` of each ended session (kind `summary.json`) and `protocol` of the header of the first transcript chunk (kind `transcript`). One listing of
        the run's turns (s3:ListBucket) and one download per record (s3:GetObject under runs/); an object larger than RECORD_MAX_BYTES and one of another shape
        are left out. A read that fails raises Fail(`records`)."""
        prefix = RUN_TURNS_PREFIX.format(run=run)
        try:
            doc = self.aws("s3api", "list-objects-v2", "--bucket", self.bucket, "--prefix", prefix, "--expected-bucket-owner", self.account) or {}
        except Fail as e:
            raise Fail("records", e.detail) from None
        rows = doc.get("Contents") if isinstance(doc, dict) else None
        contents = [o for o in (rows if isinstance(rows, list) else []) if isinstance(o, dict) and isinstance(o.get("Key"), str)]
        summary_key = re.compile(re.escape(prefix) + r"([1-9][0-9]*)/summary\.json")
        chunk_key = re.compile(re.escape(prefix) + r"1/transcript/[0-9]{12}\.ndjson\.gz")
        summaries = sorted((o for o in contents if summary_key.fullmatch(o["Key"])), key=lambda o: int(summary_key.fullmatch(o["Key"]).group(1)))
        chunks = sorted((o for o in contents if chunk_key.fullmatch(o["Key"])), key=lambda o: o["Key"])
        out = []
        for kind, obj in [*(("summary.json", o) for o in summaries[:RECORD_TURNS]), *(("transcript", o) for o in chunks[:1])]:
            size = obj.get("Size")
            if not isinstance(size, int) or size > RECORD_MAX_BYTES:
                continue
            body = self.s3_bytes(obj["Key"])
            protocol = summary_protocol(body, run) if kind == "summary.json" else chunk_protocol(body)
            if protocol:
                out.append((protocol, kind))
        return out

    def s3_bytes(self, key: str) -> bytes:
        """Issue 1383: the bytes of a small object of the stage bucket (`s3 cp` into a private temporary folder). A read that fails raises Fail(`records`)."""
        with tempfile.TemporaryDirectory(prefix="deploy-records-") as work:
            dest = Path(work) / "object"
            proc = self.run([self.aws_bin, "s3", "cp", f"s3://{self.bucket}/{key}", str(dest), "--region", self.region, "--only-show-errors"])
            if proc.returncode != 0 or not dest.is_file():
                last = proc.stderr.strip().splitlines()[-1] if proc.stderr.strip() else f"exit {proc.returncode}"
                raise Fail("records", f"s3 cp: {last}")
            return dest.read_bytes()

    def record_learned_protocols(self) -> None:
        """Issue 1383: the protocol the guard learned for each `v<N>` from the records of its runs' workers, written create-only as the parameter of that version
        (`write_protocol`) after every check that can refuse and before the first stack change, so before `live` moves. run-session then answers those runs
        with that row and records it on each Run item (`session_image`)."""
        for (runtime, n), protocol in sorted(getattr(self, "learned_protocols", {}).items()):
            self.write_protocol(RUNTIME_SLUGS[runtime], n, protocol, source=f"the records of the workers of the runs on v{n} name {protocol}")

    def report_pins(self, runs: list[str]) -> None:
        """Issue 1247: one `deploy: run <id> ...` line per running run (the first runtime_pins.SHOWN) from its Run item's runtimeEndpoint and runtimeVersion,
        read like `pinned_endpoints`; a read that fails is that run's line with the pin unknown, never a failure. A report only: the guard refuses after it."""
        for run in runs[:runtime_pins.SHOWN]:
            key = json.dumps({"PK": {"S": f"RUN#{run}"}, "SK": {"S": "META"}})
            try:
                doc = self.aws("dynamodb", "get-item", "--table-name", f"{self.prefix}-harness", "--key", key,
                               "--consistent-read", "--projection-expression", "runtimeEndpoint, runtimeVersion")
                say(runtime_pins.pin_line(run, *runtime_pins.pin_of(doc)))
            except (Fail, ValueError) as e:
                say(runtime_pins.unread_line(run, e.detail if isinstance(e, Fail) else str(e)))
        if len(runs) > runtime_pins.SHOWN:
            say(runtime_pins.more_line(len(runs) - runtime_pins.SHOWN))

    def report_config_record(self) -> None:
        """Says when the account file in use is not the one the stage's earlier deploy recorded (SSM /hamh/<stage>/deployment-config-digest,
        `committed` or a SHA-256). A report, never a failure: a changed file can be intended, and nothing below depends on the earlier value."""
        name = f"/hamh/{self.stage}/deployment-config-digest"
        doc = self.aws("ssm", "get-parameter", "--name", name, ok_missing=("ParameterNotFound",))
        earlier = ((doc or {}).get("Parameter") or {}).get("Value") or None
        where = "the committed accounts.json" if self.config_digest == "committed" else f"HAMH_ACCOUNTS_FILE={aws_target.env_get(aws_target.FILE_HOOK)}"
        say(f"deployment config {self.config_digest[:12]} ({where})")
        if earlier and earlier != self.config_digest:
            say(f"deployment config {self.config_digest[:12]} differs from the earlier record {earlier[:12]} of stage {self.stage}: "
                f"the account file in use is not the one the last deploy recorded in {name}")

    def print_settings(self) -> None:
        """--print-settings: the resolution of the stage settings alone, read-only. It checks the caller's account, then resolves every setting from
        the record, or from the live stage when it has no record, and prints the DEPLOY-SETTING lines; a reader that fails, the Instances refusal and a change
        that needs consent, and a runtime size on V1, raise their refusal as a deploy would. It writes nothing: no record, no lock, no stack call, no build, no deploy record. Its AWS calls
        are reads: sts get-caller-identity, ssm get-parameter (the record), cloudformation get-template (each stack) and describe-stacks (the runtimes
        stack, and every stack but the network stack for the keep tag), and bedrock-agentcore-control get-agent-runtime-endpoint and get-agent-runtime (the live worker runtime, for the tool layer)."""
        self.check_account(operator=False)
        consent = self.settle_settings()
        # Issue 1418: a size on V1 is refused here as the deploy refuses it.
        self.refuse_size_on_v1()
        self.refuse_test_switch()
        self.refuse_work_tree()
        self.refuse_instances_off(self.compute_instances_state())
        self.require_consent(consent)

    def check_guard(self) -> str:
        self.check_account()
        self.guard()
        # Issue 1247: under --allow-active-runs the guard passes with runs active; the answer counts them.
        running = len(self.running_runs()) if self.allow_active else 0
        return f"DEPLOY-GUARD PASS stage={self.stage} running={running}"

    def put_param(self, name: str, value: str, overwrite: bool = True) -> None:
        self.aws("ssm", "put-parameter", "--name", name, "--value", value, "--type", "String",
                 *(["--overwrite"] if overwrite else []))
        self.tag_param(name)

    def tag_param(self, name: str, env: dict | None = None) -> None:
        keep = [f"Key={KEEP_TAG_KEY},Value={KEEP_TAG_VALUE}"] if self.keep_tag_on() else []
        self.aws("ssm", "add-tags-to-resource", "--resource-type", "Parameter", "--resource-id", name, "--tags",
                 f"Key=project,Value={PROJECT}", f"Key=stage,Value={self.stage}",
                 f"Key=owner,Value={self.owner}", "Key=managed-by,Value=deploy.sh", *keep, env=env)

    # ---- issue 1329, part c: the copy of the deploy lock in the harness table ---------------------------------------------------------------------

    def table_name(self) -> str:
        return f"{self.prefix}-harness"

    def lock_put(self, value: str, *, create: bool, take: bool = False, env: dict | None = None) -> dict | None:
        """The one writer of the lock parameter: a put (create-only with `create`, else with `--overwrite`) and then the copy of what SSM holds into the lock item
        (`copy_lock_to_item`; a create puts the item with the condition of a take). None when a create found the name taken (ParameterAlreadyExists). With `take`
        (the take of the lock) a copy that failed raises LockCopyFailed, so the take can undo itself; after any other write it is said in one line, as a failed
        write of the parameter is at that site."""
        put = ("ssm", "put-parameter", "--name", self.lock_name(), "--value", value, "--type", "String")
        if create:
            doc = self.aws(*put, ok_missing=("ParameterAlreadyExists",), env=env)
            if doc is None:
                return None
        else:
            doc = self.aws(*put, "--overwrite", env=env)
        try:
            self.copy_lock_to_item(take=create, env=env)
        except LockCopyFailed as e:
            if take:
                raise
            say(f"the write of the deploy lock {self.lock_name()} went through, and its copy in the lock item of {self.table_name()} was not made ({e}); the next "
                "write of the lock copies it again")
        return doc

    def read_lock_doc(self, env: dict | None = None) -> dict | None:
        """The Parameter of the GetParameter answer of the lock (Value, Version, LastModifiedDate), None when there is none."""
        doc = self.aws("ssm", "get-parameter", "--name", self.lock_name(), ok_missing=("ParameterNotFound",), env=env)
        return (doc or {}).get("Parameter") or None

    def item_call(self, *args: str, env: dict | None = None) -> subprocess.CompletedProcess:
        """One DynamoDB call on the lock item (`args` start with the service and the operation); a call that gets no answer within LOCK_ITEM_TIMEOUT_S raises
        LockCopyFailed: its outcome is unknown."""
        try:
            return self.run([self.aws_bin, *args, "--table-name", self.table_name(), "--region", self.region, "--output", "json"], env=env, timeout=LOCK_ITEM_TIMEOUT_S)
        except subprocess.TimeoutExpired:
            raise LockCopyFailed(f"{' '.join(args[:2])} got no answer within {LOCK_ITEM_TIMEOUT_S} s") from None

    def copy_lock_soft(self) -> None:
        """`copy_lock_to_item` where a failure is said in one line and changes nothing else: once when a deploy starts under the caller's lock, and right after the
        data stack is up (the table of a fresh stage exists from then on), before the control stack."""
        try:
            self.copy_lock_to_item()
        except LockCopyFailed as e:
            say(f"the copy of the deploy lock {self.lock_name()} in the lock item of {self.table_name()} was not made ({e}); the next write of the lock copies it again")

    def copy_lock_to_item(self, *, take: bool = False, env: dict | None = None) -> str:
        """Reads the lock parameter back and puts the lock item from that answer: its text, the whole seconds of SSM's LastModifiedDate (never this machine's
        clock), its Version and the value of its token line. A read-back that finds no parameter puts nothing (`absent`). The put of a take replaces a copy of
        another acquisition (LOCK_ITEM_TAKE); every other put replaces only an older copy of the same acquisition (LOCK_ITEM_KEEP); in both, a copy whose Version or write
        time is later is the newer one. ConditionalCheckFailedException
        means a newer copy is there and counts as done (`newer`). A table that does not exist (a stage before its data stack) is skipped with one line (`no-table`).
        Any other failure, and a call without an answer in time, raises LockCopyFailed."""
        try:
            held = self.read_lock_doc(env=env)
        except Fail as e:
            raise LockCopyFailed(f"the read-back of the lock failed: {e.detail or e}") from None
        if held is None:
            return "absent"
        text = held.get("Value") or ""
        version = held.get("Version")
        written = lock_written_epoch(held.get("LastModifiedDate"))
        if not isinstance(version, int) or isinstance(version, bool) or written is None:
            raise LockCopyFailed("the read-back of the lock named no version or no write time")
        token = self.lock_lines(text).get("token", "")
        item = {"PK": {"S": LOCK_ITEM_PK}, "SK": {"S": LOCK_ITEM_SK}, "lockText": {"S": text}, "writtenEpochS": {"N": str(written)},
                "ssmVersion": {"N": str(version)}, "lockToken": {"S": token}}
        values = {":t": {"S": token}, ":v": {"N": str(version)}, ":w": {"N": str(written)}}
        proc = self.item_call("dynamodb", "put-item", "--item", json.dumps(item, separators=(",", ":")), "--condition-expression", LOCK_ITEM_TAKE if take else LOCK_ITEM_KEEP,
                              "--expression-attribute-values", json.dumps(values, separators=(",", ":")), env=env)
        if proc.returncode == 0:
            return "written"
        if "ConditionalCheckFailedException" in proc.stderr:
            return "newer"
        if "ResourceNotFoundException" in proc.stderr:
            say(f"the deploy lock item is not written: the table {self.table_name()} does not exist yet, and the deploy copies the lock into it once its data stack is up")
            return "no-table"
        raise LockCopyFailed(proc.stderr.strip().splitlines()[-1] if proc.stderr.strip() else f"exit {proc.returncode}")

    def delete_lock_item(self, condition: str, values: dict, env: dict | None = None) -> str:
        """Deletes the lock item while `condition` holds; `deleted`, or `kept` when the condition did not hold or there is no table, else LockCopyFailed."""
        key = json.dumps({"PK": {"S": LOCK_ITEM_PK}, "SK": {"S": LOCK_ITEM_SK}}, separators=(",", ":"))
        proc = self.item_call("dynamodb", "delete-item", "--key", key, "--condition-expression", condition,
                              "--expression-attribute-values", json.dumps(values, separators=(",", ":")), env=env)
        if proc.returncode == 0:
            return "deleted"
        if "ConditionalCheckFailedException" in proc.stderr or "ResourceNotFoundException" in proc.stderr:
            return "kept"
        raise LockCopyFailed(proc.stderr.strip().splitlines()[-1] if proc.stderr.strip() else f"exit {proc.returncode}")

    def lock_delete(self, token: str, env: dict | None = None) -> bool:
        """The one remover of the lock parameter: the lock item of this token first (`lockToken = :t`), then the parameter. True when the parameter is gone. A
        failure of either is said with the commands that remove both by hand, the item first."""
        name = self.lock_name()
        by_hand = f"{lock_item_delete_command(self.table_name())}  and then  aws ssm delete-parameter --name {name}"
        try:
            self.delete_lock_item(LOCK_ITEM_MINE, {":t": {"S": token}}, env=env)
        except LockCopyFailed as e:
            say(f"the deploy lock item of {self.table_name()} could not be deleted ({e}); when no deploy of this stage is running, delete the lock by hand:  {by_hand}")
        proc = self.run([self.aws_bin, "ssm", "delete-parameter", "--name", name, "--region", self.region, "--output", "json"], env=env)
        if proc.returncode != 0 and "ParameterNotFound" not in proc.stderr:
            say(f"the deploy lock {name} could not be deleted ({proc.stderr.strip()[-200:]}); delete it before the next deploy of this stage:  {by_hand}")
            return False
        return True

    # ----: the stage settings, the settings record and the deploy lock -----------------------------------------------

    def stage_templates(self) -> dict:
        """The deployed template of every stack of the stage (GetTemplate, Original), read once per deploy: a dict, None for a stack that does not exist,
        or the Fail of a read that failed (a live value it would hold is then unknown)."""
        if getattr(self, "_templates", None) is not None:
            return self._templates
        out: dict = {}
        for short in digests.STACK_NAMES:
            try:
                doc = self.aws("cloudformation", "get-template", "--stack-name", f"{self.prefix}-{short}", "--template-stage", "Original",
                               ok_missing=("does not exist",))
            except Fail as e:
                out[short] = e
                continue
            body = doc.get("TemplateBody") if doc else None
            if isinstance(body, str):
                try:
                    body = json.loads(body)
                except ValueError:
                    out[short] = Fail("aws", f"the template of {self.prefix}-{short} is not JSON")
                    continue
            out[short] = None if doc is None else (body if isinstance(body, dict) else {})
        self._templates = out
        return out

    def stage_exists(self) -> bool:
        return any(t is not None for t in self.stage_templates().values())

    def resources(self, short: str, kind: str) -> list[dict]:
        """The properties of every resource of type `kind` in the live template of stack `short` (none for a stack that does not exist)."""
        t = self.stage_templates()[short]
        if isinstance(t, Fail):
            raise t
        return [r.get("Properties") or {} for r in ((t or {}).get("Resources") or {}).values() if isinstance(r, dict) and r.get("Type") == kind]

    @staticmethod
    def scalar(value) -> str:
        """A plain value of a template as text; anything else (an intrinsic function, a list) is no value the deploy can keep."""
        if isinstance(value, bool) or not isinstance(value, (str, int, float)) or (isinstance(value, float) and not value.is_integer()):
            raise LiveUnknown(f"the template holds {json.dumps(value)[:80]} where a plain value belongs")
        return str(int(value)) if isinstance(value, float) else str(value)

    def function_env(self, short: str, function: str) -> dict | None:
        """The environment of the Lambda function named `function` in the live template of stack `short`; None when there is no such function."""
        found = [f for f in self.resources(short, "AWS::Lambda::Function") if f.get("FunctionName") == function]
        if len(found) > 1:
            raise LiveUnknown(f"the {short} template holds {len(found)} functions named {function}")
        return None if not found else ((found[0].get("Environment") or {}).get("Variables") or {})

    def stack_tags(self, short: str) -> dict[str, str] | None:
        """The tags CloudFormation holds for stack `short` (DescribeStacks); None when the stack does not exist or holds nothing (a create that rolled back)."""
        doc = self.aws("cloudformation", "describe-stacks", "--stack-name", f"{self.prefix}-{short}", ok_missing=("does not exist",))
        stack = ((doc or {}).get("Stacks") or [{}])[0]
        if not stack or stack.get("StackStatus") in EMPTY_STACK_STATUSES:
            return None
        return {str(t.get("Key", "")): str(t.get("Value", "")) for t in stack.get("Tags") or [] if isinstance(t, dict)}

    def stage_log_group(self, props: dict) -> bool:
        """Whether a log group of a live template is one whose retention the stage sets (Addendum 4, A4.2). The CDK app creates each of those as a CfnLogGroup
        with cfg.logRetentionDays and a literal name that carries the stage's name: `/hamh/<stage>/...` (the network, invocation and image-build logs) or
        `/aws/<service>/hamh-<stage>-<name>` (the Lambda functions and the pull request check). A group that a CDK construct makes for itself has no such
        name: the provider function of AwsCustomResource in the network and runtimes stacks gets a group named by `Fn::Join` over the function's reference,
        with the construct's own 731 days, which no stage setting reaches. Reading it made every stage answer with two values (30 and 731).
        scripts/tests/test_setup_deploy_settings.py holds this rule to the log groups of infra/lib/stacks."""
        name = props.get("LogGroupName")
        return isinstance(name, str) and (name.startswith(f"/hamh/{self.stage}/") or f"/{self.prefix}-" in name)

    def tavily_alarms(self) -> list[dict]:
        return [a for a in self.resources("control", "AWS::CloudWatch::Alarm") if str(a.get("AlarmName", "")).startswith(f"{self.prefix}-research-tavily-")]

    def live_setting(self, name: str) -> str | None:
        """The value the live stage runs for setting `name`, or None when the stage holds none (the module docstring names the source of each setting).
        Raises Fail when a read failed and LiveUnknown when the stage answers with more than one value."""
        p = self.prefix
        if name == "HAMH_COMPUTE_INSTANCES":
            outputs = self.outputs(f"{p}-runtimes")
            if not outputs and self.stage_templates()["runtimes"] is None:
                return None
            return "on" if INSTANCES_PROVIDER_OUTPUT in outputs or f"{INSTANCES_RUNTIME}RuntimeId" in outputs else "off"
        if name == "HAMH_TOOLS_MODE":
            return self.current_tools_mode
        if name in INSTANCES_SETTINGS:
            providers = self.resources("runtimes", PROVIDER_TYPE)
            if len(providers) > 1:
                raise LiveUnknown(f"the runtimes template holds {len(providers)} capacity providers")
            if not providers:
                return None
            ec2 = (providers[0].get("ComputeConfiguration") or {}).get("Ec2Configuration") or {}
            if name == "HAMH_INSTANCES_TYPES":
                types = (((ec2.get("LaunchTemplateSource") or {}).get("LaunchParameters") or {}).get("InstanceRequirements") or {}).get("AllowedInstanceTypes")
                return ",".join(self.scalar(t) for t in types) if isinstance(types, list) and types else None
            volumes = ec2.get("Volumes") or [{}]
            value = {"HAMH_INSTANCES_ROOT_FREE_GIB": (ec2.get("RootVolume") or {}).get("FreeSpaceGiB"),
                     "HAMH_INSTANCES_WORKSPACE_GIB": ((volumes[0] if isinstance(volumes[0], dict) else {}).get("EbsConfiguration") or {}).get("SizeGiB"),
                     "HAMH_INSTANCES_LIFETIME_S": (ec2.get("LifecycleConfiguration") or {}).get("MaxLifetime"),
                     "HAMH_INSTANCES_IDLE_S": (ec2.get("LifecycleConfiguration") or {}).get("IdleInstanceTimeout")}[name]
            return None if value is None else self.scalar(value)
        run_session = {"HAMH_UTILITY_MODEL": "UTILITY_MODEL", "HAMH_UTILITY_PURPOSES": "UTILITY_PURPOSES", "HAMH_RESEARCH_PROVIDER": "RESEARCH_PROVIDER",
                       "HAMH_PROVIDER_SILENCE_S": "HAMH_PROVIDER_SILENCE_S", "HAMH_SLICE_DEADLINE_S": "HAMH_SLICE_DEADLINE_S"}
        if name in run_session:
            env = self.function_env("orchestration", f"{p}-run-session") or {}
            value = env.get(run_session[name])
            return None if value in (None, "") else self.scalar(value)
        if name == "HAMH_RESEARCH_ALARM_TOPIC_ARN":
            actions = {tuple(self.scalar(a) for a in (alarm.get("AlarmActions") or [])) for alarm in self.tavily_alarms()}
            if len(actions) > 1 or any(len(a) > 1 for a in actions):
                raise LiveUnknown("the alarms on the stored Tavily key send to more than one topic")
            got = next(iter(actions), ())
            return got[0] if got else None
        if name == "HAMH_TAVILY_ALARMS":
            if self.tavily_alarms():
                return "on"
            research = self.function_env("control", f"{p}-research-api")
            provider = (research or {}).get("RESEARCH_PROVIDER") or SETTING_DEFAULTS["HAMH_RESEARCH_PROVIDER"]
            return "off" if research is not None and provider in TAVILY_PROVIDERS else None
        if name == "HAMH_TAVILY_KEY_MAX_AGE_DAYS":
            ages = [a for a in self.tavily_alarms() if str(a.get("AlarmName", "")).endswith("-key-age")]
            if len(ages) > 1:
                raise LiveUnknown("the control template holds more than one key-age alarm")
            return self.scalar(ages[0]["Threshold"]) if ages and ages[0].get("Threshold") is not None else None
        if name == "HAMH_LOG_RETENTION_DAYS":
            days = {self.scalar(g["RetentionInDays"]) for short in digests.STACK_NAMES for g in self.resources(short, "AWS::Logs::LogGroup")
                    if self.stage_log_group(g) and g.get("RetentionInDays") is not None}
            if len(days) > 1:
                raise LiveUnknown(f"the log groups of the stage keep their events for different numbers of days ({', '.join(sorted(days, key=int))})")
            return next(iter(days), None)
        if name in ("HAMH_PR_CHECK_MINUTES", "HAMH_PR_CHECK_COMPUTE"):
            projects = [b for b in self.resources("delivery", "AWS::CodeBuild::Project") if b.get("Name") == f"{p}-prcheck"]
            if len(projects) > 1:
                raise LiveUnknown(f"the delivery template holds {len(projects)} projects named {p}-prcheck")
            if not projects:
                return None
            if name == "HAMH_PR_CHECK_MINUTES":
                minutes = projects[0].get("TimeoutInMinutes")
                return None if minutes is None else self.scalar(minutes)
            compute = self.scalar((projects[0].get("Environment") or {}).get("ComputeType") or "")
            return compute.removeprefix("BUILD_GENERAL1_").lower() or None
        if name == "HAMH_PR_CHECK_THROTTLE_WAIT_S":
            # Issue 1471: the CDK app writes the seconds into the input template of the rule's one target as the number `budgetS`.
            rules = [r for r in self.resources("delivery", "AWS::Events::Rule") if r.get("Name") == f"{p}-prcheck"]
            if len(rules) > 1:
                raise LiveUnknown(f"the delivery template holds {len(rules)} rules named {p}-prcheck")
            if not rules:
                return None
            budgets = set()
            for target in rules[0].get("Targets") or []:
                text = ((target or {}).get("InputTransformer") or {}).get("InputTemplate")
                if not isinstance(text, str):
                    continue
                m = re.search(r'"budgetS": *([0-9]+)', text)
                budgets.add(m.group(1) if m else SETTING_DEFAULTS[name])
            if len(budgets) > 1:
                raise LiveUnknown(f"the targets of the rule {p}-prcheck name different budgets ({', '.join(sorted(budgets))})")
            return next(iter(budgets), SETTING_DEFAULTS[name])
        if name == "HAMH_AGENTCORE_STORAGE_ACCOUNTS":
            conditions = [(stmt.get("Condition") or {}).get("StringEquals") or {} for ep in self.resources("network", "AWS::EC2::VPCEndpoint")
                          for stmt in ((ep.get("PolicyDocument") or {}).get("Statement") or []) if isinstance(stmt, dict) and stmt.get("Sid") == "AgentCoreSessionStorage"]
            if len(conditions) > 1:
                raise LiveUnknown("the network template holds more than one session storage statement")
            owners = conditions[0].get("aws:ResourceAccount") if conditions else None
            if not owners:
                return None
            return f"{self.region}={'+'.join(self.scalar(a) for a in ([owners] if isinstance(owners, str) else owners))}"
        if name == "HAMH_KEEP_TAG":
            words: dict[str, str] = {}
            for short in digests.STACK_NAMES:
                tags = None if short in KEEP_TAG_EXCEPTION_STACKS else self.stack_tags(short)
                if tags is not None:
                    words[f"{p}-{short}"] = "on" if tags.get(KEEP_TAG_KEY) == KEEP_TAG_VALUE else "off"
            if len(set(words.values())) > 1:
                carry = ", ".join(s for s, w in words.items() if w == "on")
                lack = ", ".join(s for s, w in words.items() if w == "off")
                raise LiveUnknown(f"the stacks of the stage do not agree on the tag {KEEP_TAG_KEY}={KEEP_TAG_VALUE}: {carry} carry it, {lack} do not")
            return next(iter(words.values()), None)
        if name == "HAMH_STAGE_KIND":
            kinds: dict[str, str] = {}
            for function in (f"{p}-{f}" for f in RESEARCH_FUNCTIONS):
                env = self.function_env("control", function)
                if env is None:
                    continue
                if env.get("HAMH_STAGE_KIND") in (None, ""):
                    raise LiveUnknown(f"the function {function} of the control template has no HAMH_STAGE_KIND")
                kinds[function] = self.scalar(env["HAMH_STAGE_KIND"])
            if len(set(kinds.values())) > 1:
                raise LiveUnknown("the research functions of the stage have different kinds (" + ", ".join(f"{f} {k}" for f, k in kinds.items()) + ")")
            return next(iter(kinds.values()), None)
        if name == "HAMH_RELEASE_LABEL_READ_MS":
            env = self.function_env("control", f"{p}-control-api") or {}
            value = env.get("RELEASE_LABEL_READ_MS")
            return None if value in (None, "") else self.scalar(value)
        if name == "HAMH_SECRET_REPAIR_HISTORY":
            # Issue 1340: the CDK app gives the bundle-validator function the variable only when the setting is flatten.
            word = live_secret_repair_history(self.function_env("delivery", f"{p}-bundle-validator"))
            return None if word is None else self.scalar(word)
        if name == "HAMH_DELIVERY_WORKFLOW_FILES":
            # Issue 1319: the CDK app gives the control-api function the variable only when the setting is on.
            env = self.function_env("control", f"{p}-control-api")
            if env is None:
                return None
            value = env.get("HAMH_DELIVERY_WORKFLOW_FILES")
            return "off" if value in (None, "") else self.scalar(value)
        if name == "HAMH_DELIVERY_THROTTLE_WAIT_S":
            # Issue 1413: the CDK app gives the repo-gateway function the variable only when the value differs from the gateway's own 480.
            env = self.function_env("delivery", f"{p}-repo-gateway")
            if env is None:
                return None
            value = env.get("HAMH_DELIVERY_THROTTLE_WAIT_S")
            return "480" if value in (None, "") else self.scalar(value)
        if name == VPC_SETTING:
            vpcs = self.resources("network", "AWS::EC2::VPC")
            if len(vpcs) > 1:
                raise LiveUnknown(f"the network template holds {len(vpcs)} VPCs")
            cidr = vpcs[0].get("CidrBlock") if vpcs else None
            return None if cidr is None else self.scalar(cidr)
        if name == TEST_SWITCH_SETTING:
            runtime = self.current_runtimes.get(WORKER_IMAGE.runtime)
            if runtime is None:
                return None
            return "on" if (runtime.get("environmentVariables") or {}).get(TEST_SWITCH_VAR) == "1" else "off"
        if name == WORK_TREE_SETTING:
            # Issue 1049: the microVM worker runtime version the live endpoint serves keeps its work trees on the file system exactly when it carries the mount as its root.
            runtime = self.current_runtimes.get(WORKER_IMAGE.runtime)
            if runtime is None:
                return None
            return "on" if (runtime.get("environmentVariables") or {}).get(WORK_TREE_VAR) == WORK_TREE_MOUNT else "off"
        if name == PLATFORM_SETTING:
            # Issue 1317: the platform version of the microVM worker runtime version the live endpoint serves (GetAgentRuntime, the read `platform_state` makes).
            runtime = self.current_runtimes.get(WORKER_IMAGE.runtime)
            value = (runtime or {}).get("platformVersion")
            return None if value in (None, "") else self.scalar(value)
        if name == SIZE_SETTING:
            # Issue 1418: the resource configuration of the microVM worker runtime version the live endpoint serves (the read `platform_state` makes); a runtime
            # without one (V1, or V2 without a size) runs none.
            runtime = self.current_runtimes.get(WORKER_IMAGE.runtime)
            return None if runtime is None else runtime_size_of(runtime)
        raise ValueError(f"no live reader for {name}")

    def utility_catalog(self) -> dict:
        """crates/ham-core/assets/utility-models.json of the tree being deployed (the file the CDK app reads), else of this program's checkout."""
        if not hasattr(self, "_catalog"):
            self._catalog = {}
            for path in (self.root / UTILITY_CATALOG, Path(__file__).resolve().parents[2] / UTILITY_CATALOG):
                try:
                    self._catalog = json.loads(path.read_text(encoding="utf-8"))
                    break
                except (OSError, ValueError):
                    continue
        return self._catalog

    def utility_row(self, name: str) -> dict | None:
        rows = [m for m in self.utility_catalog().get("models") or [] if isinstance(m, dict)]
        return next((m for m in rows if m.get("id") == name), None) or next((m for m in rows if m.get("alias") == name.lower()), None)

    def utility_default(self) -> str:
        """What an unset HAMH_UTILITY_MODEL comes to on this stage (config.ts resolveUtilityModel): the catalog's default row when it is smoked in the
        stage Region, else off."""
        row = self.utility_row(str(self.utility_catalog().get("default") or ""))
        return row["id"] if row and row.get("region") == self.region else "off"

    def utility_purposes_of(self, model: str) -> str:
        """Every purpose the utility model's row holds a smoke record for, in catalog order (config.ts resolveUtilityPurposes), or off."""
        if model == "off":
            return "off"
        row = self.utility_row(model) or {}
        held = row.get("purposes") if isinstance(row.get("purposes"), dict) else {}
        return ",".join(w for w in UTILITY_PURPOSE_WORDS if w == "run-name" or str((held.get(w) or {}).get("smokeRecordId") or "").strip())

    def effective(self, name: str, value: str | None, model: str | None = None) -> str:
        """What a value comes to on this stage, so two can be compared: `default` (or None) is the code default; the utility model's alias is its id; the
        purposes are in catalog order, off with the model (`model`: the utility model they belong to); the storage accounts are the entry of the stage Region."""
        if name == "HAMH_UTILITY_MODEL":
            if value in (None, "default"):
                return self.utility_default()
            if value.lower() == "off":
                return "off"
            row = self.utility_row(value)
            return row["id"] if row else value
        if name == "HAMH_UTILITY_PURPOSES":
            model = self.utility_default() if model is None else model
            if model == "off" or value == "off":
                return "off"
            if value in (None, "default"):
                return self.utility_purposes_of(model)
            given = {w.strip(TOOLS_SPACE).lower() for w in value.split(",")}
            return ",".join(w for w in UTILITY_PURPOSE_WORDS if w in given)
        value = self.default_of(name) if value in (None, "default") else value
        if not value:
            return ""
        value = canonical(name, value)
        if name == "HAMH_AGENTCORE_STORAGE_ACCOUNTS":
            return next((e for e in value.split(",") if e.split("=", 1)[0] == self.region), "")
        return value

    def default_of(self, name: str) -> str:
        """The code default of a setting on this stage: the keep tag's and the stage kind's from the role of the account entry (ROLE_DEFAULTS), the runtime
        platform's from the entry's `runtimePlatform` when it names one (issue 1317; infra/lib/config.ts resolveRuntimePlatform), the others' from SETTING_DEFAULTS
        (the utility model's: `effective`)."""
        if name == PLATFORM_SETTING and self.target.runtime_platform:
            return self.target.runtime_platform
        return ROLE_DEFAULTS[name][self.target.role] if name in ROLE_DEFAULTS else SETTING_DEFAULTS[name]

    @staticmethod
    def needs_consent(change: str, old: str, new: str) -> bool:
        if change == "replace":
            return True
        if change == "decrease":
            return int(new) < int(old)
        return change == "remove" and new in ("", "off")

    def record_deploying(self) -> bool:
        return ((self.record or {}).get("fields") or {}).get("status") == "deploying"

    def earlier_intent(self, name: str) -> bool:
        """Whether the record of a deploy that did not finish (`status=deploying`) holds the user's explicit choice of that deploy for setting `name`, so
        the retry needs no new consent for it. Such a record names on its `explicit=` line the settings that deploy got from its environment; for those, what
        the record holds (its `set.` line, or no line after `default`) is that choice. A record that a release before the line wrote (`legacy_deploying`) keeps
        the rule of that release, which kept no value by itself: each `set.` line it holds is the choice."""
        fields = (self.record or {}).get("fields") or {}
        if fields.get("status") != "deploying":
            return False
        if "explicit" not in fields:
            return name in ((self.record or {}).get("sets") or {})
        return name in fields["explicit"].split(",")

    def legacy_deploying(self) -> bool:
        """A record of a deploy that did not finish, written by a release before the `explicit=` line. For a setting it has no `set.` line for it cannot
        say whether that deploy was given `default`, so the deploy keeps no value of such a setting by itself and asks for consent, as that release did."""
        fields = (self.record or {}).get("fields") or {}
        return fields.get("status") == "deploying" and "explicit" not in fields

    def consented(self, name: str) -> bool:
        """An explicit value is the consent; so is the earlier explicit intent of a deploy that did not finish (`earlier_intent`)."""
        source = (self.settings_state.get(name) or {}).get("source")
        return source == "explicit" or self.earlier_intent(name)

    def settle_settings(self) -> list[str]:
        """Resolves every stage setting (explicit, else the record's `set.` line, else the live value of a stage without a record, else the code
        default), prints its DEPLOY-SETTING line and hands the values to every cdk call. Returns the settings whose change needs consent (C12); the deploy
        refuses them after the Instances check. A live value it needs and cannot read refuses here (`settings-read`): that is a stage without a record only.
        On a stage with a record the record decides (A4.2), and a live value that cannot be read or is ambiguous is said and compared with nothing."""
        self.record = self.read_settings_record()
        exists = self.stage_exists()
        # Issue 781: the line of the session limit says whether the stage had a function to read, without another AWS call.
        self.settled_exists = exists
        sets = (self.record or {}).get("sets") or {}
        state: dict[str, dict] = {}
        unknown: list[tuple[str, str]] = []
        notes: list[str] = []
        live_model = new_model = None
        for st in self.settings:
            live, why = None, None
            if exists:
                try:
                    live = self.live_setting(st.name)
                    if live is not None:
                        live = canonical(st.name, live)
                        if not (re.fullmatch(st.pattern, live) or (st.name == "HAMH_UTILITY_PURPOSES" and live == "off")):
                            raise LiveUnknown(f"the live value {live} is not one this release takes")
                except Fail as e:
                    why = e.detail or str(e)
                except (LiveUnknown, ValueError) as e:
                    why = str(e)
            context = live_model if st.name == "HAMH_UTILITY_PURPOSES" else None
            explicit = self.explicit.get(st.name)
            if explicit is not None:
                source, value = "explicit", explicit
            elif st.kept and st.name in sets:
                source, value = "kept", sets[st.name]
                if value != "default" and not re.fullmatch(st.pattern, value):
                    unknown.append((st.name, f"the settings record holds set.{st.name}={value}, which is not a value this release takes"))
                    continue
            elif st.kept and self.record is None and exists and not (st.name == PLATFORM_SETTING and self.target.runtime_platform):
                # Issue 1317: an entry that names `runtimePlatform` gives the platform's default, and that route never takes the live value by itself.
                if why is not None:
                    unknown.append((st.name, why))
                    continue
                keep = live is not None and self.effective(st.name, live, context) != self.effective(st.name, "default", context)
                source, value = ("live", live) if keep else ("default", "default")
            else:
                source, value = "default", "default"
            if exists and why is not None and source != "explicit" and st.change in CONSENT_CLASSES:
                if self.record is None:
                    unknown.append((st.name, why))
                    continue
                # A4.2: the record decides the value of a stage that has one; the live value would only have been compared with it.
                notes.append(f"the live value of {st.name} is not known ({why}); the settings record decides it")
            if st.change == "fixed" and source != "explicit":
                # Issue 1168 review, finding 2: a setting of the class fixed (the VPC range) keeps what the stage has, from its template or, for the VPC
                # range, from the stage's own VPC; check_vpc_cidr refused an explicit other value already. The default needs no line.
                have = live if live is not None else (getattr(self, "own_vpc_cidr", None) if st.name == VPC_SETTING else None)
                if have is not None and self.effective(st.name, have) != self.effective(st.name, "default"):
                    source, value = "kept", have
            new = self.effective(st.name, value, new_model if st.name == "HAMH_UTILITY_PURPOSES" else None)
            old = None
            if exists and why is None:
                old = self.effective(st.name, live if live is not None else sets.get(st.name), context)
            if st.name == "HAMH_UTILITY_MODEL":
                live_model, new_model = (old if old is not None else self.effective(st.name, sets.get(st.name))), new
            held = None
            if (source == "default" and st.kept and st.change in CONSENT_CLASSES and self.record is not None and live is not None and old is not None
                    and old != new and not self.earlier_intent(st.name) and self.needs_consent(st.change, old, new)):
                if self.legacy_deploying():
                    # The record of a deploy that did not finish cannot say whether that deploy was given `default` here, so nothing is kept by itself and
                    # the consent check below asks, as the release that wrote the record did.
                    notes.append(f"{st.name}: the settings record is of a deploy that did not finish, and the release that wrote it does not say whether that "
                                 f"deploy was given {st.name}=default, so this deploy does not keep {shown(live)} by itself and asks for your consent")
                else:
                    # The record follows the default and this release's default differs from what the stage runs; taking it would replace resources,
                    # delete data or remove something that nothing exported asks for. The stage keeps its value, as its own, and the line names the export.
                    held, source, value, new = new, "kept", live, old
            state[st.name] = {"value": value, "source": source, "old": old, "new": new, "live": live, "held": held}
        if unknown:
            names = [n for n, _ in unknown]
            raise Fail("settings-read", "the deploy cannot tell the stage's value of " + "; ".join(f"{n} ({why})" for n, why in unknown) + ".",
                       action="; ".join(f"export {n}=<value>, or {n}=default" for n in names) + ".")
        for note in notes:
            say(note)
        consent = []
        for st in self.settings:
            got = state[st.name]
            line = f"DEPLOY-SETTING {st.name}={got['value']} source={got['source']}"
            if got["held"] is not None:
                line += f" new-default={shown(got['held'])} ({st.change}) :: {held_sentence(st.name, got['value'], got['held'], st.change)}"
            elif got["old"] is not None and got["old"] != got["new"]:
                line += f" change={shown(got['old'])} -> {shown(got['new'])} ({st.change})"
                if (st.change in CONSENT_CLASSES and got["live"] is not None and got["source"] != "explicit"
                        and not self.earlier_intent(st.name) and self.needs_consent(st.change, got["old"], got["new"])):
                    consent.append(st.name)
            print(line, flush=True)
            if st.name in CONCRETE_SETTINGS:
                continue
            if got["value"] == "default":
                self.env.pop(st.name, None)
            else:
                self.env[st.name] = got["value"]
        self.settings_state = state
        self.tools_mode = state["HAMH_TOOLS_MODE"]["new"]
        self.compute_instances = state["HAMH_COMPUTE_INSTANCES"]["new"] == "on"
        # Issue 1317: the platform the CDK app builds: the resolved setting, else the entry's `runtimePlatform`, else V1 (`default_of`).
        self.platform = state[PLATFORM_SETTING]["new"]
        # Issue 1418: the size the CDK app sends (config.ts resolveRuntimeSize): the resolved setting, none when it is unset or `default`.
        self.size = state[SIZE_SETTING]["new"] or "none"
        self.env["HAMH_TOOLS_MODE"] = self.tools_mode
        self.env["HAMH_COMPUTE_INSTANCES"] = "on" if self.compute_instances else "off"
        return consent

    def require_consent(self, names: list[str]) -> None:
        """C12: a change that replaces resources, deletes data or removes something, which no explicit value asks for, is refused before any stack change."""
        if not names:
            return
        changes = "; ".join(f"{n} goes from {shown(self.settings_state[n]['old'])} to {shown(self.settings_state[n]['new'])} ({self.setting_by_name[n].change})"
                            for n in names)
        raise Fail("consent", f"{changes}, and nothing you set asks for it.", action="; ".join(self.consent_exports(n) for n in names))

    def consent_exports(self, name: str) -> str:
        """A4.12: the exports that answer a consent refusal of setting `name`, each with what it gives: the record's value (when the record holds one: what
        the user chose), the value the live stage has now, and `default` with the value it comes to. An export that gives the same value as one named
        before it is left out, so no two of them lead to the same stage."""
        got = self.settings_state[name]
        exports, given = [], []
        if got["source"] == "kept":
            exports.append(f"{name}={got['value']} to keep what you chose")
            given.append(got["new"])
        if got["old"] not in given:
            exports.append(f"{name}={got['old']} to keep what the stage has now")
            given.append(got["old"])
        default = self.effective(name, "default")
        if default not in given:
            exports.append(f"{name}=default for {shown(default)}")
        return "export " + (", ".join(exports[:-1]) + ", or " + exports[-1] if len(exports) > 1 else exports[0])

    def require_provider_consent(self, replaced: tuple[str, str]) -> None:
        """C12 after the synth: a capacity provider whose synthesized name differs from the live one (a new release changed its shape) replaces the provider
        and deletes the machines on it; an explicit Instances machine setting (INSTANCES_SETTINGS) is the consent."""
        if any(self.consented(n) for n in INSTANCES_SETTINGS):
            return
        types = (self.settings_state.get("HAMH_INSTANCES_TYPES") or {}).get("new") or SETTING_DEFAULTS["HAMH_INSTANCES_TYPES"]
        raise Fail("consent", f"this deploy builds the Instances capacity provider as {replaced[1]}, which replaces the live {replaced[0]} and deletes the machines "
                              "on it, and nothing you set asks for it.",
                   action=f"Export one of the Instances machine settings ({', '.join(INSTANCES_SETTINGS)}) to accept the replacement, for example "
                          f"HAMH_INSTANCES_TYPES={types}, then deploy again.")

    def read_settings_record(self) -> dict | None:
        """The stage's settings record (C2) as {fields, sets, other}; None when the stage has none. `other` holds the `set.` lines of settings this release
        does not keep, written back as they are."""
        name = SETTINGS_PARAM.format(stage=self.stage)
        fix = f"Correct or delete the parameter {name}, then deploy again."
        try:
            doc = self.aws("ssm", "get-parameter", "--name", name, ok_missing=("ParameterNotFound",))
        except Fail as e:
            raise Fail("settings-read", f"the settings record {name} cannot be read ({e.detail}).", action="Let the caller read it, then deploy again.") from None
        if not doc:
            return None
        fields: dict[str, str] = {}
        sets: dict[str, str] = {}
        other: list[str] = []
        for line in ((doc.get("Parameter") or {}).get("Value") or "").splitlines():
            if not line.strip():
                continue
            key, sep, value = line.partition("=")
            if not sep:
                raise Fail("settings-read", f"the settings record {name} holds a line that is not key=value.", action=fix)
            st = self.setting_by_name.get(key[len("set."):]) if key.startswith("set.") else None
            if key.startswith("set."):
                if st is not None and st.kept:
                    sets[st.name] = value
                else:
                    other.append(line)
            else:
                fields[key] = value
        schema = fields.get("schema", "")
        if schema != SETTINGS_SCHEMA:
            if schema.isdigit() and int(schema) > int(SETTINGS_SCHEMA):
                raise Fail("record-downgrade", f"the settings record {name} has schema {schema}: a newer release than this one deployed the stage "
                                               f"(commit {fields.get('commit') or 'unknown'}, version {fields.get('version') or 'unknown'}).",
                           action="Deploy that release or a newer one (git pull), then deploy again.")
            raise Fail("settings-read", f"the settings record {name} has no schema={SETTINGS_SCHEMA} line.", action=fix)
        return {"fields": fields, "sets": sets, "other": other}

    def operator_arn(self) -> str:
        op = self.target.operator
        return f"arn:aws:iam::{self.account}:{op.kind}/{op.name}" if op is not None else ""

    def version_text(self) -> str:
        try:
            return (self.root / "VERSION").read_text(encoding="utf-8").strip()
        except OSError:
            return ""

    @staticmethod
    def source_commit(head: str) -> str:
        """The commit the settings record and the deploy lock name (Addendum 4, A4.1): HAMH_SOURCE_COMMIT when it holds 40 hex digits (written in lower
        case, as git prints a commit), else `head`. The setup runner builds from an archive of the user's commit and commits that archive in a repository
        of its own, so its HEAD is a commit no clone holds; a record that named it stopped every later update at the commit comparison."""
        given = os.environ.get(SOURCE_COMMIT_VARIABLE, "").strip(TOOLS_SPACE)
        return given.lower() if HEX40.fullmatch(given) else head

    def write_settings_record(self, status: str) -> None:
        """C2: the record of what the stage runs and of the settings a user chose (never a code default), through the tagged put of the digests. A4.7: the
        keep tag and the stage kind are always recorded, with the word the stage runs, because their default is the word of the entry's role and the entry
        of the next deploy may have another role."""
        lines = [f"schema={SETTINGS_SCHEMA}", f"status={status}", f"commit={self.commit}", f"tree={self.tree}", f"version={self.version_text()}",
                 f"accounts={self.config_digest}", f"operator={self.operator_arn()}", f"azs={','.join(self.az_ids)}",
                 f"updated={dt.datetime.now(dt.timezone.utc):%Y-%m-%dT%H:%M:%SZ}"]
        # What this deploy got from its environment, with the earlier intent it carries: the consent of a retry if this deploy does not finish.
        lines.append("explicit=" + ",".join(st.name for st in self.settings
                                            if (self.settings_state.get(st.name) or {}).get("source") == "explicit" or self.earlier_intent(st.name)))
        for st in self.settings:
            got = self.settings_state.get(st.name) or {}
            if st.name in ROLE_DEFAULTS and got.get("new"):
                lines.append(f"set.{st.name}={got['new']}")
            elif st.kept and got.get("source") in ("explicit", "kept", "live") and got.get("value") not in (None, "default"):
                lines.append(f"set.{st.name}={got['value']}")
        lines += (self.record or {}).get("other") or []
        self.put_param(SETTINGS_PARAM.format(stage=self.stage), "\n".join(lines))
        say(f"settings record {SETTINGS_PARAM.format(stage=self.stage)} status={status}")

    @staticmethod
    def version_pair(text: str) -> tuple[int, int] | None:
        """`N.NN` as numbers, None for anything else."""
        if not VERSION_WORD.fullmatch(text or ""):
            return None
        major, counter = text.split(".")
        return int(major), int(counter)

    def write_release_label(self) -> None:
        """The label follows the digests it is bound to (step 7), so a deploy that did not finish leaves the label of the last one that did. A VERSION that is
        not N.NN (the build refuses it already) writes none."""
        version = self.version_text()
        if self.version_pair(version) is None:
            say(f"release label not written: VERSION is {version!r}, not N.NN")
            return
        name = RELEASE_LABEL_PARAM.format(stage=self.stage)
        self.put_param(name, f"{version} {self.tree}")
        say(f"release label {version} {name}")

    def read_param(self, name: str) -> str | None:
        """The value of one of the stage's SSM parameters; None when it does not exist. A read that fails is a refusal to go on (`settings-read`)."""
        try:
            doc = self.aws("ssm", "get-parameter", "--name", name, ok_missing=("ParameterNotFound",))
        except Fail as e:
            raise Fail("settings-read", f"the parameter {name} cannot be read ({e.detail}).", action="Let the caller read it, then run the update again.") from None
        return None if not doc else ((doc.get("Parameter") or {}).get("Value") or "")

    def relabel(self) -> str:
        """`--relabel`: the stage already runs this source tree, so the release writes its label alone: one tagged SSM parameter and nothing else (no build,
        no CloudFormation, no image). The stage must say it runs this tree: its record is `status=deployed` with this tree, and the parameters the digests live in
        (`deployed-source-tree`, `deployment-config-digest`) agree with the record and with the account file in use. Otherwise it is refused before anything is
        written (`DEPLOY-REFUSED reason=not-deployed`, exit 3). The label is never lowered: a clone whose VERSION is older than the label leaves it as it is. The
        label to beat is the stage's own label for this tree, else the VERSION of the record (what control-api was compiled with). The lock is taken as a deploy
        takes it, or checked as the caller's (HAMH_DEPLOY_LOCK_TOKEN); either way it may say `deploys=no`, because this hold changes nothing the stage runs.
        A label that is already right is not written again, and its tags are put again, so a run that
        stopped after the put and before the tags is finished by the next one. Returns the `DEPLOY-LABEL` line."""
        sha = self.git("rev-parse", "HEAD")
        tree = digests.source_tree(self.root)
        self.sha, self.tree = sha, tree
        self.commit = self.source_commit(sha)
        version = self.version_text()
        say(f"stage={self.stage} sha={sha[:7]} sourceTree={tree[:12]} profile={self.env['AWS_PROFILE']} (release label)")
        if self.version_pair(version) is None:
            raise Fail("version", f"VERSION is {version!r}, not N.NN")
        self.check_account()
        self.settle_owner()
        again = "Run ./setup.sh --update --force-deploy to deploy this commit."
        with self.deploy_lock(deploys=False):
            rec = self.read_settings_record()
            if rec is None:
                raise Fail("not-deployed", "the stage has no record of its deploy.", action=again)
            fields = rec["fields"]
            if fields.get("status") != "deployed":
                raise Fail("not-deployed", f"the record of the stage says status {fields.get('status') or 'none'}: its last deploy did not finish.", action=again)
            if fields.get("tree") != tree:
                raise Fail("not-deployed", f"the stage runs another source tree ({str(fields.get('tree'))[:12]}, this commit has {tree[:12]}), so a label alone would not match it.",
                           action=again)
            live = self.read_param(f"/hamh/{self.stage}/deployed-source-tree")
            if live != tree:
                raise Fail("not-deployed", f"the stage's deployed-source-tree is {(live or 'none')[:12]}, this commit has {tree[:12]}: a deploy changed the stage after the record "
                                           "was written.", action=again)
            config = self.read_param(f"/hamh/{self.stage}/deployment-config-digest")
            if config != self.config_digest or fields.get("accounts") != self.config_digest:
                raise Fail("not-deployed", "the stage was deployed from another account file than the one in use.", action=again)
            name = RELEASE_LABEL_PARAM.format(stage=self.stage)
            held = self.read_param(name)
            m = LABEL_VALUE.fullmatch((held or "").strip())
            if m and m.group(2) == tree:
                current = m.group(1)
            else:
                current = fields.get("version", "") if self.version_pair(fields.get("version", "")) else ""
            then, now = self.version_pair(current), self.version_pair(version)
            if then is None or (now is not None and now > then):
                self.changed = True
                self.put_param(name, f"{version} {tree}")
                line = f"DEPLOY-LABEL stage={self.stage} version={version} was={current or 'unknown'}"
            else:
                if held is not None:
                    self.changed = True
                    self.tag_param(name)
                if now == then:
                    line = f"DEPLOY-LABEL stage={self.stage} version={current} unchanged"
                else:
                    line = f"DEPLOY-LABEL stage={self.stage} version={current} kept: this commit's VERSION is {version}, older than the label."
            # Issue 1329, part c: the control-api variable follows the label, also when the label was already right (an earlier write may have failed)
            self.control_environment()
            # Issue 1436: the run-session variable is repaired the same way
            self.session_environment()
            return line

    def stage_deployed_value(self) -> str:
        """Issue 1329, part c: the value of STAGE_DEPLOYED_VARIABLE from the parameters it copies: `deployment-digest`, `deployed-source-tree` and `release-version`
        (each a string, or null for a parameter that does not exist) and whether the Instances runtime parameter names a runtime, as control-api's
        `instances_available` judges its value. Compact JSON, members in this order."""
        def read(name: str) -> str | None:
            try:
                return self.read_param(name)
            except Fail as e:
                raise Fail("control-environment", f"the parameter {name} cannot be read ({e.detail})") from None
        root = f"/hamh/{self.stage}"
        instances = read(INSTANCES_RUNTIME_PARAM.format(stage=self.stage))
        return json.dumps({"v": 1, "digest": read(f"{root}/deployment-digest"), "sourceTree": read(f"{root}/deployed-source-tree"),
                           "label": read(RELEASE_LABEL_PARAM.format(stage=self.stage)),
                           "instances": bool(instances and instances.startswith("arn:aws:bedrock-agentcore:"))}, separators=(",", ":"))

    def lambda_call(self, *args: str, missing: bool = False) -> dict | None:
        """One Lambda call of `function_environment` (`args` start with the service and the operation). None for a function that does not exist when `missing`
        allows it; any other failure is `DEPLOY-FAIL control-environment <detail>`, whose detail names the function, and PreconditionFailedException is raised
        as `ControlEnvironmentMoved`."""
        what = " ".join(args[:2]) + " " + args[args.index("--function-name") + 1]
        try:
            proc = self.run([self.aws_bin, *args, "--region", self.region, "--output", "json"], timeout=600)
        except subprocess.TimeoutExpired:
            raise Fail("control-environment", f"{what} got no answer in time") from None
        if proc.returncode == 0:
            return json.loads(proc.stdout) if proc.stdout.strip() else {}
        err = proc.stderr.strip().splitlines()[-1] if proc.stderr.strip() else f"exit {proc.returncode}"
        if missing and "ResourceNotFoundException" in proc.stderr:
            return None
        if "PreconditionFailedException" in proc.stderr:
            raise ControlEnvironmentMoved(err)
        raise Fail("control-environment", f"{what}: {err}")

    def session_deployed_value(self, variables: dict) -> str:
        """Issue 1436: the value of STAGE_DEPLOYED_VARIABLE of the run-session function (crates/run-session/src/stage_values.rs) from the function's own
        `variables`: the value of each parameter that RUNTIME_ARN_PARAMETER, INSTANCES_RUNTIME_ARN_PARAMETER and CAPACITY_PROVIDER_ID_PARAMETER name (null for a
        parameter that does not exist or a variable the function does not have), and `protocols`: for each runtime whose ARN parameter the function names, the
        protocol parameter of the version its `live` endpoint serves (`live_versions`) with its value; a parameter that does not exist is left out. The
        protocol parameter's name is run-session's `protocol_parameter`: the runtime ARN parameter without `-runtime-arn`, then `-protocol/v<N>`
        (PROTOCOL_PARAM). Compact JSON, members in this order. A read that fails is `DEPLOY-FAIL control-environment` naming the parameter, and a failure
        of `live_versions` (a refused or failed AWS call, or a stack answer that `outputs` cannot read) is too, naming the function."""
        def read(name: str | None) -> str | None:
            if not name:
                return None
            try:
                return self.read_param(name)
            except Fail as e:
                raise Fail("control-environment", f"the parameter {name} cannot be read ({e.detail})") from None
        named = {key: variables.get(key) or None for key in SESSION_PARAMETER_VARIABLES}
        protocols: dict[str, str] = {}
        fn = f"{self.prefix}-run-session"
        try:
            live = self.live_versions()
        except Fail as e:
            raise Fail("control-environment", f"the live versions for {fn} cannot be read ({e.detail})") from None
        except ValueError as e:
            raise Fail("control-environment", f"the live versions for {fn} cannot be read ({e})") from None
        for v in live:
            slug = RUNTIME_SLUGS.get(v["name"])
            version = str((v.get("endpoint") or {}).get("liveVersion") or "")
            arn_parameter = f"/hamh/{self.stage}/{slug}-runtime-arn"
            if slug is None or not VERSION_NUMBER.fullmatch(version) or arn_parameter not in named.values():
                continue
            name = PROTOCOL_PARAM.format(stage=self.stage, slug=slug, version=version)
            held = read(name)
            if held is not None:
                protocols[name] = held
        return json.dumps({"v": 1, "runtimeArn": read(named["RUNTIME_ARN_PARAMETER"]), "instancesRuntimeArn": read(named["INSTANCES_RUNTIME_ARN_PARAMETER"]),
                           "capacityProvider": read(named["CAPACITY_PROVIDER_ID_PARAMETER"]), "protocols": protocols}, separators=(",", ":"))

    def session_environment(self, *, remove: bool = False) -> str:
        """Issue 1436: keeps the run-session function's variable STAGE_DEPLOYED_VARIABLE equal to the parameters its own variables name (`session_deployed_value`),
        so a session start and the hold's look read the runtime ARNs, the capacity provider's id and the live versions' protocols from the environment, and the
        deploy lock from the harness table item, with no Parameter Store call. The review of issue 1436: `deploy_stack` calls it with `remove` right before the
        runtimes stack, which removes the variable (`removed`, or `unchanged` when the function has none), so run-session reads the parameters while that stack
        may replace a runtime or the capacity provider; a removal that fails stops the deploy before the stack changes. It writes the value right after the
        runtimes stack and after the orchestration stack, whose update replaces the function's environment with the template's, and wherever
        `control_environment` runs (step 7, the end of `--relabel`, the label lowering). A write that fails after the runtimes stack ends the deploy with no
        variable, so the function keeps reading the parameters until a later deploy writes it. The write is `function_environment`'s: a value that is
        unchanged writes nothing, a function that does not exist yet is skipped with one line, any other failure is `DEPLOY-FAIL control-environment` naming
        the function or the parameter."""
        def no_value(_variables: dict) -> None:
            return None
        return self.function_environment(f"{self.prefix}-run-session", no_value if remove else self.session_deployed_value, "session environment")

    def control_environment(self) -> str:
        """Issue 1329, part c: keeps the control-api function's variable STAGE_DEPLOYED_VARIABLE equal to the parameters it copies (`stage_deployed_value`), so a
        run start reads them from its environment and makes no Parameter Store call. It runs at step 7 (after the parameters and the label, before the deploy
        record, the settings record `deployed` and the open of the caller's lock), at the end of `--relabel` and after the label lowering, and writes when the
        function's value differs, also when this run wrote no parameter. It waits until no update of the function is under way (`lambda wait function-updated`,
        which reads GetFunctionConfiguration), reads the configuration, sets this one variable and keeps every other, checks that the merged variables stay within
        LAMBDA_ENVIRONMENT_LIMIT bytes (the UTF-8 bytes of their JSON object, keys included; nothing is dropped or cut), and updates the configuration with the
        revision id of that read; an update that another writer got in first (PreconditionFailedException) is read and merged again, up to
        CONTROL_ENVIRONMENT_TRIES times. A function that does not exist yet (a fresh stage before its control stack) is skipped with one line: nothing reads it. Any
        other failure is `DEPLOY-FAIL control-environment <detail>`, so a failed write never ends in a recorded deploy."""
        value = self.stage_deployed_value()

        def stage_value(_variables: dict) -> str:
            return value
        return self.function_environment(f"{self.prefix}-control-api", stage_value, "control environment")

    def function_environment(self, fn: str, value_of, words: str) -> str:
        """The write of STAGE_DEPLOYED_VARIABLE of `control_environment` (control-api) and of `session_environment` (run-session, issue 1436) for the function
        `fn`: the value is `value_of(<the variables the function has now>)`, the lines start with `words`, and everything else is as `control_environment`
        says: the wait, the read, the merge of this one variable, the size check, the revision id, the tries after PreconditionFailedException, the line of a
        function that does not exist yet and `DEPLOY-FAIL control-environment` (whose detail names `fn`). A `value_of` that answers None removes the variable
        and keeps every other (issue 1436 review; `session_environment` with `remove`)."""
        values: dict[str, str | None] = {}
        for _ in range(CONTROL_ENVIRONMENT_TRIES):
            if self.lambda_call("lambda", "wait", "function-updated", "--function-name", fn, missing=True) is None:
                say(f"{words}: the function {fn} does not exist yet, so {STAGE_DEPLOYED_VARIABLE} is not written; nothing reads it")
                return "no-function"
            conf = self.lambda_call("lambda", "get-function-configuration", "--function-name", fn, missing=True)
            if conf is None:
                say(f"{words}: the function {fn} does not exist yet, so {STAGE_DEPLOYED_VARIABLE} is not written; nothing reads it")
                return "no-function"
            current = dict(((conf.get("Environment") or {}).get("Variables")) or {})
            if "value" not in values:
                values["value"] = value_of(current)
            value = values["value"]
            if value is None:
                # Issue 1436 review: no value removes the variable (the run-session function reads its parameters until it is written again)
                if STAGE_DEPLOYED_VARIABLE not in current:
                    say(f"{words}: {fn} has no {STAGE_DEPLOYED_VARIABLE}, so it reads the stage's parameters")
                    return "unchanged"
                merged = {k: v for k, v in current.items() if k != STAGE_DEPLOYED_VARIABLE}
            elif current.get(STAGE_DEPLOYED_VARIABLE) == value:
                say(f"{words}: {STAGE_DEPLOYED_VARIABLE} of {fn} already holds the stage's parameters")
                return "unchanged"
            else:
                merged = dict(current, **{STAGE_DEPLOYED_VARIABLE: value})
            size = len(json.dumps(merged, separators=(",", ":"), ensure_ascii=False).encode("utf-8"))
            if size > LAMBDA_ENVIRONMENT_LIMIT:
                raise Fail("control-environment", f"the variables of {fn} with {STAGE_DEPLOYED_VARIABLE} would take {size} bytes, more than Lambda's "
                                                  f"{LAMBDA_ENVIRONMENT_LIMIT}; nothing was written")
            self.changed = True
            try:
                self.lambda_call("lambda", "update-function-configuration", "--function-name", fn, "--environment",
                                 json.dumps({"Variables": merged}, separators=(",", ":")), "--revision-id", str(conf.get("RevisionId") or ""))
            except ControlEnvironmentMoved:
                continue
            self.lambda_call("lambda", "wait", "function-updated", "--function-name", fn)
            if value is None:
                say(f"{words}: {STAGE_DEPLOYED_VARIABLE} of {fn} removed, so it reads the stage's parameters until it is written again")
                return "removed"
            say(f"{words}: {STAGE_DEPLOYED_VARIABLE} of {fn} written from the stage's parameters")
            return "written"
        raise Fail("control-environment", f"the configuration of {fn} changed under each of {CONTROL_ENVIRONMENT_TRIES} writes of {STAGE_DEPLOYED_VARIABLE}")

    def lower_release_label(self) -> None:
        """A label above this deploy's VERSION is lowered to it before the first stack change. The label of the deploy that is being replaced names the live source
        tree until this deploy writes its digests, so control-api, built with this deploy's older VERSION, would report the higher one if this deploy changed its stacks
        and did not finish. A label that is not above this VERSION is not written (the usual forward deploy writes nothing here); a label that cannot be read is left,
        and this deploy goes on as it did before the lowering existed."""
        version = self.version_text()
        now = self.version_pair(version)
        if now is None:
            return
        name = RELEASE_LABEL_PARAM.format(stage=self.stage)
        try:
            held = self.read_param(name)
        except Fail as e:
            say(f"release label not read before the first stack change: {e.detail}")
            return
        m = LABEL_VALUE.fullmatch((held or "").strip())
        then = self.version_pair(m.group(1)) if m else None
        if then is None or then <= now:
            return
        self.put_param(name, f"{version} {m.group(2)}")
        say(f"release label {m.group(1)} lowered to {version} {name}: this deploy builds that version")
        # Issue 1329, part c: the header of the stage's API service reads the label from the control-api variable
        self.control_environment()
        # Issue 1436: and the run-session variable where the control-api one is written
        self.session_environment()

    def begin_changes(self) -> None:
        """Right before the first stack change (the bootstrap of an account that has none, else the first cdk deploy): the label is brought down to this deploy's VERSION when
        it is above it, then the record says `deploying`. After this point no refusal is left; a failure is DEPLOY-FAIL."""
        if self.changed:
            return
        self.lower_release_label()
        self.write_settings_record("deploying")
        self.changed = True

    def lock_name(self) -> str:
        return LOCK_PARAM.format(stage=self.stage)

    def read_lock_text(self, env: dict | None = None) -> str | None:
        """The value of the lock as SSM holds it, None when there is no lock."""
        doc = self.aws("ssm", "get-parameter", "--name", self.lock_name(), ok_missing=("ParameterNotFound",), env=env)
        if not doc:
            return None
        return (doc.get("Parameter") or {}).get("Value") or ""

    @staticmethod
    def lock_lines(text: str) -> dict:
        return dict(line.split("=", 1) for line in text.splitlines() if "=" in line)

    def read_lock(self, env: dict | None = None) -> dict | None:
        text = self.read_lock_text(env=env)
        return None if text is None else self.lock_lines(text)

    @staticmethod
    def describe_lock(held: dict) -> str:
        return ", ".join(f"{k} {held.get(k) or 'unknown'}" for k in ("holder", "started", "route", "commit"))

    @staticmethod
    def renew_interval() -> float:
        """LOCK_RENEW_S, or the shorter interval DEPLOY_LOCK_RENEW_S names (a test hook: it can shorten the interval, never lengthen it)."""
        try:
            given = float(os.environ.get(LOCK_RENEW_VARIABLE) or LOCK_RENEW_S)
        except ValueError:
            return LOCK_RENEW_S
        return given if 0 < given <= LOCK_RENEW_S else LOCK_RENEW_S

    @staticmethod
    def settle_interval() -> float:
        """LOCK_SETTLE_S, or the shorter pause DEPLOY_LOCK_SETTLE_S names (a test hook: it can shorten the pause, never lengthen it; 0 is no pause)."""
        try:
            given = float(os.environ.get(LOCK_SETTLE_VARIABLE) or LOCK_SETTLE_S)
        except ValueError:
            return LOCK_SETTLE_S
        return given if 0 <= given <= LOCK_SETTLE_S else LOCK_SETTLE_S

    def lock_time(self) -> str:
        return self.clock().strftime("%Y-%m-%dT%H:%M:%SZ")

    def lock_value(self) -> str:
        lines = [f"{k}={self.lock_fields[k]}" for k in LOCK_FIELDS]
        if self.lock_idle:
            # The stage's API service starts runs under a lock with this line; the release label alone changes nothing the stage runs
            lines.append(LOCK_OPEN_LINE)
        return "\n".join(lines)

    def start_lock_keeper(self) -> None:
        """A4.3: a daemon thread renews the lock this deploy took while the deploy runs, the long waits in cdk, cargo and CodeBuild included.: it
        renews the caller's lock the same way (`renew_caller_lock`). `release_lock` stops it; a deploy that is killed takes it along, and its lock then
        ages like any lock nobody renews."""
        self.lock_stop = threading.Event()
        self.lock_env = dict(self.env)
        self.lock_thread = threading.Thread(target=self.keep_lock, args=(self.lock_stop.wait,), name="deploy-lock-keeper", daemon=True)
        self.lock_thread.start()

    def keep_lock(self, wait) -> None:
        """Renews the lock every time `wait(<seconds>)` ends without the stop signal (`wait` returns True when the deploy ends), until a renewal finds
        that the lock is no longer this deploy's."""
        while not wait(self.lock_renew_s):
            with self.lock_cycle:
                # The deploy opened the caller's lock, or ended, while this renewal waited for its turn: nothing is written any more
                if self.lock_stop.is_set():
                    return
                if not self.renew_lock():
                    return

    def renew_lock(self) -> bool:
        """One renewal of the lock this deploy took: a new `started`, written over the lock only while the lock still holds this deploy's token. A lock
        that is gone is taken again (create-only, tagged). False when the lock belongs to another deploy by now, or the deploy has ended: nothing is
        written and the renewals stop. A call that fails is said and tried again at the next interval; it never ends the deploy. Under the caller's lock
        the renewal is `renew_caller_lock`."""
        if self.lock_caller:
            return self.renew_caller_lock()
        name, env = self.lock_name(), self.lock_env
        try:
            held = self.read_lock(env=env)
            if held is not None and held.get("token") != self.lock_fields["token"]:
                say(f"the deploy lock {name} now belongs to another deploy ({self.describe_lock(held)}); it is left alone and this deploy stops renewing it")
                return False
            if self.lock_stop.is_set():
                return False
            self.lock_fields["started"] = self.lock_time()
            if held is not None:
                self.lock_put(self.lock_value(), create=False, env=env)
            elif self.lock_put(self.lock_value(), create=True, env=env) is not None:
                # Create-only, as in `take_lock`: when another deploy took the name this moment, the next renewal reads its token and stops.
                self.tag_param(name, env=env)
                say(f"the deploy lock {name} was gone while this deploy runs and is taken again")
        except (Fail, LockCopyFailed, OSError, ValueError, RuntimeError) as e:
            say(f"the deploy lock {name} could not be renewed ({getattr(e, 'detail', '') or e}); the next try is in {self.lock_renew_s:g} s")
        return True

    def renew_caller_lock(self) -> bool:
        """One renewal of the lock the caller holds (HAMH_DEPLOY_LOCK_TOKEN). The stage's API service starts no new runs while the lock was written
        within the last 30 minutes, and the setup that holds it may have stopped following its build while this deploy still changes the stage. The lock is
        written again as it was read, every line in its order, with one last line `renewed=<UTC time>`: the value changes, so the time SSM records moves,
        and nothing setup decides by (`started`, `holder`, `parties`) is touched. False, with nothing written and the renewals stopped, when the lock is no
        longer the caller's to keep closed: it holds another token, it says `deploys=no`, it is gone (the caller's to take again, and deleting it is the
        operator's way to open the stage), or the deploy has ended. A call that fails is said and tried again at the next interval; it never ends the deploy."""
        name, env = self.lock_name(), self.lock_env
        try:
            text = self.read_lock_text(env=env)
            if text is None:
                say(f"the deploy lock {name} is gone while this deploy runs under it; it is the caller's lock, so this deploy does not take it again and stops renewing it")
                return False
            held = self.lock_lines(text)
            if held.get("token") != self.lock_caller:
                say(f"the deploy lock {name} now belongs to another deploy ({self.describe_lock(held)}); it is left alone and this deploy stops renewing it")
                return False
            if held.get("deploys") == "no":
                say(f"the deploy lock {name} now says that its holder deploys nothing (deploys=no); it is left alone and this deploy stops renewing it")
                return False
            if self.lock_stop.is_set():
                return False
            lines = [ln for ln in text.splitlines() if not ln.startswith(LOCK_RENEWED_KEY + "=")]
            lines.append(f"{LOCK_RENEWED_KEY}={self.lock_time()}")
            self.lock_put("\n".join(lines), create=False, env=env)
        except (Fail, OSError, ValueError, RuntimeError) as e:
            say(f"the deploy lock {name} could not be renewed ({getattr(e, 'detail', '') or e}); the next try is in {self.lock_renew_s:g} s")
        return True

    def open_caller_lock(self) -> None:
        """The deploy has finished and the settings record says so, so nothing changes the stage any more. The lock the caller holds (HAMH_DEPLOY_LOCK_TOKEN) is
        written once more with the line `deploys=no`: the stage's API service starts runs again, while the caller keeps the lock for what follows the deploy (setup's
        build makes the client, and setup installs it and removes the runner under the lock). The renewals stop first, and the open waits for a renewal that is under
        way (`lock_cycle`); when that takes longer than LOCK_JOIN_S nothing is written. The lock is written as it is read, every line in its order, without the
        `renewed=` line and with `deploys=no` last, and only while it still holds the caller's token. SSM has no conditional write, so a renewal of the caller that
        read the lock before this write and wrote after it replaces the line: after `lock_settle_s` seconds the lock is read back and written once more when the line
        is gone. A lock that is gone or belongs to another deploy is left alone. A call that fails is said and never fails the deploy: the caller writes the line
        itself when it sees its build end. Under a lock with the line `starts=yes` the stage started runs all the time: the line stays in the lock like
        every other, and the deploy says that the stage kept starting runs. The line names the call that failed: the write that opens the lock (nothing was written), the read-back (the line
        was written), or the write that puts the line back (the caller's write had replaced it). A lock this deploy took itself is not opened: `release_lock`
        deletes it a moment later."""
        if not self.lock_caller:
            return
        name = self.lock_name()
        self.lock_stop.set()
        if not self.lock_cycle.acquire(timeout=LOCK_JOIN_S):
            say(f"the deploy lock {name} is not written to say that the deploy has ended: a renewal of it is still under way. The caller writes that when it sees its build end")
            return
        wrote, reading = False, True
        try:
            for attempt in (1, 2):
                reading = True
                text = self.read_lock_text()
                reading = False
                if text is None:
                    say(f"the deploy lock {name} is gone at the end of this deploy; it was the caller's lock, and nothing is written")
                    return
                held = self.lock_lines(text)
                if held.get("token") != self.lock_caller:
                    say(f"the deploy lock {name} now belongs to another deploy ({self.describe_lock(held)}); it is left alone")
                    return
                if LOCK_OPEN_LINE in text.splitlines():
                    return
                lines = [ln for ln in text.splitlines() if not ln.startswith(LOCK_RENEWED_KEY + "=")]
                lines.append(LOCK_OPEN_LINE)
                self.lock_put("\n".join(lines), create=False)
                if attempt == 2:
                    say(f"deploy lock {name}: a write of the caller at the same moment had replaced the line {LOCK_OPEN_LINE}; it is written again")
                    return
                wrote = True
                # The line starts=yes is kept like every other line, and under it the stage started runs all the time, so nothing starts "again"
                runs = ("; the stage kept starting runs under this lock (starts=yes)" if LOCK_STARTS_LINE in lines else " and the stage starts runs again")
                say(f"deploy lock {name}: the deploy has ended and its record is written, so the lock now says {LOCK_OPEN_LINE}{runs}; the caller keeps the lock")
                if self.lock_settle_s > 0:
                    time.sleep(self.lock_settle_s)
        except (Fail, OSError, ValueError, RuntimeError) as e:
            why = getattr(e, "detail", "") or e
            if not wrote:
                say(f"the deploy lock {name} could not be written to say that the deploy has ended ({why}). The caller writes that when it sees its build end")
            elif reading:
                # the write went through one line earlier; only the look for a write of the caller that replaced the line did not
                say(f"the deploy lock {name} could not be read back after that write ({why}): the line {LOCK_OPEN_LINE} was written, and a write of the caller at "
                    "the same moment may have replaced it. The caller writes it again when it sees its build end")
            else:
                say(f"deploy lock {name}: a write of the caller at the same moment had replaced the line {LOCK_OPEN_LINE}, and it could not be written again "
                    f"({why}). The caller writes it when it sees its build end")
        finally:
            self.lock_cycle.release()

    def take_lock(self, deploys: bool = True) -> None:
        """C6, the deploy side. With HAMH_DEPLOY_LOCK_TOKEN the caller (setup) holds the lock: the deploy checks the token, takes and deletes nothing, and
        writes the caller's lock again while it runs. Without it the deploy takes the lock itself, create-only (a lock that
        exists is someone else's), tagged, with route=manual, and keeps its `started` fresh (`start_lock_keeper`); `release_lock` deletes it when the deploy ends.
        `deploys` is False for the release label alone, a hold that changes nothing the stage runs: it runs under a caller's lock that says
        `deploys=no` (the lock of an update that builds only the client; that lock is neither renewed nor written), and the lock it takes itself carries that
        line, so the stage's API service keeps starting runs."""
        name = self.lock_name()
        token = os.environ.get(LOCK_CALLER_VARIABLE, "").strip()
        if token:
            held = self.read_lock()
            if held is None:
                raise Fail("lock", f"{LOCK_CALLER_VARIABLE} is set, but the stage has no deploy lock {name}: the deploy that took it has ended, or its lock was replaced.",
                           action="Run the update again; it takes the lock anew.")
            if held.get("token") != token:
                raise Fail("lock", f"another deploy holds the deploy lock {name} ({self.describe_lock(held)}).",
                           action="It may be your own earlier setup. Wait until it ends, then deploy again.")
            if held.get("deploys") == "no" and not deploys:
                # Under: the label changes nothing the stage runs, so it is written under the lock of an update that builds only the client. That
                # lock stays open to new runs and is the caller's to write: no keeper renews it.
                say(f"deploy lock {name} held by the caller ({self.describe_lock(held)}); it says deploys=no, and the release label changes nothing the stage runs")
                self.lock_caller = token
                self.copy_lock_soft()
                return
            if held.get("deploys") == "no":
                # The stage's API service starts runs under a lock with this line, so a deploy must never run under one.
                raise Fail("lock", f"the deploy lock {name} says that its holder deploys nothing (deploys=no), so this deploy does not run under it.",
                           action="Run the update again; it takes a lock of its own for the deploy.")
            # The stage's API service starts runs under a lock with this line, so the guard of this deploy refuses every new worker runtime version.
            self.lock_starts = held.get("starts") == "yes"
            # Issue 1247 part B: `./setup.sh --update --allow-active-runs` writes this line; the guard of this deploy then takes the new rule.
            if held.get("active") == "yes":
                self.allow_active = True
            say(f"deploy lock {name} held by the caller ({self.describe_lock(held)})"
                + ("; it says starts=yes, so the stage keeps starting runs and this deploy makes no new worker runtime version" if self.lock_starts else ""))
            self.lock_caller = token
            # Issue 1329, part c: the caller's lock is copied into the lock item once when the deploy starts (a caller whose take found no table yet)
            self.copy_lock_soft()
            self.start_lock_keeper()
            return
        self.lock_idle = not deploys
        self.lock_fields = dict(zip(LOCK_FIELDS, (secrets.token_hex(16), f"{socket.gethostname()}:{os.getpid()}", self.caller_arn, "manual", self.lock_time(),
                                                  self.commit, "", "")))
        # Create-only (no --overwrite): a name that exists is another deploy's lock. Issue 1329, part c: the lock item is put right after the create, before
        # anything else; a put that failed, or whose outcome is unknown, undoes the take (the item of this token, then the parameter) and refuses.
        try:
            created = self.lock_put(self.lock_value(), create=True, take=True)
        except LockCopyFailed as e:
            self.lock_delete(self.lock_fields["token"])
            raise Fail("lock", f"the deploy lock item of {self.table_name()} could not be written after the lock {name} was taken ({e}), so the lock was given back.",
                       action="Nothing was changed. Deploy again.") from None
        if created is None:
            held = self.read_lock() or {}
            raise Fail("lock", f"another deploy holds the deploy lock {name} ({self.describe_lock(held)}).",
                       action=f"It may be your own earlier setup. Wait until it ends, then deploy again; when no deploy of this stage is running, delete the "
                              f"lock and deploy again:  {lock_item_delete_command(self.table_name())}  and then  aws ssm delete-parameter --name {name}")
        self.lock_owned = True
        self.tag_param(name)
        say(f"deploy lock {name} taken (route manual)" + ("; it says deploys=no, so the stage keeps starting runs" if self.lock_idle else ""))
        self.start_lock_keeper()

    @contextlib.contextmanager
    def deploy_lock(self, deploys: bool = True):
        """`take_lock` on entry, `release_lock` on exit, however the block ends. `take_lock` runs inside the try block: a call that fails after its create-only
        put (the tag call) releases the lock this deploy created, instead of leaving it to block the next deploy for 30 minutes. `deploys=False` is the hold of the
        release label alone (see `take_lock`)."""
        try:
            self.take_lock(deploys)
            yield
        finally:
            self.release_lock()

    def release_lock(self) -> None:
        """Ends the lock this deploy took (`take_lock` without a token); a lock the caller holds is the caller's to delete. The keeper stops first, for the
        caller's lock too. Then the lock is deleted only while it still holds this deploy's token (A4.3): a lock that another deploy replaced, as setup does
        with a lock it takes for abandoned, is left alone, and a line says so. SSM has no conditional delete, so the token is read right before the delete."""
        self.lock_stop.set()
        if self.lock_thread is not None:
            self.lock_thread.join(timeout=LOCK_JOIN_S)
            self.lock_thread = None
        if not self.lock_owned:
            return
        self.lock_owned = False
        name = self.lock_name()
        try:
            held = self.read_lock()
        except Fail as e:
            say(f"the deploy lock {name} could not be read ({e.detail or e}) and is left as it is; when it still names holder {self.lock_fields.get('holder')}, "
                f"delete it before the next deploy of this stage:  {lock_item_delete_command(self.table_name())}  and then  aws ssm delete-parameter --name {name}")
            return
        if held is None:
            # the parameter is gone; a copy of this deploy's acquisition may still be in the table (its condition leaves any other copy alone)
            try:
                self.delete_lock_item(LOCK_ITEM_MINE, {":t": {"S": self.lock_fields.get("token", "")}})
            except LockCopyFailed as e:
                say(f"the deploy lock item of {self.table_name()} could not be deleted ({e}); when no deploy of this stage is running, delete it:  "
                    f"{lock_item_delete_command(self.table_name())}")
            return
        if held.get("token") != self.lock_fields.get("token"):
            say(f"the deploy lock {name} now belongs to another deploy ({self.describe_lock(held)}); it is left alone")
            return
        self.lock_delete(self.lock_fields["token"])

    def record_assets(self) -> None:
        key = f"s3://{self.bucket}/deploy/{self.stage}/cdk-assets.json"
        prev = self.run([self.aws_bin, "s3", "cp", key, "-", "--region", self.region])
        files, images = set(self.assets["files"]), set(self.assets["images"])
        if prev.returncode == 0 and prev.stdout.strip():
            old = json.loads(prev.stdout)
            files |= {(f["bucket"], f["key"]) for f in old.get("files", [])}
            images |= {(i["repository"], i["tag"]) for i in old.get("images", [])}
        doc = {"files": [{"bucket": b, "key": k} for b, k in sorted(files)],
               "images": [{"repository": r, "tag": t} for r, t in sorted(images)]}
        with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as f:
            json.dump(doc, f, indent=1)
        up = self.run([self.aws_bin, "s3", "cp", f.name, key, "--region", self.region, "--only-show-errors"])
        os.unlink(f.name)
        if up.returncode != 0:
            raise Fail("assets-record", up.stderr.strip()[-200:])
        say(f"recorded {len(doc['files'])} asset objects and {len(doc['images'])} asset images at {key}")

    def write_image_record(self, name: str, buildspec: str, repo: str, tag: str, image: str, envs: dict[str, str], *, build_id: str,
                           recipe: str | None = None) -> None:
        """The record of one image this deploy built on CodeBuild ARM. `build_id` is the id of the CodeBuild
        build (scripts/codebuild-run.sh prints it); R21 reads the build back to see it ran on an ARM environment. `recipe` is the
        digest of the binaries' build recipe (scripts/lib/agentd_build.py); a delivery image has none."""
        doc = self.aws("ecr", "describe-images", "--repository-name", repo, "--image-ids", f"imageTag={tag}",
                       ok_missing=("ImageNotFoundException",))
        size = ((doc or {}).get("imageDetails") or [{}])[0].get("imageSizeInBytes")
        crit = Path(os.environ.get("DEPLOY_CRITERIA", ""))
        now = dt.datetime.now(dt.timezone.utc)
        rec = {
            "schemaVersion": 1, "kind": "image-build", "createdAt": now.strftime("%Y-%m-%dT%H:%M:%SZ"),
            "host": socket.getfqdn(), "account": self.account, "region": self.region, "stage": self.stage,
            "codeSha": self.git("rev-parse", "HEAD"), "sourceTree": digests.source_tree(self.root),
            "deploymentConfigDigest": self.config_digest,
            # Known once every stack is up; the deploy record that follows names it.
            "deploymentDigest": None, "imageDigest": image.split("@", 1)[1],
            "criteriaSha256": hashlib.sha256(crit.read_bytes()).hexdigest() if crit.is_file() else None,
            "result": "pass",
            "inputs": {"image": name, "buildspec": buildspec, "repository": repo, "imageTag": tag,
                       "binaries": {k: v for k, v in sorted(envs.items()) if k.endswith("_SHA256")},
                       **({"recipeDigest": recipe} if recipe else {}),
                       **({"langFamily": envs["LANG_FAMILY"]} if "LANG_FAMILY" in envs else {})},
            "measurements": {"buildHost": "codebuild", "codebuildBuildId": build_id, "image": image, "sizeBytes": size},
            "runIds": [], "notes": "built by scripts/codebuild-run.sh on the stage's CodeBuild ARM project",
        }
        if "CLINE_SHA256" in envs:
            # R24: "the value every worker image asserted at image build". The build COPYs the promoted fork after
            # `sha256sum -c` of build/cline against CLINE_SHA256, and ensure_fork verified that value, the lock's binarySha256, against
            # the S3 object the build downloads. The images that carry no fork (verifier, evaluator, delivery) state none.
            fork = self.fork or {}
            if fork.get("sha256") != envs["CLINE_SHA256"]:
                raise Fail("image-record", f"{name}: the build asserted CLINE_SHA256 {envs['CLINE_SHA256'][:12]}, the verified fork binary "
                                           f"is {str(fork.get('sha256'))[:12]}")
            rec["measurements"]["clineSha256"] = fork["sha256"]
            rec["measurements"]["forkBinary"] = {k: v for k, v in fork.items() if k != "sha256"}
        d = Path(os.environ.get("DEPLOY_RECORD_DIR", f"{RECORDS}/deploy"))
        d.mkdir(parents=True, exist_ok=True)
        path = d / f"{now:%Y-%m-%d}-image-build-{self.stage}-{name}-{tag[-12:]}-{self.account}.json"
        path.write_text(json.dumps(rec, indent=1) + "\n")
        say(f"image record {path}")

    def write_record(self, rec: dict) -> None:
        d = Path(os.environ.get("DEPLOY_RECORD_DIR", f"{RECORDS}/deploy"))
        d.mkdir(parents=True, exist_ok=True)
        path = d / f"{dt.datetime.now(dt.timezone.utc):%Y-%m-%d}-deploy-{self.stage}-{rec['codeSha'][:7]}-{self.account}.json"
        path.write_text(json.dumps(rec, indent=1) + "\n")
        say(f"record {path}")

    # ---- main -------------------------------------------------------------------------------

    def deploy(self) -> str:
        start = dt.datetime.now(dt.timezone.utc)
        sha = self.git("rev-parse", "HEAD")
        tree = digests.source_tree(self.root)
        self.sha, self.tree = sha, tree
        self.commit = self.source_commit(sha)
        say(f"stage={self.stage} sha={sha[:7]} sourceTree={tree[:12]} profile={self.env['AWS_PROFILE']}")
        if self.commit != sha:
            say(f"source commit {self.commit} ({SOURCE_COMMIT_VARIABLE}); the tree deployed is at {sha[:7]}")
        self.check_account()
        azs = self.check_azs()
        vpc = self.check_vpc_cidr()
        self.settle_owner()
        # The lock comes after the owner (it is tagged with the stage's owner, as every parameter the deploy tags by hand) and before the
        # stage's records and settings are read; it is released when the deploy ends, after a failure or a refusal too.
        with self.deploy_lock():
            self.report_config_record()
            doc = self.aws("ssm", "get-parameter", "--name", f"/hamh/{self.stage}/worker-revision", ok_missing=("ParameterNotFound",))
            current = int(doc["Parameter"]["Value"]) if doc else 0
            self.revision = current + 1 if self.bump else current
            say(f"worker revision {self.revision}{' (bumped from %d)' % current if self.bump else ''}")
            # Every stage setting resolved (explicit, kept, live, default) and handed to the cdk calls, before anything is built.
            consent = self.settle_settings()
            # Issue 1418: a size on V1 is refused here, before the guard and before anything is built.
            self.refuse_size_on_v1()
            # The test switch of the storage notice is for a test stage; on at any other stage is refused here, before the guard and before anything is built.
            self.refuse_test_switch()
            # Issue 1049: the EFS work tree is for a test stage of an entry with the role test; on at any other stage is refused here, before anything is built.
            self.refuse_work_tree()
            # Issue 781: the session limit of every session of the stage, said once with the live function's value; the record keeps it.
            self.slice_deadline = self.slice_deadline_state()
            self.say_slice_deadline(self.slice_deadline)
            # The Instances part is never removed by a deploy. Said and refused first, before the guard and before anything is built: waiting for the runs to end would not help.
            self.instances_state = self.compute_instances_state()
            self.say_compute_instances(self.instances_state)
            self.refuse_instances_off(self.instances_state)
            self.require_consent(consent)
            guarded = self.bump
            if self.bump:
                self.guard(report=True)
            # A tools mode other than the live runtime's is a runtime environment change, so a new runtime version. It is said and guarded
            # before the Lambda build, so a refusal costs seconds; a deploy that is also a bump or a new image asks the guard once.
            self.tools_state = self.tools_mode_state()
            self.say_tools_mode(self.tools_state)
            if self.tools_state["change"] and not guarded:
                self.guard(report=True)
                guarded = True
            # Issue 774: the platform version is part of what the runtime runs; a change makes a new runtime version, so it meets the same guard, before the Lambda build.
            self.platform_st = self.platform_state()
            self.say_platform(self.platform_st)
            if self.platform_st["change"] and not guarded:
                self.guard(report=True)
                guarded = True
            # Issue 1418: the V2 size is part of what the runtime runs too: a change makes a new runtime version and meets the same guard.
            self.size_st = self.size_state()
            self.say_size(self.size_st)
            if self.size_st["change"] and not guarded:
                self.guard(report=True)
                guarded = True
            # The isolation words are part of each runtime's environment. A live runtime that lacks one or carries another gets a new runtime version from this deploy
            # (the stage was deployed before the word existed, or by another tree), so it meets the same guard, before the Lambda build.
            self.isolation = self.isolation_state()
            self.say_isolation(self.isolation)
            if self.isolation["change"] and not guarded:
                self.guard(report=True)
                guarded = True
            # The test switch is a word of each worker runtime's environment. A word other than a live runtime's makes a new runtime version, so it is said
            # and meets the same guard, before the Lambda build.
            self.test_switch = self.test_switch_state()
            self.say_test_switch(self.test_switch)
            if self.test_switch["change"] and not guarded:
                self.guard(report=True)
                guarded = True
            # Issue 1049: the work tree's mount and root are part of the microVM runtime's configuration, so a word other than the live runtime's makes a new runtime
            # version and meets the same guard; off also deletes the file system with the trees of the runs on it.
            self.work_tree = self.work_tree_state()
            self.say_work_tree(self.work_tree)
            if self.work_tree["change"]:
                # Unlike a new image, a change of the work tree is not one that --allow-active-runs lets a running run outlive on its pinned version: off deletes
                # the file system that version mounts, and on moves where the run's next session looks for its tree. It is refused while runs are active.
                self.refuse_work_tree_change()
            if self.work_tree["change"] and not guarded:
                self.guard(report=True)
                guarded = True
            # Adding the Instances part changes the runtimes, so it meets the same guard, before the Lambda build.
            if self.instances_state["change"] and not guarded:
                self.guard(report=True)
                guarded = True
            # Issue 1383: whether the worker image is new is decided before the Lambda build too (cargo metadata, the image tag, the lookup of the image), and a
            # new image meets the guard here, so a refusal of a manual deploy costs seconds, as each guard above.
            meta = self.run([*self.cargo, "metadata", "--format-version", "1", "--locked"])
            if meta.returncode != 0:
                raise Fail("cargo-metadata", meta.stderr.strip()[-200:])
            doc = json.loads(meta.stdout)
            tag = self.image_tag(WORKER_IMAGE, doc)
            image = self.find_image(tag) if self.repo_exists() else None
            if not guarded and self.current_image and image != self.current_image:
                # A new worker image is a new runtime version.
                self.guard(report=True)
                guarded = True
            self.build_lambda()
            self.install_infra()
            # Same hashing as the worker key (git tree hashes of the inputs), over the delivery inputs.
            delivery_tag = "dl-" + digests._hash_paths(
                self.root, [*digests.local_crate_closure(doc, DELIVERY_PACKAGE), *DELIVERY_IMAGE_PATHS])
            order = self.stack_order()
            say("stacks " + " ".join(order))
            # A changed provider configuration is a different provider name, which CloudFormation replaces (the machines on the old provider go): the same guard as a new runtime version.
            replaced = self.provider_replacement()
            if replaced:
                say(f"capacity provider: the live provider is {replaced[0]} and this deploy's configuration gives {replaced[1]}, so CloudFormation REPLACES it and deletes the old one with the machines on it")
                self.require_provider_consent(replaced)
                if not guarded:
                    self.guard(report=True)
                    guarded = True
            boot = self.check_bootstrap()
            if image is None:
                # The fork binary of the image to build, looked up read-only: a pointer to a missing binary is refused before any stack change.
                self.lookup_fork()
            # Every check that can refuse has passed. The first stack change (create_bootstrap, else the first deploy_stack) writes the settings record with
            # status=deploying first (begin_changes); a failure before it, the image build included, leaves every stack as it was.
            # Issue 1383: the protocol the guard learned for a running run's `v<N>` from the records of its worker is written create-only now, before any
            # stack change and so before `live` moves.
            self.record_learned_protocols()
            if boot["outcome"] == "missing":
                boot = self.create_bootstrap(boot)
            if image:
                say(f"image {tag[:15]} found {image.rsplit(':', 1)[-1][:12]}")
            else:
                if not self.repo_exists():
                    say("phase-1 pass: the stage has no worker repository yet")
                    for name in order:
                        self.deploy_stack(name, None)
                say(f"image {tag[:15]} missing: building")
                image = self.build_image(sha, tag)
            self.delivery_image = self.resolve_delivery_image(sha, delivery_tag, order, image)
            # Issue 1247 part B (design (c)): a new worker runtime version under --allow-active-runs gets its protocol parameter and `v<N>` before `live`
            # moves to it: every first session pins a `v<N>` whose protocol is recorded. Control and delivery come before it, orchestration after it, as
            # `DEPLOY_PRIORITY` orders them. Issue 1343: every deploy of the runtimes stack with an image runs `deploy_runtimes`, which holds `live`, waits for
            # the new version READY and only then moves `live`.
            versioning = guarded and self.allow_active and bool(self.current_runtimes)
            for name in order:
                if image and name == f"{self.prefix}-runtimes":
                    self.deploy_runtimes(name, image, versioning)
                else:
                    self.deploy_stack(name, image)
            checks = self.check_runtimes(self.expected_images(image))
            # The control endpoint is checked with the runtimes, before the SSM digests and the deploy record name the new deployment: a deploy
            # that cannot confirm it has not finished, and the stage's parameters still name the last deploy that did.
            self.endpoint_ready()
            endpoints = self.version_endpoints(checks)
            logging = self.invocation_logging()
            # Issue 494 (step 6c): the last step that changes the stage, before the digests name the deployment.
            keep = self.keep_step()
            lock = hashlib.sha256((self.root / "engine" / "lock.toml").read_bytes()).hexdigest()
            served = sorted({c["image"].split("@", 1)[1] for c in checks})
            hashes = self.template_hashes()
            asl = self.asl_versions()
            digest = digests.deployment_digest(tree, served, lock, asl, hashes)
            img = digests.image_digest(served, lock)
            self.record_assets()
            for name, value in (("deployment-digest", digest), ("deployed-source-tree", tree), ("image-digest", img),
                                ("worker-revision", str(self.revision)), ("deployment-config-digest", self.config_digest)):
                self.put_param(f"/hamh/{self.stage}/{name}", value)
            self.write_release_label()
            # Issue 1329, part c: the control-api variable of the parameters just written, before the deploy record and the settings record say the deploy is done
            self.control_environment()
            # Issue 1436: and the run-session variable
            self.session_environment()
            gomod = self.report_gomod_store()
            crit = Path(os.environ.get("DEPLOY_CRITERIA", ""))
            self.write_record({
                "schemaVersion": 1, "kind": "deploy", "createdAt": start.strftime("%Y-%m-%dT%H:%M:%SZ"),
                "host": socket.getfqdn(), "account": self.account, "region": self.region, "stage": self.stage, "codeSha": sha,
                "sourceTree": tree, "deploymentConfigDigest": self.config_digest, "deploymentDigest": digest, "imageDigest": img,
                "criteriaSha256": hashlib.sha256(crit.read_bytes()).hexdigest() if crit.is_file() else None,
                "result": "pass", "inputs": {"target": self.target.core(), "stacks": order, "imageTag": tag, "image": image,
                                             "workerRevision": self.revision, "toolsMode": self.tools_state, "computeInstances": self.instances_state, "isolationWords": self.isolation,
                                             "testStorageRefusal": self.test_switch, "workTreeEfs": self.work_tree, "runtimePlatform": self.platform_st,
                                             "runtimeSize": self.size_st,
                                             "sliceDeadlineS": {k: v for k, v in self.slice_deadline.items() if k != "known"},
                                             "stageSettings": {n: {k: v for k, v in st.items() if k != "live"} for n, st in self.settings_state.items()},
                                             "deliveryImageTag": delivery_tag, "deliveryImage": self.delivery_image},
                "measurements": {"runtimes": checks, "versionEndpoints": endpoints, "templateHashes": hashes, "aslVersions": asl,
                                 "invocationLogging": logging, "keepTag": keep, "gomodStore": gomod, "azs": azs, "vpcCidr": vpc, "bootstrap": boot,
                                 "forkBinary": self.fork or {"outcome": "not-needed"},
                                 "seconds": int((dt.datetime.now(dt.timezone.utc) - start).total_seconds())},
                "runIds": [], "notes": "",
            })
            self.write_settings_record("deployed")
            # The deploy is done and recorded, so the stage starts runs again while the caller still holds its lock (the build of setup's runner makes the client)
            self.open_caller_lock()
            self.say_slice_reminder(self.slice_deadline)
            say(f"endpoint V1ApiUrl ready stage={self.stage} region={self.region}. Read it from stack {self.prefix}-control.")
            return f"DEPLOY-PASS stage={self.stage} digest={digest[:12]} sourceTree={tree[:12]}"


def usage(msg: str) -> int:
    print(f"deploy.sh: {msg}\nusage: scripts/deploy.sh --stage direct|<name> [--azs 1] [--bump-worker-version] [--allow-active-runs] [--check-guard] [--print-settings] "
          "[--fork-source auto|build|copy] | --stage direct --relabel", file=sys.stderr)
    return 2


def main(argv: list[str]) -> int:
    p = argparse.ArgumentParser(add_help=False)
    p.add_argument("--stage")
    p.add_argument("--azs", type=int, choices=(1,))
    p.add_argument("--bump-worker-version", action="store_true")
    p.add_argument("--check-guard", action="store_true")
    p.add_argument("--allow-active-runs", action="store_true")
    p.add_argument("--print-settings", action="store_true")
    p.add_argument("--relabel", action="store_true")
    p.add_argument("--fork-source", choices=FORK_SOURCES, default="auto")
    try:
        args, extra = p.parse_known_args(argv)
    except SystemExit:
        return usage("bad arguments")
    if extra or not (args.stage or aws_target.env_get(aws_target.STAGE_NAME_ENV).strip(TOOLS_SPACE)):
        return usage("bad arguments" if extra else "--stage is required")
    try:
        # Issue 1168: --stage or HAMH_STAGE_NAME names the stage (any name aws_target.STAGE_NAME takes); two different names are refused.
        args.stage = aws_target.stage_name(args.stage)
    except aws_target.TargetError as e:
        return usage(str(e))
    if args.relabel and (args.bump_worker_version or args.check_guard or args.print_settings or args.allow_active_runs):
        return usage("--relabel goes with no other mode")
    if args.azs is not None and args.azs != AZS[aws_target.DEFAULT_STAGE]:
        return usage(f"stage {args.stage} has {AZS[aws_target.DEFAULT_STAGE]} AZs (infra/lib/config.ts)")
    try:
        d = Deployer(args.stage, bump=args.bump_worker_version, fork_source=args.fork_source, allow_active=args.allow_active_runs)
    except (aws_target.TargetError, ToolsModeError, ComputeInstancesError, SettingError) as e:
        return usage(str(e))
    if args.print_settings:
        try:
            d.print_settings()
        except Fail as e:
            if e.step in REFUSALS:
                print(refusal_line(e), flush=True)
                return 3
            print(f"DEPLOY-FAIL {e}", flush=True)
            return 1
        return 0
    if args.check_guard:
        try:
            line = d.check_guard()
        except Fail as e:
            print(f"DEPLOY-FAIL {e}", flush=True)
            return 1
        print(line, flush=True)
        return 0
    if d.git("status", "--porcelain", "--untracked-files=no"):
        print("deploy.sh: uncommitted changes to tracked files; commit first so the deploy matches a commit", file=sys.stderr)
        return 2
    try:
        line = d.relabel() if args.relabel else d.deploy()
    except Fail as e:
        if not d.changed and e.step in REFUSALS:
            # Nothing on the stage changed; the one line says why and what to do.
            print(refusal_line(e), flush=True)
            return 3
        if not d.changed:
            # A failure before the settings record says `deploying` left every stack as it was.
            print("DEPLOY-STAGE unchanged", flush=True)
        print(f"DEPLOY-FAIL {e}", flush=True)
        return 1
    print(line, flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
