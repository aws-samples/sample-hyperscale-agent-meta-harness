# crates/delivery

## Purpose

The three delivery Lambdas of the CodeCommit path,
which turn the head Cline left into a pull request and a zip:

- `repo-gateway`, the only holder of git write access: `stage`, `new-repo`, `push-pr`.
- `bundle-validator` (no secrets): branch, history, path, protected-path, size and gitleaks checks; for a delivery that passes it also writes the record of what the delivery changed (`changes.rs`).
- `packager` (no secrets): the zip, `MANIFEST.sha256`, SHA-256 metadata, the `ART#` item.

## Ownership

Owned by `crates/AGENTS.md`. Deployed by the `hamh-<stage>-delivery` stack as three arm64
container-image functions from one image (`images/delivery/`); `scripts/deploy.sh` builds the
three bootstraps with one `cargo lambda` arm64 call for the package `delivery` (`scripts/lib/deploy.py`). `crates/run-session`
builds the payloads of all three.

## Local Contracts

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
  operation's input-validation `Invalid*Exception`. Every other CodeCommit error stays `Unavailable`
  and is retried: throttling, 5xx and transport errors, access and key errors, and the
  `...DoesNotExist` answers, which right after a push can name a reference the API does not see yet.
  One JSON log line per invocation names function, operation, run and outcome, never the request body.
- Target checks, in order, before any repository read or push: `cc:` scheme and the stage's repository-name rule (`Gateway::repo_names`, `Config::repo_names` from `HAMH_REPO_NAMES`, `repo_names::RepoNames`, `checks::codecommit_name_in`; default `hamh-e2e-*`, which keeps the text `outside the hamh-e2e- prefix` (the refusal goes on to name the `./setup.sh --update --repo-name` command whose list is the refused name and the rule's entries); the names `--new-repo` creates are covered under every rule; `tests/repo_names.rs`, `tests/gateway_repo_names.rs` and the shared table `infra/test/fixtures/repo-names.json`). A rule that lists the default entry `hamh-e2e-*`, alone or among other entries, also covers, for a compatibility window, names that start with `EARLIER_DEFAULT_PREFIX`, the repository prefix of the earlier release, for staging and pull request delivery (`RepoNames::allows_earlier_name`); a rule without that entry covers exactly its listed entries, and the allowlist entry and the repository ARN check still decide which repository a run reaches. `new-repo` still creates only the two new forms below and refuses an earlier-prefix name as "not a new-repo name"
  (`gh:` is refused with "needs the tenant GitHub App (app mode), which is not installed": GitHub delivery is not supported; `gl:` is refused with "is a GitLab target, which is not supported":
  GitLab delivery is not supported), the
  `REPOALLOW#cc:<home Region>:<name>` item naming the same target, then `GetRepository` with the ARN in
  the home account and Region (`E2E_ACCOUNT`, `E2E_REGION`: the `accounts.json` entry the build selected). The allowlist key is exact; no wildcard entry is read. A missing entry's sentence is `ham_core::allowlist::not_on_allowlist`, which the API service also gives a start for the same target before a run exists (issue 1164).
- Change record: when `validate` passes a delivery it writes `runs/<run>/deliverable/changes.json` (`changes_key`) beside the verified bundle, from the same `base..head` changes it checked (`diff-tree --no-renames`: a rename is a deletion and an addition): `{schemaVersion: 1, runId, headSha, base: {kind: "commit", sha} | {kind: "empty-tree"}, total, omitted, files: [{path, status A|M|D|T}]}`. At most `MAX_FILES` (200) paths are listed, in path order; a path longer than `MAX_PATH_BYTES` (1,024) or holding a NUL is counted in `omitted` with the rest, and `total` counts every changed path (an empty delivery is `total` 0 with no files, not a missing record). The record is an aid to the follow-up digest and never part of the verdict: it is written after the checks, only for a pass, with the content type application/json and its SHA-256, and a write that fails (the role has no grant, a throttle) is logged and ignored. `control-api`'s head route reads it and uses it only when it names the run and the delivered head (`ham_core::head::ChangeList::from_record`); `crates/ham-core/tests/fixtures/changes/changes-v1.json` is the file both sides are tested against (this crate does not depend on `ham-core`, and so no `Cargo.lock` edge or image key moves). The role's grant is `WriteChangeRecord` in `infra/lib/stacks/delivery.ts`.
- Pushes: only `refs/heads/harness/<runId>` (`HarnessRef` is built from a ULID run id only), never
  forced; any other requested ref is refused before any read.
- Git sandbox: empty environment plus `PATH`, a scratch `HOME`, the zone UTC (`TZ=UTC0`, the form that needs no zone data: git writes
  local times in some outputs, `git archive` among them, and none may follow the machine's zone), no system or global config, no hooks
  or fsmonitor, no prompts, no redirects. The CodeCommit credential (git-remote-codecommit's SigV4
  scheme from the role's current credentials, `credential.rs`) reaches git only through a one-shot
  credential helper reading two variables of that child.
- `stage` and container signals: when the payload carries `containerSignals` (lines of `ham_core::container_signals`; run-session sends them only when the run could end up on Instances), `stage` first refuses a bad line (`Invalid`, before any read), then reads the tree of the base commit it bundles with `ls-tree` and `cat-file --batch` (never a checkout; every file whose content a signal asks for is read, in batches) and answers `containerCheck` in `StageOutput`: `{}` for nothing found, `{"found": {"signal", "path", "line"}}` for the first signal that matched (`line`, from `Signal::line_in`, only for a signal that reads the file), signals in list order and paths in sorted order. The check runs for all three kinds of base (repository, follow-up, empty) and before the bundle is uploaded, so a failed read stores nothing. Without the member there is no check and no `containerCheck`. `tests/gateway_container_signals.rs`.
- `stage` and repositories to read: with `readRepos` (`StageRequest.read_repos`) the list passes `check_read_repos`, then each repository gets
  the checks of a target (`resolve`; a refusal reads `refused for --read: ...`), all before any fetch. Each branch (`read_ref`: the default
  branch when none is named; an empty repository is refused) is then asked of the repository with `ls-remote`, before anything is written
  to the bucket. After the base, `stage_read` fetches each
  branch (the default branch when none is named) into its own scratch, bundles it with `HEAD`, verifies it and writes
  `runs/<run>/input/read/<name>.bundle`; the output lists each copy as `readRepos` (repo, ref, sha, key, sizeBytes, sha256). Tests:
  `tests/i1082_gateway_reads.rs`.
- `stage` and branches to fetch (issue 1193): with `fetchBranches` (`StageRequest.fetch_branches`) the list passes `check_fetch_run` with
  the target and the base branch (`baseRef`, `main` for `fromRun`; issue 1217) before any call, then `check_fetch_branches` resolves the run's
  repository, checks a run without `baseRef` against its default branch (`check_fetch_base`: a branch that nests with the base is `Invalid`,
  both named) and asks it for each branch (`ls-remote`) before anything is written; a missing one is `Invalid` with `--fetch-branch <branch>: <branch> does not exist in cc:<name>`. After `publish_base`
  (whose bundle keeps `HEAD` and the base branch only), `stage_branches` fetches every branch in one call into the same scratch repository to
  `refs/hamh/fetch/<i>`, bundles each alone with `^<base>` (or `-1` when the base reaches the tip), verifies it and writes
  `runs/<run>/input/fetch/<i>.bundle`; a follow-up of a repository run does the same in the repository it loaded. The output lists each as
  `fetchBranches` (branch, ref, sha, key, sizeBytes, sha256). Tests: `tests/i1193_gateway_fetch_branches.rs`,
  `tests/i1217_gateway_fetch_base.rs`.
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
- Pull request of a run started from another branch (issue 1114; `gateway::AimBase`, tests `i1114_` in `tests/follow_up.rs`): `PushPrRequest.aimBase` (`{ref, sha}`, unknown members refused) names the branch a run that is no follow-up started from (`refs/heads/<branch>`, never `main`) and the commit it had then; the member is checked before any read (with `followUp` beside it, or a ref or a commit id of another shape: `Invalid`). The gateway reads the branch's tip: a branch that still holds the commit (the commit is in its history) is the pull request's destination; a branch that is gone, or that no longer holds the commit, leaves the destination at `main`, and a comment on the pull request (token `hamh-pr-<runId>-base`, counted in `comments`) says which and that the pull request then also lists the branch's commits that `main` lacks.
- Pull request of a run started from an earlier run's branch whose pull request is merged (issue 1161; tests `i1161_` in `tests/follow_up.rs`): `aimBase.pullRequestUrl` (optional) is the console link of the pull request of the earlier run whose branch `harness/<runId>` the run started from; beside any other branch, or a link that is not exactly `pr_console_url` of this repository, it is `Invalid` before any read. While the branch holds the start commit, the gateway reads that pull request (`GetPullRequest`; one of another repository or another source branch is `Invalid`) and, when it reports `merged`, targets `main`: a pull request into the branch would merge into a branch whose work is already in `main`. A squash merge leaves the branch where it was, so only the pull request shows it. The comment (token `hamh-pr-<runId>-base`) names the branch, the commit and the merged pull request; when the start commit is not in the history of `main` (a squash) it also says that the earlier changes are listed again and that their content is already in `main`. Without the member the aim is as for issue 1114. A gateway of an earlier release refuses the member (an unknown member of `aimBase`), so the delivery stack deploys before the orchestration stack that sends it (`DEPLOY_PRIORITY` of `scripts/lib/deploy.py`).
- Follow-up pull request: `PushPrRequest.followUp` (`{runId, headSha, pullRequestUrl?}`, unknown members refused) names the earlier run this
  run continues, the commit it delivered (the base this run started from) and the console link of its pull request as its `delivery.pr` event kept it. The member is checked before any read
  (a ULID other than the run itself, a 40-hex head, a link that is exactly `pr_console_url` of this repository, `checks::pull_request_id_in`: otherwise `Invalid`). After the target checks and
  the load of the verified bundle, and before anything is pushed, the gateway checks that the recorded head is in the history of the head this run delivers (`Invalid` otherwise: every list of changes starts there) and reads the facts: `GetPullRequest` of the old pull request (it must belong to this repository and have
  `refs/heads/harness/<old run>` as its source, else `Invalid`: the id is global to the account), the tip of `refs/heads/harness/<old run>` and of the old pull request's destination branch
  (`git ls-remote`, no new IAM), and whether the recorded head is in the destination's history (fetched into the scratch repository) or the old pull request reports `isMerged`. `follow_up::decide`
  then chooses: merged work (any strategy, or by git alone) or a deleted branch (never pushed, no pull request opened, or deleted) aims at the destination branch of the old pull request
  (the `main` branch when the old run opened none), which must still exist; a branch that holds exactly the recorded head is stacked on (the new pull request targets `refs/heads/harness/<old run>`,
  so the changes listed start at that commit); a branch that is alive and points anywhere else, or a destination branch that is gone, is `Refused("delivery conflict: ...")`. A conflict happens before
  the push: no branch, no pull request and no comment of the new run reach the repository, and the machine's `PrFailed` path keeps the run `complete` with the zip and "pull request not opened:
  delivery conflict: ..." in the detail of `run.completed`. Otherwise the pull request is made as below with that destination, then one comment on it (token `hamh-pr-<runId>-follow-up`; it
  names the old run and its pull request link, the branch it targets and why) and, last, one comment on the old pull request that links to the new one (token `hamh-pr-<runId>-link`).
  CodeCommit takes a comment only between two different commits, so the pair is the old pull request's destination commit and source commit (the pair proven on new pull requests), else its merge base and source commit; each pair
  has its own token (`hamh-pr-<runId>-link`, `-link-mb`); a pair CodeCommit refuses for good (`Invalid`) is followed by the next, and when no pair takes it the answer says `oldPullRequestLinked: false` and the new pull request stands (it names the old one). A transient failure
  is an `Unavailable` and the machine retries the whole delivery; every call is idempotent (the tokens above, `CreatePullRequest`'s token with an unchanged request). Known limits: after a squash merge the old commits are not in the destination's history, so the new pull request lists the old run's changes again (the note on it says so; the content merges cleanly); a branch that moves between the check and `CreatePullRequest` (seconds) is not noticed, and a retry after a transient failure decides again (a user action in those minutes can make `CreatePullRequest` answer `IdempotencyParameterMismatchException`, which is final: the pull request of the first attempt stays and the run says it opened none); a follow-up of a follow-up whose immediate destination branch is gone is a conflict, not a walk up the chain. The answer carries `followUp
  {destinationRef, aim: old-branch|merged|deleted, oldPullRequestId?, oldPullRequestLinked}` only for a follow-up run. The fake of CodeCommit in `tests/common/mod.rs` refuses what the API reference says
  CodeCommit refuses (the same source and destination, a reference outside the heads namespace, a token reused with a changed request, a comment on a pull request of another repository, on one
  that does not exist or on a commit that does not exist), and `tests/follow_up.rs` pins the fake to those answers.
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
  `NO_CHECK_NOTE`, with the same token (tests `tests/follow_up.rs` `while_the_old_branch_holds_the_delivered_commit_the_new_pull_request_targets_it`, `i1114_a_run_started_from_a_branch_opens_its_pull_request_into_that_branch`). A rule that an earlier delivery of the same
  pull request attached (an older gateway, a retry) is never removed: `GetPullRequest` finds it, it is kept and reported, and no note is posted. A lookup that fails is an error (`Unavailable`, retried by the machine) and never "no build file". The CodeBuild project still starts
  for such a pull request and fails in its source download; nothing on the pull request shows it, because CodeCommit has no build status. Without the rule nothing here blocks merging; the note says so. Known limit: the decision is made once per delivery,
  for the head delivered then.
- Validator protected paths: `.github/workflows/**`, root `buildspec.yml` and the engine configuration. `ValidateRequest.engineConfig` is `all`
  (the default, left off the wire: `.cline/**`, `.clinerules/**`, `opencode.json`, `opencode.jsonc`, `.opencode/**`) or `executable-only` (`validator::EngineConfigMode`, `protected_in`,
  `evaluate_in`): `executable-only` protects only the `hooks`, `plugins` and `agents` directories of `.cline`, the `hooks` directory of `.clinerules`,
  `opencode.json`, `opencode.jsonc` and the `.opencode` directory, so Cline's own `.clinerules/*.md` notes do not discard a finished direct run; workflow files and
  `buildspec.yml` stay protected in both modes. Globs: last match decides, `!` negates, none allows nothing. Default limits: 2 GB per
  file, 2 GiB per bundle. gitleaks runs with `--redact --ignore-gitleaks-allow` in an empty
  directory and environment; findings never carry the secret; a scanner failure is an error. Issue 470: an empty or unreadable report is an error too, never a
  clean scan, and each finding comes back typed in `ValidateOutput.secretFindings` (`validator::Finding`: `ruleId`, `path`, `line`, the full `commit`). Tests
  `tests/b458_secret_gate.rs`.
- The flattened export: with `ValidateRequest.flatten` the validator builds one
  harness commit (`Git::commit_tree`) of the head's tree whose only parent is `baseSha` (a pull request) or none (a zip), judges it with `Validator::judge_scan` (the
  path rules from `baseSha`, the secret scan over the export's commits only, the copy rule; a zip export of a run with a base is scanned over `base..T`, T a
  scratch commit of the same tree on the base that never leaves), and only when it passed writes it as the verified bundle and
  `runs/<run>/deliverable/export.json` (`ExportRecord`: `kind: flattened`, `baseSha`, `judgedBaseSha`, `sourceHeadSha`, `headSha`, `bundleSha256`, `merges`); a
  write that fails is an error. A violation of the bundle's own checks (bundle, branch, history, bundle size) refuses before any export. The export commit's message ends with the
  trailer `Harness-Export-Of: <source head>` (`export::EXPORT_TRAILER`); `push-pr` and the packager read only the verified bundle (their roles
  grant no other key) and, with `export::delivered_head`, deliver its harness branch tip when that commit's trailer names the plan's head.
  Issue 1223 (tests `tests/i1223_flat_export.rs`): a flattened validation runs no rule over the original range (no `judge` of `base..head`, so its scan
  neither costs time nor fails the export); `judge_scan`'s `name_as` names an export finding by the run's head; `judgedBaseSha` is the request's `baseSha` (a
  zip too); `merges` counts the merge commits of the judged range `base..head` (`Git::merge_count`; for a follow-up judged from an earlier run's base it includes that run's merges, and the words say so) and the message ends with `export::merge_sentence`, which run-session's
  `finalize::merge_sentence` repeats word for word (test `crates/run-session/tests/i1223_merge_words.rs`). `push-pr` and the packager download the bundle once (`bundle::download_verified`, then
  `delivered_head` and `bundle::load_downloaded` read that file). The packager writes `## Flattened history` into EVIDENCE.md for an export
  (`packager::Flattened`, `render_evidence_flat`: the source head, root commit or not, the base the export was judged from (a pull request's parent, a zip's
  `judgedBaseSha`, which can differ from the Base row) or that it was judged from the empty tree, and whether `repo.bundle` holds each; tests `i1223_the_zip_of_`); `zip_holds`
  reads from the empty tree when the bundle lacks the judged base, so its sentence can name more files than the run card; `copy_differs` of an export is `Unknown`.
- The scan of the outgoing text:
  `push-pr` scans the pull request description and each comment, and the packager both EVIDENCE.md files as rendered
  and every evidence object as it will be zipped (`repo.bundle`, the code the gate scanned, is not scanned again), with the pinned gitleaks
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
  as a secret does. Stored files under 1 KiB, and licence texts (`LICENSE*`, `COPYING*`, `NOTICE*`), `.gitignore`, `.editorconfig`, lockfiles and minified files on either side, never count.
  A stored item that cannot be read or does not match its manifest is a violation too (the rule could not be applied): a repository archive must hold every listed file once with the listed length and SHA-256 and nothing else (an unlisted file, a link, a repeated name or a missing file fail), and the exempt and small files are checked too. A stored file whose normalised form is under 512 bytes matches its exact bytes only (`COPY_NORMALISED_FLOOR_BYTES`); delivered blobs under 512 bytes or over 8 MiB are not read. The rule looks at blobs that `base..head` adds: a new path that holds bytes the base already had is not a copy the run brought. A run that stored nothing, or added no file, is not asked anything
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
  A link's MANIFEST.sha256 line covers the link text, which is the entry's content (read the zip, not an extracted tree: `sha256sum -c`
  follows links); a link target that is not UTF-8 is refused. `ham clone` compares `src/` with the bundle's tree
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
- What a delivered copy holds beyond the engine's last commit: for a run that is delivered from a saved copy of the work tree (`PackageRequest.direct.headSource` is `snapshot`) the packager reads the first parents from the head down (`Git::first_parents`: at most `2 * MAX_SLICES + 1` commits, each subject cut by git to the length of the longest copy's subject) to the first commit that is no copy. A copy is told by its whole subject (`COPY_SUBJECTS` and a number: `harness: snapshot <n>`, `harness: read back <n>`, `harness: turn <n>`, the words the worker writes), and the staged base ends the walk whatever its subject is. That commit is the engine's last, or the one the run started from when the engine made none (a `harness: ` commit of the run's start, or the staged base). A head that does not stand on the staged base (the engine moved its `HEAD` below it or rewrote it) is compared with nothing, like a copy with no commit below it. `git diff-tree --no-renames` from it to the head gives the files that differ. EVIDENCE.md gets the section `## The delivered copy` before `## What the harness did`: one paragraph with the exact count and the first seven characters of the commit, then the files one on a line with `changed`, `added` or `removed`, at most `MAX_RULE_FILES` (the most names the Rules row of the file holds), then `- and <k> more`; a path is shown by `harness_protocol::direct::shown_path`. The answer of the packager Lambda (`Packaged`) is the `delivery.ready` payload member for member and one member more, `copyDiffers` (`CopyAnswer`: `state` `done` or `unknown`, `commit`, `engineCommit`, `count`, and the first `names` as shown, as many as `MAX_DIRECT_DETAIL_CHARS` holds), from which run-session `finalize` makes the sentence of the run card; `Packager::package` returns the payload alone, as before. A comparison that cannot be made (a chain or a tree that git cannot read, a copy with no commit below it) is logged, is one sentence in EVIDENCE.md and `state: unknown` in the answer, and never fails the package: the zip holds the same entries. A run that is delivered from its final bundle gets no section and no member (`tests/fixtures/evidence-final-run-before-b1035.txt` is its EVIDENCE.md as the packager wrote it before this change).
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
  the file `evidence/test-report.json` that holds the steps, and that it does not say the tests are meaningful) between Cline's last message and "What the harness did"; the
  contents list names the file unless the report was switched off; and when a step ran, "What the harness did" says the harness also ran the repository's own test commands in a clean
  checkout and made no judgment (without a step that ran, the old sentence "It ran no test and made no judgment on the work." stays). The file itself rides in `evidence/` like any other
  object under `runs/<run>/evidence/`. After the sentence the section can hold two more paragraphs from the summary: `plan_note` (the command was chosen from the manifest of a Cargo workspace and runs every member) and `limit_note` (a command stopped at its limit: the command, the limit in seconds and the settings `run.report_command_minutes` and `AGENTD_REPORT_STEP_S` that change it; for a command that had been given what was left of the report's overall time, that the shared time ran out and the stage variable `AGENTD_REPORT_BUDGET_S`, also when the end of the command's output shows build lines); the machine line `PLAN NOTE: ...` of the report never appears. The detail lines the section prints under "What the report did, step by step:" come from the summary as they are; they say which logged command a step ran in place of and which logged commands were left out with nothing in their place and why, and the sentence above them says in a second sentence that logged commands were replaced or left out; the machine lines `PLAN NOTE: in place of ...` and `PLAN NOTE: left out ...` never appear. A request without the member renders word for word as before. Tests: `tests/packager_report.rs`, `tests/b844_evidence_lines.rs`.
- The plan's record (`PlanFacts`, tests `tests/i1122_read_back_row.rs`): `package_all` reads the evidence objects first and writes EVIDENCE.md after them, with what `PlanFacts::from_record` takes from `evidence/direct.json` (only a JSON object whose `runId` is the run's, at most `MAX_PLAN_RECORD_BYTES`): `readBack`, `summary.git.baseSha` when it is a commit id (`tests/i1111_measured_from.rs`), `objective` (the prompt, quoted under `## Objective` when it begins with the package's own `objective`, else the package's is; `tests/i1100_objective_whole.rs`) and `objectiveChars`: when the prompt is longer than the quote under `## Objective`, a last quoted line says how many of its characters the quote holds and that the chat of `ham watch <runId>` starts with the whole prompt (`tests/i1086_objective_mark.rs`). A record that is missing, larger, no JSON or another run's gives the file EVIDENCE.md was without it.
- EVIDENCE.md (`render_evidence`) holds the run, repository, base, `Measured from` (only when the plan's record names a commit the session
  summary counts from that is not the base), head and pull request rows, then `Outcome` (the label), `Detail`, `Cline stop reason`, `Model` (the model the user chose), `Ran on`, `Cline version`, `Backend version when the run started` (only when `DirectEvidence.backendVersion` is set, issue 1135), `Rules` (names and the first 12
  characters of each SHA-256), `Wall time`, `Tokens` and `Delivered from` (`final bundle`, `last snapshot`, or `files read back` when the plan's record says `readBack`), then `## Objective` and
  `## Cline's last message` as block quotes (a message cannot start a heading or a table), `## What the harness did` (one sentence: it
  hosted the session, committed what Cline left, scanned the commits for secrets and packaged the zip, and made no judgment; without a test
  report it says it ran no test, with a report whose step ran it says it also ran the repository's own test commands in a clean checkout),
  `## What the end commit took in` (issue 1259, below) and `## Contents`. The clause about the commit follows the zip's own copy of the plan's record (issue 1112; `RecordFacts`,
  `render_evidence_read`; tests `tests/i1112_commit_sentence.rs`): `committed what Cline left in the tree` only when its summary says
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
  `end_commit::tests::i1259_cov_counts_and_capital` runs the private `counts` and `capital`.
- The `Tokens` row reads `total <n> = input <n> (not cached) + output <n> + cache read <n> + cache write <n>`. The four figures are `DirectEvidence.usage` (the shared `Usage`), the
  total is their sum with saturating addition, the same sum `ham` prints on the run card and control-api prices, so the row and the card agree. A run with no usage has no row. Tests:
  `tests/packager_direct.rs`.
- S3 objects use the bucket-default encryption (SSE-KMS); puts send `x-amz-meta-sha256` and
  `x-amz-checksum-sha256`. Without `s3:ListBucket` a missing object reads as AccessDenied
  (`AccessDenied`).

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
