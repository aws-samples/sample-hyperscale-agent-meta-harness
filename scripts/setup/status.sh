# shellcheck shell=bash
# shellcheck disable=SC2034  # the variables are set here and read by setup.sh and the other helper files
# Sourced by setup.sh (never run on its own): `setup.sh --status` and `setup.sh --doctor`. Both only read: they make no change
# in the account, write no file and ask no question.
#
#   run_status   what is deployed, which build runs, what the last setup did, whether the client fits the stage, the research provider (status_research) and whether the operator tool is installed. First line:
#                  STATUS stage=direct state=<not-deployed|partial|deployed|broken|deploying|failed|retained|legacy|legacy-retained> account=<id> region=<region>
#                Exit 0 (nothing wrong), 5 (the last build failed or the stage is broken), 6 (a build is running), 7 (the stage was deployed under the previous names: state legacy),
#                8 (resources were retained: state retained or legacy-retained).
#                state=legacy and state=legacy-retained come from pf_legacy (LEGACY-TOMBSTONE): a stage of the previous names is never reported as not-deployed.
#   run_doctor   PASS, WARN and FAIL lines for the AWS CLI, the identity, the stage, the endpoint, research (status_research), the operator tool, a runner that was left behind, and the client's own
#                doctor. Exit 0, or 3 when a check failed (the same code as setup.sh gives when the client's doctor finds a problem).
# The runner's line of both is rn_runner_words of runner.sh: the standing sentence for a runner that is installed, and for a runner stack that an interrupted deploy
# left in REVIEW_IN_PROGRESS its state and what it holds. Both are reads: a stack they cannot read is named on that line, and the other lines and the exit code follow.
# A stack of the stage in REVIEW_IN_PROGRESS gets one line of its own (status_left; `  left:     ` and `WARN left-stack `): one that holds no resource is not made
# yet, so the stage's line and the exit code are those of the other stacks (pf_stage_review of preflight.sh); one that holds a resource or cannot be read makes the
# stage broken, and the line says what was read or what could not be read. Neither command waits, ends early or makes a delete call for such a stack.

# status_client: prints what the client on this machine says about the stage: sets STATUS_CLIENT_STATE to missing, matches, differs or unset,
# and STATUS_CLIENT_BIN and STATUS_CLIENT_ENDPOINT. The client is compared with the endpoint of the stage; an account that holds only a stage under the previous names has the
# endpoint of that stage (LEGACY_ENDPOINT), and the client is compared with that one (STATUS_COMPARE_ENDPOINT, named by STATUS_COMPARE_LABEL).
STATUS_CLIENT_STATE=missing
STATUS_CLIENT_BIN=""
STATUS_CLIENT_ENDPOINT=""
STATUS_COMPARE_ENDPOINT=""
STATUS_COMPARE_LABEL="the stage"
status_client() {
  STATUS_CLIENT_STATE=missing
  STATUS_CLIENT_ENDPOINT=""
  STATUS_COMPARE_ENDPOINT=$STAGE_ENDPOINT
  STATUS_COMPARE_LABEL="the stage"
  if [ -z "$STATUS_COMPARE_ENDPOINT" ] && [ -n "${LEGACY_ENDPOINT:-}" ]; then
    STATUS_COMPARE_ENDPOINT=$LEGACY_ENDPOINT
    STATUS_COMPARE_LABEL="the stage under the previous names"
  fi
  STATUS_CLIENT_BIN=$(ham_now)
  [ -n "$STATUS_CLIENT_BIN" ] || return 0
  cfg_get api_endpoint apiEndpoint
  STATUS_CLIENT_ENDPOINT=$CFG_VAL
  if [ -z "$STATUS_CLIENT_ENDPOINT" ]; then
    STATUS_CLIENT_STATE="unset"
  elif [ -n "$STATUS_COMPARE_ENDPOINT" ] && [ "$STATUS_CLIENT_ENDPOINT" = "$STATUS_COMPARE_ENDPOINT" ]; then
    STATUS_CLIENT_STATE=matches
  else
    STATUS_CLIENT_STATE=differs
  fi
}

# stage_pick_client (issue 1328): the client `--status` names and `--doctor` checks (both call it before status_client), so a machine with two installs is
# never judged by the wrong one and the two commands name the same client. In this order: the folder of
# --prefix (as before); else the folder the receipt of this stage records (`bindir`, written by the full setup) when it holds this system's client; else the
# client the PATH finds first; else the default prefix. It sets DEST, so ham_now gives that client to status_client: the endpoint check, the operator tool
# (status_admin looks beside it) and the client's own doctor all speak about that one client. It reads the receipt and writes nothing. A receipt folder it
# passes over because it holds no client of this system is kept in STAGE_PICK_SKIPPED for stage_client_warnings.
STAGE_PICK_SKIPPED=""
stage_pick_client() {
  local rp found
  STAGE_PICK_SKIPPED=""
  [ -z "${PREFIX_OPT:-}" ] || return 0
  st_init "$ACCOUNT" "$REGION" "$STAGE"
  st_load
  rp=$(st_get bindir)
  found=$(client_on_path)
  if [ -n "$rp" ] && [ -x "$rp/$HAMH_CLIENT_BIN" ] && is_current_client "$rp/$HAMH_CLIENT_BIN"; then
    DEST=$rp/$HAMH_CLIENT_BIN
  else
    STAGE_PICK_SKIPPED=$rp
    [ -z "$found" ] || DEST=$found
  fi
}

# stage_client_warnings (issue 1328): after status_client, one line per fact about the pick that a person should see, as the words of a warning (no exit
# code changes): the receipt names a folder that holds no client of this system (stage_pick_client fell back), and another program of the client's name
# starts first on the PATH than the client checked (the words of the warning full.sh prints when it installs). `--doctor` prints each as `WARN client`,
# `--status` as `  warning:  `.
stage_client_warnings() {
  local first checked=${STATUS_CLIENT_BIN:-}
  if [ -n "$STAGE_PICK_SKIPPED" ]; then
    printf '%s\n' "the receipt of this stage names $STAGE_PICK_SKIPPED as the folder of the client, and it holds no $HAMH_CLIENT_BIN of this system: the client checked is ${checked:-none, no client was found}"
  fi
  [ -n "$checked" ] || return 0
  first=$(command -v "$HAMH_CLIENT_BIN" 2>/dev/null || true)
  if [ -n "$first" ] && [ "$first" != "$checked" ]; then
    printf '%s\n' "another $HAMH_CLIENT_BIN, $first, starts first on your PATH, and the client checked is $checked. Run $checked, or put $(dirname "$checked") before $(dirname "$first") on your PATH."
  fi
  return 0
}

# doctor_client_line <client>: the line `Client checked: <path> (<the first line its --version prints>)` that comes before the client's own doctor lines.
doctor_client_line() {
  local ver
  ver=$("$1" --version 2>/dev/null | head -1)
  [ -n "$ver" ] || ver="it printed no version"
  say "Client checked: $1 ($ver)"
}

# status_admin: where the operator tool is: the file beside the installed client. Sets STATUS_ADMIN_BIN to its path, or to nothing when there is none.
STATUS_ADMIN_BIN=""
status_admin() {
  local candidate
  STATUS_ADMIN_BIN=""
  [ -n "$STATUS_CLIENT_BIN" ] || return 0
  candidate=$(dirname "$STATUS_CLIENT_BIN")/$HAMH_ADMIN_BIN
  if [ -x "$candidate" ]; then STATUS_ADMIN_BIN=$candidate; fi
}

# status_admin_advice: what to do about a missing operator tool. ./setup.sh --update builds it, but --update is refused on an account that holds a stage under the previous names (exit 7),
# where a new stage brings the tool.
status_admin_advice() {
  if [ "${LEGACY_STATE:-none}" != none ]; then
    printf 'a new stage brings it: ./setup.sh --teardown, then ./setup.sh --full'
  elif [ "${1:-status}" = doctor ]; then
    printf 'run ./setup.sh --update to build it in your account and install it'
  else
    printf './setup.sh --update builds it in your account and installs it'
  fi
}

# status_lease_build: the build the deploy lock of the stage records (rn_lock_build_line in runner.sh; the lease of an earlier release when there is no lock), as
# "id<TAB>status<TAB>phase", or nothing. A lock that names no build yet is not listed here.
status_lease_build() {
  rn_lock_build_line || return 0
  case $RN_LOCK_LINE in
    ''|none"$TAB"*) return 0 ;;
  esac
  printf '%s\n' "$RN_LOCK_LINE"
}

# status_left <label> [running build]: one line for each stack of the stage in REVIEW_IN_PROGRESS that pf_stage read (with the id of a build of this stage that is
# running, the line of a stack that holds no resource says that the running deploy makes it: pf_left_words): those that hold no resource (STAGE_LEFT), then the one that holds
# a resource or could not be read (STAGE_REVIEW).
status_left() {
  local name
  for name in $STAGE_LEFT; do
    say "$1$(pf_left_words "$name" "${2:-}")"
  done
  [ -z "$STAGE_REVIEW" ] || say "$1$STAGE_REVIEW_WORDS"
  # issue 1048: the runner stack of the previous names that an interrupted deploy left (pf_legacy_runner_left)
  [ -z "${LEGACY_RUNNER_WORDS:-}" ] || say "$1$LEGACY_RUNNER_WORDS"
}

# status_unkept <prefix> <suffix of a setting that is on>: one line for each stage setting that no settings record keeps and that the stage runs (its value, then
# the suffix), and one for each that setup could not read from the deployed templates (pf_unkept_read: unknown, with the reason). A setting the stage does not run has no
# line. Only a stage that has stacks is read.
status_unkept() {
  local name state line names
  [ "$STAGE_STATE" != none ] || return 0
  pf_unkept_read
  names="$(pf_unkept_names)"
  while IFS= read -r name; do
    state=$(pf_unkept_get "$name" state)
    line=""
    if [ "$state" = on ]; then
      line="$1$name=$(pf_unkept_get "$name" value)$2"
    elif [ "$state" = unknown ]; then
      line=$(printf '%s%s: setup could not tell whether the stage runs it (%s)' "$1" "$name" "$(pf_unkept_get "$name" why)")
    fi
    [ -z "$line" ] || say "$line"
  done <<<"$names"
}

# status_research: the research provider of the stage and whether a Tavily key is stored (issue 1189). One question to the stage's research function, the operator's
# key-state question (fixtures/research/key-state-event.json; `aws lambda invoke`, which needs lambda:InvokeFunction on the function): its answer names the provider a
# search would use now and, only when a key is held, the Secrets Manager version id of that key, never the key. The id is not kept or printed. The stage's settings record
# says whether HAMH_RESEARCH_PROVIDER pins a provider (no record or no line: the default auto); a record that cannot be read counts as the default. A stage without its
# control stack asks nothing. Sets STATUS_RESEARCH_LEVEL (PASS, WARN or nothing) and STATUS_RESEARCH_WORDS. A read that fails is named on the line and changes no exit code.
STATUS_RESEARCH_LEVEL=""
STATUS_RESEARCH_WORDS=""
status_research() {
  local fn="hamh-$STAGE-research-api" store="python3 scripts/research-key-put.py --stage $STAGE" choice=auto code body provider version
  local zeros event k=/internal/research/key-state
  # the event's accountId is twelve zeros (no account: the question carries no caller), built here so that no account-shaped number is written into the helper
  zeros=$(printf '%012d' 0)
  event=$(printf '{"resource": "%s", "path": "%s", "httpMethod": "POST", "headers": {"content-type": "application/json"}, "multiValueHeaders": {"content-type": ["application/json"]}, "queryStringParameters": null, "multiValueQueryStringParameters": null, "pathParameters": null, "stageVariables": null, "isBase64Encoded": false, "body": "{}", "requestContext": {"accountId": "%s", "resourceId": "operator", "stage": "direct", "requestId": "operator-key-state", "resourcePath": "%s", "httpMethod": "POST", "apiId": "operator", "path": "%s", "identity": {}}}' "$k" "$k" "$zeros" "$k" "$k")
  STATUS_RESEARCH_LEVEL=""
  STATUS_RESEARCH_WORDS=""
  [ -n "$STAGE_ENDPOINT" ] || return 0
  if aws_run ssm get-parameter --name "/hamh/$STAGE/settings" --query Parameter.Value --output text; then
    choice=$(printf '%s\n' "$AWS_OUT" | awk 'index($0, "set.HAMH_RESEARCH_PROVIDER=") == 1 { print substr($0, 28); exit }')
    [ -n "$choice" ] || choice=auto
  fi
  STATUS_RESEARCH_LEVEL=WARN
  if ! aws_run lambda invoke --function-name "$fn" --cli-binary-format raw-in-base64-out --payload "$event" --output json /dev/stdout; then
    code=$(aws_error_code)
    STATUS_RESEARCH_WORDS="could not ask the research route which provider it uses (${code:-no answer}); $store --check says whether a key is stored"
    return 0
  fi
  code=$(printf '%s' "$AWS_OUT" | json_value statusCode)
  if [ "$code" = 404 ]; then
    STATUS_RESEARCH_WORDS="the research route of the stage does not answer the key-state question (an earlier release); $store --check says whether a key is stored"
    return 0
  fi
  body=$(printf '%s' "$AWS_OUT" | json_value body)
  body=$(printf '%b' "$body")
  provider=$(printf '%s' "$body" | json_value provider 2>/dev/null)
  version=$(printf '%s' "$body" | json_value versionId 2>/dev/null)
  if [ "$code" != 200 ] || [ -z "$provider" ]; then
    STATUS_RESEARCH_WORDS="the research route answered status ${code:-none} and named no provider; $store --check says whether a key is stored"
    return 0
  fi
  case $provider in
    tavily)
      if [ -n "$version" ]; then
        STATUS_RESEARCH_LEVEL=PASS
        STATUS_RESEARCH_WORDS="Tavily (provider $choice): a Tavily key is stored, so search goes to Tavily and page fetch is on"
      else
        STATUS_RESEARCH_WORDS="Tavily (provider $choice), but no Tavily key is stored: every search and page fetch answers no_key. Store one: $store"
      fi ;;
    agentcore)
      if [ "$choice" = agentcore ]; then
        STATUS_RESEARCH_LEVEL=PASS
        STATUS_RESEARCH_WORDS="AgentCore Web Search (HAMH_RESEARCH_PROVIDER=agentcore pins it): search goes to AgentCore Web Search and page fetch is off"
      else
        STATUS_RESEARCH_WORDS="AgentCore Web Search (provider $choice): no Tavily key is stored, so search goes to AgentCore Web Search and page fetch is off (ham-research fetch answers disabled). To search and fetch with Tavily, store a key: $store"
      fi ;;
    tavily-keyless) STATUS_RESEARCH_LEVEL=PASS; STATUS_RESEARCH_WORDS="Tavily without a key (HAMH_RESEARCH_PROVIDER=tavily-keyless)" ;;
    fixture) STATUS_RESEARCH_LEVEL=PASS; STATUS_RESEARCH_WORDS="fixture: canned answers of a test stage, no web search" ;;
    *) STATUS_RESEARCH_WORDS="the research route named a provider this setup does not know; $store --check says whether a key is stored" ;;
  esac
}

run_status() {
  local state code=0 lease build_id build_status phase retained failed_phase failed_detail last unfinished running line
  pf_region
  pf_profile
  pf_aws_cli
  pf_identity
  pf_stage
  st_init "$ACCOUNT" "$REGION" "$STAGE"
  st_load
  retained=$(st_get retained)
  last=$(st_get state)
  lease=$(status_lease_build)
  build_id=${lease%%"$TAB"*}
  if [ -n "$lease" ]; then
    build_status=$(printf '%s' "$lease" | cut -f2)
    phase=$(printf '%s' "$lease" | cut -f3)
  else
    build_status=""
    phase=""
  fi
  state=not-deployed
  case $STAGE_STATE in
    complete) state=deployed ;;
    partial) state=partial ;;
    deploying) state=deploying; code=6 ;;
    broken) state=broken; code=5 ;;
  esac
  if [ "$state" = not-deployed ] || [ "$state" = partial ]; then
    [ "$last" != failed ] || { state=failed; code=5; }
  fi
  [ "$state" != partial ] || code=5
  [ -z "$retained" ] || { [ "$state" != not-deployed ] || state=retained; code=8; }
  if [ "$state" = not-deployed ] && [ "$LEGACY_STATE" != none ]; then
    state=$LEGACY_STATE
    if [ "$state" = legacy ]; then code=7; else code=8; fi
  fi
  if [ "$build_status" = IN_PROGRESS ]; then
    state=deploying
    code=6
  fi
  say "STATUS stage=$STAGE state=$state account=$ACCOUNT region=$REGION"
  unfinished=""
  [ "$STAGE_UNFINISHED" != 1 ] || unfinished="; the deploy did not finish"
  case $STAGE_STATE in
    none)
      if [ "$LEGACY_STATE" != none ]; then say "  stage:    $(pf_legacy_head)"; else say "  stage:    no stack of the stage exists"; fi ;;
    deploying) say "  stage:    deploying ($(printf '%s\n' "$STAGE_STACKS" | awk -F'\t' 'NF == 2 { n++ } END { print n + 0 }') stacks; being changed: $STAGE_BAD)" ;;
    *) say "  stage:    $STAGE_STATE ($(printf '%s\n' "$STAGE_STACKS" | awk -F'\t' 'NF == 2 { n++ } END { print n + 0 }') stacks)${STAGE_BAD:+; not healthy: $STAGE_BAD}${STAGE_FAILED:+; made again by the next deploy: $STAGE_FAILED}${unfinished}" ;;
  esac
  # while the deploy lock records a running build, the line of a left stack says that the running deploy makes it
  running=""
  [ "$build_status" != IN_PROGRESS ] || running=$build_id
  pf_legacy_runner_left
  status_left "  left:     " "$running"
  [ -z "$STAGE_ENDPOINT" ] || say "  endpoint: $STAGE_ENDPOINT"
  status_research
  [ -z "$STATUS_RESEARCH_WORDS" ] || say "  research: $STATUS_RESEARCH_WORDS"
  if [ "$LEGACY_STATE" != none ]; then
    [ "$STAGE_STATE" = none ] || say "  previous: $(pf_legacy_head)"
    [ -z "$LEGACY_ENDPOINT" ] || say "  previous endpoint: $LEGACY_ENDPOINT"
  fi
  if [ -n "$build_id" ]; then
    say "  build:    $build_id ${build_status:-unknown}${phase:+ ($phase)}"
  fi
  status_unkept "  setting:  " " (the stage runs it and does not keep it: the next ./setup.sh --update without it takes it off)"
  if [ "$RN_EXISTS" = 1 ]; then
    # a runner stack that an interrupted deploy left in REVIEW_IN_PROGRESS is no installed runner: it is named by its state and by what it holds (rn_runner_words)
    rn_runner_words
    say "  runner:   $RN_RUNNER_WORDS"
  else
    say "  runner:   not installed"
  fi
  stage_pick_client
  status_client
  case $STATUS_CLIENT_STATE in
    missing) say "  client:   not installed on this machine" ;;
    unset) say "  client:   installed at $STATUS_CLIENT_BIN; its endpoint is not set" ;;
    matches) say "  client:   installed at $STATUS_CLIENT_BIN; its endpoint matches $STATUS_COMPARE_LABEL" ;;
    differs) say "  client:   installed at $STATUS_CLIENT_BIN; its endpoint points to another stage (${STATUS_CLIENT_ENDPOINT})" ;;
  esac
  while IFS= read -r line; do
    [ -z "$line" ] || say "  warning:  $line"
  done <<EOF
$(stage_client_warnings)
EOF
  status_admin
  if [ -n "$STATUS_ADMIN_BIN" ]; then
    say "  operator tool: installed at $STATUS_ADMIN_BIN"
  else
    say "  operator tool: not installed${STATUS_CLIENT_BIN:+ beside $STATUS_CLIENT_BIN} ($(status_admin_advice))"
  fi
  if [ -f "$ST_FILE" ]; then
    say "  last setup: $last${last:+, }commit $(st_get sourceCommit) (receipt $ST_FILE)"
    failed_phase=$(st_get failedPhase)
    failed_detail=$(st_get detail)
    if [ "$last" = failed ] && [ -n "$failed_phase" ]; then
      say "  failed in phase $failed_phase: $failed_detail"
    fi
  fi
  if [ -n "$retained" ]; then
    say "RETAINED $retained"
  fi
  exit "$code"
}

run_doctor() {
  local bad=0 bin out rc line lease running=""
  pf_region
  pf_profile
  aws_cli_check
  case $AWS_CLI_STATE in
    ok) say "PASS aws-cli aws-cli/$AWS_CLI_VER" ;;
    unreadable) say "WARN aws-cli could not read the version of $AWS_CLI_PROG" ;;
    *) say "FAIL aws-cli $AWS_CLI_STATE: setup needs the AWS CLI, version 2 ($AWS_CLI_INSTALL_URL)"; exit 3 ;;
  esac
  if ! aws_run sts get-caller-identity --query '[Account,Arn]' --output text; then
    say "FAIL identity ${AWS_ERR:-no answer}"
    exit 3
  fi
  ACCOUNT=${AWS_OUT%%"$TAB"*}
  CALLER_ARN=${AWS_OUT#*"$TAB"}
  BUCKET=hamh-setup-$ACCOUNT-$REGION
  say "PASS identity $CALLER_ARN account $ACCOUNT"
  pf_stage
  case $STAGE_STATE in
    complete) say "PASS stage $STAGE is deployed ($(printf '%s\n' "$STAGE_STACKS" | awk -F'\t' 'NF == 2 { n++ } END { print n + 0 }') stacks complete)" ;;
    none)
      if [ "$LEGACY_STATE" != none ]; then
        say "FAIL stage $STAGE: $(pf_legacy_head)"
      else
        say "FAIL stage $STAGE is not deployed in account $ACCOUNT, Region $REGION: run ./setup.sh --full"
      fi
      bad=1 ;;
    partial)
      if [ "$STAGE_UNFINISHED" = 1 ]; then
        say "FAIL stage $STAGE is only partly deployed (all $(printf '%s\n' "$STAGE_STACKS" | awk -F'\t' 'NF == 2 { n++ } END { print n + 0 }') stacks exist, but the deploy did not finish): run ./setup.sh --full to finish it"
      else
        say "FAIL stage $STAGE is only partly deployed (no control stack${STAGE_FAILED:+; $STAGE_FAILED}): run ./setup.sh --full to finish it"
      fi
      bad=1 ;;
    deploying) say "FAIL stage $STAGE is being changed right now: $STAGE_BAD"; bad=1 ;;
    *) say "FAIL stage $STAGE has a stack that is not healthy: $STAGE_BAD"; bad=1 ;;
  esac
  # a left stack gets its line. While the deploy lock records a running build, the line says that the running deploy makes the stack; the lock is read only when a
  # left stack is named, so a doctor without one makes the calls it made before.
  if [ -n "$STAGE_LEFT" ]; then
    lease=$(status_lease_build)
    [ "$(printf '%s' "$lease" | cut -f2)" != IN_PROGRESS ] || running=${lease%%"$TAB"*}
  fi
  pf_legacy_runner_left
  status_left "WARN left-stack " "$running"
  if [ "$LEGACY_STATE" != none ] && [ "$STAGE_STATE" != none ]; then
    say "FAIL previous-stage $(pf_legacy_head)"
    bad=1
  fi
  status_research
  [ -z "$STATUS_RESEARCH_WORDS" ] || say "$STATUS_RESEARCH_LEVEL research $STATUS_RESEARCH_WORDS"
  stage_pick_client
  status_client
  case $STATUS_CLIENT_STATE in
    missing) say "FAIL client is not installed on this machine"; bad=1 ;;
    unset) say "FAIL endpoint the client has no api_endpoint set"; bad=1 ;;
    matches) say "PASS endpoint the client points at $STATUS_COMPARE_LABEL ($STATUS_COMPARE_ENDPOINT)" ;;
    differs)
      if [ -z "$STATUS_COMPARE_ENDPOINT" ]; then
        say "FAIL endpoint the stage has no endpoint to compare with (client: $STATUS_CLIENT_ENDPOINT)"
      else
        say "FAIL endpoint the client points at $STATUS_CLIENT_ENDPOINT, $STATUS_COMPARE_LABEL is at $STATUS_COMPARE_ENDPOINT"
      fi
      bad=1 ;;
  esac
  while IFS= read -r line; do
    [ -z "$line" ] || say "WARN client $line"
  done <<EOF
$(stage_client_warnings)
EOF
  status_admin
  if [ -n "$STATUS_ADMIN_BIN" ]; then
    if "$STATUS_ADMIN_BIN" --version >/dev/null 2>&1; then
      say "PASS operator-tool $STATUS_ADMIN_BIN runs"
    else
      say "FAIL operator-tool $STATUS_ADMIN_BIN did not run when asked for its version"
      bad=1
    fi
  elif [ -n "$STATUS_CLIENT_BIN" ]; then
    say "WARN operator-tool $HAMH_ADMIN_BIN is not installed beside $STATUS_CLIENT_BIN: $(status_admin_advice doctor)"
  fi
  if [ "$RN_EXISTS" = 1 ]; then
    rn_runner_words
    say "WARN runner $RN_RUNNER_WORDS"
  fi
  status_unkept "WARN setting " ": the stage runs it and does not keep it; the next ./setup.sh --update without it takes it off"
  bin=$STATUS_CLIENT_BIN
  if [ -n "$bin" ]; then
    doctor_client_line "$bin"
    out=$("$bin" doctor 2>&1)
    rc=$?
    while IFS= read -r line; do
      [ -z "$line" ] || say "      $line"
    done <<EOF
$out
EOF
    if [ "$rc" = 0 ]; then
      say "PASS client $HAMH_CLIENT_BIN doctor found no failing check"
    else
      say "FAIL client $HAMH_CLIENT_BIN doctor exited $rc"
      bad=1
    fi
  fi
  [ "$bad" = 0 ] || exit 3
  exit 0
}
