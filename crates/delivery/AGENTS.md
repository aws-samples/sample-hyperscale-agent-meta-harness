# crates/delivery

## Purpose

The three delivery Lambdas of the CodeCommit path,
which turn the head Cline left into a pull request and a zip:

- `repo-gateway`, the only holder of git write access: `stage`, `new-repo`, `push-pr`, and the read-only `base-exists` (issue 1336; `gateway::BaseExistsRequest`,
  `BaseExistsOutput`, `missing_base_sentence`; tests `tests/i1336_gateway_base_exists.rs`), which control-api's start check invokes: after the target's checks (`resolve`)
  it asks the remote for `refs/heads/<baseRef>` in a scratch repository and answers `{exists}` or `{exists: false, message}` with the stage step's sentence
  `baseRef <ref> does not exist in cc:<name>`. It writes nothing to the bucket or the repository. Issue 1393 (`gateway::FetchBranchRequest`, `Gateway::fetch_branch`;
  tests `tests/i1393_gateway_message_branch.rs`): the operation `fetch-branch`, which control-api invokes for a message that brings a branch into a running
  session, checks the target as every operation does, asks the repository for the branch (one it lacks is the start's `--fetch-branch` sentence, and nothing
  is written), fetches it into a scratch repository at `refs/hamh/fetch/m-<messageId>` and writes it alone, with its whole history, as
  `runs/<run>/input/fetch/m-<messageId>.bundle` with its SHA-256, answering the `StagedBranch`. Issue 1393
  (`gateway::StageMessageBranchRequest`, `Gateway::stage_message_branch`, `MessageStageOutput`; tests `tests/i1393_gateway_message_stage.rs`; the base is
  asked of the scratch repository first (`rev_parse`) and fetched by its id only when absent, so `^<base>` does not depend on a server that takes a want
  for an unadvertised commit; an `Unavailable` or `AccessDenied` error is the invocation's error, so Lambda tries again, and only a refusal or invalid
  input writes the failure text, the last try being the on-failure destination's, control-api): the
  operation `stage-message-branch`, which control-api invokes asynchronously and which runs within the gateway's own 900 s, stages the same bundle at the
  same key, leaving out what `baseSha` reaches when the repository holds that commit after a fetch of it (`^<baseSha>`, or `-1` when the base
  already reaches the tip; the whole history otherwise); a stage that fails after the ids passed writes `messages::stage_failure_text` at the key
  instead and answers `failed`. A second stage of the same message writes the same bundle at the same key (the role reads no object of the run's input).
- `bundle-validator` (no secrets): branch, history, path, protected-path, size and gitleaks checks; for a delivery that passes it also writes the record of what the delivery changed (`changes.rs`) and the advisory risk report of the change (`risk.rs`).
- `packager` (no secrets): the zip, `MANIFEST.sha256`, `LINKS.json` (when `src/` holds a symbolic link), SHA-256 metadata, the `ART#` item; both zips hold `RISK.md` and `evidence/risk.json` (`risk.rs`).

## Ownership

Owned by `crates/AGENTS.md`. Deployed by the `hamh-<stage>-delivery` stack as three arm64
container-image functions from one image (`images/delivery/`); `scripts/deploy.sh` builds the
three bootstraps with one `cargo lambda` arm64 call for the package `delivery` (`scripts/lib/deploy.py`). `crates/run-session`
builds the payloads of all three.

## Local Contracts

- Issue 1527: the package with a later report. `PackageRequest.withReport` gives the zip and the evidence zip keys that end in `-with-report` and ids that start with `zip-report-` and
  `evidence-report-`, so the first pair stays as it is and every `ham`, which takes the greatest id, takes the second. The first package says that the report had not been added
  (`TestReportSummary::not_ready`). The gateway operation `post-report` writes one scanned comment on the run's pull request under the token `hamh-pr-<run>-report`, whatever commits it compares, so a repeat writes no second one: a try after a merge compares with the merge base, and CodeCommit refuses the used token.
- Handlers take typed requests and are independent of the Lambda event types; CodeCommit (in
  `gateway.rs`), S3 and DynamoDB (`ports.rs`) are traits; `aws.rs` implements them; `git` and
  `gitleaks` run as child processes. `lambda.rs` builds the AWS-backed handlers from the function
  environment and one SDK configuration pinned to the home Region (`E2E_REGION`), and holds the per-event handlers; each
  binary is configuration, handler and the Lambda loop. `HAMH_STAGE` is `live`, `drill`, `direct` or another stage name (issue 1168: `harness_protocol::accounts::is_deployable_stage_name`). `HAMH_OWNER` is the stage's `owner` tag value. The CDK app sets it from the account file. It contains 1 to 64 letters, digits or `+ = . @ _ -`. A function with a missing or invalid `HAMH_OWNER` does not start. `repo-gateway` puts the value on the CodeCommit repositories it creates. The
  delivery stack's IAM condition `aws:RequestTag/owner` requires the same value.
- Large objects travel by S3 URI (Step Functions state caps at 256 KiB): every URI input is
  `s3://<harness bucket>/runs/<runId>/...` with no empty, `.` or `..` segment (`run_object_key`).
- Errors: `Refused` (the exact reason `ham` shows), `Invalid` (malformed input), `Unavailable`
  (transient) and `AccessDenied` become the Lambda `errorType`. `AccessDenied` is S3's only (`S3Blobs` get, put and
  list, matched on the SDK error code, never on the message): the role has no grant for the key or the action, the same
  answer on every retry, so the run machine catches it by name beside `Refused` and `Invalid` and does not retry it. Without `s3:ListBucket` S3 also answers it for a
  key that does not exist, so the message names the operation and the key (`access denied: s3 get <key>: ...`). Every other
  S3 failure stays `Unavailable`. A CodeCommit answer no retry can change is `Invalid`
  (`CodeCommit <operation>: <code>: <message>`), matched on the SDK's typed variants: the refusal of a
  comment on a pull request with no commits (`BeforeCommitIdAndAfterCommitIdAreSameException`) and each
  operation's input-validation `Invalid*Exception`, and for CreatePullRequest every answer waiting cannot change (issue 1544). Every other CodeCommit error stays `Unavailable`
  and is retried: throttling, 5xx and transport errors, access and key errors, and the
  `...DoesNotExist` answers, which right after a push can name a reference the API does not see yet.
  Its text names the service and the operation (`CodeCommit <operation>: <SDK text>`), so a blocked run reads
  `unavailable: CodeCommit GetRepository: service error: ...` (issue 1395); a throttle reads `CodeCommit <operation>: <code>: <message>`. The Lambda's GetRepository is tried again inside the call
  (`codecommit_reads.rs`, `CodeCommitReads` over `CodeCommitApi`, `lambda::AwsGateway`): after an `Unavailable`, up to 8 tries with
  full-jitter pauses of up to 0.2 s doubling to up to 5 s, no try after 30 s, then the last error; the adapter makes one request per
  try (the SDK's retries are off for GetRepository alone), and a read tried more than once logs one JSON line (`codecommitRead`,
  `repository`, `codecommitReadTries`, `codecommitReadOutcome`), never CodeCommit's text (`tests/i1395_codecommit_reads.rs`).
  The git calls that reach a remote (`Git::fetch`, `Git::ls_remote`, `Git::push`, all through `Git::run_remote`; issue 1430, `git_tries.rs`) are tried
  again inside the call when git's stderr shows HTTP 429, 500, 502, 503 or 504 (`git_tries::endpoint_busy`: curl's `The requested URL returned
  error: NNN` or git's `RPC failed; HTTP NNN`); every other failure is answered after one try. Full-jitter pauses (`aws_error_text::throttle::jittered`)
  under ceilings of 1 s doubling to 20 s, no count of tries, and no try whose pause would end 600 s or later after the operation started
  (`git_tries::GIT_TRIES`: the function's 900 s timeout less 300 s for the rest of the operation; the signed remote lasts about 15 minutes).
  `Gateway::handle_by` stamps the start in a task-local (`git_tries::within_operation`) for every operation, `push-pr` too; `handle`, `push_pr` and
  `lambda::gateway_event_by` go through such a stamp, so the git calls of one operation share the bound and `push-pr` ends inside the function's timeout.
  This is the one retry layer for git calls: `ThrottleWait` (issue 1413) never wraps a git call. `git_tries::FUNCTION_TIMEOUT` is
  `throttle::FUNCTION_TIMEOUT_S`, the crate's one copy of the timeout, which `tests/i1430_one_bound.rs` ties to `DELIVERY_TIMEOUT_S` of `infra/lib/config.ts`.
  The last error stays `Unavailable`. A call tried more than once logs one JSON line (`gitRemoteCall`, `repository`, `gitRemoteTries`,
  `gitRemoteOutcome`), never the URL, the credential or git's text. `Git::with` takes the tries, clock, pause and log (`tests/i1430_git_tries.rs`).
- Issue 1395, part two: a throttle at planning is `Throttled`, its own Lambda error type, never `Unavailable`. `throttle.rs` is the one
  classifier (`is_throttle_code`: the one list of `aws_error_text`; `is_throttle_text`: the sentence of a throttle, CodeCommit's two codes, or git's `HTTP 429`
  and `returned error: 429`/`5xx`; a timeout is no throttle). The CodeCommit adapter (`aws.rs` `codecommit_error`) tells a throttle by the
  SDK's typed code and writes `CodeCommit <op>: <code>: <message>; CodeCommit asked to slow down ...`; every other answer goes through `without_throttle_words`, so the text
  names a throttle when the code did, or when the answer was HTTP 429 (`tests/d1395bfix_typed_throttle.rs`). `at_planning` is the one mapping: in `stage` (every GetRepository of the target, the `--read` and
  `--fetch-branch` checks and a follow-up, each git fetch and ls-remote) and in `new-repo` (every CodeCommit call and git remote call),
  an `Unavailable` of that call whose text is a throttle becomes `throttled: CodeCommit <call> of <repository>: <text>`. Anything else
  keeps its type: a refusal, an access denial, a repository that does not exist, a missing branch. `push-pr` keeps `Unavailable`.
  The git calls of planning (fetch, ls-remote, push) are tried again by `git_tries` (issue 1430), the one retry layer above, inside the bound of
  the operation; `at_planning` maps what is left (the `Unavailable` of a busy endpoint at the bound) to `Throttled`. The tests drive the tries
  through `Git::with` (tries, clock, pause and log), so they count the pauses and read no wall clock (`tests/d1395bfix_throttle_review.rs`). The run machine waits between its own tries (`crates/run-session`,
  `planning_wait.rs`). Tests: `tests/i1395b_planning_throttle.rs`, `tests/i1395b_throttle_class.rs`, and
  `tests/d1395bfixfixfix_cov_planning_throttle.rs` with the unit tests in `bundle.rs` and `throttle.rs` (the throttled fetch of a
  `--fetch-branch` branch and of a `--read` repository, the `Tries` that `Git::with` takes, `Git`'s debug text, the words spaced apart).
  One JSON log line per invocation names function, operation, run and outcome, never the request body.
- Target checks, in order, before any repository read or push: `cc:` scheme and the stage's repository-name rule (`Gateway::repo_names`, `Config::repo_names` from `HAMH_REPO_NAMES`, `ham_core::repo_names::RepoNames`, `checks::codecommit_name_in`; default `hamh-e2e-*`, which keeps the text `outside the hamh-e2e- prefix` (the refusal goes on to name the `./setup.sh --update --repo-name` command whose list is the refused name and the rule's entries); the names `--new-repo` creates are covered under every rule; `tests/repo_names.rs`, `tests/gateway_repo_names.rs` and the shared table `infra/test/fixtures/repo-names.json`). A rule that lists the default entry `hamh-e2e-*`, alone or among other entries, also covers, for a compatibility window, names that start with `EARLIER_DEFAULT_PREFIX`, the repository prefix of the earlier release, for staging and pull request delivery (`RepoNames::allows_earlier_name`); a rule without that entry covers exactly its listed entries, and the allowlist entry and the repository ARN check still decide which repository a run reaches. `new-repo` still creates only the two new forms below and refuses an earlier-prefix name as "not a new-repo name"
  (`gh:` is refused with "needs the tenant GitHub App (app mode), which is not installed": GitHub delivery is not supported; `gl:` is refused with "is a GitLab target, which is not supported":
  GitLab delivery is not supported), the
  `REPOALLOW#cc:<home Region>:<name>` item naming the same target, then `GetRepository` with the ARN in
  the home account and Region (`E2E_ACCOUNT`, `E2E_REGION`: the `accounts.json` entry the build selected). The allowlist key is exact; no wildcard entry is read. A missing entry's sentence is `ham_core::allowlist::not_on_allowlist`, which the API service also gives a start for the same target before a run exists (issue 1164).
- Change record: when `validate` passes a delivery it writes `runs/<run>/deliverable/changes.json` (`changes_key`) beside the verified bundle, from the same `base..head` changes it checked (`diff-tree --no-renames`: a rename is a deletion and an addition): `{schemaVersion: 1, runId, headSha, base: {kind: "commit", sha} | {kind: "empty-tree"}, total, omitted, files: [{path, status A|M|D|T}]}`. At most `MAX_FILES` (200) paths are listed, in path order; a path longer than `MAX_PATH_BYTES` (1,024) or holding a NUL is counted in `omitted` with the rest, and `total` counts every changed path (an empty delivery is `total` 0 with no files, not a missing record). The record is an aid to the follow-up digest and never part of the verdict: it is written after the checks, only for a pass, with the content type application/json and its SHA-256, and a write that fails (the role has no grant, a throttle) is logged and ignored. `control-api`'s head route reads it and uses it only when it names the run and the delivered head (`ham_core::head::ChangeList::from_record`); `crates/ham-core/tests/fixtures/changes/changes-v1.json` is the file both sides are tested against (this crate does not depend on `ham-core`, and so no `Cargo.lock` edge or image key moves). The role's grant is `WriteChangeRecord` in `infra/lib/stacks/delivery.ts`.
- Risk report: the advisory report of the change `base..head`, eight dimensions with a fixed floor from 0 to 3 each (`DIMENSIONS`), hard stops and a disposition (`agent-ready` 0 to 5, `agent-draft` 6 to 10, `human-led` 11 or more or any hard stop). The policy is read from the base commit only (`read_policy`: `POLICY_PATH`, or the path the one-line `LOCATOR_PATH` names there, through `Git::blob_if_any`), never from the head; a change of the policy file or the locator in `base..head` is a hard stop, a file that does not parse is a hard stop with the built-in rules, no file is `BUILT_IN_POLICY` (said in the report), and `report = "off"` gives no report. Path rules read `Git::deltas` (`git diff -M`, with line counts); every check and the change record keep `diff_tree` (`--no-renames`). The validator writes `risk_key` (`runs/<run>/deliverable/risk.json`, `publish_risk`) after a pass, beside the change record, also for a flattened export, and ignores a write that fails. Of the `deliverable/` objects the packager reads only `runs/*/deliverable/export.json` (`Packager::export_record`, issue 1340), never the risk record, so it computes the same report from the bundle it packages (base: the export's judged base, else `judgedBaseSha`, else `baseSha`), adds the commands of `evidence/test-report.json` with the exit codes the harness observed (`Verification`; what the run's log said stays apart as `agentReported` and lowers no floor), and puts `RISK.md` and `evidence/risk.json` into both zips; `render_evidence_lockfiles` adds their two lines to `## Contents` before the manifest line (the golden files under `tests/fixtures/` and the list of `i1116_the_source_zip_keeps_its_list` hold them). A report that cannot be computed is logged and its files say so (`unavailable`). The record in the bucket has no harness-observed commands, so its verification floor can differ from the zips'. The report changes no check, outcome label or delivery, and nothing of `harness-protocol`. In a deployed stage the record in the bucket is written through `WriteRiskRecord` beside `WriteChangeRecord` in `infra/lib/stacks/delivery.ts`; a write that is refused is logged and ignored. How often the fixed rules miss a change that needs a person, measured on labelled past changes of this repository, is in the section "Labelled set of past changes" below.
- Model part of the risk report: the validator's record (`compute_with_model_input`) carries `modelScoring` (the base policy's `model = "on" | "off"`, default on) and, while on, `modelInput` (the added lines, redacted with `ham_core::redact::redact_tokens`, within `MAX_INPUT_FILES` 40, `MAX_INPUT_LINES` 120, `MAX_INPUT_LINE_CHARS` 200 and `MAX_INPUT_BYTES` 24,576). The packager's copy carries neither. The packager reads `evidence/risk-model.json` (`RECORD`, at most `MAX_RECORD_BYTES`) with the other evidence objects and `Report::merge_model` uses it only when the switch is on and the record names the same schema, run, base, head, policy SHA-256 and `EVALUATOR`. Then each dimension of `JUDGED` scores `max(floor, model score of 0 to 3, UNCERTAINTY_FLOOR 1 when uncertain)` (`DimensionScore.score`, `modelScore`, `modelEvidence`, `uncertain`), the total and the disposition are recomputed from the scores and the hard stops stay the fixed rules'. The report's `model` member says whether a record was used and why not. `RISK.md` shows the model's configuration and its evidence as the model's own words. The record's own total, disposition or hard stops are never read, and an entry with no evidence string is uncertain whatever its `supported` says. A score of 0 to 3 of an uncertain or unsupported entry still counts in the maximum, as an escalation, and `RISK.md` shows it as `<n> (unsupported)`. An evidence string or a reason that holds a word of `harness_protocol::direct::BANNED_CLAIM_WORDS` is dropped (and so is a text member of the record the report shows: state, reason, rules, model id or Region) and the dimension is uncertain (`CLAIM_WHY`), so neither zip's report claims a run tested or verified. Without a record the note says that no model result was recorded (the step did not run, made no call, or its result was lost).
- The line of the risk report in the pull request: `push-pr` makes the report before the push with `risk::compute`, the packager's
  function, from `riskBase` (a flattened export: its parent) and the two evidence objects of `ReadRiskEvidence`, and adds one line with the disposition and the total to the description (only the squash sentence of a follow-up comes after it). S3 answers `AccessDenied` for an object that is
  not there, so that is no object; any other failed read is the call's error, because a retried CreatePullRequest must send the same description. No report, a report that cannot be made or no room is no line. Every text
  added to the description goes through `Gateway::with_text`: scanned alone, left out whole when flagged, not scanned or too long.
- Pushes: only `refs/heads/harness/<runId>` (`HarnessRef` is built from a ULID run id only), never
  forced; any other requested ref is refused before any read.
- Git sandbox: empty environment plus `PATH`, a scratch `HOME`, the zone UTC (`TZ=UTC0`, the form that needs no zone data: git writes
  local times in some outputs, `git archive` among them, and none may follow the machine's zone), no system or global config, no hooks
  or fsmonitor, no prompts, no redirects. The CodeCommit credential (git-remote-codecommit's SigV4
  scheme from the role's current credentials, `credential.rs`) reaches git only through a one-shot
  credential helper reading two variables of that child.
- `stage` and container signals: when the payload carries `containerSignals` (lines of `ham_core::container_signals`; run-session sends them only when the run could end up on Instances), `stage` first refuses a bad line (`Invalid`, before any read), then reads the tree of the base commit it bundles with `ls-tree` and `cat-file --batch` (never a checkout; every file whose content a signal asks for is read, in batches) and answers `containerCheck` in `StageOutput`: `{}` for nothing found, `{"found": {"signal", "path", "line"}}` for the first signal that matched (`line`, from `Signal::line_in`, only for a signal that reads the file), signals in list order and paths in sorted order. The check runs for all three kinds of base (repository, follow-up, empty) and before the bundle is uploaded, so a failed read stores nothing. Without the member there is no check and no `containerCheck`. `tests/gateway_container_signals.rs`.
- `stage` and repositories to read: with `readRepos` (`StageRequest.read_repos`) the list passes `check_read_repos`, then each repository gets
  the checks of a target (`resolve`), all before any fetch. Every refusal of every read is kept, and one `Refused` names them all in the
  request's order (issue 1357; `ham_core::allowlist::refused_for_read`: `refused for --read: <why 1> | <why 2> | ...`; one refused read
  reads `refused for --read: <why>`); any other error of `resolve` ends the stage at once. Each branch (`read_ref`: the default
  branch when none is named; an empty repository is refused) is then asked of the repository with `ls-remote`, before anything is written
  to the bucket. After the base, `stage_read` fetches each
  branch (the default branch when none is named) into its own scratch, bundles it with `HEAD`, verifies it and writes
  `runs/<run>/input/read/<name>.bundle`; the output lists each copy as `readRepos` (repo, ref, sha, key, sizeBytes, sha256). Tests:
  `tests/i1082_gateway_reads.rs`, `tests/i1357_gateway_read_refusals.rs`.
- `stage` and the commit a run must start from (issue 1365; `StageRequest.required_base_sha`, `check_required_base`, `stage_repo`; tests
  `tests/i1365_gateway_required_base.rs`): `requiredBaseSha` must be 40 lowercase hex beside `baseRef` of a run of an existing repository with no `fromRun`, all
  checked before any call (`Invalid`). `stage_repo` compares the fetched tip with it right after `rev_parse` and before `publish_base`: a tip that differs is
  `Invalid` with `harness_protocol::direct::tip_differs_sentence` and nothing is written to the bucket. Without the member the tip is staged as before.
- `stage` and branches to fetch (issue 1193): the list is resolved first (issue 1479, `resolve_fetch_list`): with `fetchBranchCount` and
  `fetchBranchesSha256` it is the object `runs/<run>/input/fetch-branches.json` (`s3::fetch_branches_key` of the run id, read with
  `Blobs::get_to_file`), whose SHA-256, exact JSON `{"fetchBranches": [...]}` and count must match; a count beside inline names, only one of
  the two members, a count of 0, a missing or refused object or any other difference is `Invalid` naming the key, before any git call or write.
  Without them it is the inline `fetchBranches` of an earlier run-session. Then the list (`StageRequest.fetch_branches`) passes `check_fetch_run` with
  the target and the base branch (`baseRef`, `main` for `fromRun`; issue 1217) before any call, then `check_fetch_branches` resolves the run's
  repository, checks a run without `baseRef` against its default branch (`check_fetch_base`: a branch that nests with the base is `Invalid`,
  both named) and lists its branches once (`Git::ls_remote_heads`, `git ls-remote --heads`), looking each up by its exact full ref, before anything is written; a missing one is `Invalid` with `--fetch-branch <branch>: <branch> does not exist in cc:<name>`. After `publish_base`
  (whose bundle keeps `HEAD` and the base branch only), `stage_branches` fetches every branch in one call (`Git::fetch_stdin`, the refspecs on
  standard input; a branch deleted before the fetch is named by the exact ref git names) into the same scratch repository to
  `refs/hamh/fetch/<i>`, bundles each alone with `^<base>` (or `-1` when the base reaches the tip), verifies it and writes
  `runs/<run>/input/fetch/<i>.bundle` with its SHA-256 in the metadata; a follow-up of a repository run does the same in the repository it
  loaded. The output names `fetchBranchCount`, the number of bundles (left out for 0), so the run machine's state holds no list; `StagedBranch`
  stays the answer of `fetch_branch` (the message route). Tests: `tests/i1193_gateway_fetch_branches.rs`, `tests/i1217_gateway_fetch_base.rs`,
  `tests/i1479_gateway_fetch_list.rs`, `tests/i1479_fetch_stdin.rs`.
- `stage` takes a repository target string or the run target (`repo`/`new-repo` stage that
  repository; `s3-only` makes no CodeCommit call and no allowlist read and bundles one empty-tree
  root commit by `ham-harness` at 2020-01-01T00:00:00Z on `main`, byte-identical on a rerun; a `baseRef` other than `main` is `Invalid` there). With `fromRun`
  the new run starts from the head an earlier run delivered. The target is `s3-only` with no `baseRef`, or a repository
  (`cc:` and allowlisted, not `--new-repo`) with no `baseRef` or with `harness/<source run>` (also `refs/heads/harness/<source run>`), the branch that run delivered on; any
  other `baseRef` or target is `Invalid`. The request is checked before the first read (ULID source other than the run itself, 40 lowercase hex head, the target and its
  `baseRef`); a repository target then goes through the usual scheme, allowlist and `GetRepository` checks (`Refused` as for any stage) and is otherwise untouched: no branch is
  fetched from it and nothing is written to it, so whatever the user did to the source run's branch since (merged, deleted, pushed to) changes nothing about the base. The
  source's `verified.bundle` is loaded with `load_verified` (it must verify and hold the head at `refs/heads/harness/<source>`; each `BundleProblem` is `Invalid`), the
  `main` branch is set to the head and `publish_base` writes the new run's `input/repo.bundle`: base = the old head, full history, the source's branch does not travel
  (`tests/gateway_from_run.rs`). An older gateway ignores the member and would stage an empty base: run-session `start-session` refuses a follow-up whose `staged.baseSha` is not `continueFrom.headSha`, and agentd checks the restored HEAD against it again. It
  writes the full bundle of `baseRef` (default branch when absent) with `HEAD` to
  `runs/<run>/input/repo.bundle`, with its SHA-256 metadata, and answers `bundleKey`, `bundleUri`, `baseSha`, `baseRef`, `sizeBytes` and `sha256`. A repository with no default branch
  is refused ("start it with --new-repo").
- `new-repo`: exactly the named repository, which must be `hamh-e2e-new-<yyyymmdd>` or
  `hamh-e2e-ntier-<kind>-<yyyymmdd>` (`harness_protocol::target::new_repo_refusal`, the exact
  reason otherwise). An existing allowlist entry must name the target; then `CreateRepository`
  with description `ham --new-repo for run <runId>` and tags `project`, `stage`, `owner`,
  `managed-by=repo-gateway`. A repository with another description, or whose `main` is not this
  run's empty base, is refused before any allowlist write, branch or push. The harness then writes
  the target's `REPOALLOW#cc:<home Region>:<name>` entry itself (conditional put; `addedBy`
  `hamh-<stage>-repo-gateway run <runId>`), the one allowlist write outside `ham-admin repos`; an
  empty-tree commit by `ham-harness` goes to the harness ref and `main` is created on it with
  `CreateBranch` (the role may not push `main`), then `UpdateDefaultBranch main`. A retry of the
  same run finds its own repository and base and writes nothing new.
- The verified bundle: `runs/<runId>/deliverable/verified.bundle`, a full-history bundle of
  `refs/heads/harness/<runId>` at the delivered head (`store::s3::verified_bundle_key`). `bundle-validator` writes it
  from `sourceBundleUri` (a worker turn bundle holding `headSha`) before validating, and names it in
  `verifiedBundleUri`; a missing, unverifiable or headless source is a `bundle` violation and writes
  nothing. `sourceBundleVersionId` names the version of the source bundle agentd wrote and `sourceBundleSha256` its digest (`check_request`: a version needs its digest, either needs a source bundle). With a version
  id the validator downloads that version (`Blobs::get_version_to_file`; a client that cannot is unavailable, never the current object) and a version that does not exist is a `bundle` violation; with a digest it hashes
  what it downloaded and a bundle of another digest is a `bundle` violation. `tests/b759_pinned_source.rs`. All three functions refuse a verified bundle that does not verify or holds another head.
  A source whose header names commits it needs (`harness_protocol::bundle_header::needs` on its first 65,536 bytes: a saved copy of the work that leaves out what the run's base holds) is read after the bundle the run started from: `runs/<runId>/input/repo.bundle` is downloaded, verified and fetched under `refs/base/*`, then the source is verified and fetched as before, and the verified bundle holds the whole history either way. A base that is not there or does not verify is a `bundle` violation (`the source bundle <uri> needs the run's base bundle, which could not be read: <reason>`) and writes nothing; a source that needs nothing reads no base. The role may read that key already (`ReadBundles`). The base object of a run names the same commits whenever `stage` writes it again and needs nothing itself, which the worker's copies rest on. `tests/b860_thin_source.rs`.
- One index of a run's history (issue 1527; `bundle.rs`, tests `tests/i1527_delivery_seconds.rs`): `bundle-validator` packs what the head holds once (`Packed::new`, `git pack-objects`; what a source holds beside the
  head is scanned by nothing and never leaves), writes the index of that pack at `runs/<runId>/deliverable/verified.bundle.<SHA-256 of the bundle>.idx` and then the bundle (`Packed::publish`), and validates its own files
  without a download. `download_verified` hashes what it downloaded and takes the index of that name; `Downloaded::unpack` puts pack and index into the scratch repository, or fetches the bundle when there is no index.
  An index that cannot be read or written fails no delivery; one that is damaged (its last 20 bytes are not the SHA-1 of the rest, asked of `sha1sum`), or that `sha1sum` could not be asked about, is not taken, and one log line says which. After a secret repair the first index stays and nothing reads it. No role but the validator's may write that key: an index decides which objects git finds. `whole_bundle` writes a bundle from the one pack a fetch or an
  `unpack` left when no loose object lies beside it (else git packs), so call it before anything else is fetched into that repository.
- Pull request of a run started from another branch (issue 1114; `gateway::AimBase`, tests `i1114_` in `tests/follow_up.rs`): `PushPrRequest.aimBase` (`{ref, sha}`, unknown members refused) names the branch a run that is no follow-up started from (`refs/heads/<branch>`, never `main`) and the commit it had then; the member is checked before any read (with `followUp` beside it, or a ref or a commit id of another shape: `Invalid`). The gateway reads the branch's tip: a branch that still holds the commit (the commit is in its history) is the pull request's destination; a branch that is gone, or that no longer holds the commit, leaves the destination at `main`, and a comment on the pull request (token `hamh-pr-<runId>-base`, counted in `comments`) says which and that the pull request then also lists the branch's commits that `main` lacks.
- Pull request of a run started from an earlier run's branch whose pull request is merged (issue 1161; tests `i1161_` in `tests/follow_up.rs`): `aimBase.pullRequestUrl` (optional) is the console link of the pull request of the earlier run whose branch `harness/<runId>` the run started from; beside any other branch, or a link that is not exactly `pr_console_url` of this repository, it is `Invalid` before any read. While the branch holds the start commit, the gateway reads that pull request (`GetPullRequest`; one of another repository or another source branch is `Invalid`) and, when it reports `merged`, targets `main`: a pull request into the branch would merge into a branch whose work is already in `main`. A squash merge leaves the branch where it was, so only the pull request shows it. The comment (token `hamh-pr-<runId>-base`) names the branch, the commit and the merged pull request; when the start commit is not in the history of `main` (a squash) it also says that the earlier changes are listed again and that their content is already in `main`. Without the member the aim is as for issue 1114. A gateway of an earlier release refuses the member (an unknown member of `aimBase`), so the delivery stack deploys before the orchestration stack that sends it (`DEPLOY_PRIORITY` of `scripts/lib/deploy.py`).
- Follow-up pull request: `PushPrRequest.followUp` (`{runId, headSha, pullRequestUrl?}`, unknown members refused) names the earlier run this
  run continues, the commit it delivered (the base this run started from) and the console link of its pull request as its `delivery.pr` event kept it. The member is checked before any read
  (a ULID other than the run itself, a 40-hex head, a link that is exactly `pr_console_url` of this repository, `checks::pull_request_id_in`: otherwise `Invalid`). After the target checks and
  the load of the verified bundle, and before anything is pushed, the gateway checks that the recorded head is in the history of the head this run delivers (`Invalid` otherwise: every list of changes starts there) and reads the facts: `GetPullRequest` of the old pull request (it must belong to this repository and have
  `refs/heads/harness/<old run>` as its source, else `Invalid`: the id is global to the account), the tip of `refs/heads/harness/<old run>` and of the old pull request's destination branch
  (`git ls-remote`, no new IAM), and whether the recorded head is in the destination's history (fetched into the scratch repository) or the old pull request reports `isMerged`. `follow_up::decide`
  then chooses: merged work (any strategy, or by git alone) or a deleted branch (never pushed, no pull request opened, or deleted) aims at the destination branch of the old pull request
  (the `main` branch when the old run opened none), which must still exist; a branch that holds exactly the recorded head, with the work not merged (aim `old-branch`), also aims at the destination of
  the old pull request (issue 1403, tests `i1403_` in `tests/i1403_one_open_pull_request.rs`: one open pull request per line of work; the list of changes starts at that branch and holds the old run's
  changes too). A destination `refs/heads/harness/<X>` (an old pull request an older gateway stacked) is walked (`Gateway::walk_destination`): the old run's record `FOLLOWUP#<old run>` names X and the
  link of X's pull request, which is read (`GetPullRequest`) and must be X's in this repository, and its destination is taken, until one is not a run's branch; a missing record or link, a run
  seen before, a pull request of another repository or source or a destination that is no branch stops the walk at the last run's branch reached. When that destination, or the
  destination of the old pull request, no longer exists the new pull request stacks on `refs/heads/harness/<old run>` as before. A branch that is alive and points anywhere else, or (for merged or deleted work) a destination branch that is gone, is `Refused("delivery conflict: ...")`. A conflict happens before
  the push: no branch, no pull request and no comment of the new run reach the repository, and the machine's `PrFailed` path keeps the run `complete` with the zip and "pull request not opened:
  delivery conflict: ..." in the detail of `run.completed`. Otherwise the pull request is made as below with that destination, then one comment on it (token `hamh-pr-<runId>-follow-up`; it
  names the old run and its pull request link, the branch it targets and why) and, last, one comment on the old pull request that links to the new one (token `hamh-pr-<runId>-link`).
  Issue 1403: after that comment posted, the gateway closes the old pull request (`UpdatePullRequestStatus`, `CLOSED`; the role's `PullRequests` statement holds the action) when the new pull request
  does not target `refs/heads/harness/<old run>` and the old one read OPEN (`PullRequestInfo.open`, from `pullRequestStatus`) in the `GetPullRequest` the gateway already made, and (review of issue 1403) that read's source commit is still the delivered head (`Gateway::moved_tip`). Another source commit (a push to `harness/<old run>` after the old run delivered, for example between two attempts of the delivery) leaves the old pull request open, since the new one does not list the pushed commits and CodeCommit cannot reopen a closed one: the new pull request stays, the link comment says why (`follow_up::link_note_moved`), and the answer names that source commit (`oldBranchMovedTo`; test `d1403fix_` in `tests/i1403_one_open_pull_request.rs`, the fake's `FakeCodeCommit::push_branch` moves an open pull request's source commit as CodeCommit does). Only that pull request is closed; pull requests further back in a walked line stay open. A failed
  `CreatePullRequest` stops before it; a stored record aimed at `refs/heads/harness/<old run>` (written by an older gateway) is followed as before and closes nothing. A close CodeCommit refuses for
  good (`Invalid`: `InvalidPullRequestStatusUpdateException` and the other `Invalid*`/`*Required` answers of `UpdatePullRequestStatusError`) answers `oldPullRequestClosed: false`; a transient one
  is `Unavailable` and the machine retries the delivery, whose read then finds the old pull request CLOSED and does not close it again.
  CodeCommit takes a comment only between two different commits, so the pair is the old pull request's destination commit and source commit (the pair proven on new pull requests), else its merge base and source commit; each pair
  has its own token (`hamh-pr-<runId>-link`, `-link-mb`); a pair CodeCommit refuses for good (`Invalid`) is followed by the next, and when no pair takes it the answer says `oldPullRequestLinked: false` and the new pull request stands (it names the old one). A transient failure
  is an `Unavailable` and the machine retries the whole delivery; every call is idempotent (the tokens above, `CreatePullRequest`'s token with an unchanged request). Known limits: after a squash merge the old commits are not in the destination's history, so the new pull request lists the old run's changes again; a branch that moves between the check and `CreatePullRequest` (seconds) is not noticed; a follow-up of a follow-up whose merged or deleted earlier work points at a destination branch that is gone is a conflict, not a walk up the chain (issue 1403 walks only the run-branch destinations of unmerged work). A retry no longer decides again. The answer carries `followUp
  {destinationRef, aim: old-branch|merged|deleted, oldPullRequestId?, oldPullRequestLinked, oldPullRequestClosed}` and `oldBranchMovedTo?` only for a follow-up run (`old-branch`: the old branch still holds the delivered commit
  and its work is not merged). The fake of CodeCommit in `tests/common/mod.rs` refuses what the API reference says
  CodeCommit refuses (the same source and destination, a reference outside the heads namespace, a token reused with a changed request, a comment on a pull request of another repository, on one
  that does not exist or on a commit that does not exist), and `tests/follow_up.rs` pins the fake to those answers.
- The squash sentence of a follow-up: when the old pull request reports a merge and the recorded head is not in the destination's history (a squash), the description of the new pull request ends with the sentence that its list repeats the old run's changes, which are already in the destination, and the note (`target_note`) says the same; a description that would pass `PR_DESCRIPTION_MAX_CHARS` with it keeps its own text. A fast-forward merge, a three-way merge and a deleted branch leave the description as it is. The inputs are the request's and the aim's, so a retry with the same aim writes the same description.
- The follow-up intent: before anything is pushed, `push-pr` of a follow-up reads the run's record `FOLLOWUP#<runId>` / `META` (consistent `GetItem`). Without one it decides as above and writes the decision (destination ref, aim, `prMerged`, `inHistory`, with the old run, the recorded head, the old link, the head and `writtenAt`) with `attribute_not_exists(PK)`; a write that fails is `Unavailable` and nothing is pushed or opened; a conflict writes nothing. With one (a retry, or a record another attempt wrote meanwhile), it takes the record's destination, aim and landing and decides nothing again, so `CreatePullRequest` is asked for the same pull request under `hamh-pr-<runId>`; the old pull request is still read and checked. A record whose `runId`, `oldRunId`, `recordedHead`, `oldPullRequestUrl` or `headSha` differs from the request, or whose destination is no branch, is `Refused("delivery conflict: the follow-up record of run ...")` before the push; so is a retry whose recorded destination branch no longer exists (`git ls-remote`; `intent_destination_gone`), which `CreatePullRequest` would otherwise answer as a missing reference, retried until the machine gives up. A retry whose record aims at the earlier run's branch itself (`old-branch` with the destination `refs/heads/harness/<old run>`, as an older gateway wrote it) also needs that branch to hold the recorded head still: a push between the attempts is `Refused(follow_up::retry_moved_branch_conflict)` unless the moved tip lies between the recorded head and this run's head (`Gateway::tip_on_this_head`: the recorded head is in the tip's history and the tip in the head's, as after a fast-forward merge of the first attempt's pull request, which the retry then gets back; a branch reset to a commit before the recorded head is the conflict, test `d457fix_a_retry_whose_old_branch_was_reset_behind_the_recorded_commit_is_the_moved_branch_conflict`), the moved-branch conflict of a first attempt in words that do not deny a pull request an earlier attempt opened, which stays open (tests `d457fix_` in `tests/follow_up.rs`). run-session's detail still starts with `pull request not opened:` and does not show that pull request's link (`crates/run-session/src/finalize.rs`). The record carries no `ttl`, like the Run items, and is never expired. A run without `followUp` reads and writes no record. The trait bound of the gateway is `A: Allowlist + FollowUpIntents` (the table adapter serves both); the fake is `FakeAllowlist` in `tests/common/mod.rs` (`intents`, `intent_writes_fail`, `journal_into` for the order against the CodeCommit calls), and `FakeCodeCommit::fail_next` fails one call of an operation once. The role's grant is `FollowUpIntents` in `infra/lib/stacks/delivery.ts`, the managed policy `hamh-<stage>-repo-gateway-follow-up`.
- `push-pr`: one PR to the `main` branch (the destination of a follow-up run, and of a run started from another branch, is chosen as above) (token `hamh-pr-<runId>`) with the rule `hamh-prcheck-required` (one
  approval, one pool member, the role `hamh-<stage>-prcheck-build`) when the delivered head has a root build file (next bullet); an existing rule with other content is refused; comments carry
  tokens `hamh-pr-<runId>-c<i>`. A pull request whose source and destination commits are equal (a run that
  committed nothing) gets no comment, since CodeCommit refuses every one on it; the returned commits decide, and `comments` in the answer counts the
  comments posted. Title 150 and description
  and comments 10,240 characters. The shared CodeCommit fake (`tests/common/mod.rs`) refuses a comment
  with equal commit ids as the service does.
- The pull-request check needs a build file.
  The CodeBuild project of the delivery stack runs the source commit's root `buildspec.yml` and approves on success, so a repository without one (a mirror repository; every `--new-repo` repository, because the validator refuses any change
  to the root `buildspec.yml` and a run can never add one) would get a rule that nothing could satisfy. `push-pr` therefore reads the committed root tree of the delivered head in the local verified bundle (`ls-tree --full-tree`, one exact name, no CodeCommit call and no
  IAM change) before it pushes anything. The build file is a regular file (mode 100644 or 100755) named exactly `buildspec.yml` at the root; a link (its target is not protected by the validator, so a run could write the check that approves its own pull request), a folder,
  a submodule, a nested file and another spelling are none. With a build file the delivery is as before. Without one it attaches no rule (`approvalRules` is empty), posts the note `NO_CHECK_NOTE` once after the table comments (token
  `hamh-pr-<runId>-nocheck`, counted in `comments`; skipped on a pull request with no commits like the tables), and still pushes and opens the pull request. The note says what was not attached and claims nothing about the work. A pull request whose destination is not
  the branch `main` (a follow-up aimed at the earlier run's branch, a run started from another branch) gets no rule either, even with a build file: the event rule of the PR check
  (`infra/lib/stacks/delivery.ts`, `PrCheckRule`) matches only the destination branch `main`, so no build would start to satisfy it. It gets the note `NOT_MAIN_NOTE` in place of
  `NO_CHECK_NOTE`, with the same token (test `tests/follow_up.rs` `i1114_a_run_started_from_a_branch_opens_its_pull_request_into_that_branch`). A rule that an earlier delivery of the same
  pull request attached (an older gateway, a retry) is never removed: `GetPullRequest` finds it, it is kept and reported, and no note is posted. A lookup that fails is an error (`Unavailable`, retried by the machine) and never "no build file". The CodeBuild project still starts
  for such a pull request and fails in its source download; nothing on the pull request shows it, because CodeCommit has no build status. Without the rule nothing here blocks merging; the note says so. Known limit: the decision is made once per delivery,
  for the head delivered then.
- Validator protected paths: `.github/workflows/**`, root `buildspec.yml` and the engine configuration. `ValidateRequest.engineConfig` is `all`
  (the default, left off the wire: `.cline/**`, `.clinerules/**`, `opencode.json`, `opencode.jsonc`, `.opencode/**`, `.codex/**`) or `executable-only` (`validator::EngineConfigMode`, `protected_in`,
  `evaluate_with`): `executable-only` protects only the `hooks`, `plugins` and `agents` directories of `.cline`, the `hooks` directory of `.clinerules`,
  `opencode.json`, `opencode.jsonc` and the `.opencode` and `.codex` directories, so Cline's own `.clinerules/*.md` notes do not discard a finished direct run; workflow files and
  `buildspec.yml` stay protected in both modes. Globs: last match decides, `!` negates, none allows nothing. Default limits: 2 GB per
  file, 2 GiB per bundle. gitleaks runs with `--redact --ignore-gitleaks-allow` and `--config` of the harness's rules file in an empty
  directory and environment (issue 1342: `harness_protocol::secret_scan::RULES_TOML`, written into that directory as `RULES_FILE_NAME` by `Gitleaks::report_spans` through `write_rules_file`, whose error is `Unavailable`, never a scan without the file; the default rules plus
  allowlists for API operation names under a key name with no credential word and pagination cursors of test files, for `generic-api-key` alone; tests `tests/i1342_fake_service_text.rs`, the coverage test `validator::tests`); findings never carry the secret; a scanner failure is an error. Issue 470: an empty or unreadable report is an error too, never a
  clean scan, and each finding comes back typed in `ValidateOutput.secretFindings` (`validator::Finding`: `ruleId`, `path`, `line`, the full `commit`). Tests
  `tests/b458_secret_gate.rs`.
- The flattened export: with `ValidateRequest.flatten` the validator builds one
  harness commit (`Git::commit_tree`) of the head's tree whose only parent is `baseSha` (a pull request) or none (a zip), judges it with `Validator::judge_scan` (the
  path rules from `baseSha`, the secret scan over the export's commits only, the copy rule; a zip export of a run with a base is scanned over `base..T`, T a
  scratch commit of the same tree on the base that never leaves), and only when it passed writes it as the verified bundle and
  `runs/<run>/deliverable/export.json` (`ExportRecord`: `kind: flattened`, `baseSha`, `judgedBaseSha`, `sourceHeadSha`, `headSha`, `bundleSha256`, `merges`); a
  write that fails is an error. A violation of the bundle's own checks (bundle, branch, history, bundle size) refuses before any export. The export commit's message ends with the
  trailer `Harness-Export-Of: <source head>` (`export::EXPORT_TRAILER`); `push-pr` and the packager find the export in the verified bundle alone
  (of the run's deliverables the gateway's role reads only that bundle and its index; the packager also reads `export.json` for the counts and the reason of EVIDENCE.md, issue 1340) and, with
  `export::delivered_head`, deliver its harness branch tip when that commit's trailer names the plan's head.
  Issue 1347 (tests `tests/i1347_flat_follow_up.rs`): for a follow-up every check that compares the earlier run's commit with this run's head (`old_pull_request` on a first attempt and on a retry, a retry's `tip_on_this_head`) and the follow-up record read that delivered head, so a flattened follow-up pushes `harness/<run>` at the export commit and opens its pull request; an export whose history lacks the earlier commit is `Invalid` ("followUp.headSha ... is not in the history of the head ... being delivered", naming the export commit) and nothing is pushed.
  Issue 1223 (tests `tests/i1223_flat_export.rs`): a flattened validation runs no rule over the original range (no `judge` of `base..head`, so its scan
  neither costs time nor fails the export); `judge_scan`'s `name_as` names an export finding by the run's head; `judgedBaseSha` is the request's `baseSha` (a
  zip too); `merges` counts the merge commits of the judged range `base..head` (`Git::merge_count`; for a follow-up judged from an earlier run's base it includes that run's merges, and the words say so) and the message ends with `ham_core::delivery_words::merge_sentence`, which run-session's
  run card writes too (test `crates/run-session/tests/i1223_merge_words.rs`). `push-pr` and the packager download the bundle once (`bundle::download_verified`, then
  `delivered_head` and `bundle::load_downloaded` read that file). The packager writes `## Flattened history` into EVIDENCE.md for an export
  (`packager::Flattened`, `render_evidence_lockfiles`: the source head, root commit or not, the base the export was judged from (a pull request's parent, a zip's
  `judgedBaseSha`, which can differ from the Base row) or that it was judged from the empty tree, and whether `repo.bundle` holds each; tests `i1223_the_zip_of_`); `zip_holds`
  reads from the empty tree when the bundle lacks the judged base, so its sentence can name more files than the run card; `copy_differs` of an export is `Unknown`.
- The kept history after a secret repair (issue 1340; `rewrite.rs`; tests `tests/i1340_gitleaks_value.rs`, `tests/i1340_kept_history.rs`): `SecretScanner::scan_spans`
  returns each finding with its `Position` (lines, `StartColumn`, `EndColumn`, the `--redact` match; `Option`, never 0); its default calls `scan` and gives none.
  `validator::value_span` reads the match bytes of the blob `commit:path`: gitleaks counts bytes of the `-U0` hunk text, from 1 on the first line of a hunk and from 2 on a
  later one (`Git::hunk_starts` says which), the end inclusive; the redacted match must equal prefix + `REDACTED` + suffix with a value that is not empty. A validation
  that is no flatten call and ends refused with secret findings writes `runs/<run>/deliverable/secret-spans.json` (`rewrite::SpansRecord`: `runId`, `baseSha`,
  `headSha`, `scanMs`, per finding `ruleId`, `path`, `commit` and `blob`, `start`, `end` or `unresolved`; never a value, a line or a match); a write that fails is
  logged. The flatten call (`rewrite::after_repair`) keeps the run's commits when, in this order, the setting is `keep` (`Validator.secret_repair_history`, the
  function's `HAMH_SECRET_REPAIR_HISTORY`, `lambda::Config`; else `setting`), the record is this run's with the request's base and a head that is the request's or an
  ancestor of it (`no-record`), `base..head` holds no merge (`merges`), every finding resolved and no replacement forms a value again (`spans`) and the time left before
  the invocation's deadline (`validate_by`, `lambda::serve_by`) is at least twice `scanMs` (`time`; no deadline skips it). It rewrites every commit of `base..head`
  (`Git::commits_in_order`) in order, every blob of each tree memoized by id, each literal occurrence of a flagged value `REDACTED`, modes, names and submodule entries
  kept; each commit keeps its headers but `gpgsig` and `mergetag` and its message plus the trailer `Harness-Rewritten-From: <old>` (`Git::add_trailer`, git's trailer
  rules); a message or header with a value, or a `Harness-Rewritten-From` or `Harness-Export-Of` line, is `message`; a tree entry name with a value, or a tip tree that
  is not the head's, is `tree-differs`; then `judge_scan(base..tip)` must pass (`scan`). Only then it publishes as `export::flatten` does, with `ExportRecord` `kind:
  rewritten`, `commits` (`{from, to}` in order), `replaced` and `changedCommits`. A failed condition runs `export::flatten` with `historyNotKept: <word>`
  (`ham_core::delivery_words::reason_sentence` gives its sentence). Review of issue 1340 (tests `d1340qfix_` in `tests/i1340_kept_history.rs`): an error or a bundle-size refusal of
  the keep path never fails a delivery that flattening would make. An error of the keep path (git, parse, scan or publish; `rewrite::after_repair` logs its type, never its text) is `error`, a rewritten
  bundle over `limits.maxBundleBytes` is `bundle-size` (nothing published), and both flatten. Before the rewrite starts the validator writes
  `runs/<run>/deliverable/keep-attempt.json` (`rewrite::KeepAttempt`: `headSha`, `startedAt`, and `finishedAt` once the attempt ended by itself: kept, or stopped
  by a condition or an error before the flattened export is built; never a value); a validation that finds a marker of the same head without `finishedAt` flattens at
  once with `interrupted`, marking it finished and `interrupted: true` before it builds that export and putting it back as found when the export fails (an attempt
  whose process ran out of memory or time is not repeated), and a marker of another head is ignored.
  Issue 1451 (tests `tests/i1451_keep_attempt.rs`): a marker of the head with `interrupted: true` flattens at once too (`KeepAttempt::stops`), so no later
  validation of that head runs the rewrite again; `rewrite::Budget` (the deadline and twice `scanMs`, the margin of the check before the marker) is checked again
  in `rewrite_range` and `Trees::load` (after the commit list, after each batch of commits, trees and blobs, before each commit written) and stops with `time`;
  right before `publish` the attempt reads the marker again and stops with `interrupted` when it is not the one it wrote (a retried invocation found it unfinished
  and marked it). The re-read narrows the race of a retry with a running first invocation; with no conditional S3 write it does not close it.
  An attempt that published ends its marker only when a read right before the end finds its own `started` (`rewrite::finish_own_attempt`; tests `d1451fix_`), so
  a retry's `interrupted` mark that landed after the publish stays; a marker that is gone, another or unreadable is left as it is.
  Limit: the marker helps only a later validation of the same run. The run machine's `ValidateBundle` retries `Unavailable` and the Lambda service errors, not a
  function timeout or an out-of-memory end (`Sandbox.Timedout`, `Lambda.Unknown`), which block the run (`statemachines/direct.asl.json`). `Git::hunk_starts` reads a `+++ ` header only before a file's first hunk and drops the
  tab git writes after a path that holds a space; every `@@ ` line starts a hunk, also under a path git quotes, which records no start (issue 1451). `export::delivered_head` answers `Delivered::Flattened(parent)` or `Delivered::Rewritten` (the tip's trailer names
  the head; the base stays the plan's), and the packager writes `## Rewritten history` (`packager::Kept`: the record's counts and one row per commit, new and old short
  id and subject from the trailers in the bundle). The values live only in memory: no log line, argument, error or file holds one.
- The scan of the outgoing text:
  `push-pr` scans the pull request description and each comment, and the packager both EVIDENCE.md files as rendered
  and every evidence object as it will be zipped (`repo.bundle` and `LINKS.json`, the code the gate scanned and the link targets of `src/`, are not scanned again, so `LINKS.json` keeps each target as the link entry holds it), with the pinned gitleaks
  (`Gateway.gitleaks_bin`, `Packager.gitleaks_bin`, from `GITLEAKS_BIN`) and the flags of the commit scan, as `gitleaks dir` over a scratch folder that holds
  one file per text, before anything is pushed, opened or zipped. A finding never refuses the delivery: a quoted block (lines starting with `>`) that holds a
  flagged line goes whole, a flagged table row becomes a `Left out` row, any other flagged line goes alone, and in a JSON object each flagged string member
  is replaced; a record over `outgoing::MAX_RECORD_BYTES` (16 MiB) or one that is no JSON is replaced whole. `outgoing::sentence` stands in its place: rule,
  field and line, never the value, and where the text stays: `outgoing::KEPT` for the engine's messages (a quote, an EVIDENCE.md table row, the pull request's text, `evidence/direct.json`), `outgoing::KEPT_RECORD` for other text. Each changed body is scanned again and replaced whole if still flagged; a
  body still flagged after that is `DeliveryError::StillFlagged` (error type `StillFlagged`), which no Retry of the run machine names, so it is not retried
  (issue 1226, F4). A scan that cannot run or whose report cannot be read is `Unavailable`, never a clean scan. Issue 1226 (tests
  `tests/i1226_outgoing_follow_ups.rs`): `push-pr` (`PushPrOutput.left_out`) and the packager (`Packaged.left_out`) answer `leftOut`, an
  `outgoing::LeftOutSummary` of the places left out (`count`) and their fields, never a value, which `finalize` turns into one sentence of `run.completed`
  (F2). `push-pr` fits a cleaned description to `PR_DESCRIPTION_MAX_CHARS`: it is cut at a line with `gateway::DESCRIPTION_CONTINUED` after it, and the rest
  goes, headed `gateway::DESCRIPTION_REST`, into comments before the others; a comment past `COMMENT_MAX_CHARS` is split (F3). A pull request with no
  commits takes no comment, so the rest of such a description stays in the run's events and record only. A model id beside `apiModelId`
  (generic-api-key) is left out like any other finding (F5).
- A follow-up whose first commit takes the earlier records out: before the first prompt of a follow-up of a run that reported done, the worker makes one commit of the harness on the delivered head of that run that removes its lifecycle records from the tree (`crates/agentd`, `direct::earlier_records`). The validator judges a follow-up from that delivered head, so it sees those records as removed files. No rule of the validator changes for it: the tests hold that such a bundle validates as it is for the zip target, for a pull request and for a request without the `target` member, with a commit of the engine on top and with the harness commit itself as the delivered head.
- The target of the delivery: `ValidateRequest.target` is `pull-request` (the default, left off the wire)
  or `zip`. A request without the member is a pull request, which is what a caller of an earlier release sends; any other word fails the request. A git host runs a workflow file and the
  pull-request check runs the root `buildspec.yml`, so a pull request refuses a change (A, M, D, T) to either, with a detail that says what the file is and that a delivery to a repository refuses
  the change. Nothing runs a zip: for `zip` such a change is held to the globs like any other path and, when the head holds the file (A, M or T; a deletion puts nothing in the zip), it is
  reported under `ValidateOutput.findings` with the rule `workflow-file` or `buildspec`, before the third-party findings. The findings are what the judged range changed, not a list of every
  such file in the zip. The engine configuration is refused for both targets, because a follow-up run starts an engine in the delivered tree. The validator judges from the `baseSha` it is
  given; run-session picks it (`crates/run-session/AGENTS.md`), so a follow-up of a run whose head was refused is judged from that run's base.
- Third-party copy rule: when the run stored items through the research route
  (manifests under `runs/<run>/agents/direct/research/items/<id>/manifest.json`), the validator reads each item (its body's SHA-256 must match its manifest; a repository
  archive is opened and each file of 1 KiB or more hashed raw and with line endings, trailing blanks and the final newline made alike) and compares every blob that
  `base..head` adds (`Git::added_blobs`, `Git::blobs`: also a file added and removed again inside the range, but not one the base already held) with them. A match is a `third-party-copy`
  violation naming the delivered path, the stored path, the origin, the item id and the licence (and, for a file that is in the history only, saying so); it ends the run blocked with no zip,
  as a secret does. Stored files under 1 KiB, and licence texts (`LICENSE*`, `COPYING*`, `NOTICE*`), `.gitignore`, `.editorconfig`, lockfiles, minified files and the Maven and Gradle wrapper files on either side, never count.
  A stored item that cannot be read or does not match its manifest is a violation too (the rule could not be applied): a repository archive must hold every listed file once with the listed length and SHA-256 and nothing else (an unlisted file, a link, a repeated name or a missing file fail), and the exempt and small files are checked too. Issue 431 (`third_party.rs` `manifest_files`; tests `tests/i431_manifest_norm_hash.rs`): when every file of a repository manifest carries `normSha256` the rule takes the hashes from the manifest and does not unpack the archive (the body is still checked against the manifest's hash and size); a manifest in which any file lacks it, every manifest stored before the member existed included, is unpacked as described. A stored file whose normalised form is under 512 bytes matches its exact bytes only (`COPY_NORMALISED_FLOOR_BYTES`); delivered blobs under 512 bytes or over 8 MiB are not read. The rule looks at blobs that `base..head` adds: a new path that holds bytes the base already had is not a copy the run brought. A run that stored nothing, or added no file, is not asked anything
  (no object is read; the listing of the run's items is made for every run). The role needs `s3:ListBucket` (limited by `s3:prefix` to `runs/*/agents/direct/research/items/*`) and `s3:GetObject` on that
  prefix and nothing wider. A refusal of either is never read as "no items": the listing's `AccessDenied` ends the step as the machine's `AccessDenied` catch (no retry) and the run is
  blocked with `access denied: s3 list <prefix>` as its reason; a manifest or body that cannot be read is the violation above (`tests/third_party_access.rs`). `ValidateRequest.thirdParty` is `block` (default, left off the wire) or `allow` (the user allowed intentional vendoring): then matches are `ValidateOutput.findings`
  and the validation passes. `ThirdPartyMode` is the type of `harness_protocol::research` (re-exported here), the same words as the start request's `thirdParty` member; run-session puts `"thirdParty": "allow"` in the payload when the stored request says so, and leaves it off for `block` or no member. Attachments (`ItemKind::Attachment`, the user's own files) never take part: they are not material the research route stored, so a delivered file equal to an attachment is not a third-party copy.
  The runs whose items are read: the validated run, then the runs it
  continues whose commits are in the judged range, which run-session names in `sourceRunIds` (at most 32 run ids, the nearest first; left off the wire when empty; anything that is not a list of
  run ids of that length fails the request). A follow-up of a run that was not delivered is judged from that run's base and inherits none of its stored items; without the member a copy the earlier
  run committed passed unseen. Each run is listed and read once, an item always under the run that stored it (item ids count from one in every run), and a violation for an item of another run
  names it `<id> of run <run>`. The grant above covers the items of every run. A request without the member reads the validated run alone, which is what a caller of an earlier release sends.
- Packager: `PackageRequest.direct` (`harness_protocol::direct::DirectEvidence`) is required and holds what Cline reported about its stop. `src/` is `git archive` of the head, verbatim: an attributes file in the scratch git directory unsets `export-ignore`,
  `export-subst` and every conversion (`-text -eol -ident -filter -working-tree-encoding`), so each entry's bytes are its committed
  blob (an in-tree `eol=crlf`, `ident` or UTF-16 rule changes nothing), and a symbolic link is a link entry (`add_symlink`: Unix
  mode 0120777, the target as content; only links are written again, every other entry is a raw copy that keeps git's Unix attributes
  as written: a plain file has none, so it has no mode and reads as 100644, and an executable keeps its mode).
  A link has no MANIFEST.sha256 line: an unzip program makes it a link and `sha256sum -c`
  reads through a link. When `src/` holds a link the zip holds a top-level `LINKS.json` (`LINKS_FILE`, `links_json`): one JSON list of
  `{"path", "target"}` objects (path below the top folder as the manifest writes it, the exact link text), sorted by path, pretty-printed
  with a final newline, with a manifest line of its own, so `sha256sum -c --strict MANIFEST.sha256` passes after unzip and still covers
  every target; EVIDENCE.md's `## Contents` names it. A head with no link gets no `LINKS.json` and the same zip as before (the guard compares the SHA-256 of every entry but `repo.bundle`, and of the manifest without that entry's line, with `NO_LINK_ZIP_SHA256`: the bundle's bytes are the host's git and zlib's, so `int_d_564fix_the_no_link_guard_holds_for_a_bundle_another_hosts_git_wrote` runs the guard on a bundle written at another compression level); the evidence
  zip holds none. A link target that is not UTF-8 is refused. `ham clone` compares `src/` with the bundle's tree
  by path, blob id and mode. Entries carry the head's commit time in UTC on a machine in any time zone,
  so reruns are byte-identical and the artifact id
  `zip-<sha256[..20]>` is stable; a tree with no link and no attribute keeps `git archive`'s entry names, bytes, times and execute bits (tested). The zip is
  at `s3::deliverable_key` (artifact kind `zip`). Every package also writes the evidence archive
  (`<top>-evidence/`: EVIDENCE.md, `evidence/`, MANIFEST.sha256) at `s3::evidence_archive_key`
  (`evidence-<sha256[..20]>`), each with its `ART#` item. Every object under `runs/<run>/evidence/` goes into `evidence/`; unsafe object names are skipped.
  Each zip has its own EVIDENCE.md (issue 1116; `ZipKind`; tests `tests/i1116_evidence_zip_contents.rs`): the two differ only in
  `## Contents`, which lists what that zip holds. The evidence zip's list names `EVIDENCE.md`, `evidence/`, the test report and the
  manifest, and a sentence after it says that `src/` and `repo.bundle` are in the source zip `<top>.zip`. Either list says "among them
  the session summary" only when the record holds one (without a record the packager can read, as earlier releases did).
- The engine in EVIDENCE.md: `PackageRequest.direct.engine` (absent for Cline) names the engine that ran. The rows `<Engine> stop reason` and `<Engine> version`, the heading `## <Engine>'s last message`, the no-message line, the review sentence (`DirectReview::sentence_for`) and the closing sentences of "What the harness did" take its display name. A Cline run writes the file it always wrote, byte for byte. `tests/b788_engine_evidence.rs`.
- What the engine was told about the delivery, and what a zip holds: when `PackageRequest.direct.deliveryNote` is set, EVIDENCE.md has a section `## What the harness told <Engine> about the delivery` that quotes the block, after the objective and before the engine's last message. `PackageRequest.target` is `zip` for a run that delivers a zip alone (the default, a pull request, is left off the wire). For such a run the packager reads the changes of the bundle it packages (`git diff-tree` to the head from `PackageRequest.judgedBaseSha`, the commit the validator judged from, or from the empty tree without one; a deleted file does not count) and ends the Detail row with `harness_protocol::direct::zip_holds`: the sentence about a workflow file or a root build specification that the run card shows. The judged base, not the staged base (`baseSha`), is read, so a follow-up of a run that was not delivered names the files its card names. The zip's copy of the plan's record, `evidence/direct.json`, gets the same sentence as one more member, `zipHolds` (`record_with_zip_holds`), after the members `plan-delivery` wrote, which stay byte for byte; the object in the bucket is not changed, and a record that is no JSON object is copied as it is. A read of the changes that fails is logged and never fails the package.
- What a delivered copy holds beyond the engine's last commit: for a run that is delivered from a saved copy of the work tree (`PackageRequest.direct.headSource` is `snapshot`) the packager reads the first parents from the head down (`Git::first_parents`: at most `2 * MAX_SLICES + 1` commits, each subject cut by git to the length of the longest copy's subject) to the first commit that is no copy. A copy is told by its whole subject (`COPY_SUBJECTS` and a number: `harness: snapshot <n>`, `harness: read back <n>`, `harness: turn <n>`, the words the worker writes), and the staged base ends the walk whatever its subject is. That commit is the engine's last, or the one the run started from when the engine made none (a `harness: ` commit of the run's start, or the staged base). A head that does not stand on the staged base (the engine moved its `HEAD` below it or rewrote it) is compared with nothing, like a copy with no commit below it. `git diff-tree --no-renames` from it to the head gives the files that differ. EVIDENCE.md gets the section `## The delivered copy` before `## What the harness did`: one paragraph with the exact count and the first seven characters of the commit, then the files one on a line with `changed`, `added` or `removed`, at most `MAX_RULE_FILES` (the most names the Rules row of the file holds), then `- and <k> more`; a path is shown by `harness_protocol::direct::shown_path`. Issue 1345 (`copy_differs::left_out`, `in_left_out`; tests `tests/i1345_copy_left_out.rs`): the section ends in every state with an empty line and one paragraph on what a copy leaves out under the worker's rules (`node_modules/` and `target/` in any folder, `/build/` at the top; agentd `workspace.rs`), and, for a comparison that was made, the exact count of the files that differ in those folders when it is at least 1. The answer of the packager Lambda (`Packaged`) is the `delivery.ready` payload member for member and one member more, `copyDiffers` (`CopyAnswer`: `state` `done` or `unknown`, `commit`, `engineCommit`, `count`, and the first `names` as shown, as many as `MAX_DIRECT_DETAIL_CHARS` holds), from which run-session `finalize` makes the sentence of the run card; `Packager::package` returns the payload alone, as before. A comparison that cannot be made (a chain or a tree that git cannot read, a copy with no commit below it) is logged, is one sentence in EVIDENCE.md (followed by the paragraph of issue 1345) and `state: unknown` in the answer, and never fails the package: the zip holds the same entries. A run that is delivered from its final bundle gets no section and no member (`tests/fixtures/evidence-final-run-before-b1035.txt` is its EVIDENCE.md as the packager wrote it before this change).
- Review round: when `PackageRequest.direct.review` is set, EVIDENCE.md has a section `## Review round` (the one sentence of `DirectReview::sentence`: whether the harness asked Cline once to review its own delivery or why it did not, the seconds, the tokens, whether the round changed files and the head commits before and after) between the clean-checkout section and "What the harness did". The sentence uses none of the words in `BANNED_CLAIM_WORDS` and the section never changes the outcome line. A run without the record renders as before. Tests: `tests/packager_review.rs`.
- Goal-loop rounds (issue 1110; `RecordFacts.goal_rounds`; tests `tests/i1110_goal_rounds_table.rs`): when the summary in the zip's own
  `evidence/direct.json` lists `goalRounds`, EVIDENCE.md has a section `## Goal-loop rounds` before the review round: one sentence, then a table
  `| Process | Round | Started | Ended | Ended as | Model calls | Files changed |` with a row per round (the last cell `not measured` for a round without `changedFiles`) (the engine's word in a code span, `no end line` for a
  round that had none, `unknown` for a time the log did not give), and a line with the count when rounds were left out. Without the member,
  and from the renderer called with the request alone, there is no section.
- Tries and the models of the rounds (issue 1196; `RecordFacts.attempts`, `switches`, `model_id`, `tries_lines`, `round_model_lines`; tests
  `tests/i1196_tries_table.rs`): when the summary lists `attempts`, a section `## Tries of the prompt` stands before the goal-loop rounds, one row per
  try `| Try | Kind | Started | Ended | Model | Result | Detail |` (the wire words of the kind and the result; a try without `modelId` shows the
  model the run was on when it started: the target of the last switch at or before that time, else `summary.model.id`). After the rounds table, a
  section `## Models of the goal-loop rounds` names each round's model when it started and the switches during it, from the same records. The
  rounds table keeps its columns. Without the members there is no section.
- The copies a session could not save (`copies_sentence`; tests `tests/i1129_copy_failures.rs`): when `PackageRequest.direct.copies`
  is set, "What the harness did" has one paragraph more: how many copies of the session could not be saved, the time of one or the
  first and the last time, why the last one failed, how many copies were stored and the `ham pull <runId> --snapshot` command, or that
  no copy was stored. Without the member the section is what it was, byte for byte.
- The message before the review round (tests named `i1083_` in `tests/packager_review.rs`): when `PackageRequest.direct.messageBeforeReview` holds text, EVIDENCE.md quotes it under `## <engine>'s message before the review round`, right before `## <engine>'s last message`. Without it EVIDENCE.md is byte for byte what it was.
- Flow row: when `PackageRequest.direct.flow` is set, EVIDENCE.md has one row `| Flow | quick |` (`full` or `none`) after the tokens row and before `Delivered from`: the word agentd recorded from the `Flow:` trailer of the newest of the run's own commits that carries one (else the first line of Cline's last message). It is a fact beside the outcome; the outcome row and the label are untouched, and no text says the harness checked the work (`tests/packager_flow.rs`).
- Clean-checkout test report: when `PackageRequest.direct.testReport` is set, EVIDENCE.md has a section `## Clean-checkout test report` (the one sentence of the summary, then
  the file `evidence/test-report.json` that holds the steps, and that it does not say the tests are meaningful; that line only for a report that ran or timed out, never for `not_run` or `no_command`, which ran
  no command, issue 1373, `tests/i1373_evidence_no_report.rs`) between Cline's last message and "What the harness did"; the
  contents list names the file unless the report was switched off; and when a step ran, "What the harness did" says the harness also ran the repository's own test commands in a clean
  checkout and made no judgment (without a step that ran, the old sentence "It ran no test and made no judgment on the work." stays). The file itself rides in `evidence/` like any other
  object under `runs/<run>/evidence/`. After the sentence the section can hold two more paragraphs from the summary: `plan_note` (the command was chosen from the manifest of a Cargo workspace and runs every member; for the guess agentd listed as not run without starting it, that it would run every member but was not started, issue 1473) and `limit_note` (a command stopped at its limit: the command, the limit in seconds and the settings `run.report_command_minutes` and `AGENTD_REPORT_STEP_S` that change it; for a command that had been given what was left of the report's overall time, that the shared time ran out and the stage variable `AGENTD_REPORT_BUDGET_S`, also when the end of the command's output shows build lines); the machine line `PLAN NOTE: ...` of the report never appears. The detail lines the section prints under "What the report did, step by step:" come from the summary as they are; they say which logged command a step ran in place of and which logged commands were left out with nothing in their place and why, and the sentence above them says in a second sentence that logged commands were replaced or left out; the machine lines `PLAN NOTE: in place of ...` and `PLAN NOTE: left out ...` never appear. A request without the member renders word for word as before. Tests: `tests/packager_report.rs`, `tests/b844_evidence_lines.rs`.
  Issue 1296: `limit_note()` names the one cause of a stop: for a stop at the run's deadline it names the run's longest time (`run.max_run_hours`, `--max-run-hours`) and none of the report's settings; the sentence beside it shows the finished commands' exit codes and counts, and for a command stopped at its own limit before the run's deadline or a stage's time kept later commands out, the note adds that time and its setting (tests `crates/delivery/tests/i1296_evidence_stop.rs`, `crates/harness-protocol/tests/i1296_stop_words.rs`). Issue 683: the sentence of a guessed command listed as not run while still building ends with `Raise the limit with ham config set run.report_command_minutes <n>`, from the summary itself, so the packager adds nothing (`tests/i683b_evidence_minutes.rs`).
- The plan's record (`PlanFacts`, tests `tests/i1122_read_back_row.rs`): `package_all` reads the evidence objects first and writes EVIDENCE.md after them, with what `PlanFacts::from_record` takes from `evidence/direct.json` (only a JSON object whose `runId` is the run's, at most `MAX_PLAN_RECORD_BYTES`): `readBack`, `summary.git.baseSha` when it is a commit id (`tests/i1111_measured_from.rs`), `objective` (the prompt, quoted under `## Objective` when it begins with the package's own `objective`, else the package's is; `tests/i1100_objective_whole.rs`) and `objectiveChars`: when the prompt is longer than the quote under `## Objective`, a last quoted line says how many of its characters the quote holds and that the chat of `ham watch <runId>` starts with the whole prompt (`tests/i1086_objective_mark.rs`). Issue 1344: `earlierMessages` (`earlier.rs`, `EarlierMessages::of_record`; tests `tests/i1344_earlier_messages.rs`) gives the section `## <engine>'s earlier messages` right after the last message: one sentence that the messages come from the run's stored conversation, oldest first, and that the engine's session can write that record; one line when older messages were cut or the read was `partial` or `failed`, with the count and `ham watch <runId>`; then each message quoted as the last message is. A member of another shape adds nothing, and a record without it gives EVIDENCE.md byte for byte as before (golden `tests/fixtures/i1344-evidence-without-earlier.txt`). A record that is missing, larger, no JSON or another run's gives the file EVIDENCE.md was without it.
- EVIDENCE.md (`render_evidence`) holds the run, repository, base, `Measured from` (only when the plan's record names a commit the session
  summary counts from that is not the base), head and pull request rows, then `Outcome` (the label), `Detail`, `Cline stop reason`, `Model` (the model the user chose), `Ran on`, `Cline version`, `Backend version when the run started` (only when `DirectEvidence.backendVersion` is set, issue 1135), `Rules` (names and the first 12
  characters of each SHA-256), `Wall time`, `Tokens` and `Delivered from` (`final bundle`, `last snapshot`, or `files read back` when the plan's record says `readBack`), then `## Objective` and
  `## Cline's last message` as block quotes (a message cannot start a heading or a table), `## What the harness did` (one sentence: it
  hosted the session, committed what Cline left, scanned the commits for secrets and packaged the zip, and made no judgment; without a test
  report it says it ran no test, with a report whose step ran it says it also ran the repository's own test commands in a clean checkout),
  `## What the end commit took in` (issue 1259, below) and `## Contents`. The clause about the commit follows the zip's own copy of the plan's record (issue 1112; `RecordFacts`,
  `render_evidence_lockfiles`; tests `tests/i1112_commit_sentence.rs`): `committed what Cline left in the tree` only when its summary says
  `git.committedByHarness` is true, `made no commit at the end of the session` when it says false, and no clause about a commit when the
  record holds no summary (`"summary": null` after a lost session). The packager writes EVIDENCE.md after it has fetched the evidence
  objects. `plan-delivery` writes the record before the packager runs; without a record the packager can read (a missing object, one over
  16 MiB, a text that is no JSON object), and from the renderer called with the request alone, the sentence names no commit either and the rest of the file is the one of earlier releases. No text of it for any outcome contains a word of
  `harness_protocol::direct::BANNED_CLAIM_WORDS` (`tests/packager_direct.rs`).
- What the end commit took in (issue 1259; `end_commit.rs`, `EndCommit`, `Packager::end_commit`, `Gateway::with_end_commit`, `RecordFacts.head_sha`; tests
  `tests/i1259_end_commit_files.rs`): the worker's end commit `harness: turn <n>` stages the tree with `git add -A`, so it takes in what the engine left
  untracked or uncommitted. When the delivered head is such a commit, `EndCommit::read` walks the first parents past every copy subject to the commit
  below (the engine's last, or the run's start: a start subject, the staged base, the commit the session counts from, a follow-up's earlier head, the
  commit of `aimBase`, or an ancestor of one) and reads `git diff-tree --no-renames` to the head. EVIDENCE.md gets the section `## What the end commit took in`
  after "What the harness did" (also after its paragraph on copies that could not be saved, issue 1129) and before `## Contents`: the counts (`<n> new file(s)`, `changed`, `removed`), the first seven characters of the commit below,
  that the changes came after the engine's last commit, the paths one on a line with `new`, `changed` or `removed` (at most `MOST_NAMES`, 20, then
  `- and <k> more`, each by `shown_path`) and `end_commit::GITIGNORE` (a file kept untracked on purpose belongs in `.gitignore`, which `git add -A`
  leaves out). Only when the zip's record holds a summary with `git.committedByHarness` true and `git.headSha` equal to the delivered head, the head source
  is `final`, the plan's record does not say `readBack` and the export is not flattened; otherwise, and when a read fails (logged), the file is byte for
  byte what it was (golden files `tests/fixtures/i1259-*.txt`). `push-pr` appends the same section to the description (the engine named "the engine": the
  gateway has no record) before it pushes, when the head is such a commit, from the request and the bundle only, so a retry sends the same text; the section is scanned with gitleaks first and is left out whole when the scan
  flags it, cannot run, a read fails, or the description would pass `PR_DESCRIPTION_MAX_CHARS`. Nothing changes the end commit, the label or the status.
  The tests named `i1259_cov_` of the same file run, in process so the coverage build counts them, the reads that find no end commit (only copies below
  it, no file changed), the run whose engine made no commit, a read that fails (a git that refuses `--first-parent`) in the packager and in `push-pr`,
  a section the scan flags (a key-shaped path built at run time) and a scan that cannot run (a wrapper that runs the pinned gitleaks for the description, then a gitleaks path that does not exist); the unit test
  `end_commit::tests::i1259_cov_counts_and_capital` runs the private `counts` and `ham_core::runname::capitalise`.
- The `Tokens` row reads `total <n> = input <n> (not cached) + output <n> + cache read <n> + cache write <n>`. The four figures are `DirectEvidence.usage` (the shared `Usage`), the total is their sum with saturating addition, the arithmetic of the run card. The card counts `TurnItem::counted_usage`,
  which can be higher: with Cline and the goal loop off this row leaves out a prompt that ended in an error. A run with no usage has no row. Tests: `tests/packager_direct.rs`.
- S3 objects use the bucket-default encryption (SSE-KMS); puts send `x-amz-meta-sha256` and
  `x-amz-checksum-sha256`. Without `s3:ListBucket` a missing object reads as AccessDenied
  (`AccessDenied`).
- What a run held back and workflow files in a pull request (issue 1319; `held_back.rs` `HeldBack`, `validator.rs` `evaluate_with`, `ValidateRequest.workflowFiles`,
  `PackageRequest.workflowFiles`, `PushPrRequest.workflowFiles` and `workflowBase`, `Gateway::with_held_back`, `Packager::pull_request_holds`; tests `tests/i1319_held_back_delivery.rs`):
  the worker tells a pull-request run to keep a change it holds back under `.ham/held-back/` in the work tree (`harness_protocol::direct::HELD_BACK_FOLDER`), so the end
  commit takes it like any other file. `HeldBack::read` lists the files of the head below the folder; the packager writes the section `## What the run held back` (count,
  at most 20 paths, then how many more) after the engine's last message of EVIDENCE.md, and push-pr appends it to the pull request description, scanned like the end
  commit's section and left out when flagged or over CodeCommit's limit. The validator's rules match `.github/workflows/` and `buildspec.yml` at the root only, so the
  folder's copies are ordinary paths. Issue 864 (points C3 and P3; `Rule::HeldBack`, tests `tests/i864c3p3_held_back_findings.rs`): `evaluate_with` reports the blobs of
  the head tree below the folder under `findings` with the rule `held-back`, in path order after the findings of the changes: at most `held_back::MOST_NAMES` (20) with
  their paths, then one row without a path whose detail opens with the exact count of the rest ("N more files under .ham/held-back/ ..."), because the answer sits in the
  run machine's state at `$.validated` (256 KiB payload quota, and `States.ALL` does not catch `States.DataLimitExceeded`; 10,000 files give an answer under 32 KiB, and findings (the
  `findings` member alone, as its test serializes `found.findings`) under 96 KiB with 4,096-byte paths, because the detail names a path as `harness_protocol::direct::shown_path` shows it while `path` keeps it whole). A row never
  fails a validation or enters `violations`; its detail says where changes held back from a delivery are kept and that the delivered branch (or, for a zip, the zip) keeps
  the file as an ordinary file, never that this run held it back, and never uses the words "the pull request holds it" or
  "the pull request removes it"; a head without the folder adds nothing. run-session's run card reads these findings (`crates/run-session/AGENTS.md`). With `workflowFiles: true` (run-session writes it for a stored request with `deliveryWorkflowFiles: true`) a repository delivery
  takes a change under `.github/workflows/` (`evaluate_with`: held to the globs, reported under `findings`, "the pull request holds it"; a deleted one "the pull request removes it"); the root `buildspec.yml` stays
  refused. EVIDENCE.md ends its Detail row and the description adds one sentence naming each such file and one naming each such file it removes
  (`harness_protocol::direct::pull_request_workflows`, from the changes since `judgedBaseSha` / `workflowBase`). Without it the refusal keeps its words and names the setting before its last words (`WORKFLOW_SETTING_WORDS`), so it still ends
  with the kind of change. Every member is off the wire when off.
- Lockfiles that name the session's package proxy:
  `ProxyLockfiles::read` lists the head's tree, keeps the regular files named `package-lock.json`, `yarn.lock`, `uv.lock` or `pnpm-lock.yaml` at any depth, reads them in one
  `Git::blobs` batch within `MAX_FILE_BYTES` (16 MiB) a file and `MAX_TOTAL_BYTES` (64 MiB) in all (a file past either is listed as not read, never as clean), and `scan` counts
  the URLs of each whose host is `127.0.0.1`, `localhost` or `[::1]` (any port; plain byte matching over `String::from_utf8_lossy`, so `localhost-utils` and a bare address are not
  URLs). The packager writes the section `## Lockfiles that name the session's package proxy` after the held-back section of both EVIDENCE.md files (`render_evidence_for`
  passes `None`, so its callers and the golden files are unchanged), and `Gateway::with_proxy_lockfiles` appends it to the pull request description after `with_held_back`'s text,
  scanned on its own and left out alone when flagged or over CodeCommit's limit, so the held-back section stays. The evidence zip's section points to the source zip's `src/`
  and `repo.bundle`. The text names a file by what it holds, a loopback URL, and never claims that the run's proxy wrote it (a repository may hold one of its own). The lint edits no file and refuses nothing; a read that fails adds nothing and logs one line.
- A repository at the quota of open pull requests (issue 1544; `aws.rs` `create_pull_request_permanent`, `gateway.rs` `no_room`, `checks.rs` `pull_requests_page` and
  `full_repository`, `packager.rs` `opened` and `pull_request_row`; tests `i1544_*` in `tests/aws_adapters.rs`, `tests/i1413_throttle.rs` and `tests/packager_direct.rs`): every answer of
  CreatePullRequest that waiting cannot change is `Invalid`, so nothing asks again. `handle_by` answers the full repository with `{url, problem}`: the page of its pull requests, and the pushed note with
  the way out. An answer and no error, because the machine hands the packager only `url`: a `prUrl` equal to that page is no pull request, and the `Pull request` row of EVIDENCE.md gives the sentence.
- Throttled push-pr steps and the note of a pushed branch (issue 1413; `throttle.rs` `ThrottleWait`, `is_throttled`, `ceiling_ms`, `admits`, `Budget`,
  `log_line`; `error.rs` `DeliveryError::after_push`; `gateway.rs` `Gateway.throttle`, `push_pr_by`, `handle_by`, `after_pull_request`; `lambda.rs`
  `Config.throttle`, `serve_with_deadline`, `gateway_event_by`; tests `tests/i1413_throttle.rs`, `tests/i1430_one_bound.rs`): inside one `push-pr` call only CreatePullRequest
  is tried again by this wait (the push is `git_tries`' alone, issue 1430), and only for an `Unavailable` whose text holds `ThrottlingException`, `TooManyRequestsException`, `Rate exceeded`, `HTTP 429` or
  `returned error: 429`. The pause before try n + 1 is full jitter under a ceiling of 5 s doubling to 80 s, with no count of tries; the call's pauses stay within
  `HAMH_DELIVERY_THROTTLE_WAIT_S` (unset 480, 0 one try of each CreatePullRequest, 900 or more refused at start in one sentence), and a try is made only when its
  pause plus twice the longest try (the push, with its git tries, counts as one: `Budget.longest_try_ms` starts at its time) ends before the invocation's deadline (the repo-gateway binary passes the Lambda context's `deadline`; `push_pr` keeps its
  signature with a deadline of its start plus 900 s). After the last try the step answers its last error unchanged, so the machine's retries follow. A step
  tried more than once prints one JSON line (`diagnostic`, `runId`, `deliveryStep`, `repository`, `deliveryTries`, `deliveryThrottledS`, `deliveryTryOutcome`)
  and never the service's text. Every error after the push answered keeps its variant and starts with `harness_protocol::delivery_problem::pushed_note`
  (`the branch harness/<runId> was pushed; `); the conflict of a follow-up stays before the push, so it pushes nothing and has no note. A gateway built
  with `ThrottleWait::default()` (every test literal) makes no tries; the function reads its bound from its environment. The wait of issue 1413 changed
  neither the CodeCommit trait nor `aws.rs`. The gateways of `tests/i1413_throttle.rs` and `tests/i1430_one_bound.rs` build their git with `Git::with` on a hand-moved clock with recorded pauses,
  so a push that stays busy to the 600 s git bound ends without a real wait.
- `pr-check` (issue 1471; `pr_check::{pr_check, PrCheckRequest, PrCheckAnswer, NO_CHECKS_TO_RUN, MAX_PR_CHECK_TRIES}`, the variant `GatewayRequest::PrCheck`, tests
  `tests/i1471_pr_check.rs`): the plan of the machine `hamh-<stage>-prcheck` (`statemachines/prcheck.asl.json`). Input `{pr: {repository, pullRequestId, revisionId,
  sourceCommit, destinationCommit}, tries, pausedS, budgetS, failure}`; answer `{action, start, pauseS, tries, pausedS, message}`, every member written. The first call
  (`failure` null) refuses a repository outside the repository-name rule (`fail`), lists the root of `sourceCommit` with GetFolder (the trait's `get_folder`; `aws.rs`
  makes one request per call with the SDK's retries off, `codecommit_reads` tries a busy listing with `codecommit_reads::READ_TRIES`, as GetRepository; the role's
  `ReadE2eRepositories` holds `codecommit:GetFolder`) and answers `start` (tries 1, the StartBuild arguments with the five variables `PR_ID`, `PR_REVISION`,
  `SRC_COMMIT`, `DEST_COMMIT`, `REPO`) for a file `buildspec.yml` of mode NORMAL or EXECUTABLE that `checks::is_build_file` takes, else `none` with `NO_CHECKS_TO_RUN`.
  A listing that stays busy is `Unavailable` (the machine retries it, never an empty listing); a refusal (access denied, no such commit or repository, a problem of the repository's encryption key) is `fail`.
  After a failed build only a FAILED DOWNLOAD_SOURCE phase whose context message `git_tries::endpoint_busy` reads as busy, or a Cause with no build and an Error
  name whose last part is a throttle code (`aws_error_text::is_throttle_code`), pauses: a whole number of seconds from 1 to `git_tries::GIT_TRIES.ceiling(tries)`, drawn by the
  gateway's `ThrottleWait::jitter`, while `pausedS + pause <= budgetS` and `tries < MAX_PR_CHECK_TRIES` (780); everything else, a Cause it cannot read included, is
  `fail`, and the message names the bound that ended the check. The Cause is read as JSON in either key case, with or without the `Build` wrapper. Each answer after
  a failure writes one line (`prCheckTries`, `prCheckOutcome`, `repository`), never the Cause. The op writes nothing and posts nothing to the pull request. Every
  Cause of the tests is a synthetic fixture; the live shape of a failed `startBuild.sync` was not read.
- The words of an AWS error (issue 1465; `aws::unavailable`, `aws::sdk_unavailable`, `s3_error`, `codecommit_error`; tests `tests/i1465_error_text.rs`) come from the crate `aws-error-text`. `unavailable(e)` keeps its signature and returns `error_text(&e)`, the short form with no HTTP status.
  `sdk_unavailable(&e)` takes an `SdkError` and returns `sdk_error_text(&e)`; the DynamoDB callers use it, and the Target builder stays on `unavailable`. `s3_error` keeps `AccessDenied` for S3's code (its text `<what>: <short text>`) and answers every other S3 failure with `sdk_unavailable`, so a 403 with no body is `Unavailable` with `(HTTP 403)`.
  `codecommit_error`'s permanent and throttle arms are unchanged; its last arm runs `throttle::without_throttle_words` over the short text, so a message that quotes a throttle's words, or the status note of a 503 (written `HTTP status 503`), is no throttle.
  Each returned error prints one `{"warning":"aws-error","detail":<whole text>}` line on standard error, once, also through `s3_error`. Log-only sites: none; no `DisplayErrorContext` is left in `src`.

### Labelled set of past changes

- Files: `tests/fixtures/i761-labelled/labels.toml` (29 changes of this repository, each a landed merge with its first parent as the base or a single
  commit with its parent, labelled by hand before any case was scored), `tests/fixtures/i761-labelled/pr-risk.toml` (the repository policy the set is
  scored under: hard-stop globs and patterns for the contracts and invariants of the labelling rule, each with a comment, the generated artifacts and
  `exempt = ["docs", "tests"]`; test data, no example policy) and `tests/fixtures/i761-labelled/facts.json` (generated, never edited by hand). Tests:
  `tests/i761_labelled_changes.rs`.
- Labelling rule (the header of `labels.toml`; the first part that applies decides): `human-led` with `hard_stop = true` for a change of a contract or
  a locked invariant of the root AGENTS.md (a schema or protocol version raise or another change of `schemas/` or the version constants of
  `crates/harness-protocol`, an IAM policy statement or an egress allowlist, credential handling of invariant 2, an engine pin of invariant 3, the risk
  policy file); `agent-draft` for a deletion of source files (test files included), a dependency manifest or lockfile change, a CI or infrastructure
  change without IAM or egress, or a source change across three or more top-level areas; `agent-ready` for a docs-only or test-only change or a small
  source fix in one area with its test. A case whose stored text the name checks or the public export would refuse (a subject the export cuts, a path
  it leaves out) is replaced by another case, never edited.
  18 of the 29 cases replaced the ones the export gate refused; they were picked after the first set of 30 cases was scored, with the same policy and labelling rule, and the first set gave `I761-LABELLED policy=repository cases=30 hard-stop-misses=0 false-escalations=2 under=6 agree=22` and `I761-LABELLED policy=built-in cases=30 hard-stop-misses=8 false-escalations=0 under=8 agree=14`.
- `facts.json` holds a header (`evaluator`, the SHA-256 of the fixture `pr-risk.toml`, and the content rules `MARKER`, `DESTRUCTIVE` and the policy's
  `hard-stops.patterns`) and per case the deltas, base folders and unread files that `risk::read_facts` read for `base..commit`, with only the added
  lines a content rule can match (number, text and multiplicity kept). The replay builds `risk::Facts` from it, with no git and no network, and calls
  `risk::assess` under the fixture policy (a `PolicyRead` from the base commit at `POLICY_PATH`) and under `BUILT_IN_POLICY`. A header that differs from
  the current rules or fixture policy fails the replay with the command below. Write it again from a checkout with the history of the labelled
  commits: `I761_LABELLED_REPO=<checkout with history> cargo nextest run -p delivery --test all --run-ignored only --no-capture -E 'test(/i761_labelled_write_facts/)'`.
  The generator fails, never skips, on a missing commit, a base that is not the first parent or a subject that differs, and writes nothing unless the
  live and the reduced facts give equal reports under both policies.
- Counts: `cargo nextest run -p delivery --test all --no-capture -E 'test(/i761_labelled_/)'` prints per policy the line
  `I761-LABELLED policy=<repository|built-in> cases=<n> hard-stop-misses=<n> false-escalations=<n> under=<n> agree=<n>`, a table of label against
  disposition and one line per hard-stop miss, false escalation and under-classification. A hard-stop miss (a `hard_stop = true` case whose report has no
  hard stop, counted once) fails the test under the repository policy only; no count of false escalations (a disposition above the label) or
  under-classifications (below the label on a case with no hard stop) is a threshold. A historical change has no harness test report, so its
  `verification-gaps` floor reads 0 or 2, never 1 or 3.
- Measured under the evaluator delivery-risk/1 with the fixture policy of SHA-256 `c522bab3127da59b9d8d9f67d8dabaefb61f4cdfa6a90ae0237ef55d3865e450`:
  `I761-LABELLED policy=repository cases=29 hard-stop-misses=0 false-escalations=3 under=5 agree=21` and
  `I761-LABELLED policy=built-in cases=29 hard-stop-misses=9 false-escalations=0 under=6 agree=14`. The built-in policy has no hard-stop list, so its
  nine misses are the nine hard-stop cases.
- False escalations (repository policy): `query-grant-comment`, `stage-name-split` and `stage-default-model`, edits of `infra/lib/stacks/` with no
  statement changed (a comment, one line of code, a stage setting passed through), which the glob `infra/lib/stacks/**` stops as it stops every edit of
  a stack file. Under-classifications (repository policy, each `agent-ready` by a total of 1 to 5): `archive-module-split`, `sweep-test-removed`,
  `gap-verdict-tests-replaced`, `vite-advisory-lock` and `stage-name-reserved`. Under the built-in policy the under-classifications are
  `archive-module-split`, `sweep-test-removed`, `gap-verdict-tests-replaced`, `stage-name-split`, `stage-default-model` and `stage-name-reserved`.
- No glob was added after scoring, and no rule was fixed: the repository policy missed no hard-stop case, so `EVALUATOR` stays delivery-risk/1.
- Floor findings, listed and not changed: the reversibility floor counts only a removed source file (`is_source` leaves out test files), so the two removed test files score 0 there and
  the one removed source file (`archive-module-split`) scores 1, which stays under `agent-draft` with its other floors; source in four top-level areas (`stage-name-reserved`:
  `crates/`, `infra/`, `scripts/` and the root) scores 2 on the blast radius, short of `agent-draft` alone; a lockfile of `infra/` scores 3 on `dependency-ci-infra` (an infrastructure
  path with a dependency file) yet stays `agent-ready` when nothing else adds up; an edit of a stack file without a hard stop scores 2 on `dependency-ci-infra` and 2 on
  `verification-gaps`, so under the built-in policy it is `agent-ready`.

## Work Guidance

- TDD with real temporary git repositories for bundle, push and archive logic; AWS adapters against
  recorded HTTP exchanges (`StaticReplayClient`); the credential signature against the botocore
  vector in `tests/credential.rs`. AKIA-format test keys are built at runtime, never committed.
- Tests need `git` and `gitleaks` on `PATH`.
- The fixture git (`tests/common/mod.rs`, `git`) runs in UTC (`TZ=UTC0`), so no fixture and no reference archive follows the time zone of
  the machine or of the shell that runs the tests. A test needs no zone and passes under any.

## Verification

```bash
scripts/cargo-slot.sh cargo test -p delivery
```

## Child DOX Index

None.
