# shellcheck shell=bash
# shellcheck disable=SC2034  # the variables are set here and read by setup.sh and the other helper files
# Sourced by setup.sh (never run on its own): the runner in the user's own account. Everything here is the AWS CLI
# and nothing else: the CDK bootstrap stack and the runner stack are created with `aws cloudformation deploy`, the source archive and the generated
# account file go up as two objects, the build is started with the environment variables of the contract below, followed to its end and read back from
# results/<buildId>/result.json.
#
# The contract:
#   stack hamh-setup-runner (infra/setup-runner.yaml), outputs SetupBucket, BuildProject, LogGroup, RunnerRoleArn; parameters InstallerPrincipal and
#     InstallerPrincipalWithPath (who may write the bucket besides the runner role) and AuthorityExpires (when the runner role stops being able to assume the CDK roles)
#   bucket hamh-setup-<account>-<region>: source/<commit>.zip, config/accounts-<12 digits of the SHA-256>.json, results/<buildId>/result.json,
#     results/<buildId>/phases.jsonl, client/<buildId>/<platform>/<binary>, client/<buildId>/SHA256SUMS
#   build environment: SETUP_SOURCE_KEY, SETUP_CONFIG_KEY, SETUP_STAGE, SETUP_AZS, SETUP_BINARY_NAME, SETUP_SOURCE_SHA256, SETUP_CONFIG_SHA256 (and
#     SETUP_ACTION=bootstrap-template); for a deploy build also SETUP_DEPLOY_LOCK_TOKEN, SETUP_EXPLICIT_SETTINGS (when the user chose settings), SETUP_FORCE_DEPLOY=1
#     (--force-deploy) and SETUP_CLIENT_ONLY=1
#     (when the stage already runs the commit)
#   SSM /hamh/<stage>/deploy-lock (the deploy lock, below) and /hamh/<stage>/settings (the record of the stage that deploy.py writes; rn_same_deployment reads it)
#
# Trust: the bucket is written by this script with the user's credentials and by the runner role, and its policy refuses every other principal, but a
# bucket is still not where a decision is made. The archive and the account file are uploaded every time (an object found under the key is not believed),
# the build is pinned to the version id the upload answered with and told the SHA-256 of both, and the result of the build is believed only when its SHA-256
# is the one the build recorded in CodeBuild (the exported variable SETUP_RESULT_SHA256, which nothing that writes the bucket can change).
#
# State: AWS is authoritative. The deploy lock keeps two setups from racing; a repeated or interrupted setup attaches to the build the lock records
# and never starts another. Losing the connection is not a failed build: after HAMH_SETUP_POLL_RETRIES failed looks in a row (20 by default) the run
# stops with exit 6 and says how to attach again. Interrupting setup (Ctrl-C) never cancels the build.

RN_EXISTS=0
RN_BUCKET=""
RN_PROJECT=""
RN_LOGGROUP=""
RN_ROLE=""
RN_BUILD_ID=""
RN_FINAL=""
RN_MODE="new"
RN_LEASE_FLAT=""
RN_PHASES_SHOWN=0
RN_LOG_GROUP=""
RN_LOG_STREAM=""
RN_LOG_TS=0
RN_LOG_SKIP=0
RN_LOG_RESOLVED=0
RN_LAST_PHASE=""
RN_RUNNER_PHASE=""
RN_STARTED_AT=0
RN_LAST_SAID=0
RN_ACTION=""
RN_FAILED_PHASE=""
RN_FAILED_TEXT=""
SRC_VERSION=""
SRC_SHA256=""
RES_FLAT=""
RES_SHA256=""
RN_EXPIRES=""
RN_STATUS=""
# The state of the runner stack as the look before the confirmation read it (rn_runner_check), or as rn_runner_in_review looked at it where no such look was made
# (the local route, --status, --doctor). A stack in REVIEW_IN_PROGRESS was made by a change set that was never executed and has installed no runner. RN_EXISTS stays 1
# for such a stack. These readers ask for its state before they name or remove a runner: rn_note_installed and rn_runner_now_text read this value as the look left
# it, and rn_runner_left_empty and rn_runner_words call rn_runner_in_review.
RN_RUNNER_STATE=""
# What the last rn_stack_in_review found in a stack that is in REVIEW_IN_PROGRESS: RN_REVIEW is `empty`, `resources`, `failed` or `unclear`; RN_REVIEW_COUNT is the answer
# of the read and RN_REVIEW_SHOWN an answer that is not one count, as a line shows it.
RN_REVIEW=""
RN_REVIEW_COUNT=""
RN_REVIEW_SHOWN=""
# What --status and --doctor say of the runner stack (rn_runner_words).
RN_RUNNER_WORDS=""
INSTALLER_P1=""
INSTALLER_P2=""
AUTH_HOURS=12
BUILD_MINUTES=""
BUILD_COMPUTE_TYPE=""
RUNNER_LEFT=0
RN_LEFT_WHY=""
RN_LEFT_STATUS=""
RN_LEFT_COMMAND=""
RN_FAIL_WHY=""
RN_FAIL_FULL=""
RN_LEFT_DENIED=0
RN_LOCK_TEXT=""
RN_LOCK_SEEN=""
RN_LOCK_TOKEN=""
RN_LOCK_STARTED=""
RN_LOCK_ROUTE=runner
RN_LOCK_HELD=0
RN_LOCK_LEGACY=0
RN_LOCK_BUILD=""
RN_LOCK_STALE=""
RN_LOCK_INTERRUPTED=""
RN_STARTING=0
RN_INSTALLED_NOW=0
RN_SAME_WHY=""
RN_BLOCKED_WHY=""
# RN_BLOCKED_FAILED is 1 when the runner stays because a look or a write of the removal guard failed (that is RETAINED, exit 8), 0 when another setup uses it.
# RN_LOCK_LEFT is 1 once this run has left a shared lock to another setup (rn_lock_leave).
# Issue 1134: RN_BLOCKED_SHARED (set by every call of rn_remove_blocked) is 1 when the guard kept the runner only because another setup is at work under this
# run's own lock, and RN_RELEASE_LAST=1 asks the next rn_lease_release to keep the lock when it finds this run alone under it (rn_release_end sets it for one call).
RN_BLOCKED_FAILED=0
RN_LOCK_LEFT=0
RN_RELEASE_LAST=0
RN_LOCK_PARTIES=""
RN_LOCK_OTHERS=""
# RN_LOCK_DEPLOYS is `no` while this run's hold of the lock changes nothing on the stage: an update that builds only the client (SETUP_CLIENT_ONLY), the removal of a
# runner that was left (rn_lease_take_soft), and the time after the deploy of the build has finished. The lock then carries the line deploys=no, and the stage's API service,
# which starts no new runs while a deploy holds the lock, lets runs start. A lock without the line deploys. The line is never taken back: a run that finds it in the lock it
# shares keeps it. The build's deploy writes the line itself right after the stage's record says deployed (open_caller_lock of scripts/lib/deploy.py), so the stage starts
# runs again while the build still makes the client (under a lock with the line starts=yes it never stopped: rn_lock_kept_open); this run reads it from the lock when
# the build's deploy phase ends (rn_lock_see_open), keeps it in every later write
# (rn_lock_sync) and writes it itself when CodeBuild says that the build has succeeded (rn_lock_open), which covers a write of the build that failed or was replaced.
RN_LOCK_DEPLOYS=""
# RN_LOCK_STARTS is `yes` while the lock this run holds carries the line starts=yes: the stage's API service starts runs under such a lock, and the deploy under it
# makes no new worker runtime version. A run that takes a lock of its own sets it from --allow-new-runs (rn_lease_take, rn_lease_take_soft). A run that follows the build of
# another setup reads it from that setup's lock (rn_lock_adopt, rn_lock_sync), whatever it was given itself: it keeps a line it found and never adds one, because the
# deploy of a lock without the line was started without the refusal of new worker runtime versions.
RN_LOCK_STARTS=""
# RN_LOCK_ACTIVE is `yes` while the lock this run holds carries the line active=yes (issue 1247 part B): the deploy under such a lock takes the rule of
# --allow-active-runs (deploy.py LOCK_ACTIVE_LINE) and makes a new worker runtime version while runs are active, refusing only a run whose worker the stage can no
# longer serve. A run that takes a lock of its own sets it from --allow-active-runs (rn_lease_take, rn_lease_take_soft); a run that follows the build of another setup
# reads it from that setup's lock (rn_lock_adopt, rn_lock_sync) and never adds it, as it never adds starts=yes.
RN_LOCK_ACTIVE=""
RN_LOCK_AT=0
# RN_LOCK_OPEN is 1 when the lock in the account says deploys=no as far as this run knows: it wrote the lock that way, or read it so.
RN_LOCK_OPEN=0
# RN_LOCK_BUSY is 1 while scripts/deploy.sh of the local route runs under this run's lock: the lock then stays through an exit (rn_lock_on_exit).
RN_LOCK_BUSY=0
# RN_LOCK_MAYBE is 1 while the create of this run's lock is under way (rn_lease_take, rn_lease_take_soft): from just before the call until its answer is read. The
# account may take the write a moment before a signal ends the run, and the answer then never arrives. The EXIT handler stands before the call for that reason, and
# with this mark it reads the lock and gives back one that carries this run's token (rn_lock_maybe_held, rn_lock_on_exit). The handler for a hang-up stands
# beside it from the same moment (rn_lock_hangup). The mark is a variable of this shell and nothing else: no file and nothing in the account, so no end of a
# run leaves it behind.
RN_LOCK_MAYBE=0
# RN_LOCK_HANGUP_TRAP is the text of the trap for a hang-up of a run that took the lock (`trap "$RN_LOCK_HANGUP_TRAP" HUP`; rn_lock_hangup is the handler).
# It has two lines on purpose: the handler's name, and a closing parenthesis. Bash 5.2 scans every command substitution it expands with its parser, and
# that scan begins by running the traps that are due, while the scan's own state stands: the text of a trap is then read as the inside of a command
# substitution. A text that is the handler's name alone ends there with `unexpected EOF while looking for matching )`: the handler is not run, the
# scan fails as well, and setup goes on with an empty value into a failure of its own, or simply goes on. With the parenthesis on a second line the
# text is complete in that state, and the handler runs. In its usual state, and in bash 3.2 and 4.2 always, bash reads and runs a trap's text
# command by command: the first line ends the run (rn_lock_hangup never returns), so the second line is never read. Keep the two lines as they are;
# HangupTrapTextCase of scripts/tests/test_setup_stop_signals.py makes that state on purpose.
RN_LOCK_HANGUP_TRAP='rn_lock_hangup
)'
# The texts of the traps for Ctrl-C and a TERM signal have the same two lines for the same reason (issue 1008): with the handler's name alone, a signal that
# was due while bash scanned a command substitution is not handled and setup goes on; in the measurement of the issue one such run ended with exit 1,
# `runner.sh: interrupt trap: line 2: unexpected EOF ...` and the lines of an unrelated failure, and the lock was gone without the line that says so. Each
# handler ends the run and never returns, so the second line is never read in
# the usual state. Set them as `trap "$RN_LOCK_INTERRUPTED_TRAP" INT TERM` and `trap "$RN_INTERRUPTED_TRAP" INT TERM`, never with the name alone;
# InterruptTrapTextCase of scripts/tests/test_setup_stop_signals.py runs every such line of this file and of full.sh in that state.
RN_LOCK_INTERRUPTED_TRAP='rn_lock_interrupted
)'
RN_INTERRUPTED_TRAP='rn_interrupted
)'
# RN_TEMPLATE_STARTING is 1 from just before the call that starts the build that prints the CDK bootstrap template (rn_start nolease) until rn_follow has set its
# own handler. That build takes no lease and records nothing in the lock, so a run that is stopped there gives its lock back; rn_lock_interrupted then says that
# the build may be running in the account all the same.
RN_TEMPLATE_STARTING=0
# RN_RELEASE is what the last rn_lease_release did with this run's lock: `released` (deleted, or gone already), `shared` (another setup that follows the same build
# is still at work under it, so the lock stays for that setup), `other` (the lock in its place holds another token and is left alone), `kept` (the read or the delete
# failed, so the lock stays as this run left it; RN_RELEASE_ERR is the error and RN_RELEASE_HINT what it names), `last` (this run is alone under the lock that
# it still holds, and removes the runner before it releases it: RN_RELEASE_LAST, issue 1134) or `none` (this run held no lock).
RN_RELEASE=none
RN_RELEASE_ERR=""
RN_RELEASE_HINT=""
# The explicit settings of this run are SETUP_EXPLICIT_LINES (one HAMH_<NAME>=value line each) and SETUP_EXPLICIT_SETTINGS (base64 of these lines):
# pf_explicit_settings of preflight.sh collects, checks and encodes them, and lib.sh empties both when it is sourced, so nothing here comes from the caller's shell. The
# build receives SETUP_EXPLICIT_SETTINGS as one override (rn_start), and the deploy lock records it in its `inputs` (rn_inputs_digest).

# rn_describe: does the runner stack exist, what are its outputs and until when may its role assume the CDK roles (RN_EXPIRES, empty when the stack does not say).
rn_describe() {
  local line key val
  RN_EXISTS=0
  RN_BUCKET=""
  RN_PROJECT=""
  RN_LOGGROUP=""
  RN_ROLE=""
  RN_EXPIRES=""
  if aws_run cloudformation describe-stacks --stack-name "$SETUP_RUNNER_STACK" --query 'Stacks[0].Outputs[].[OutputKey,OutputValue]' --output text; then
    RN_EXISTS=1
    while IFS= read -r line; do
      [ -n "$line" ] || continue
      key=${line%%"$TAB"*}
      val=${line#*"$TAB"}
      case $key in
        SetupBucket) RN_BUCKET=$val ;;
        BuildProject) RN_PROJECT=$val ;;
        LogGroup) RN_LOGGROUP=$val ;;
        RunnerRoleArn) RN_ROLE=$val ;;
      esac
    done <<EOF
$AWS_OUT
EOF
    if aws_run cloudformation describe-stacks --stack-name "$SETUP_RUNNER_STACK" --query "Stacks[0].Parameters[?ParameterKey=='AuthorityExpires'].ParameterValue" --output text; then
      case $AWS_OUT in
        20??-??-??T??:??:??Z) RN_EXPIRES=$AWS_OUT ;;
      esac
    fi
  elif ! aws_missing; then
    setup_exit 1 "could not look for the runner stack: ${AWS_ERR:-no answer}" "Check that your credentials may call cloudformation:DescribeStacks."
  fi
}

# rn_stack_status <stack>: sets RN_STATUS to the status of a stack (empty when there is none); returns 1 when the look itself failed.
rn_stack_status() {
  RN_STATUS=""
  if aws_run cloudformation describe-stacks --stack-name "$1" --query 'Stacks[0].StackStatus' --output text; then
    RN_STATUS=$AWS_OUT
    [ "$RN_STATUS" != None ] || RN_STATUS=""
    return 0
  fi
  aws_missing
}

# rn_stack_in_review <stack>: a stack in REVIEW_IN_PROGRESS is not being changed. A change set for a new stack makes the stack in this state, without a template and
# without a resource, and the stack stays so until a change set of it is executed. `aws cloudformation deploy` makes a change set and then executes it, so a deploy that
# ended between the two (Ctrl-C, a closed terminal, a lost connection) leaves the stack so, and a wait for it never ends. The AWS CLI's deploy reads a stack in this state
# as one that does not exist and makes a new change set for it; when that one is executed, CloudFormation removes the change set that was left. So this function reads
# what the stack holds (the count of its resources: the whole answer 0 is the one answer read as empty), says what it found and returns, and the caller goes on to its own deploy call.
# It waits for nothing and deletes nothing. It does not read whose change set was left, as the AWS CLI does not: a change set that a person made on purpose for a new
# stack of this name goes the same way, which is why the line says what becomes of it. A stack in this state that holds a resource, or whose resources cannot be read, is not treated as empty: the run ends at once
# and says what it read. An answer that is not one count is no count of resources and goes to the end "could not read" (exit 1): nothing, a word, a number with a
# sign or a leading 0, or more than one line (the AWS CLI prints one count for each page of a paged answer, so a first line 0 says nothing of the pages after it).
# Its lines point to the CloudFormation console of this run's account and Region and print no command to type: a typed
# `aws cloudformation delete-stack` without the profile of this run goes to the default profile, which can be another account with a CDKToolkit of its own.
# Every reader of this state shares this one read; its second argument says what the caller is. Without one (the run that installs a runner or makes the bootstrap
# stack) it is as described above. With `stays` (a run that installs no runner: rn_runner_left_empty) it ends the run in the same three ways and says nothing of a
# stack that holds nothing: its caller says what becomes of it. With `read` (--status and --doctor: rn_runner_words) it says nothing and ends nothing. It always sets
# RN_REVIEW: `empty` (the whole answer is 0), `resources` (one count above 0; RN_REVIEW_COUNT), `failed` (the call failed; AWS_ERR holds why until the next call) or
# `unclear` (an answer that is not one count; RN_REVIEW_SHOWN is that answer on one line, cut after 60 characters, `nothing` for no answer).
# The readers of the stage's own stacks call it with `read` too and say their own words: pf_stage_review of preflight.sh and td_busy of teardown.sh.
rn_stack_in_review() {
  local name=$1 mode=${2:-} count shown
  RN_REVIEW=failed
  if ! aws_run cloudformation list-stack-resources --stack-name "$name" --query 'length(StackResourceSummaries)' --output text; then
    [ "$mode" != read ] || return 0
    setup_exit 1 "could not read what the stack $name holds (it is REVIEW_IN_PROGRESS): ${AWS_ERR:-no answer}" \
      "A stack in this state was made by a change set that has not been executed (a deploy that was interrupted leaves a stack so). CloudFormation is not changing it, so setup did not wait for it, and it changed nothing in it." \
      "Check that your credentials may call cloudformation:ListStackResources, then run $(rn_retry_command) again." \
      "Or look at the stack in the CloudFormation console (${ACCOUNT:+account $ACCOUNT, }Region $REGION): if it holds no resource and no one still needs its change set, delete it there, then run $(rn_retry_command) again."
  fi
  count=$AWS_OUT
  RN_REVIEW_COUNT=$count
  case $count in
    0) RN_REVIEW=empty ;;
    ''|*[!0-9]*|0*)
      shown=${count//"$NL"/ }
      [ "${#shown}" -le 60 ] || shown="${shown:0:60} ..."
      RN_REVIEW=unclear
      RN_REVIEW_SHOWN=${shown:-nothing}
      [ "$mode" != read ] || return 0
      setup_exit 1 "could not read what the stack $name holds (it is REVIEW_IN_PROGRESS): the count of its resources was asked for and the answer is not one number (the answer: ${shown:-nothing})" \
        "A stack in this state was made by a change set that has not been executed (a deploy that was interrupted leaves a stack so). CloudFormation is not changing it, so setup did not wait for it, and it changed nothing in it." \
        "Look at the stack in the CloudFormation console (${ACCOUNT:+account $ACCOUNT, }Region $REGION): if it holds no resource and no one still needs its change set, delete it there, then run $(rn_retry_command) again." ;;
    *)
      RN_REVIEW=resources
      [ "$mode" != read ] || return 0
      setup_exit 5 "the stack $name is REVIEW_IN_PROGRESS and holds resources (counted: $count)" \
        "A stack in this state normally holds nothing: a change set was made for it and has not been executed. This one is not empty, so setup did not make the stack and changed nothing in it." \
        "Look at the stack in the CloudFormation console (${ACCOUNT:+account $ACCOUNT, }Region $REGION) to see what it holds. Run $(rn_retry_command) again when the stack has settled or is deleted." ;;
  esac
  [ -z "$mode" ] || return 0
  say_log "The stack $name is REVIEW_IN_PROGRESS and holds no resource: a change set was made for it and has not been executed (a deploy that was interrupted leaves a stack so). CloudFormation is not changing it, so setup does not wait for it and makes the stack now; when setup's change set is executed, CloudFormation removes the one that was left."
}

# rn_prepare_stack <stack>: `aws cloudformation deploy` changes a stack only from a settled state. A stack whose first create did not finish is deleted
# and made again: one in ROLLBACK_COMPLETE holds nothing (CloudFormation removed what the create made) and can only be deleted; one in CREATE_FAILED can
# still hold what its create made, and the delete takes that with it (the sentence says which); a stack that is still changing is waited for (HAMH_SETUP_STACK_LOOKS looks, 120 by default, a
# pause apart); a stack CloudFormation can no longer change is named with the way out. A stack in REVIEW_IN_PROGRESS is not changing: rn_stack_in_review reads it.
rn_prepare_stack() {
  local name=$1 looks=0 limit=${HAMH_SETUP_STACK_LOOKS:-120} again=" and made again" holds
  # With `gone` as the second word the caller is a run that installs no runner (rn_remove): the same delete, and no stack is made after it
  [ "${2:-}" != gone ] || again=""
  while :; do
    rn_stack_status "$name" || setup_exit 1 "could not look at the stack $name: ${AWS_ERR:-no answer}" "Check that your credentials may call cloudformation:DescribeStacks."
    case $RN_STATUS in
      ROLLBACK_COMPLETE|CREATE_FAILED)
        holds="It holds nothing, so it is deleted"
        [ "$RN_STATUS" != CREATE_FAILED ] || holds="It can still hold what that create made, so it is deleted with what it holds"
        say_log "The stack $name is in $RN_STATUS (an earlier create did not finish). $holds$again ..."
        # The run that installs no runner (`gone`) does not end at a delete that CloudFormation refuses or does not finish: it gets the reason back
        # (RN_LEFT_WHY, return 1), names the stack RETAINED and goes on to its end (rn_remove). The run that installs a runner cannot go on without the
        # stack and ends here as before.
        if ! aws_run cloudformation delete-stack --stack-name "$name"; then
          [ -n "$again" ] || { RN_LEFT_WHY="the stack could not be deleted: ${AWS_ERR:-no answer}"; return 1; }
          setup_exit 5 "could not delete the stack $name that is in $RN_STATUS: ${AWS_ERR:-no answer}" \
            "Delete it in the CloudFormation console, then run setup.sh again."
        fi
        if ! aws_run cloudformation wait stack-delete-complete --stack-name "$name"; then
          [ -n "$again" ] || { RN_LEFT_WHY="the stack did not finish deleting: ${AWS_ERR:-no answer}"; return 1; }
          setup_exit 5 "the stack $name did not finish deleting: ${AWS_ERR:-no answer}" \
            "Look at it in the CloudFormation console, then run setup.sh again."
        fi
        return 0 ;;
      REVIEW_IN_PROGRESS)
        rn_stack_in_review "$name"
        return 0 ;;
      *_IN_PROGRESS)
        looks=$((looks + 1))
        [ "$looks" -le "$limit" ] || setup_exit 6 "the stack $name is still $RN_STATUS" "Something else is changing it. Run ./setup.sh again when it has finished."
        [ "$looks" != 1 ] || say_log "The stack $name is $RN_STATUS (it is being changed); waiting for it to settle ..."
        setup_sleep ;;
      DELETE_FAILED|ROLLBACK_FAILED|UPDATE_ROLLBACK_FAILED|UPDATE_FAILED|IMPORT_ROLLBACK_FAILED)
        setup_exit 5 "the stack $name is in $RN_STATUS, a state CloudFormation cannot change" \
          "Look at the stack in the CloudFormation console (its events say which resource is stuck), fix or delete it, then run setup.sh again." ;;
      *) return 0 ;;
    esac
  done
}

# rn_retry_command: what the user types to run the same operation again.
rn_retry_command() {
  case ${FULL_ACTION:-full} in
    update) printf '%s' "./setup.sh --update" ;;
    *) printf '%s' "./setup.sh --full" ;;
  esac
  [ "${BUILD_ON:-runner}" != local ] || printf ' --build-on local'
}

# rn_standing_text: the sentence that says a runner is still there, what it can do and until when, said on every run while the stack exists. The way out it names only removes
# the runner when the stage is deployed: `./setup.sh --full` on a deployed stage builds nothing and removes a runner that no build uses (full_existing); an update or a
# rebuild would cost a whole build. A stage that is not deployed yet is finished with `./setup.sh --full`.
# That run removes a runner that names its bucket. A stack that names no bucket it only names by its state, and it deletes just the one whose
# first create rolled back and that carries setup's two tags (rn_runner_bare). So for such a stack the way out says what that run does for the state
# (rn_bare_way), where it said that the run removes the runner, and what a teardown does with it (rn_bare_teardown), where it said that a teardown
# removes the runner. Issue 1048: the same holds on a stage that is not deployed: there the way out keeps `./setup.sh --full` to finish the setup and
# says what a teardown does with such a stack.
rn_standing_text() {
  local way
  case ${STAGE_STATE:-} in
    complete|deploying|broken)
      way="To remove only the runner, run ./setup.sh --full: the stage is deployed, so that run builds nothing and removes the runner. ./setup.sh --teardown removes the stage and the runner."
      [ -n "$RN_BUCKET" ] || way="$(rn_bare_way) $(rn_bare_teardown "the stage")" ;;
    *)
      way="Run ./setup.sh --full to finish the setup, or ./setup.sh --teardown to remove the stage and the runner."
      # issue 1048: a teardown removes no runner stack that names no bucket on a stage that is not deployed either, so the way out names what it does with it
      [ -n "$RN_BUCKET" ] || way="Run ./setup.sh --full to finish the setup. $(rn_bare_teardown "what exists of the stage")" ;;
  esac
  printf 'the runner stack %s is still installed in account %s (bucket %s). While it exists, anyone who may start a build of its CodeBuild project (codebuild:StartBuild) runs commands with the authority of the CDK roles through it%s. %s' \
    "$SETUP_RUNNER_STACK" "${ACCOUNT:-this}" "${RN_BUCKET:-none}" "${RN_EXPIRES:+ until $RN_EXPIRES (UTC)}" "$way"
}

# rn_bare_way: the way out of the standing sentence for a runner stack that names no bucket on a deployed stage: what `./setup.sh --full` does there for
# the state of the stack. The state is the one a look of this run read (RN_RUNNER_STATE: rn_runner_check on the runner route, rn_runner_words for
# --status and --doctor); when no look read it, the sentence names what that run does for every state. Nothing is read here: the tags of a stack that
# rolled back are read by the run that would delete it, so the sentence names the two tags and both outcomes. It does not use the words "names no
# bucket": those are the words of a run that read the stack itself (rn_bare_text), and a run that keeps the stack says this sentence and not that one.
rn_bare_way() {
  local full="./setup.sh --full builds nothing on the deployed stage"
  local pair="the two tags that setup writes (project=$SETUP_PROJECT_TAG and managed-by=setup.sh)"
  case ${RN_RUNNER_STATE:-} in
    ROLLBACK_COMPLETE) printf 'The stack is ROLLBACK_COMPLETE without a bucket: %s and deletes the stack when it carries %s; without them that run names the stack and leaves it.' "$full" "$pair" ;;
    *_IN_PROGRESS) printf 'The stack is %s without a bucket: something is changing it right now. %s and leaves such a stack alone until it has settled.' "$RN_RUNNER_STATE" "$full" ;;
    '') printf 'The stack has no bucket: %s and names such a stack by its state. That run deletes one whose first create rolled back (ROLLBACK_COMPLETE) when it carries %s, and removes nothing of any other.' "$full" "$pair" ;;
    *) printf 'The stack is %s without a bucket: %s, names the stack and removes nothing. Look at the stack in the CloudFormation console (%sRegion %s).' "$RN_RUNNER_STATE" "$full" "${ACCOUNT:+account $ACCOUNT, }" "$REGION" ;;
  esac
}

# rn_bare_teardown <what of the stage>: what the standing sentence says of a teardown for a runner stack that names no bucket. A teardown removes a runner by
# its tag and its SetupBucket output, so it leaves a stack without that output and names it in a "kept:" line, with one exception (issue 1048): a stack in
# ROLLBACK_COMPLETE that carries setup's two tags and holds no live resource is setup's own stack whose first create rolled back, and a teardown deletes it by
# its exact name (td_runner_no_runner of teardown.sh). This run read no tags and no resources, so for that state the sentence names both outcomes. When no
# look read the state, the sentence says only that the teardown says what it does with the stack.
rn_bare_teardown() {
  local what=${1:-the stage}
  case ${RN_RUNNER_STATE:-} in
    '') printf './setup.sh --teardown removes %s and says what it does with this stack.' "$what" ;;
    ROLLBACK_COMPLETE) printf './setup.sh --teardown removes %s, and it deletes this stack when the stack carries the two tags that setup writes (project=%s and managed-by=setup.sh) and holds no live resource; otherwise it leaves this stack.' "$what" "$SETUP_PROJECT_TAG" ;;
    *) printf './setup.sh --teardown removes %s and leaves this stack.' "$what" ;;
  esac
}

# rn_note_installed: said on every run that finds the runner stack in the account and no build of this checkout using it. A runner stack in REVIEW_IN_PROGRESS
# (RN_RUNNER_STATE, from the look of rn_runner_check, which runs before this on the runner route) has installed no runner: a change set made it and
# was never executed, and by CloudFormation's documentation such a stack has no template and no resource. The standing sentence is not true of it; the run names
# the state instead and says "normally holds nothing", because what this stack holds is read where the runner is installed (rn_stack_in_review), not here.
# A full setup on a deployed stage installs no runner: it reads the stack itself and names it once (rn_left_read_on_stage), so nothing is said of it here.
rn_note_installed() {
  local later=" Before setup installs the runner, it reads what the stack holds."
  [ "$RN_EXISTS" = 1 ] || return 0
  if [ "$RN_RUNNER_STATE" = REVIEW_IN_PROGRESS ]; then
    ! rn_left_read_on_stage || return 0
    # An update that may install the client it kept does not know here whether it installs a runner (FULL_NOTE_ROUTE of full.sh is `open`): it keeps the
    # sentence back, and full_reuse_runner_left calls again when the run knows. A run that installs that client and keeps the stack (`kept`: --keep-runner)
    # installs no runner and reads nothing, so it names the state without the sentence about an install.
    case ${FULL_NOTE_ROUTE:-} in
      open) FULL_NOTE_ROUTE=held; return 0 ;;
      kept) later="" ;;
    esac
    # A full setup on a deployed stage installs no runner. Without --keep-runner it has returned above; with it the run keeps the stack and reads nothing,
    # so it names the state without the sentence about an install, as the update that keeps the stack does.
    if [ "${FULL_ACTION:-full}" = full ] && [ "${STAGE_STATE:-}" = complete ]; then later=""; fi
    warn "the runner stack $SETUP_RUNNER_STACK in account ${ACCOUNT:-this} is REVIEW_IN_PROGRESS: a change set was made for it and has not been executed (a deploy that was interrupted leaves a stack so). A stack in this state normally holds nothing, so it is not counted here as an installed runner.$later"
    return 0
  fi
  # A full setup on a deployed stage reads a stack that names no bucket itself and names it once (rn_runner_bare of full_existing), so the standing
  # sentence, which is not true of such a stack, is not said here
  if [ -z "$RN_BUCKET" ] && rn_left_read_on_stage; then return 0; fi
  # An update that may install the client it kept reads such a stack itself once it knows its route (rn_runner_bare of full_reuse_runner_left) and names
  # it by its state, so it keeps the sentence back here as it does for REVIEW_IN_PROGRESS above. That function calls again when the run installs a
  # runner after all or keeps the stack (--keep-runner: nothing is read): then the sentence is said as before.
  if [ -z "$RN_BUCKET" ] && [ "${FULL_NOTE_ROUTE:-}" = open ]; then FULL_NOTE_ROUTE=held; return 0; fi
  warn "$(rn_standing_text)"
  log_line "runner installed: bucket ${RN_BUCKET:-none}, authority until ${RN_EXPIRES:-unknown}"
}

# rn_left_read_on_stage: 0 when this run is a full setup on a deployed stage that keeps no runner. Such a run installs no runner and removes one that an earlier
# setup left (full_existing; its preflight is full_existing_preview), so it is the run that reads a runner stack in REVIEW_IN_PROGRESS itself
# (rn_runner_left_empty). With --keep-runner nothing is removed and nothing is read, so the sentence of rn_note_installed stays. An update is not this run: one
# that installs a runner makes the stack and keeps the sentence, and one that installs the client it kept reads the stack itself once its route is known
# (full_reuse_runner_left of full.sh).
rn_left_read_on_stage() {
  [ "${FULL_ACTION:-full}" = full ] && [ "${STAGE_STATE:-}" = complete ] && [ "${KEEP_RUNNER:-0}" != 1 ]
}

# rn_runner_in_review: for a runner stack that rn_describe found (RN_EXISTS is 1): 0 when it is in REVIEW_IN_PROGRESS, 1 when it is not, 2 when its state could not
# be looked at (AWS_ERR). The runner route has looked already (rn_runner_check). Where no look was made (the local route, --status, --doctor) a stack that names its
# bucket costs no call: it was made from the runner's template, and a stack in this state has no template, no resource and no output. Any other stack is looked at once.
rn_runner_in_review() {
  if [ -z "$RN_RUNNER_STATE" ]; then
    [ -z "$RN_BUCKET" ] || return 1
    rn_stack_status "$SETUP_RUNNER_STACK" || return 2
    RN_RUNNER_STATE=$RN_STATUS
  fi
  [ "$RN_RUNNER_STATE" = REVIEW_IN_PROGRESS ]
}

# rn_runner_left_empty: for a run that installs no runner and would remove one (a full setup on a deployed stage and its preflight, and an update that installs
# the client it kept). 0 when the runner stack is in
# REVIEW_IN_PROGRESS and holds no resource: it is no runner, it has no bucket to empty, and the run removes nothing and deletes nothing (rn_left_empty_text is what it
# says). A stack in that state that holds a resource, or whose resources cannot be read, is never treated as empty: the run ends at once with the sentences of
# rn_stack_in_review (exit 5, exit 1), before anything is changed. 1 for no runner stack, for --keep-runner (nothing is removed, so nothing is read) and for a runner
# stack in any other state, which is removed as before.
rn_runner_left_empty() {
  [ "$RN_EXISTS" = 1 ] && [ "${KEEP_RUNNER:-0}" != 1 ] || return 1
  rn_runner_in_review
  case $? in
    0) ;;
    2) setup_exit 1 "could not look at the stack $SETUP_RUNNER_STACK: ${AWS_ERR:-no answer}" "Check that your credentials may call cloudformation:DescribeStacks." ;;
    *) return 1 ;;
  esac
  rn_stack_in_review "$SETUP_RUNNER_STACK" stays
  RN_NO_RUNNER=1
}

# rn_left_empty_text: the one sentence of a run that installs no runner about a runner stack in REVIEW_IN_PROGRESS that holds no resource.
rn_left_empty_text() {
  printf 'The stack %s is REVIEW_IN_PROGRESS and holds no resource: a change set was made for it and has not been executed (a deploy that was interrupted leaves a stack so). It is not a runner, so nothing is removed and no stack is deleted; the next setup that installs a runner makes the stack.' "$SETUP_RUNNER_STACK"
}

# What the last rn_runner_bare found. RN_BARE is the state of a runner stack that names no bucket, empty when the last look found none such. RN_BARE_ACT is
# what the run does with it: `delete` (ROLLBACK_COMPLETE with setup's tag: deleted under the deploy lock as the run that installs a runner deletes it), `changing`
# (a state that ends in _IN_PROGRESS: left alone) or `named` (every other state: named, never touched). RN_BARE_TAGS is what the read of the tags of a stack in
# ROLLBACK_COMPLETE found: `own` (the pair the install writes on its runner stack: project=$SETUP_PROJECT_TAG and managed-by=setup.sh), `half` (the
# project tag without that managed-by tag: every stack of the stage carries the project tag, so it alone does not make a stack setup's own),
# `other` (no project tag of that value) or `unread`.
RN_BARE=""
RN_BARE_ACT=""
RN_BARE_TAGS=""
# RN_NO_RUNNER is 1 once a read of this run found that the runner stack holds nothing of a runner: it is in REVIEW_IN_PROGRESS and holds no resource
# (rn_runner_left_empty), or it is in ROLLBACK_COMPLETE and names no bucket (rn_runner_bare): of that state alone CloudFormation says that the resources
# the create made are deleted. A stack without a bucket in any other state can still hold resources (a failed delete keeps the bucket it could not
# empty), so it stays 0 there. full_runner_word of full.sh reads it for the receipt's word `retained`.
RN_NO_RUNNER=0

# rn_runner_bare: for a run that installs no runner and would remove one, after rn_runner_left_empty said that the stack is not one that an interrupted deploy
# left empty. 0 when the runner stack names no bucket (it has no SetupBucket output): it is not a runner with a bucket, so no bucket is emptied for it and the
# run does not end with RETAINED for a bucket that is not there. What the run does follows the state as CloudFormation documents it. ROLLBACK_COMPLETE: the
# first create failed, what it had made is deleted and only a delete is possible. A run that installs a runner deletes such a stack under the deploy lock
# before it makes the stack (rn_prepare_stack), and this run does the same act for a stack that carries setup's tag (rn_remove): the pair the install
# writes, project=$SETUP_PROJECT_TAG and managed-by=setup.sh, read by the one call. Without that pair (no tag, one of the two, another value), or when
# the tags cannot be read, the stack is named and never touched. CREATE_FAILED and DELETE_FAILED can still hold resources, so such a
# stack is named and never treated as empty, with or without the tag. A stack that is being changed is left alone, as the removal leaves a runner that
# something uses. Any other state is named. 1 for no runner stack, for --keep-runner (nothing is removed, so nothing is read), for a stack that is gone at the
# look and for a stack that names its bucket, which is a runner in every state and is removed as before.
rn_runner_bare() {
  local tag by
  RN_BARE=""
  RN_BARE_ACT=""
  RN_BARE_TAGS=""
  [ "$RN_EXISTS" = 1 ] && [ "${KEEP_RUNNER:-0}" != 1 ] && [ -z "$RN_BUCKET" ] || return 1
  if [ -z "$RN_RUNNER_STATE" ]; then
    rn_stack_status "$SETUP_RUNNER_STACK" || setup_exit 1 "could not look at the stack $SETUP_RUNNER_STACK: ${AWS_ERR:-no answer}" "Check that your credentials may call cloudformation:DescribeStacks."
    RN_RUNNER_STATE=$RN_STATUS
  fi
  case $RN_RUNNER_STATE in
    ''|REVIEW_IN_PROGRESS) return 1 ;;
  esac
  RN_BARE=$RN_RUNNER_STATE
  RN_BARE_ACT=named
  case $RN_BARE in
    ROLLBACK_COMPLETE)
      # the one state in which nothing of an earlier removal can be left in the stack: only here is the receipt's word cleared for it (full_runner_word)
      RN_NO_RUNNER=1
      RN_BARE_TAGS=unread
      if aws_run cloudformation describe-stacks --stack-name "$SETUP_RUNNER_STACK" --query 'Stacks[0].Tags[].[Key,Value]' --output text; then
        tag=$(printf '%s\n' "$AWS_OUT" | awk -F"$TAB" '$1 == "project" { print $2; exit }')
        by=$(printf '%s\n' "$AWS_OUT" | awk -F"$TAB" '$1 == "managed-by" { print $2; exit }')
        RN_BARE_TAGS=other
        if [ "$tag" = "$SETUP_PROJECT_TAG" ]; then
          RN_BARE_TAGS=half
          if [ "$by" = setup.sh ]; then
            RN_BARE_TAGS=own
            RN_BARE_ACT=delete
          fi
        fi
      fi ;;
    *_IN_PROGRESS) RN_BARE_ACT=changing ;;
  esac
  return 0
}

# rn_bare_text: the one sentence of a run that installs no runner about a runner stack that names no bucket (rn_runner_bare returned 0). It prints no command to
# type, as the sentences of rn_stack_in_review print none: it points to the CloudFormation console of this run's account and Region.
rn_bare_text() {
  local nothing="no bucket is emptied, nothing is removed and no stack is deleted" again="a setup that installs a runner deletes it and makes the stack again."
  local console="in the CloudFormation console (${ACCOUNT:+account $ACCOUNT, }Region $REGION)"
  printf 'The stack %s is %s and names no bucket: ' "$SETUP_RUNNER_STACK" "$RN_BARE"
  case $RN_BARE in
    ROLLBACK_COMPLETE)
      printf 'its first create failed, and CloudFormation removed what that create had made. It is not a runner, and a stack in this state can only be deleted.'
      case $RN_BARE_TAGS in
        own)
          # a dry run deletes nothing (full_existing marks nothing in it): the sentence says what a run without --dry-run does. A preflight ends
          # before anything is installed or removed (full_existing_preview, and the end of full_run for an update), so it says the same form
          if [ "${DRY:-0}" = 1 ]; then
            printf " It carries setup's tag, so a run without --dry-run deletes it once the client is in place, as a setup that installs a runner deletes it before it makes the stack (--keep-runner keeps it); this dry run deletes nothing."
          elif [ "${PREFLIGHT_ONLY:-0}" = 1 ]; then
            printf " It carries setup's tag, so a run without --preflight-only deletes it once the client is in place, as a setup that installs a runner deletes it before it makes the stack (--keep-runner keeps it); this preflight deletes nothing."
          else
            printf " It carries setup's tag, so it is deleted once the client is in place, as a setup that installs a runner deletes it before it makes the stack (--keep-runner keeps it)."
          fi ;;
        half) printf ' It carries the tag project=%s without the tag managed-by=setup.sh that setup writes beside it, so %s. If the stack is yours, delete it %s; %s' "$SETUP_PROJECT_TAG" "$nothing" "$console" "$again" ;;
        other) printf " It does not carry setup's tag project=%s, so %s. If the stack is yours, delete it %s; %s" "$SETUP_PROJECT_TAG" "$nothing" "$console" "$again" ;;
        *) printf ' Setup could not read its tags, so %s. If the stack is yours, delete it %s; %s' "$nothing" "$console" "$again" ;;
      esac ;;
    CREATE_FAILED)
      printf 'its create did not finish, and it can still hold what that create made. It is not a runner with a bucket, so %s. Look at it %s to see what it holds; %s' "$nothing" "$console" "$again" ;;
    DELETE_FAILED)
      printf 'an earlier delete of it did not finish, and it can still hold resources. It is not a runner with a bucket, so %s. Its events %s say what is stuck; delete it there. A setup that installs a runner stops at a stack in this state.' "$nothing" "$console" ;;
    *_IN_PROGRESS)
      printf 'something is changing it right now, so this run leaves it alone: %s. Run %s again when it has settled.' "$nothing" "$(rn_retry_command)" ;;
    *)
      printf 'it has no SetupBucket output, so it is not a runner that setup can remove: %s. Look at it %s.' "$nothing" "$console" ;;
  esac
}

# rn_runner_words: RN_RUNNER_WORDS is what --status and --doctor say of the runner stack that rn_describe found. A runner stack that names its bucket, or one in any
# state but REVIEW_IN_PROGRESS, gets the standing sentence, as before; for a stack that names no bucket its way out follows the state that the one look read. A stack in REVIEW_IN_PROGRESS has installed no runner, so it is named by its state and by what
# rn_stack_in_review read in it: nothing, a count of resources, or what could not be read. Both commands are reads: nothing ends here, and a look or a read that fails is
# named or leaves the standing sentence (a look that fails shows nothing about the state).
rn_runner_words() {
  local name=$SETUP_RUNNER_STACK normally="A stack in this state normally holds nothing: a change set was made for it and has not been executed."
  local console="in the CloudFormation console (${ACCOUNT:+account $ACCOUNT, }Region $REGION)" why review=0
  # The look comes before the words, so that the standing sentence of a stack that names no bucket can say what a full setup does for its state
  rn_runner_in_review || review=$?
  RN_RUNNER_WORDS=$(rn_standing_text)
  [ "$review" = 0 ] || return 0
  rn_stack_in_review "$name" read
  # the line of a read stays one line, whatever the AWS CLI printed
  why=${AWS_ERR:-no answer}
  why=${why//"$NL"/ }
  case $RN_REVIEW in
    empty) RN_RUNNER_WORDS="not installed: the stack $name is REVIEW_IN_PROGRESS and holds no resource. A change set was made for it and has not been executed (a deploy that was interrupted leaves a stack so). Nothing needs to be removed: the next setup that installs a runner makes the stack." ;;
    resources) RN_RUNNER_WORDS="the stack $name is REVIEW_IN_PROGRESS and holds resources (counted: $RN_REVIEW_COUNT). $normally Look at the stack $console to see what it holds." ;;
    failed) RN_RUNNER_WORDS="the stack $name is REVIEW_IN_PROGRESS, and setup could not read what it holds: $why. $normally Check that your credentials may call cloudformation:ListStackResources, or look at the stack $console." ;;
    *) RN_RUNNER_WORDS="the stack $name is REVIEW_IN_PROGRESS, and setup could not read what it holds: the count of its resources was asked for and the answer is not one number (the answer: $RN_REVIEW_SHOWN). $normally Look at the stack $console." ;;
  esac
}

# rn_bootstrap: the CDK bootstrap stack when the account has none. The runner role cannot make one and the desktop has no Node, so the runner's first build
# (SETUP_ACTION=bootstrap-template, no lease) prints the template with the pinned CDK CLI and puts it in the bucket; the template is deployed with the user's own
# credentials, and only when its SHA-256 is the one this clone pins in engine/policy/cdk-bootstrap-template.pin (BOOT_PIN_SHA), the result of the build and the
# bytes downloaded from the bucket all agree, and it is no larger than the AWS CLI deploys without a staging bucket. An existing bootstrap is never changed.
rn_bootstrap() {
  local saved=${RN_ACTION:-deploy} key sha bytes dest got size commit digest
  case $RN_MODE in attach|finish) return 0 ;; esac  # another setup started the build of these inputs: it made the bootstrap
  if [ -n "$BOOT_VERSION" ]; then
    ok "CDK bootstrap version $BOOT_VERSION is used as it is"
    return 0
  fi
  [ -n "$BOOT_PIN_SHA" ] || pf_bootstrap_pin
  say_log "Your account has no CDK bootstrap. The runner prints the template with the CDK CLI this version pins (a build of a few minutes) ..."
  RN_ACTION=bootstrap-template
  rn_start nolease
  rn_follow
  rn_read_result
  if [ "$RN_FINAL" != SUCCEEDED ] || [ "$(rn_res state)" != SETUP-PASS ] || [ "$(rn_res action)" != bootstrap-template ]; then
    rn_report_failure
    # The quotes are part of the message; the expansion is in the double-quoted string around them.
    # shellcheck disable=SC2016
    setup_exit 5 "the build that prints the CDK bootstrap template failed${RN_FAILED_PHASE:+ in phase '$RN_FAILED_PHASE'}" \
      "The runner stays installed${RN_EXPIRES:+ (its authority to assume the CDK roles ends $RN_EXPIRES UTC)}. You run $(rn_retry_command) to retry. You run ./setup.sh --teardown to delete the runner and any stage." "Nothing else was created."
  fi
  commit=$(rn_res sourceCommit)
  digest=$(rn_res configDigest)
  if [ "$(rn_first12 "$commit")" != "$(rn_first12 "$SRC_COMMIT")" ] || [ "$(rn_first12 "$digest")" != "$(rn_first12 "$ACCT_DIGEST")" ]; then
    setup_exit 7 "source or configuration mismatch: the build that printed the CDK bootstrap template names another source or account file than this run uploaded" "Nothing was made from it."
  fi
  key=$(rn_res bootstrapTemplate.key)
  sha=$(rn_res bootstrapTemplate.sha256)
  bytes=$(rn_res bootstrapTemplate.bytes)
  case $key in
    bootstrap/cdk-bootstrap-????????????.yaml) ;;
    *) setup_exit 7 "the build that printed the CDK bootstrap template named an object setup does not trust: ${key:-none}" "Nothing was made from it." ;;
  esac
  setup_safe_word "$key" || setup_exit 7 "the build that printed the CDK bootstrap template named an object setup does not trust: $key" "Nothing was made from it."
  if [ "$sha" != "$BOOT_PIN_SHA" ]; then
    setup_exit 7 "the CDK bootstrap template the runner printed has SHA-256 ${sha:-none}, and $SETUP_BOOTSTRAP_PIN of this clone pins $BOOT_PIN_SHA" \
      "A different CDK than the pinned one printed it, or the runner is not running this version. Nothing was made from it."
  fi
  case $bytes in
    ''|*[!0-9]*) setup_exit 7 "the build that printed the CDK bootstrap template gave no byte count" "Nothing was made from it." ;;
  esac
  if [ "$bytes" -gt "$SETUP_BOOTSTRAP_MAX_BYTES" ]; then
    setup_exit 7 "the CDK bootstrap template is $bytes bytes, more than the 51,200 bytes that the AWS CLI deploys without a staging bucket" "Nothing was made from it."
  fi
  dest=$ST_DIR/cdk-bootstrap.yaml
  aws_run s3 cp "s3://$RN_BUCKET/$key" "$dest" || setup_exit 5 "could not download the CDK bootstrap template s3://$RN_BUCKET/$key: ${AWS_ERR:-no answer}" "Nothing was made from it."
  got=$(setup_sha256 <"$dest")
  size=$(wc -c <"$dest" | tr -d ' ')
  if [ "$got" != "$BOOT_PIN_SHA" ] || [ "$size" != "$bytes" ]; then
    setup_exit 7 "the template in your bucket (SHA-256 $got, $size bytes) is not the one the build reported and this clone pins" "Nothing was made from it."
  fi
  rn_prepare_stack "$SETUP_BOOTSTRAP_STACK"
  # A stack that was still changing has settled by now: the parameter may be there after all, and a stack that is there without it is not ours to change.
  pf_bootstrap_version
  if [ -n "$BOOT_VERSION" ]; then
    ok "CDK bootstrap version $BOOT_VERSION is used as it is"
    RN_ACTION=$saved
    return 0
  fi
  pf_bootstrap_stack late
  say_log "Creating the CDK bootstrap stack $SETUP_BOOTSTRAP_STACK from the checked template (about 2 minutes) ..."
  # The template's CloudFormation execution role has no policy of its own; the CDK CLI gives it AdministratorAccess when the caller names none, and so does this call.
  if ! aws_run cloudformation deploy --stack-name "$SETUP_BOOTSTRAP_STACK" --template-file "$dest" \
      --parameter-overrides CloudFormationExecutionPolicies=arn:aws:iam::aws:policy/AdministratorAccess \
      --capabilities CAPABILITY_NAMED_IAM --no-fail-on-empty-changeset --tags "project=$SETUP_PROJECT_TAG" stage=shared managed-by=setup.sh; then
    rn_fail_stack "creating the CDK bootstrap stack failed"
  fi
  ok "CDK bootstrap stack created from the template that this version pins (SHA-256 $(printf '%s' "$BOOT_PIN_SHA" | cut -c1-12))"
  BOOT_VERSION=created
  RN_ACTION=$saved
}

# rn_fail_stack <headline>: a stack that could not be made ends the run with exit 5 and the AWS text.
rn_fail_stack() {
  local why="$1: ${AWS_ERR:-no answer}" hint
  local -a extra=()
  hint=$(rn_aws_hint)
  [ -z "$hint" ] || extra=("$hint")
  log_line "$why"
  trap - INT TERM
  rn_lease_release
  if [ "${FULL_ACTION:-full}" = update ]; then
    setup_exit 5 "$why" ${extra[@]+"${extra[@]}"} \
      "Creating a stack with IAM roles needs credentials that may create IAM roles, S3 buckets and ECR repositories (normally an administrator)." \
      "The stage is unchanged: no build was started." "Run $(rn_retry_command) again when the cause is fixed."
  fi
  setup_exit 5 "$why" ${extra[@]+"${extra[@]}"} \
    "Creating a stack with IAM roles needs credentials that may create IAM roles, S3 buckets and ECR repositories (normally an administrator)." \
    "Nothing else was created after this step. Run setup.sh again when the cause is fixed."
}

# rn_install: the runner stack. Idempotent: CloudFormation changes nothing when the template and the parameters are the same. Every install writes the parameters
# again: the identity that runs this setup is the only one besides the runner role that may write the bucket (InstallerPrincipal and InstallerPrincipalWithPath, from
# pf_installer), and the runner role can assume the CDK roles for AUTH_HOURS from now (AuthorityExpires), so a runner that is left behind stops being able to act by itself.
rn_install() {
  local expires
  local -a build_params=()
  case $RN_MODE in attach|finish) [ "$RN_EXISTS" = 1 ] || rn_describe; return 0 ;; esac  # the build of these inputs is another setup's: its runner stays as it is
  rn_prepare_stack "$SETUP_RUNNER_STACK"
  expires=$(setup_at_plus $((AUTH_HOURS * 3600)))
  # HAMH_SETUP_BUILD_MINUTES and HAMH_SETUP_BUILD_COMPUTE (pf_installer) are passed only when set: a parameter left out keeps the value the stack has, or the template default (240 minutes, large).
  [ -z "$BUILD_MINUTES" ] || build_params+=("BuildTimeoutMinutes=$BUILD_MINUTES")
  [ -z "$BUILD_COMPUTE_TYPE" ] || build_params+=("BuildComputeType=$BUILD_COMPUTE_TYPE")
  say_log "Installing the runner stack $SETUP_RUNNER_STACK (about 2 minutes) ..."
  if ! aws_run cloudformation deploy --stack-name "$SETUP_RUNNER_STACK" --template-file "$SELF_DIR/$SETUP_RUNNER_TEMPLATE" \
      --parameter-overrides "InstallerPrincipal=$INSTALLER_P1" "InstallerPrincipalWithPath=$INSTALLER_P2" "AuthorityExpires=$expires" ${build_params[@]+"${build_params[@]}"} \
      --capabilities CAPABILITY_NAMED_IAM --no-fail-on-empty-changeset --tags "project=$SETUP_PROJECT_TAG" managed-by=setup.sh; then
    rn_fail_stack "installing the runner stack failed"
  fi
  rn_describe
  if [ "$RN_EXISTS" != 1 ] || [ -z "$RN_BUCKET" ] || [ -z "$RN_PROJECT" ]; then
    setup_exit 5 "the runner stack $SETUP_RUNNER_STACK has no SetupBucket or BuildProject output" "Delete the stack and run setup.sh again: ./setup.sh --teardown"
  fi
  [ -n "$RN_LOGGROUP" ] || RN_LOGGROUP=/aws/codebuild/$SETUP_RUNNER_STACK
  RN_INSTALLED_NOW=1
  ok "runner installed: build project $RN_PROJECT, bucket $RN_BUCKET; its role can assume the CDK roles until $expires UTC"
}

# rn_put <file> <key>: one object into the bucket of this account, with a SHA-256 that S3 checks, and the version id it was stored as in AWS_OUT. The expected bucket owner
# is this account, so a bucket of that name in another account is never written to.
rn_put() {
  aws_run s3api put-object --bucket "$RN_BUCKET" --key "$2" --body "$1" --checksum-algorithm SHA256 --expected-bucket-owner "$ACCOUNT" --query VersionId --output text
}

# rn_upload: the source archive (git archive of the commit) and the generated account file, as two objects, every time. Another principal of the account may have
# written something under the key before, and the archive is run with deployment authority, so an object that is there is not believed and is not left: the upload makes a
# new version. The build is pinned to the version id the upload answered with (a later look at the key could name a version somebody wrote in between) and is told the
# SHA-256 of both files; runner-build.sh hashes the bytes it reads and stops when they differ. The files are written to the folder of the receipt (mode 0600).
rn_upload() {
  local archive=$ST_DIR/source.zip config=$ST_DIR/accounts-generated.json
  case $RN_MODE in attach|finish) return 0 ;; esac  # the build of these inputs is another setup's, and it uploaded them
  say_log "Packing and uploading the source archive of commit $SRC_COMMIT ..."
  ( umask 077; git -C "$SELF_DIR" archive --format=zip -o "$archive" "$SRC_COMMIT" ) || { AWS_ERR="git archive failed"; rn_fail_before_build "git archive of commit $SRC_COMMIT failed"; }
  SRC_SHA256=$(setup_sha256 <"$archive")
  rn_put "$archive" "$SRC_KEY" || rn_fail_before_build "uploading the source archive to s3://$RN_BUCKET/$SRC_KEY failed"
  case $AWS_OUT in
    ''|None|null)
      AWS_ERR="no version id"
      rn_fail_before_build "S3 gave no version id for s3://$RN_BUCKET/$SRC_KEY, so the build cannot be pinned to the bytes just uploaded. Versioning of the bucket $RN_BUCKET was switched off or suspended. Turn it on, or run ./setup.sh --teardown and set up again" ;;
  esac
  setup_safe_word "$AWS_OUT" || { AWS_ERR=$AWS_OUT; rn_fail_before_build "S3 answered with a version id setup does not trust"; }
  SRC_VERSION=$AWS_OUT
  ok "uploaded $SRC_KEY (version $SRC_VERSION, SHA-256 $(rn_first12 "$SRC_SHA256"))"
  ( umask 077; printf '%s' "$ACCT_JSON" >"$config" ) || setup_exit 1 "could not write $config"
  rn_put "$config" "$ACCT_KEY" || rn_fail_before_build "uploading the account file to s3://$RN_BUCKET/$ACCT_KEY failed"
  ok "uploaded $ACCT_KEY"
}

# ---- the deploy lock --------------------------------------------------------------------------------------------
# (CONTRACT C6): the SSM String /hamh/<stage>/deploy-lock keeps two deploys of a stage from running at once, whatever the route, and keeps a setup from rewriting the
# runner (its bucket policy names the identity that installed it) while another setup uses it. setup.sh reads it in preflight (rn_lease_check) and takes it right after the
# confirmation, before the runner is installed (rn_lease_take); the runner route records the build in it after start-build (rn_lease_record) and passes its token to the build
# (SETUP_DEPLOY_LOCK_TOKEN; runner-build.sh hands it to deploy.py as HAMH_DEPLOY_LOCK_TOKEN). Its value is key=value lines: token, holder (<host>:<pid>), identity (the caller
# ARN), route (runner, local or manual), started (UTC), commit, inputs (rn_inputs_digest), build (the CodeBuild id, empty until the build starts) and, after a build that ended
# while it was changing the stage, mark=deploy-interrupted. It is created without --overwrite, so ParameterAlreadyExists means someone else holds it, and only its holder (the
# token decides) overwrites or deletes it. The holder keeps it until it has removed its runner (or reported it RETAINED): the release is its last step (full_runner_end of
# full.sh), and while it downloads and installs the client it writes a new `started` (rn_lock_renew), so that no other setup rewrites or removes the runner it still uses
# (Addendum 4, A4.4). Two setups of the same commit and inputs share one lock: the second follows the first one's build and writes itself into the lock (rn_lock_join), which
# then has one more line, parties=<host>:<pid>@<UTC time>,...: every setup at work under the lock with the time it wrote the lock last. A setup that ends while another
# one of that line is still at work (it wrote the lock within 30 minutes and is not a process of this machine that has ended) leaves the runner and the lock to it
# (rn_remove_blocked, rn_lease_release), and every setup writes the lock again while it follows the build (rn_lock_keep). A lock of one setup has no such line.
# Stale: a recorded build that ended without success; a recorded build that succeeded when the lock was not renewed for 30 minutes or its holder is a setup
# process of this machine that has ended (rn_lock_fresh, which asks it of every setup the lock names); no build and `started` more than 30 minutes ago; no build and a holder on this machine whose process has ended.
# Releases kept a lease at lease/<stage>.json of the runner bucket; it is still read (rn_legacy_lease_check), so a build such a setup started is
# attached to or waited for, never raced.
# SSM has no conditional write: two setups that write the shared lock in the same moment can each replace the other's value. A setup that writes itself into a
# shared lock reads it back after a short pause and writes itself in again when its entry is gone (rn_lock_renew); the setup that is about to remove the runner waits twice
# that pause before its guard reads the lock (full_runner_end); a setup that has left the lock to another one reads it once more, because that one may have ended
# at the same moment and left it back (rn_lock_left_back); and a setup whose guard found another one at work decides at its release, on the read that gives the lock
# back: when the other one has left the lock to it since the guard's read, it is the last one and removes the runner first (rn_lease_release with RN_RELEASE_LAST,
# issue 1134). The pause is HAMH_SETUP_LOCK_SETTLE_SECONDS (5 by default; the tests set 0).
# The number is the one integer line of crates/control-api/deploy-lock-stale-seconds.txt. The stage's API service embeds the same file for its own use of the rule: a lock that was
# written within that time closes the stage to new runs. So the two cannot differ. The file lies inside the paths the source tree of
# a stage covers, so a release that changes the number alone deploys it. A partial copy of the tree without the file gets the same number.
RN_LOCK_STALE_SECONDS=$(setup_number "$(head -n 1 "${SELF_DIR:-.}/crates/control-api/deploy-lock-stale-seconds.txt" 2>/dev/null)" 1800)

# rn_lock_settle [times]: the pause between a write of the shared lock and the read that checks it (HAMH_SETUP_LOCK_SETTLE_SECONDS, 5 by default), times the number given.
rn_lock_settle() {
  local s
  s=$(setup_number "${HAMH_SETUP_LOCK_SETTLE_SECONDS:-5}" 5)
  s=$((s * ${1:-1}))
  [ "$s" -eq 0 ] || sleep "$s"
}

# rn_lock_names_me: 0 when the lock just read (RN_LOCK_TEXT) names this run, as its holder or in its `parties` line.
rn_lock_names_me() {
  rn_lock_parties | awk -F@ -v me="$(uname -n):$$" '$1 == me { f = 1 } END { exit f ? 0 : 1 }'
}

# rn_first12 <text>: the first 12 characters.
rn_first12() { printf '%s' "$1" | cut -c1-12; }

# the lock of the stage of the generation in use (GEN_ROOT of lib.sh): a teardown of the previous generation reads that generation's names only
rn_lock_name() { printf '%s/%s/deploy-lock' "${GEN_ROOT:-/hamh}" "$STAGE"; }

# ---- issue 1329, part c: the copy of the deploy lock in the stage's harness table ----------------------------------------------------------------
# The stage's API service reads the deploy lock at a run start from the item PK=STAGE#deploy-lock, SK=META of the harness table <prefix>-<stage>-harness, with one
# consistent GetItem (crates/control-api/src/stage_values.rs; scripts/lib/deploy.py writes the same item). Every write of the lock parameter goes through rn_lock_put,
# which reads the parameter back and puts the item from that answer: lockText (the parameter's text exactly), writtenEpochS (the whole seconds of SSM's
# LastModifiedDate, never this machine's clock), ssmVersion (its Version) and lockToken (its token line). Every delete goes through rn_lock_delete, which deletes
# the item first. The put of a take replaces a copy of another acquisition; every other put replaces only an older copy of the same acquisition, so a delayed copy
# never replaces a newer one. A copy whose Version or write time (:w, the whole seconds of the read-back's LastModifiedDate) is later is the newer one: a
# parameter made again starts at Version 1, also with the same token (--overwrite of a lock someone deleted), and within one acquisition SSM's time only moves
# forward, so the item follows a re-created parameter and a delayed copy of the same parameter still loses (a copy in the same whole second, or a delayed
# copy from before a re-creation, can leave the item behind until the next write copies it). A table that does not exist yet (a stage before its first deploy) is
# skipped with one line in the log; the deploy copies the lock into the item once its data stack is up.
RN_LOCK_ITEM_KEY='{"PK":{"S":"STAGE#deploy-lock"},"SK":{"S":"META"}}'
RN_LOCK_ITEM_TAKE='attribute_not_exists(PK) OR lockToken <> :t OR ssmVersion < :v OR writtenEpochS < :w'
RN_LOCK_ITEM_KEEP='attribute_not_exists(PK) OR (lockToken = :t AND (ssmVersion < :v OR writtenEpochS < :w))'
RN_LOCK_ITEM_MINE='lockToken = :t'

# rn_lock_table: the harness table of the stage of the generation in use.
rn_lock_table() { printf '%s-%s-harness' "${GEN_PREFIX:-hamh}" "$STAGE"; }

# rn_lock_item_delete_command: the command that removes the lock item by hand; every message that tells how to remove a lock names it before the parameter's.
rn_lock_item_delete_command() { printf "aws dynamodb delete-item --table-name %s --key '%s'" "$(rn_lock_table)" "$RN_LOCK_ITEM_KEY"; }

# rn_json_text <text>: the text as the inside of a JSON string (backslash, double quote, tab, carriage return and newline escaped).
rn_json_text() {
  printf '%s' "$1" | LC_ALL=C awk 'BEGIN { RS = "\001" } {
    s = $0; gsub(/\\/, "\\\\", s); gsub(/"/, "\\\"", s); gsub(/\t/, "\\t", s); gsub(/\r/, "\\r", s); gsub(/\n/, "\\n", s); printf "%s", s }'
}

# rn_lock_epoch <LastModifiedDate as the AWS CLI prints it>: whole Unix seconds. The CLI prints ISO 8601 (2026-12-14T10:00:00.123000+00:00) by default and Unix
# seconds (1797242400.123) with `cli_timestamp_format = wire`; both are read. Returns 1 for anything else.
rn_lock_epoch() {
  local t=$1 day off sign hh mm base
  case $t in
    ''|*[!0-9.]*) ;;
    *) printf '%s' "${t%%.*}"; return 0 ;;
  esac
  case $t in
    [0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]*) ;;
    *) return 1 ;;
  esac
  day=$(printf '%s' "$t" | cut -c1-19)
  off=$(printf '%s' "$t" | cut -c20- | sed -e 's/^\.[0-9]*//')
  base=$(rn_epoch_of "${day}Z") || return 1
  case $off in
    ''|Z) printf '%s' "$base"; return 0 ;;
    [+-][0-9][0-9]:[0-9][0-9]|[+-][0-9][0-9][0-9][0-9]) ;;
    *) return 1 ;;
  esac
  sign=${off%"${off#?}"}
  off=${off#?}
  off=${off/:/}
  hh=${off%??}
  mm=${off#??}
  if [ "$sign" = + ]; then
    printf '%s' "$((base - (10#$hh * 3600 + 10#$mm * 60)))"
  else
    printf '%s' "$((base + (10#$hh * 3600 + 10#$mm * 60)))"
  fi
}

# rn_lock_item_put [take]: reads the lock parameter back and puts the lock item from that answer. 0 when the item holds the copy or a newer one, when the read-back
# found no parameter (nothing is put) or when the table does not exist yet (one line in the log); 1 when a call failed (AWS_ERR says why). With `take` the put has
# the condition of a take.
rn_lock_item_put() {
  local version at epoch token cond item values text rest
  # one read gives the version, the time and the text of one write: the text is last, as the CLI prints it (raw, its newlines and tabs as they are)
  aws_run ssm get-parameter --name "$(rn_lock_name)" --query 'Parameter.[Version,LastModifiedDate,Value]' --output text || { aws_missing && return 0; return 1; }
  version=${AWS_OUT%%"$TAB"*}
  rest=${AWS_OUT#*"$TAB"}
  at=${rest%%"$TAB"*}
  text=${rest#*"$TAB"}
  case $AWS_OUT in *"$TAB"*"$TAB"*) ;; *) AWS_ERR="the read-back of the deploy lock is not version, time and text"; return 1 ;; esac
  epoch=$(rn_lock_epoch "$at") || { AWS_ERR="the read-back of the deploy lock named no write time"; return 1; }
  case $version in ''|*[!0-9]*) AWS_ERR="the read-back of the deploy lock named no version"; return 1 ;; esac
  token=$(rn_kv "$text" token)
  cond=$RN_LOCK_ITEM_KEEP
  [ "${1:-}" != take ] || cond=$RN_LOCK_ITEM_TAKE
  item=$(printf '{"PK":{"S":"STAGE#deploy-lock"},"SK":{"S":"META"},"lockText":{"S":"%s"},"writtenEpochS":{"N":"%s"},"ssmVersion":{"N":"%s"},"lockToken":{"S":"%s"}}' \
    "$(rn_json_text "$text")" "$epoch" "$version" "$(rn_json_text "$token")")
  values=$(printf '{":t":{"S":"%s"},":v":{"N":"%s"},":w":{"N":"%s"}}' "$(rn_json_text "$token")" "$version" "$epoch")
  if aws_run dynamodb put-item --table-name "$(rn_lock_table)" --item "$item" --condition-expression "$cond" --expression-attribute-values "$values"; then
    return 0
  fi
  case $AWS_ERR in
    *ConditionalCheckFailedException*) return 0 ;;
    *ResourceNotFoundException*) log_line "the deploy lock item is not written: the table $(rn_lock_table) does not exist yet; the deploy copies the lock into it"; return 0 ;;
  esac
  return 1
}
# rn_lock_put <text> [create|take]: the one writer of the lock parameter in setup. Without a second word it writes over the lock (--overwrite); `create` and
# `take` create it only (no --overwrite, with the tags; ParameterAlreadyExists is the caller's to judge from AWS_ERR). After a write that went through it copies
# the lock into the item (rn_lock_item_put; `take` with the condition of a take). Returns 0 when the parameter was written, whatever became of the copy; RN_ITEM_OK
# is 0 when the copy failed (RN_ITEM_ERR says why), and a failed copy of any write but a take is said in the log, as a failed write of the parameter is.
RN_ITEM_OK=1
RN_ITEM_ERR=""
rn_lock_put() {
  local mode=${2:-overwrite} err
  RN_ITEM_OK=1
  RN_ITEM_ERR=""
  if [ "$mode" = overwrite ]; then
    aws_run ssm put-parameter --name "$(rn_lock_name)" --type String --value "$1" --overwrite || return 1
  else
    aws_run ssm put-parameter --name "$(rn_lock_name)" --type String --value "$1" \
      --tags "Key=project,Value=$SETUP_PROJECT_TAG" "Key=stage,Value=$STAGE" "Key=managed-by,Value=setup.sh" || return 1
  fi
  if ! rn_lock_item_put "$([ "$mode" = take ] && printf take)"; then
    err=${AWS_ERR:-no answer}
    RN_ITEM_OK=0
    RN_ITEM_ERR=$err
    [ "$mode" = take ] || log_line "the write of the deploy lock went through, and its copy in the lock item of $(rn_lock_table) was not made: $err"
  fi
  # the parameter was written: no error of the copy reaches a caller that reads AWS_ERR
  AWS_ERR=""
  AWS_RC=0
  return 0
}

# rn_lock_delete [seen]: the one remover of the lock parameter in setup: the lock item first, then the parameter. The item goes only while it holds this run's
# token (lockToken = :t), or with `seen` only while its text is the text this run judged stale (lockText = :seen, RN_LOCK_SEEN): the rule the stale replacement
# applies to the parameter. A delete of the item that fails is said in the log and the parameter is deleted all the same. Returns what the delete of the parameter
# returns (AWS_ERR says why it failed; a parameter that is already gone is the caller's to judge with aws_missing).
rn_lock_delete() {
  local cond=$RN_LOCK_ITEM_MINE values
  values=$(printf '{":t":{"S":"%s"}}' "$(rn_json_text "$RN_LOCK_TOKEN")")
  if [ "${1:-}" = seen ]; then
    cond='lockText = :seen'
    values=$(printf '{":seen":{"S":"%s"}}' "$(rn_json_text "$RN_LOCK_SEEN")")
  fi
  if ! aws_run dynamodb delete-item --table-name "$(rn_lock_table)" --key "$RN_LOCK_ITEM_KEY" --condition-expression "$cond" --expression-attribute-values "$values"; then
    case $AWS_ERR in
      *ConditionalCheckFailedException*|*ResourceNotFoundException*) ;;
      *) log_line "could not delete the deploy lock item of $(rn_lock_table): ${AWS_ERR:-no answer}" ;;
    esac
  fi
  aws_run ssm delete-parameter --name "$(rn_lock_name)"
}

# rn_lock_take_undo: a take whose copy in the lock item failed (a call that got no answer within the AWS CLI's own time limits included) gives back what it made: the item of its own token, then the parameter it
# just created. The handlers of the take go as they came; this run holds no lock.
rn_lock_take_undo() {
  rn_lock_delete || aws_missing || log_line "could not give back the deploy lock $(rn_lock_name) after its item failed: ${AWS_ERR:-no answer}"
  RN_LOCK_HELD=0
  RN_LOCK_MAYBE=0
  trap - EXIT HUP
}

# rn_lock_read: RN_LOCK_TEXT is the value of the lock, empty when there is none. Returns 1 when the read failed (AWS_ERR says why): a failed read never counts as no lock.
rn_lock_read() {
  RN_LOCK_TEXT=""
  if aws_run ssm get-parameter --name "$(rn_lock_name)" --query Parameter.Value --output text; then
    RN_LOCK_TEXT=$AWS_OUT
    return 0
  fi
  aws_missing
}

# rn_kv <text> <key>: the value of the first line `key=value` of the text (split at the first =): the lock and the record of the stage use this form.
rn_kv() {
  printf '%s\n' "$1" | awk -v k="$2" 'index($0, k "=") == 1 { print substr($0, length(k) + 2); exit }'
}

rn_lock_get() { rn_kv "$RN_LOCK_TEXT" "$1"; }

# rn_inputs_digest: what the lock records as `inputs`: the SHA-256 of the account file this run uploads and of the explicit settings it sends. A run attaches only to a build of
# the same commit and the same inputs, because a build with other settings would deploy other values. --allow-new-runs is no input: it changes nothing the build
# deploys, and a rerun without it (the command setup prints for the way on, another user's update of the same commit) must find the build of an update that was given it,
# or a second deploy would start beside the first. What the stage does with new runs under a shared lock is the lock's own line starts=yes (RN_LOCK_STARTS).
rn_inputs_digest() {
  printf 'config=%s\nsettings=%s\n' "$ACCT_DIGEST" "$SETUP_EXPLICIT_SETTINGS" | setup_sha256
}

# rn_lock_token_new: 32 hexadecimal digits that name this run's hold of the lock.
rn_lock_token_new() {
  printf '%s:%s:%s:%s%s%s%s:%s:%s' "$(uname -n)" "$$" "$(setup_now)" "$RANDOM" "$RANDOM" "$RANDOM" "$RANDOM" "${CALLER_ARN:-}" "$SRC_COMMIT" | setup_sha256 | cut -c1-32
}

# rn_lock_value <build id> [mark]: the text of the lock this run holds, with the line `parties` when other setups are at work under it (RN_LOCK_PARTIES, rn_lock_sync).
rn_lock_value() {
  printf 'token=%s\nholder=%s:%s\nidentity=%s\nroute=%s\nstarted=%s\ncommit=%s\ninputs=%s\nbuild=%s' "$RN_LOCK_TOKEN" "$(uname -n)" "$$" "${CALLER_ARN:-unknown}" \
    "$RN_LOCK_ROUTE" "$RN_LOCK_STARTED" "$SRC_COMMIT" "$(rn_inputs_digest)" "$1"
  [ "$RN_LOCK_DEPLOYS" != no ] || printf '\ndeploys=no'
  # --allow-new-runs of the setup that took the lock. The stage's API service starts runs under a lock with this exact line, and the deploy under it makes no
  # new worker runtime version.
  [ "$RN_LOCK_STARTS" != yes ] || printf '\nstarts=yes'
  # issue 1247: --allow-active-runs of the setup that took the lock; the deploy under it takes the rule of that option
  [ "$RN_LOCK_ACTIVE" != yes ] || printf '\nactive=yes'
  [ -z "${2:-}" ] || printf '\nmark=%s' "$2"
  [ -z "$RN_LOCK_PARTIES" ] || printf '\nparties=%s' "$RN_LOCK_PARTIES"
}

# rn_epoch_of <UTC time, 2026-11-10T16:00:00Z>: the seconds since 1970 (GNU date -d, else BSD date -j -f); returns 1 for a text that is no such time.
rn_epoch_of() {
  case $1 in
    [0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]Z) ;;
    *) return 1 ;;
  esac
  date -u -d "$1" +%s 2>/dev/null || date -j -u -f '%Y-%m-%dT%H:%M:%SZ' "$1" +%s 2>/dev/null
}

# rn_party_gone <host>:<pid>: 0 when that setup is a process of this machine that has ended.
rn_party_gone() {
  local host=${1%:*} pid=${1##*:} out
  [ "$host" = "$(uname -n)" ] || return 1
  case $pid in ''|*[!0-9]*) return 1 ;; esac
  out=$(kill -0 "$pid" 2>&1) && return 1
  case $out in *"No such process"*) return 0 ;; esac
  return 1
}

# rn_lock_holder_gone: 0 when the holder of the lock is a setup process of this machine that has ended.
rn_lock_holder_gone() { rn_party_gone "$(rn_lock_get holder)"; }

# rn_party_at_work <host>:<pid> <UTC time of its last write>: 0 while that setup may still be at work: it wrote the lock at most 30 minutes ago, and it is not a setup process
# of this machine that has ended.
rn_party_at_work() {
  local at
  at=$(rn_epoch_of "$2") || return 1
  [ $(($(setup_epoch) - at)) -le "$RN_LOCK_STALE_SECONDS" ] || return 1
  ! rn_party_gone "$1"
}

# rn_lock_parties: one line <host>:<pid>@<UTC time> for every setup the lock (RN_LOCK_TEXT) names: its `parties` line, or, for a lock without one (a single setup), its holder
# with its start time.
rn_lock_parties() {
  local line holder
  line=$(rn_lock_get parties)
  if [ -n "$line" ]; then
    printf '%s\n' "$line" | tr ',' '\n'
    return 0
  fi
  holder=$(rn_lock_get holder)
  [ -z "$holder" ] || printf '%s@%s\n' "$holder" "$(rn_lock_get started)"
}

# rn_lock_others: RN_LOCK_OTHERS becomes the entries (<host>:<pid>@<UTC time>, comma-separated) of the lock just read (RN_LOCK_TEXT) for the setups other than this run that
# are still at work; 0 when there is one.
rn_lock_others() {
  local entry me
  me="$(uname -n):$$"
  RN_LOCK_OTHERS=""
  while IFS= read -r entry; do
    [ -n "$entry" ] || continue
    [ "${entry%@*}" != "$me" ] || continue
    rn_party_at_work "${entry%@*}" "${entry##*@}" || continue
    RN_LOCK_OTHERS="${RN_LOCK_OTHERS:+$RN_LOCK_OTHERS,}$entry"
  done <<<"$(rn_lock_parties)"
  [ -n "$RN_LOCK_OTHERS" ]
}

# rn_lock_fresh: 0 while a setup under the lock may still be at work: one of the setups the lock names (its holder, or every setup of its `parties` line) wrote the lock at most
# 30 minutes ago, which a setup does again while it works, and is not a setup process of this machine that has ended.
rn_lock_fresh() {
  local entry
  while IFS= read -r entry; do
    [ -n "$entry" ] || continue
    if rn_party_at_work "${entry%@*}" "${entry##*@}"; then return 0; fi
  done <<<"$(rn_lock_parties)"
  return 1
}

# rn_lock_holder_text: who holds the lock, in words.
rn_lock_holder_text() {
  local holder here=""
  holder=$(rn_lock_get holder)
  [ "${holder%:*}" != "$(uname -n)" ] || here=" (this machine)"
  printf '%s%s, identity %s, route %s, started %s UTC, commit %s' "${holder:-an unknown setup}" "$here" "$(rn_lock_get identity)" "$(rn_lock_get route)" \
    "$(rn_lock_get started)" "$(rn_lock_get commit)"
  # the setups that follow one build under this lock (its `parties` line), without their times
  [ -z "$(rn_lock_get parties)" ] || printf '; setups under this lock: %s' "$(rn_lock_parties | sed 's/@.*//' | tr '\n' ' ' | sed 's/ *$//; s/ /, /g')"
}

# rn_lock_held_exit <what the holder is doing>: someone else holds the lock. Exit 7 before anything is created, naming the holder, that it may be the user's own earlier
# setup, and, when it is a setup on the runner route whose commit is in this clone, how to attach to it. A deploy of scripts/deploy.sh (route manual) and a setup that
# deploys from its own machine (route local) run no build that another setup can follow, so for them the way on is to wait.
rn_lock_held_exit() {
  local commit hint=""
  commit=$(rn_lock_get commit)
  case $(rn_lock_get route) in
    manual) hint=" It is a deploy that scripts/deploy.sh runs (route manual), which no setup can attach to. Wait for it to end: it gives the lock back when it ends." ;;
    local) hint=" It is a setup that deploys from its own machine (route local, --build-on local), which no other setup can attach to. Wait for it to end: it gives the lock back when it ends." ;;
    *)
      if setup_is_commit "$commit" && git -C "$SELF_DIR" cat-file -e "$commit^{commit}" 2>/dev/null; then
        hint=" If it is, run  git checkout $commit  and then  ./setup.sh --update  to attach to it."
      fi ;;
  esac
  log_line "the deploy lock of stage $STAGE is held: $RN_LOCK_TEXT"
  setup_exit 7 "the deploy lock $(rn_lock_name) of stage $STAGE is held: $1" \
    "Holder: $(rn_lock_holder_text)." \
    "It may be your own earlier setup on this machine or another one.$hint" \
    "Otherwise wait for it to end; ./setup.sh --status shows the stage. Nothing was changed."
}

# rn_lock_adopt: a build of this commit and these inputs is running or has succeeded under the lock: this run follows it and gives the lock back at the end, as its own.
rn_lock_adopt() {
  # the build first: a lock that is held without a build is given back when the run ends (rn_lock_on_exit)
  RN_LOCK_BUILD=$RN_BUILD_ID
  RN_LOCK_TOKEN=$(rn_lock_get token)
  RN_LOCK_STARTED=$(rn_lock_get started)
  RN_LOCK_ROUTE=$(rn_lock_get route)
  RN_LOCK_HELD=1
  # A hold that deploys nothing stays one
  RN_LOCK_DEPLOYS=""
  RN_LOCK_OPEN=0
  if [ "$(rn_lock_get deploys)" = no ]; then
    RN_LOCK_DEPLOYS=no
    RN_LOCK_OPEN=1
  fi
  # The lock's own line says whether the stage starts runs under it, whatever this run was given: kept when it is there, never added when it is not
  RN_LOCK_STARTS=""
  [ "$(rn_lock_get starts)" != yes ] || RN_LOCK_STARTS=yes
  # issue 1247: the lock's own line active=yes, kept when it is there, never added
  RN_LOCK_ACTIVE=""
  [ "$(rn_lock_get active)" != yes ] || RN_LOCK_ACTIVE=yes
}

# rn_lock_starts_said: this run attached to the build of another setup after its plan was printed (that setup took the lock in the same moment), so what the plan said
# about new runs was this run's own option, and the lock of the build decides. Said only when the two differ, and only for a lock that deploys.
rn_lock_starts_said() {
  [ "$RN_LOCK_LEGACY" != 1 ] && [ "$RN_LOCK_OPEN" != 1 ] || return 0
  if [ "$RN_LOCK_STARTS" = yes ] && [ "${ALLOW_NEW_RUNS:-0}" != 1 ]; then
    warn "the stage keeps starting runs while that build deploys: the update that started it was given --allow-new-runs."
  elif [ "$RN_LOCK_STARTS" != yes ] && [ "${ALLOW_NEW_RUNS:-0}" = 1 ]; then
    warn "--allow-new-runs does not apply: the stage starts no new runs while that build deploys. The update that started it was not given the option, and a run that attaches does not change its lock."
  fi
  return 0
}

# rn_build_status <build id>: prints the status of a build, nothing when CodeBuild does not know it; returns 1 when the look itself failed.
rn_build_status() {
  if aws_run codebuild batch-get-builds --ids "$1" --query 'builds[0].buildStatus' --output text; then
    [ "$AWS_OUT" = None ] || printf '%s' "$AWS_OUT"
    return 0
  fi
  return 1
}

# rn_lock_find_build <token>: a build that the setup holding the lock started and did not record (it stopped between start-build and the record): the newest builds of the
# runner project whose environment carries the token. Prints "<id><TAB><status>", nothing when there is none; returns 1 when a look failed.
rn_lock_find_build() {
  local ids id n=0 token
  [ -n "$RN_PROJECT" ] && [ -n "$1" ] || return 0
  aws_run codebuild list-builds-for-project --project-name "$RN_PROJECT" --sort-order DESCENDING --query ids --output text || return 1
  ids=$AWS_OUT
  [ -n "$ids" ] && [ "$ids" != None ] || return 0
  for id in $ids; do
    n=$((n + 1))
    [ "$n" -le 5 ] || break
    aws_run codebuild batch-get-builds --ids "$id" --query "builds[0].environment.environmentVariables[?name=='SETUP_DEPLOY_LOCK_TOKEN'].value" --output text || return 1
    token=$AWS_OUT
    [ "$token" = "$1" ] || continue
    token=$(rn_build_status "$id") || return 1
    printf '%s\t%s' "$id" "$token"
    return 0
  done
  return 0
}

# rn_lease_check: decides RN_MODE from the deploy lock of the stage (or the lease of an earlier release) and the build it records. It only reads; nothing is changed.
#   new     no lock
#   stale   the build the lock records ended without success; or it succeeded, with other inputs than this run's, and the lock was not renewed for 30 minutes or its holder
#           process on this machine has ended; or the lock records no build and is older than 30 minutes or its holder process on this machine has ended. rn_lease_take
#           replaces it; RN_LOCK_STALE says why, for the plan and the log
#   attach  the lock records a build of the same commit and inputs that is running (or names none, and such a build carries its token): follow it
#   finish  the same, for a build that succeeded: read its result
# Any other lock is held: exit 7 before the confirmation, naming the holder. When the build of a stale lock ended while it was changing the stage (mark=deploy-interrupted, or a
# build that ended badly while a stack of the stage is still changing), that setup is named and a stack that is still changing is waited for (rn_wait_interrupted).
# A runner stack that an earlier removal left in DELETE_FAILED is named here too, before the confirmation (rn_runner_check).
rn_lease_check() {
  local l_build l_commit l_started l_mark status same=0 age started_at found
  RN_MODE=new
  RN_LEASE_FLAT=""
  RN_LOCK_STALE=""
  RN_LOCK_INTERRUPTED=""
  RN_LOCK_LEGACY=0
  rn_runner_check
  rn_lock_read || setup_exit 6 "could not read the deploy lock $(rn_lock_name) of stage $STAGE: ${AWS_ERR:-no answer}" \
    "A failed read is not taken as no lock. Nothing was changed. Check that your credentials may call ssm:GetParameter, then run $(rn_retry_command) again."
  RN_LOCK_SEEN=$RN_LOCK_TEXT
  if [ -z "$RN_LOCK_TEXT" ]; then
    rn_legacy_lease_check
    return 0
  fi
  l_build=$(rn_lock_get build)
  l_commit=$(rn_lock_get commit)
  l_started=$(rn_lock_get started)
  l_mark=$(rn_lock_get mark)
  if [ "$l_commit" = "$SRC_COMMIT" ] && [ "$(rn_lock_get inputs)" = "$(rn_inputs_digest)" ]; then same=1; fi
  if [ -z "$l_build" ]; then
    if [ "$same" = 1 ]; then
      found=$(rn_lock_find_build "$(rn_lock_get token)") || setup_exit 6 "could not look for the build of the deploy lock of stage $STAGE: ${AWS_ERR:-no answer}" \
        "Nothing was changed. Run $(rn_retry_command) again in a minute."
      case ${found#*"$TAB"} in
        IN_PROGRESS) RN_MODE=attach; RN_BUILD_ID=${found%%"$TAB"*}; rn_lock_adopt; return 0 ;;
        SUCCEEDED) RN_MODE=finish; RN_BUILD_ID=${found%%"$TAB"*}; rn_lock_adopt; return 0 ;;
      esac
    fi
    started_at=$(rn_epoch_of "$l_started") || started_at=0
    age=$(($(setup_epoch) - started_at))
    if [ "$age" -gt "$RN_LOCK_STALE_SECONDS" ]; then
      RN_MODE=stale
      RN_LOCK_STALE="the deploy lock taken by $(rn_lock_get holder) at ${l_started:-an unknown time} never recorded a build and is older than 30 minutes"
      log_line "$RN_LOCK_STALE"
      return 0
    fi
    if rn_lock_holder_gone; then
      RN_MODE=stale
      RN_LOCK_STALE="the deploy lock was taken by the setup process $(rn_lock_get holder) of this machine, which ended before it started a build"
      log_line "$RN_LOCK_STALE"
      return 0
    fi
    rn_lock_held_exit "no build is recorded in it yet (its holder is about to start one, or stopped before it did)"
  fi
  status=$(rn_build_status "$l_build") || setup_exit 6 "could not look at the build $l_build that the deploy lock of stage $STAGE records" \
    "The build is not affected. Nothing was changed. Run $(rn_retry_command) again in a minute."
  case $status in
    IN_PROGRESS)
      if [ "$same" = 1 ]; then RN_MODE=attach; RN_BUILD_ID=$l_build; rn_lock_adopt; return 0; fi
      rn_lock_held_exit "its build $l_build is running" ;;
    SUCCEEDED)
      if [ "$same" = 1 ]; then RN_MODE=finish; RN_BUILD_ID=$l_build; rn_lock_adopt; return 0; fi
      # The build of another setup succeeded: that setup still downloads its client from the runner's bucket and removes the runner as its last step before it gives the lock
      # back (A4.4). The lock is its holder's while the holder renews it; a run that replaced it would rewrite the runner's bucket policy under that download.
      if rn_lock_fresh; then
        rn_lock_held_exit "its build $l_build has succeeded, and the setup that started it is still installing its client and removing its runner"
      fi
      RN_MODE=stale
      RN_LOCK_STALE="the deploy lock recorded build $l_build, which succeeded, and its holder $(rn_lock_get holder) has ended or has not renewed the lock for 30 minutes"
      log_line "$RN_LOCK_STALE"
      return 0 ;;
  esac
  RN_MODE=stale
  RN_LOCK_STALE="the deploy lock recorded build $l_build, which has ended (${status:-unknown to CodeBuild})"
  log_line "$RN_LOCK_STALE"
  if [ "$l_mark" = deploy-interrupted ] || { [ "$status" != SUCCEEDED ] && [ "${STAGE_STATE:-}" = deploying ]; }; then
    RN_LOCK_INTERRUPTED="the build $l_build of your earlier setup ($(rn_lock_get holder), started ${l_started:-at an unknown time} UTC) ended (${status:-unknown}) while it was changing the stage"
    rn_wait_interrupted
  fi
  return 0
}

# rn_wait_interrupted: the build of an earlier setup ended while it was changing the stage. That setup is named as the cause, and a stack of the
# stage that is still changing is waited for (HAMH_SETUP_STACK_LOOKS looks, a pause apart) before this run goes on; pf_stage then says what the stage is.
# A stack that the ended build left in REVIEW_IN_PROGRESS is not changing, so it is not waited for: pf_stage reads what it holds (pf_stage_review of preflight.sh), and
# the stage does not read as deploying because of it. One that holds no resource is not made yet: the run goes on, and its plan names the stack. One that holds a
# resource or cannot be read ends the run at once, right after this function (pf_stage_review_end in full_run).
rn_wait_interrupted() {
  local looks=0 limit=${HAMH_SETUP_STACK_LOOKS:-120}
  warn "$RN_LOCK_INTERRUPTED. CloudFormation may still be finishing or rolling back that change; ./setup.sh --status shows the stacks."
  while [ "${STAGE_STATE:-}" = deploying ]; do
    looks=$((looks + 1))
    if [ "$looks" -gt "$limit" ]; then
      setup_exit 6 "the stack ${STAGE_BAD%% *} is still ${STAGE_BAD#* } after the build of your earlier setup ended" \
        "It is your own earlier update that CloudFormation is still finishing, not another operation. Run ./setup.sh --status to look, and $(rn_retry_command) again once it has settled. Nothing was changed."
    fi
    [ "$looks" != 1 ] || say "Waiting for the stack ${STAGE_BAD%% *} (${STAGE_BAD#* }) to settle before this run deploys again ..."
    setup_sleep
    pf_stage
  done
  ok "the stage has settled after the build of your earlier setup ($STAGE_STATE)"
}

# rn_runner_check: a runner stack that an earlier removal left in DELETE_FAILED cannot be installed again (CloudFormation cannot change it). Named before the confirmation with
# what removes it; on a deployed stage `./setup.sh --full` removes it (full_existing), and the commands are printed for a stage that is not. The look keeps the state it
# read (RN_RUNNER_STATE), for the sentence that rn_note_installed says before the confirmation.
rn_runner_check() {
  local role
  # the local route installs no runner, so a runner stack that is stuck does not stop it
  [ "${BUILD_ON:-runner}" != local ] || return 0
  [ "$RN_EXISTS" = 1 ] || return 0
  rn_stack_status "$SETUP_RUNNER_STACK" || setup_exit 1 "could not look at the stack $SETUP_RUNNER_STACK: ${AWS_ERR:-no answer}" "Check that your credentials may call cloudformation:DescribeStacks."
  RN_RUNNER_STATE=$RN_STATUS
  [ "$RN_STATUS" = DELETE_FAILED ] || return 0
  # a deployed stage with a full setup: full_existing removes the runner, no build needed
  [ "${FULL_ACTION:-full}" != full ] || [ "${STAGE_STATE:-}" != complete ] || return 0
  role="arn:aws:iam::$ACCOUNT:role/cdk-$SETUP_BOOTSTRAP_QUALIFIER-cfn-exec-role-$ACCOUNT-$REGION"
  # A full setup on a deployed stage only names a stack that names no bucket (rn_runner_bare), so that run is not offered as the way out here, and
  # there is no bucket to empty by hand; the delete by hand with the CDK CloudFormation execution role stays
  if [ -z "$RN_BUCKET" ]; then
    setup_exit 7 "the runner stack $SETUP_RUNNER_STACK is in DELETE_FAILED: an earlier removal did not finish, and CloudFormation cannot install it again" \
      "The stack names no bucket, so ./setup.sh --full on a deployed stage names it and does not remove it. Its events in the CloudFormation console (${ACCOUNT:+account $ACCOUNT, }Region $REGION) say what is stuck." \
      "Remove it yourself: run  aws cloudformation delete-stack --stack-name $SETUP_RUNNER_STACK --role-arn $role" \
      "Then run $(rn_retry_command) again. Nothing was changed."
  fi
  setup_exit 7 "the runner stack $SETUP_RUNNER_STACK is in DELETE_FAILED: an earlier removal did not finish, and CloudFormation cannot install it again" \
    "On a deployed stage, run ./setup.sh --full: it builds nothing, empties the bucket ${RN_BUCKET:-of the runner} and deletes the stack (with the CDK CloudFormation execution role when your own permissions are refused)." \
    "Or remove it yourself: empty the bucket ${RN_BUCKET:-of the runner} (every version), then run  aws cloudformation delete-stack --stack-name $SETUP_RUNNER_STACK --role-arn $role" \
    "Then run $(rn_retry_command) again. Nothing was changed."
}

# rn_legacy_lease_check: the lease of a release (lease/<stage>.json in the runner bucket), read when the stage has no deploy lock: a build such a setup started
# with the same inputs is attached to (or finished from), one of other inputs that is running stops this run; anything else is no lock.
rn_legacy_lease_check() {
  local l_commit l_digest l_build l_owner l_action status same=0
  [ "$RN_EXISTS" = 1 ] && [ -n "$RN_BUCKET" ] || return 0
  if aws_run s3 cp "s3://$RN_BUCKET/lease/$STAGE.json" -; then
    RN_LEASE_FLAT=$(printf '%s' "$AWS_OUT" | json_flat)
  elif aws_missing; then
    return 0
  else
    setup_exit 6 "could not read the lease of the stage from s3://$RN_BUCKET/lease/$STAGE.json: ${AWS_ERR:-no answer}" "Nothing was changed. Run $(rn_retry_command) again in a minute."
  fi
  l_commit=$(cl_flat_get "$RN_LEASE_FLAT" sourceCommit)
  l_digest=$(cl_flat_get "$RN_LEASE_FLAT" configDigest)
  l_build=$(cl_flat_get "$RN_LEASE_FLAT" buildId)
  l_owner=$(cl_flat_get "$RN_LEASE_FLAT" owner)
  l_action=$(cl_flat_get "$RN_LEASE_FLAT" action)
  if [ "$(rn_first12 "$l_commit")" = "$(rn_first12 "$SRC_COMMIT")" ] && [ "$(rn_first12 "$l_digest")" = "$(rn_first12 "$ACCT_DIGEST")" ] \
      && [ "${l_action:-deploy}" = "${RN_ACTION:-deploy}" ] && [ -z "$SETUP_EXPLICIT_LINES" ]; then
    same=1
  fi
  [ -n "$l_build" ] || return 0
  status=$(rn_build_status "$l_build") || setup_exit 6 "could not look at the build $l_build that the lease of stage $STAGE records" \
    "The build is not affected. Run ./setup.sh again in a minute."
  case $status in
    IN_PROGRESS)
      if [ "$same" = 1 ]; then RN_MODE=attach; RN_BUILD_ID=$l_build; RN_LOCK_LEGACY=1; return 0; fi
      setup_exit 7 "another setup is running: build $l_build for source commit $(rn_first12 "$l_commit") (started by $l_owner, a setup of an earlier release)" \
        "It may be your own earlier setup. It is not the same source or account file as this run, so setup does not start a second build. Wait for it, or follow it with: ./setup.sh --status" ;;
    SUCCEEDED)
      if [ "$same" = 1 ]; then RN_MODE=finish; RN_BUILD_ID=$l_build; RN_LOCK_LEGACY=1; return 0; fi ;;
  esac
  log_line "the lease of stage $STAGE of an earlier release recorded build $l_build (${status:-unknown}); it is stale"
  return 0
}

# rn_lock_build_line: RN_LOCK_LINE is "<build id><TAB><status><TAB><phase>" of the build the deploy lock of the stage records (without a lock: the lease of an earlier release),
# "none<TAB>HELD<TAB>" for a lock that records no build yet and is not stale (a setup is about to start one), empty when there is neither; returns 1 when a read failed
# (AWS_ERR; RN_LOCK_WHAT names what could not be read). status.sh (status_lease_build) and teardown.sh (td_busy) read it, so both see a setup that is running and
# teardown never deletes under it.
RN_LOCK_LINE=""
RN_LOCK_WHAT=""
rn_lock_build_line() {
  local build="" started_at
  RN_LOCK_LINE=""
  RN_LOCK_WHAT="the deploy lock $(rn_lock_name)"
  rn_lock_read || return 1
  if [ -n "$RN_LOCK_TEXT" ]; then
    build=$(rn_lock_get build)
    if [ -z "$build" ]; then
      started_at=$(rn_epoch_of "$(rn_lock_get started)") || started_at=0
      [ $(($(setup_epoch) - started_at)) -gt "$RN_LOCK_STALE_SECONDS" ] || RN_LOCK_LINE=$(printf 'none\tHELD\t')
      return 0
    fi
  elif [ "$RN_EXISTS" = 1 ] && [ -n "$RN_BUCKET" ]; then
    RN_LOCK_WHAT="the lease of stage $STAGE that an earlier release left in the runner bucket (s3://$RN_BUCKET/lease/$STAGE.json)"
    if aws_run s3 cp "s3://$RN_BUCKET/lease/$STAGE.json" -; then
      build=$(printf '%s' "$AWS_OUT" | json_flat | awk -F '\t' '$1 == "buildId" { print $2; exit }')
    elif ! aws_missing; then
      return 1
    fi
  fi
  [ -n "$build" ] || return 0
  if aws_run codebuild batch-get-builds --ids "$build" --query 'builds[0].[buildStatus,currentPhase]' --output text; then
    RN_LOCK_LINE=$(printf '%s\t%s' "$build" "$AWS_OUT")
  else
    RN_LOCK_LINE=$(printf '%s\tunknown\t' "$build")
  fi
}

# rn_lock_replace_stale: the stale lock preflight read is deleted when it is still that lock. A lock that changed since then belongs to a setup that came in between: it is left,
# and the create that follows fails and is judged again.
rn_lock_replace_stale() {
  rn_lock_read || return 0
  [ -n "$RN_LOCK_TEXT" ] && [ "$RN_LOCK_TEXT" = "$RN_LOCK_SEEN" ] || return 0
  if rn_lock_delete seen || aws_missing; then
    log_line "replaced the stale deploy lock: ${RN_LOCK_STALE:-stale}"
  fi
  return 0
}

# rn_lease_take: takes the deploy lock, right after the confirmation and before the runner is installed or its bucket policy rewritten. The create succeeds only when no lock
# exists; when another setup was faster the lock is read again: a build of the same commit and inputs is attached to (RN_MODE attach or finish), a stale lock is replaced once
# more, and anything else is exit 7 naming the holder. A lock without a build is stale only by the rules of rn_lease_check, so two setups that start at the same moment never
# both deploy. From here until the build is recorded, Ctrl-C ends the run through rn_lock_interrupted. Two stretches have no handler for INT and TERM:
# inside that span, from the end of rn_follow for the build that prints the bootstrap template to the start of the build of the stage; and after it, from the
# record of the started build until rn_follow sets its own handler (rn_lease_record). There the signal ends the run by itself (status 130 for Ctrl-C, no
# "Stopped" line), and rn_lock_on_exit gives the lock back in the first and leaves it to the build in the second. A hang-up has a handler in every stretch
# from before the create on (rn_lock_hangup); only the look for active runs puts its own in its place (full_runs_gate of full.sh).
# [route]: runner (the default) or local; the local route
# (--build-on local) takes the lock the same way, gives deploy.sh HAMH_DEPLOY_LOCK_TOKEN=$RN_LOCK_TOKEN, renews the lock while the deploy prints and releases it when the
# deploy has ended (full_local_lock_check, full_local_flow, full_local_lock_refresh and full_local_interrupted of full.sh).
rn_lease_take() {
  local tries=0
  [ "$RN_LOCK_HELD" != 1 ] || return 0
  case $RN_MODE in attach|finish) return 0 ;; esac
  RN_LOCK_TOKEN=$(rn_lock_token_new)
  RN_LOCK_STARTED=$(setup_now)
  RN_LOCK_ROUTE=${1:-runner}
  RN_LOCK_PARTIES=""
  RN_LOCK_AT=$SECONDS
  # An update of the commit the stage already runs builds only the client and changes nothing on the stage, so its lock does not close the stage to new runs
  RN_LOCK_DEPLOYS=""
  [ "${SETUP_CLIENT_ONLY:-0}" != 1 ] || RN_LOCK_DEPLOYS=no
  # The lock this run takes lets the stage start runs when the run was given --allow-new-runs; a lock it adopts in the loop below says so itself (rn_lock_adopt)
  RN_LOCK_STARTS=""
  [ "${ALLOW_NEW_RUNS:-0}" != 1 ] || RN_LOCK_STARTS=yes
  # issue 1247: the same for --allow-active-runs and the line active=yes
  RN_LOCK_ACTIVE=""
  [ "${ALLOW_ACTIVE_RUNS:-0}" != 1 ] || RN_LOCK_ACTIVE=yes
  while :; do
    tries=$((tries + 1))
    [ "$RN_MODE" != stale ] || rn_lock_replace_stale
    # Whichever way this run ends, a lock without a build goes back (rn_lock_on_exit). The handler and the mark stand before the create: a signal in the
    # moments after the account took the write ended the run with the lock left and nothing said (RN_LOCK_MAYBE above). A hang-up gets a handler of its own
    # at the same moment (rn_lock_hangup): after a closed terminal bash 5.2 ends without running its EXIT handler.
    RN_LOCK_MAYBE=1
    trap rn_lock_on_exit EXIT
    # shellcheck disable=SC2064  # the variable holds the handler's command; its text is read now on purpose
    trap "$RN_LOCK_HANGUP_TRAP" HUP
    if rn_lock_put "$(rn_lock_value "")" take; then
      # issue 1329, part c: the copy in the lock item comes right after the create, before anything else; a copy that failed gives the lock back and refuses
      if [ "$RN_ITEM_OK" != 1 ]; then
        rn_lock_take_undo
        AWS_ERR=$RN_ITEM_ERR
        rn_fail_before_build "could not write the deploy lock item of $(rn_lock_table) after taking the deploy lock $(rn_lock_name) of stage $STAGE, so the lock was given back"
      fi
      RN_LOCK_HELD=1
      RN_LOCK_MAYBE=0
      RN_LOCK_OPEN=0
      [ "$RN_LOCK_DEPLOYS" != no ] || RN_LOCK_OPEN=1
      # shellcheck disable=SC2064  # the variable holds the handler's command; its text is read now on purpose
      trap "$RN_LOCK_INTERRUPTED_TRAP" INT TERM
      log_line "took the deploy lock $(rn_lock_name) for commit $SRC_COMMIT"
      return 0
    fi
    # the create was answered with an error: this run made no lock, and the two handlers go as they came
    RN_LOCK_MAYBE=0
    trap - EXIT
    trap - HUP
    case $AWS_ERR in
      *ParameterAlreadyExists*)
        rn_lease_check
        case $RN_MODE in attach|finish) return 0 ;; esac
        [ "$tries" -lt 2 ] || { rn_lock_read || true; rn_lock_held_exit "another setup took it a moment ago"; } ;;
      *) rn_fail_before_build "could not take the deploy lock $(rn_lock_name) of stage $STAGE" ;;
    esac
  done
}

# rn_lease_take_soft: takes the deploy lock for the removal of a runner that an earlier setup left behind (a run without a build of its own: `./setup.sh --full` on a deployed
# stage, an update that installs the client it downloaded earlier; A4.4). One try and no exit: 0 when this run holds the lock now, 1 with RN_BLOCKED_WHY when another setup
# holds it or it cannot be written. A stale lock that preflight read is replaced first.
rn_lease_take_soft() {
  [ "$RN_LOCK_HELD" != 1 ] || return 0
  RN_LOCK_TOKEN=$(rn_lock_token_new)
  RN_LOCK_STARTED=$(setup_now)
  RN_LOCK_ROUTE=runner
  RN_LOCK_PARTIES=""
  # The removal of a runner changes nothing on the stage
  RN_LOCK_DEPLOYS=no
  # A lock of this run's own, so its line is this run's option
  RN_LOCK_STARTS=""
  [ "${ALLOW_NEW_RUNS:-0}" != 1 ] || RN_LOCK_STARTS=yes
  RN_LOCK_ACTIVE=""
  [ "${ALLOW_ACTIVE_RUNS:-0}" != 1 ] || RN_LOCK_ACTIVE=yes
  [ "$RN_MODE" != stale ] || rn_lock_replace_stale
  # the two handlers and the mark stand before the create, as in rn_lease_take
  RN_LOCK_MAYBE=1
  trap rn_lock_on_exit EXIT
  # shellcheck disable=SC2064  # the variable holds the handler's command; its text is read now on purpose
  trap "$RN_LOCK_HANGUP_TRAP" HUP
  if rn_lock_put "$(rn_lock_value "")" take; then
    if [ "$RN_ITEM_OK" != 1 ]; then
      # issue 1329, part c: the copy in the lock item failed right after the create: the lock goes back and this run holds none
      rn_lock_take_undo
      RN_BLOCKED_FAILED=1
      RN_BLOCKED_WHY="the deploy lock item of $(rn_lock_table) could not be written after the deploy lock $(rn_lock_name) was taken (${RN_ITEM_ERR:-no answer}), so the lock was given back"
      RN_LOCK_TOKEN=""
      return 1
    fi
    RN_LOCK_HELD=1
    RN_LOCK_MAYBE=0
    RN_LOCK_OPEN=1
    log_line "took the deploy lock $(rn_lock_name) to remove the runner an earlier setup left"
    return 0
  fi
  RN_LOCK_MAYBE=0
  trap - EXIT
  trap - HUP
  case $AWS_ERR in
    *ParameterAlreadyExists*)
      rn_lock_read || true
      RN_BLOCKED_FAILED=0
      RN_BLOCKED_WHY="another setup holds the deploy lock $(rn_lock_name) ($(rn_lock_holder_text))" ;;
    *) RN_BLOCKED_FAILED=1; RN_BLOCKED_WHY="the deploy lock $(rn_lock_name) could not be taken (${AWS_ERR:-no answer})" ;;
  esac
  RN_LOCK_TOKEN=""
  return 1
}

# rn_lock_sync: before this run writes its lock again, RN_LOCK_PARTIES becomes the `parties` line of that write: the other setups at work that the lock names now, then this
# run with the time of the write (RN_LOCK_STARTED). It is empty for a setup that is alone under its lock: such a lock has no `parties` line. A read that fails, or a lock that
# is not this run's, keeps what was known.
rn_lock_sync() {
  rn_lock_read || return 0
  [ -n "$RN_LOCK_TEXT" ] && [ "$(rn_lock_get token)" = "$RN_LOCK_TOKEN" ] || return 0
  # Another setup under this lock saw the build succeed first and wrote deploys=no; this write must not take it back
  if [ "$(rn_lock_get deploys)" = no ]; then
    RN_LOCK_DEPLOYS=no
    RN_LOCK_OPEN=1
  fi
  # The line starts=yes of the lock is kept by every setup that writes it again, and no write of this run adds it to a lock it adopted without it
  [ "$(rn_lock_get starts)" != yes ] || RN_LOCK_STARTS=yes
  # issue 1247: so is the line active=yes
  [ "$(rn_lock_get active)" != yes ] || RN_LOCK_ACTIVE=yes
  RN_LOCK_PARTIES=""
  if rn_lock_others; then RN_LOCK_PARTIES="$RN_LOCK_OTHERS,$(uname -n):$$@$RN_LOCK_STARTED"; fi
  return 0
}

# rn_lock_renew: this run writes a new start time into its lock (with the build it records and the setups that share it, rn_lock_sync), so that the lock does not count as
# stale while the run still downloads and installs the client and removes the runner (A4.4). A lease of an earlier release has no renewal.
# While other setups share the lock, a write of one of them in the same moment can replace this write and drop this run's entry:
# the lock is read back after a pause, and this run writes itself in again when its entry is gone, three writes at most, so that the other setup never ends believing
# it is alone and removes the runner this run still downloads its client from.
rn_lock_renew() {
  local tries=0
  [ "$RN_LOCK_HELD" = 1 ] && [ "$RN_LOCK_LEGACY" != 1 ] || return 0
  while :; do
    RN_LOCK_STARTED=$(setup_now)
    RN_LOCK_AT=$SECONDS
    rn_lock_sync
    if ! rn_lock_put "$(rn_lock_value "${RN_LOCK_BUILD:-$RN_BUILD_ID}")"; then
      log_line "could not renew the deploy lock: ${AWS_ERR:-no answer}"
      return 0
    fi
    [ "$RN_LOCK_DEPLOYS" != no ] || RN_LOCK_OPEN=1
    [ -n "$RN_LOCK_PARTIES" ] || return 0
    tries=$((tries + 1))
    [ "$tries" -lt 3 ] || return 0
    rn_lock_settle
    rn_lock_read || return 0
    [ -n "$RN_LOCK_TEXT" ] && [ "$(rn_lock_get token)" = "$RN_LOCK_TOKEN" ] || return 0
    rn_lock_names_me && return 0
    log_line "a write of another setup at the same moment dropped this run's entry from the deploy lock; writing it again"
  done
}

# rn_lock_closes: 0 while the lock this run holds closes the stage to new runs as far as this run knows: it says neither deploys=no (RN_LOCK_OPEN) nor starts=yes.
# The
# sentences that say "the stage starts no new runs" ask it first.
rn_lock_closes() {
  [ "$RN_LOCK_OPEN" != 1 ] && [ "$RN_LOCK_STARTS" != yes ]
}

# rn_lock_kept_open: 0 while the lock this run holds carries the line starts=yes: the stage started runs under it all the time, also while the
# build deployed. The sentences that say what the stage does once the deploy of the build has finished and once the build
# has succeeded (rn_lock_stays_said) ask it first: under such a lock "the stage starts runs again" would name a stop that did not happen.
rn_lock_kept_open() {
  [ "$RN_LOCK_STARTS" = yes ]
}

# rn_lock_open: CodeBuild says that the build of the lock has succeeded, so nothing changes the stage any more: this run writes its lock with the line deploys=no, and
# the stage starts runs again. A write that failed leaves a lock that still closes the stage: it is said here and made again with the next renewal of this run.
rn_lock_open() {
  RN_LOCK_DEPLOYS=no
  rn_lock_renew
  [ "$RN_LOCK_HELD" != 1 ] || [ "$RN_LOCK_LEGACY" = 1 ] || [ "$RN_LOCK_OPEN" = 1 ] || {
    if rn_lock_closes; then
      warn "could not write the deploy lock $(rn_lock_name) to say that the build has succeeded (${AWS_ERR:-no answer}). The stage starts no new runs until this run ends, or until $((RN_LOCK_STALE_SECONDS / 60)) minutes after the last write of the lock."
    else
      warn "could not write the deploy lock $(rn_lock_name) to say that the build has succeeded (${AWS_ERR:-no answer}). The lock says starts=yes (--allow-new-runs), so the stage keeps starting runs."
    fi
  }
}

# rn_lock_see_open: 0 when the lock in the account is this run's and says deploys=no; the run then knows the
# stage is open (RN_LOCK_OPEN) and keeps the line in its own writes (RN_LOCK_DEPLOYS). A read that fails, a lock of another token and a lock without the line change nothing.
rn_lock_see_open() {
  [ "$RN_LOCK_HELD" = 1 ] && [ "$RN_LOCK_LEGACY" != 1 ] || return 1
  [ "$RN_LOCK_OPEN" != 1 ] || return 0
  rn_lock_read || return 1
  [ -n "$RN_LOCK_TEXT" ] && [ "$(rn_lock_get token)" = "$RN_LOCK_TOKEN" ] && [ "$(rn_lock_get deploys)" = no ] || return 1
  RN_LOCK_DEPLOYS=no
  RN_LOCK_OPEN=1
}

# rn_lock_join: this run follows the build of another setup of the same commit and inputs (RN_MODE attach or finish) and shares its lock. It writes itself into the lock,
# whose `parties` line then names both setups, so that the one that ends first leaves the runner and the lock to the other (rn_remove_blocked, rn_lease_release). When the
# setup that took the lock is no longer at work, this run is alone under it.
rn_lock_join() { rn_lock_renew; }

# rn_lock_keep: while this run follows the build of the lock it writes the lock again every HAMH_SETUP_LOCK_REFRESH_SECONDS seconds (600 by default), so that a setup that
# shares the lock, or joins the build later, finds this one at work also when the build runs for longer than 30 minutes. The build that prints the CDK bootstrap template is
# not the build of the lock.
rn_lock_keep() {
  [ "$RN_LOCK_HELD" = 1 ] && [ "${RN_ACTION:-deploy}" = deploy ] || return 0
  [ $((SECONDS - RN_LOCK_AT)) -ge "$(setup_number "${HAMH_SETUP_LOCK_REFRESH_SECONDS:-600}" 600)" ] || return 0
  rn_lock_renew
}

# rn_lock_verify: just before the build starts, the lock is still this run's. A setup that replaced a stale lock at the same moment as this one would otherwise run beside it.
rn_lock_verify() {
  [ "$RN_LOCK_HELD" = 1 ] && [ "$RN_LOCK_LEGACY" != 1 ] || return 0
  rn_lock_read || rn_fail_before_build "could not read the deploy lock $(rn_lock_name) before the build"
  [ "$(rn_lock_get token)" != "$RN_LOCK_TOKEN" ] || return 0
  RN_LOCK_HELD=0
  trap - INT TERM
  [ -n "$RN_LOCK_TEXT" ] || setup_exit 7 "the deploy lock $(rn_lock_name) of this run was removed by someone else before its build started" \
    "This run starts no build, so it cannot race another deploy. Run $(rn_retry_command) again. The stage is unchanged."
  rn_lock_held_exit "another setup took it while this run prepared its build, so this run starts no build"
}

# rn_lease_record: the lock now names the build. The handler of the lock ends here: from the record until rn_follow sets its own, a signal ends the run by
# itself and rn_lock_on_exit leaves the lock to the build. A run that is stopping
# (rn_lock_interrupted records a build that had just started) keeps ignoring the signals.
rn_lease_record() {
  [ "$SETUP_STOPPING" = 1 ] || trap - INT TERM
  [ "$RN_LOCK_HELD" = 1 ] && [ "$RN_LOCK_LEGACY" != 1 ] || return 0
  rn_lock_sync
  rn_lock_put "$(rn_lock_value "$RN_BUILD_ID")" ||
    warn "could not record the build in the deploy lock: ${AWS_ERR:-no answer}. A later run still finds the build: it carries the token of the lock."
}

# rn_lock_mark <mark>: the lock stays, with its build and a mark the next run reads (deploy-interrupted: the build ended while it was changing the stage).
rn_lock_mark() {
  [ "$RN_LOCK_HELD" = 1 ] && [ "$RN_LOCK_LEGACY" != 1 ] || return 0
  rn_lock_sync
  rn_lock_put "$(rn_lock_value "$RN_BUILD_ID" "$1")" ||
    warn "could not mark the deploy lock: ${AWS_ERR:-no answer}"
}

# rn_lock_leave: another setup that follows the same build is still at work under this run's lock (RN_LOCK_OTHERS, of the lock just read): the lock stays for it. This run
# takes itself out: the lock then names the setup that wrote it last as its holder, with that setup's time, and keeps its other lines.
rn_lock_leave() {
  local entry at best=-1 last="" text
  while IFS= read -r entry; do
    [ -n "$entry" ] || continue
    at=$(rn_epoch_of "${entry##*@}") || at=0
    if [ "$at" -gt "$best" ]; then best=$at; last=$entry; fi
  done <<<"$(printf '%s\n' "$RN_LOCK_OTHERS" | tr ',' '\n')"
  text=$(printf '%s\n' "$RN_LOCK_TEXT" | awk -v holder="${last%@*}" -v started="${last##*@}" '
    index($0, "holder=") == 1 { print "holder=" holder; next }
    index($0, "started=") == 1 { print "started=" started; next }
    index($0, "parties=") == 1 { next }
    { print }')
  [ "$RN_LOCK_OTHERS" = "$last" ] || text="$text
parties=$RN_LOCK_OTHERS"
  if rn_lock_put "$text"; then
    RN_LOCK_LEFT=1
    log_line "left the deploy lock $(rn_lock_name) to the setup ${last%@*}, which follows the same build"
    return 0
  fi
  log_line "could not write the deploy lock for the setup ${last%@*}, which follows the same build: ${AWS_ERR:-no answer}"
  return 1
}

# rn_lock_left_back: this run has left the shared lock to another setup (rn_lock_leave), and that setup may have ended at the same moment and left the lock to this
# run. After a pause the lock is read again: 0 when it is still this build's lock and names this run as its holder with no other setup at work, so this run is the last
# one under it and removes the runner.
rn_lock_left_back() {
  rn_lock_settle
  rn_lock_read || return 1
  [ -n "$RN_LOCK_TEXT" ] && [ "$(rn_lock_get token)" = "$RN_LOCK_TOKEN" ] || return 1
  [ "$(rn_lock_get holder)" = "$(uname -n):$$" ] || return 1
  ! rn_lock_others
}

# rn_lock_take_out: a run that stops following a build takes itself out of the lock while another setup that follows the same build is still at work under it, so
# that setup removes the runner when it ends and nobody waits 30 minutes for this run's entry to age. 0 when it did; alone under the lock this run keeps it
# (the next run attaches to the build by its token), and a write that fails (a lapsed sign-in) leaves the entry to age.
rn_lock_take_out() {
  [ "$RN_LOCK_HELD" = 1 ] && [ "$RN_LOCK_LEGACY" != 1 ] && [ "${RN_ACTION:-deploy}" = deploy ] || return 1
  rn_lock_read || return 1
  [ -n "$RN_LOCK_TEXT" ] && [ "$(rn_lock_get token)" = "$RN_LOCK_TOKEN" ] || return 1
  rn_lock_others || return 1
  rn_lock_leave || return 1
  RN_LOCK_HELD=0
}

# rn_lease_release [quiet]: gives the lock back, only when it is still this run's (the token decides). While another setup that follows the same build is still at work under it, the
# lock is not deleted: this run takes itself out of it (rn_lock_leave). The lease of an earlier release that this run attached through goes the same way as the lock.
# The stage's API service starts no new runs while the lock is there, so a lock that stays is said. RN_RELEASE (above) keeps what happened, and the function returns
# 1 when the lock stays although this run meant to give it back (`kept`: the read that checks the token, or the delete, failed). Nothing says "released" without a delete
# that went through (rn_release_said). A lock that stays is said here as a warning (rn_release_kept); with `quiet` the caller says it, under its own message.
# Issue 1134: RN_RELEASE_LAST=1 (set by rn_release_end for one call) says that this run's removal guard found another setup at work under the lock. When the read of
# the release then finds this run alone under its lock (the other setup has left it to this run since), this run is the last one: the lock stays held and is not
# deleted, RN_RELEASE is `last`, and the caller removes the runner and calls the release again. The decision is made on the same read that would delete the lock.
rn_lease_release() {
  local last=${RN_RELEASE_LAST:-0}
  RN_RELEASE_LAST=0
  RN_RELEASE=none
  RN_RELEASE_ERR=""
  RN_RELEASE_HINT=""
  if [ "$RN_LOCK_LEGACY" = 1 ]; then
    RN_LOCK_LEGACY=0
    [ -z "$RN_BUCKET" ] || aws_run s3api delete-object --bucket "$RN_BUCKET" --key "lease/$STAGE.json" || true
  fi
  [ "$RN_LOCK_HELD" = 1 ] || return 0
  # RN_LOCK_HELD stays 1 until the outcome is known: a run that a second signal ends in the middle of these calls still gives its lock back as it ends (rn_lock_on_exit)
  if ! rn_lock_read; then
    rn_release_failed "${1:-}"
  elif [ -z "$RN_LOCK_TEXT" ]; then
    RN_RELEASE=released
  elif [ "$(rn_lock_get token)" != "$RN_LOCK_TOKEN" ]; then
    RN_RELEASE=other
  elif rn_lock_others; then
    # the lock stays for the other setup, also when this run could not take itself out of it: its entry then ages
    rn_lock_leave || true
    RN_RELEASE=shared
  elif [ "$last" = 1 ]; then
    RN_RELEASE=last
    return 0
  elif rn_lock_delete || aws_missing; then
    RN_RELEASE=released
  else
    rn_release_failed "${1:-}"
  fi
  RN_LOCK_HELD=0
  [ "$RN_RELEASE" != kept ]
}

# rn_release_failed [quiet]: the lock could not be given back; the AWS call that just failed says why.
rn_release_failed() {
  RN_RELEASE=kept
  RN_RELEASE_ERR=${AWS_ERR:-no answer}
  RN_RELEASE_HINT=$(rn_aws_hint)
  log_line "could not release the deploy lock $(rn_lock_name): $RN_RELEASE_ERR"
  [ "${1:-}" = quiet ] || rn_release_kept warn
}

# rn_release_kept <warn|detail>: the lines of a lock that stays (RN_RELEASE kept): why, what the stage does with new runs meanwhile, and how the lock goes. The delete
# command is for an account in which no other setup or deploy of the stage is at work: after a read that failed, this run cannot tell whose lock is there.
rn_release_kept() {
  local out=$1 name
  name=$(rn_lock_name)
  "$out" "The deploy lock $name could not be released: $RN_RELEASE_ERR"
  [ -z "$RN_RELEASE_HINT" ] || "$out" "$RN_RELEASE_HINT"
  if [ "$RN_LOCK_OPEN" = 1 ]; then
    "$out" "It stays in your account. It says deploys=no, so the stage keeps starting runs, and the next setup replaces it."
    return 0
  fi
  if rn_lock_closes; then
    "$out" "It stays in your account, so the stage starts no new runs until $((RN_LOCK_STALE_SECONDS / 60)) minutes after its last write."
  else
    "$out" "It stays in your account. It says starts=yes (--allow-new-runs), so the stage keeps starting runs."
  fi
  "$out" "To remove it sooner, run $(rn_retry_command) again on this machine. Or, when no other setup or deploy of the stage is running, delete it:  $(rn_lock_item_delete_command)  and then  aws ssm delete-parameter --name $name"
}

# rn_release_said [words]: what became of this run's lock at the last rn_lease_release, as detail lines under the caller's message. "Released" is said only for a lock that
# is gone; [words] go between "is released" and the full stop.
rn_release_said() {
  case $RN_RELEASE in
    released) detail "The deploy lock of the stage is released${1:-}." ;;
    shared) detail "The deploy lock stays with the other setup that follows the same build." ;;
    other) detail "The deploy lock of the stage belongs to another setup by now and is left alone." ;;
    kept) rn_release_kept detail ;;
  esac
}

# rn_lock_on_exit: the EXIT handler of a run that took the deploy lock. The stage's API service starts no new runs
# while the lock is there, so a run that ends while it holds the lock, with no build of the lock recorded or under way, gives the lock back whichever way it ends (a step
# that failed before the build, a signal that nothing handles, a closed terminal) and says what became of it. The lock stays when it records a build (the next run attaches
# to that build or finishes from it), when a start-build call was under way (RN_STARTING: the build may have started, and it carries the token; the handler
# writes one line about that to the log of the run, and to the screen after a hang-up) and while scripts/deploy.sh
# of the local route runs under it (RN_LOCK_BUSY). The handler never calls exit, so the exit code of the run, or the signal that ended it, stays what it was.
# From its first line the handler takes no INT, TERM or HUP, and its calls carry the time limits of a stop (SETUP_STOPPING of lib.sh): a further Ctrl-C ended
# bash in the middle of the release, after the handler had taken itself off, and the lock stayed without a build.
rn_lock_on_exit() {
  trap '' INT TERM HUP
  SETUP_STOPPING=1
  trap - EXIT
  [ "$RN_LOCK_HELD" = 1 ] || [ "$RN_LOCK_MAYBE" != 1 ] || rn_lock_maybe_held
  [ "$RN_LOCK_HELD" = 1 ] && [ "$RN_LOCK_LEGACY" != 1 ] || return 0
  if [ "$RN_STARTING" = 1 ]; then
    # The lock stays for a build of the stage whose start was under way. One line in the log of the run says so and what to do next: after a
    # closed terminal nothing else tells later why the lock is there. After a hang-up the same line goes to the screen, for a terminal that is still
    # there (FUNCNAME[1]: the lock's handler for a hang-up called this function); after Ctrl-C or a TERM signal rn_lock_interrupted has said it.
    local kept
    kept="This run ended while it started the build of the stage. The build may have started. The deploy lock stays, so the next run finds that build and attaches to it instead of starting a second one. Run $(rn_retry_command) again to go on."
    log_line "$kept"
    [ "${FUNCNAME[1]:-}" != rn_lock_hangup ] || detail "$kept"
  fi
  [ -z "$RN_LOCK_BUILD" ] && [ "$RN_STARTING" != 1 ] && [ "$RN_LOCK_BUSY" != 1 ] || return 0
  rn_lease_release quiet
  rn_release_said
  log_line "the run ended while it held the deploy lock without a build: $RN_RELEASE"
  return 0
}

# rn_lock_hangup: the handler for a hang-up (HUP) of a run that took the deploy lock; rn_lease_take and rn_lease_take_soft set it beside rn_lock_on_exit, before
# the create of the lock. A closed terminal sends two hang-ups a moment apart: the terminal's shell hangs up its jobs, and the kernel hangs up the foreground
# group when that shell ends. The shell of a command substitution that waits for a program sends a hang-up on to the whole process group as well. Bash 5.2
# from its patch 14 on ends at once at a second terminating signal that comes while it handles the first, before its EXIT handler has run: the lock then
# stayed without a build, and nothing said so. A hang-up that has a handler never takes that way out of bash: a second one runs this handler once
# more at the most, and finds the signal ignored. The handler takes no further HUP, INT or TERM, takes the EXIT handler off and does what that handler
# does at every end: rn_lock_on_exit gives back a lock without a build and leaves a lock to the build it records. Then it puts HUP back to its default
# and sends itself a hang-up, so setup ends by the signal as it does without a handler, and a shell shows status 129; the exit behind it is for a
# hang-up that does not end the shell. The handler makes the release itself and does not leave it to the EXIT handler: a hang-up can become due in the
# moment another end has just started the EXIT handler (Ctrl-C or a TERM signal where setup has no handler for them, and the hang-up a moment later).
# Bash runs the traps that are due before the EXIT handler's first line, an exit there ends the EXIT handler that was in progress, and bash starts
# no EXIT handler a second time: with a handler that only ended the run, the lock stayed in 40 of 100 runs with a hang-up 1 ms after Ctrl-C between
# the two builds. The trap is set with the text RN_LOCK_HANGUP_TRAP (above), never with this function's name alone. A setup that was started with HUP
# ignored (nohup, a detached job) keeps ignoring it: bash cannot set a handler for a signal that was ignored when it started, and says nothing about it.
rn_lock_hangup() {
  trap '' HUP INT TERM
  trap - EXIT
  rn_lock_on_exit
  trap - HUP
  kill -HUP $$
  exit 129
}

# rn_lock_maybe_held: the run ends while the create of its lock was under way (RN_LOCK_MAYBE). The lock is read once. When it carries this run's token, the account
# took the write and this run holds the lock after all: rn_lock_on_exit goes on and gives it back like any lock without a build (rn_lease_release checks the
# token once more before its delete). No lock, and a lock with another token, are not this run's: they are left as they are and nothing is said. A read that
# fails is said, because a lock of this run may then be in the account, with the way to remove it.
rn_lock_maybe_held() {
  RN_LOCK_MAYBE=0
  if ! rn_lock_read; then
    log_line "the run ended while it created the deploy lock, and the lock could not be read: ${AWS_ERR:-no answer}"
    warn "This run was creating the deploy lock $(rn_lock_name) when it ended, and it could not read whether the lock is there: ${AWS_ERR:-no answer}"
    warn "If it is, the stage starts no new runs until $((RN_LOCK_STALE_SECONDS / 60)) minutes after that write. To remove it sooner, run $(rn_retry_command) again on this machine."
    return 0
  fi
  [ -n "$RN_LOCK_TEXT" ] && [ "$(rn_lock_get token)" = "$RN_LOCK_TOKEN" ] || return 0
  RN_LOCK_HELD=1
}

# rn_lock_interrupted: Ctrl-C between taking the lock and recording the build. A start-build that was under way may have started the build, so the lock stays and the next run
# finds that build by its token; otherwise the lock is given back. Exit 6 either way. No further INT, TERM or HUP is taken from the first line on (SETUP_STOPPING
# of lib.sh): with INT back at its default a second Ctrl-C ended the run before it had given the lock back and said its lines.
rn_lock_interrupted() {
  trap '' INT TERM HUP
  SETUP_STOPPING=1
  if [ -n "$RN_LOCK_BUILD" ]; then
    rn_lease_record
    rn_stopped_following "you stopped it"
  fi
  err "Stopped before the build was recorded (you stopped it)."
  if [ "$RN_STARTING" = 1 ]; then
    detail "The build may have started. The deploy lock stays, so the next run finds that build and attaches to it instead of starting a second one."
  else
    rn_lease_release quiet
    case ${RT_CONTINUED:-0} in
      # issue 1379: the recovery of the runtimes stack sent continue-update-rollback (full_runtimes_recover), so the stage may not be as it was
      calling) detail "No build of the stage was started. This run was sending continue-update-rollback for the stack $RT_STACK when it was stopped: the call may have reached CloudFormation, so the stack may be rolling back; ./setup.sh --status shows its state." ;;
      called) detail "No build of the stage was started. The stack $RT_STACK was given continue-update-rollback and may still be rolling back; ./setup.sh --status shows its state." ;;
      done) detail "No build of the stage was started. This run's continue-update-rollback rolled the stack $RT_STACK back: it reads UPDATE_ROLLBACK_COMPLETE and holds the stage as it was before the failed update." ;;
      *) detail "No build of the stage was started. The stage is unchanged." ;;
    esac
    if [ "$RN_TEMPLATE_STARTING" = 1 ]; then
      detail "The build that prints the CDK bootstrap template may be running in your AWS account: the call that starts it was under way when this run was stopped."
      detail "That build ends by itself in a few minutes. It holds no deploy lock and changes nothing of the stage, and the next run starts a new one."
      detail "To look at it:  aws codebuild list-builds-for-project --project-name $RN_PROJECT --sort-order DESCENDING"
    fi
    rn_release_said
  fi
  detail "$(rn_runner_now_text)"
  detail "Run $(rn_retry_command) again to go on."
  log_line "stopped before the build was recorded"
  exit 6
}

# rn_runner_now_text: one sentence on the runner as it is now, for the messages of a run that ends early. A runner stack that the look before the confirmation
# found in REVIEW_IN_PROGRESS and that still names no bucket has had no runner installed onto it by this run (rn_install reads the outputs of the stack it made),
# so "stays installed" can be untrue of it: what it holds is read once (rn_stack_in_review as a read, which says nothing and ends nothing), and a stack that
# holds no resource is named as what it is. Any other answer of that read, a count or no count, leaves the sentence as it was.
rn_runner_now_text() {
  if [ "$RUNNER_LEFT" = 1 ]; then
    printf 'The runner could not be removed and is listed above as RETAINED%s.' "${RN_EXPIRES:+; its role can assume the CDK roles until $RN_EXPIRES UTC}"
  elif [ "$RN_EXISTS" = 1 ]; then
    if [ -z "$RN_BUCKET" ] && [ "$RN_RUNNER_STATE" = REVIEW_IN_PROGRESS ]; then
      rn_stack_in_review "$SETUP_RUNNER_STACK" read
      if [ "$RN_REVIEW" = empty ]; then
        printf 'The stack %s was REVIEW_IN_PROGRESS when this run looked at it and holds no resource: no runner is installed.' "$SETUP_RUNNER_STACK"
        return 0
      fi
    fi
    printf 'The runner stack %s stays installed%s.' "$SETUP_RUNNER_STACK" "${RN_EXPIRES:+ (its role can assume the CDK roles until $RN_EXPIRES UTC)}"
  else
    printf 'No runner is installed.'
  fi
}

# rn_aws_hint: one sentence that names the permission or the quota the last failed AWS call ran into (from its error code and text); nothing when it names neither.
rn_aws_hint() {
  local code action
  code=$(aws_error_code)
  case $AWS_ERR in
    *"is not authorized to perform: "*)
      action=${AWS_ERR#*"is not authorized to perform: "}
      action=${action%% *}
      printf 'Your identity (%s) lacks the permission %s.' "${CALLER_ARN:-the caller}" "$action"
      return 0 ;;
  esac
  case $code in
    AccessDenied|AccessDeniedException|UnauthorizedOperation|AuthorizationError|UnauthorizedException)
      printf 'Your identity (%s) was refused (%s): it needs the permission for this call.' "${CALLER_ARN:-the caller}" "$code" ;;
    AccountLimitExceededException)
      printf 'A CodeBuild quota of the account was reached (%s): a new account allows few builds at a time. Wait for other builds to end, or raise the quota in Service Quotas.' "$code" ;;
    *LimitExceeded*|ServiceQuotaExceededException|TooManyRequestsException|ThrottlingException|Throttling)
      printf 'A quota or rate limit of the account was reached (%s). Wait a few minutes, or raise the quota in Service Quotas.' "$code" ;;
    ExpiredToken|ExpiredTokenException|RequestExpired)
      printf 'Your AWS sign-in has run out (%s). Sign in again before you run setup.sh again.' "$code" ;;
  esac
  return 0
}

# rn_fail_before_build <headline>: a step after the confirmation and before the build started failed. Nothing of the stage
# was changed. An update removes the runner this run installed (or lists it RETAINED) and gives the lock back; a first setup keeps its runner for the retry. Exit 5 with the
# cause, the permission or quota it names, and the runner as it is now.
rn_fail_before_build() {
  local why="$1: ${AWS_ERR:-no answer}" hint
  hint=$(rn_aws_hint)
  trap - INT TERM
  log_line "$why"
  err "$why"
  [ -z "$hint" ] || detail "$hint"
  if [ "${FULL_ACTION:-full}" = update ] && [ "$RN_INSTALLED_NOW" = 1 ]; then rn_remove || true; fi
  rn_lease_release
  if [ "${BUILD_ON:-runner}" = local ]; then
    detail "The stage is unchanged: scripts/deploy.sh did not start."
  else
    detail "The stage is unchanged: no build was started."
    detail "$(rn_runner_now_text)"
  fi
  detail "Run $(rn_retry_command) again when the cause is fixed."
  exit 5
}

# rn_read_failed <what>: a read after the build started failed, and the thing is not missing. Exit 6; the lock and the runner stay, so the next run finishes from the
# same build without building again.
rn_read_failed() {
  trap - INT TERM
  log_line "could not read $1: ${AWS_ERR:-no answer}"
  err "could not read $1: ${AWS_ERR:-no answer}"
  detail "Nothing was installed, and the build ${RN_BUILD_ID:-} is not affected."
  case ${AWS_ERR:-} in
    *xpired*|*"Unable to locate credentials"*|*SSO*|*sso*) detail "Your AWS sign-in may have run out. Sign in again before you run setup.sh again." ;;
  esac
  if [ "$RN_LOCK_HELD" = 1 ] && [ -n "$RN_LOCK_BUILD" ]; then
    detail "The deploy lock and the runner stay, so the next run finishes from the same build without building again: run $(rn_retry_command) again."
    rn_lock_stays_said
  else
    # no build of the lock (the build that prints the bootstrap template): a lock this run holds goes back as the run ends (rn_lock_on_exit)
    detail "$(rn_runner_now_text) Run $(rn_retry_command) again."
  fi
  exit 6
}

# rn_lock_stays_said: a run ends and leaves its lock with the build it records. One line says what the stage does with new runs meanwhile. After a build that
# succeeded the lock says deploys=no (full_runner_flow writes it as soon as CodeBuild says so), and the stage starts runs. A lock that could not be written that way, and
# the lock of a build that did not succeed, close the stage until the next run or until 30 minutes after their last write. A build that only makes the client never closed it.
rn_lock_stays_said() {
  if [ "$RN_LOCK_OPEN" = 1 ]; then
    if [ "$RN_FINAL" != SUCCEEDED ] || [ "${SETUP_CLIENT_ONLY:-0}" = 1 ]; then
      :
    elif rn_lock_kept_open; then
      detail "The build has succeeded. The stage kept starting runs while it deployed (--allow-new-runs)."
    else
      detail "The build has succeeded, so the stage starts runs again."
    fi
    return 0
  fi
  if rn_lock_closes; then
    detail "The stage starts no new runs until you run $(rn_retry_command) again, or until $((RN_LOCK_STALE_SECONDS / 60)) minutes after the last write of the deploy lock $(rn_lock_name)."
  else
    detail "The stage keeps starting runs: the deploy lock $(rn_lock_name) says starts=yes (--allow-new-runs)."
  fi
}

# ---- the stage already runs this commit -------------------------------------------------------------------------
# RN_DEPLOYABLE_PATHS is DEPLOYABLE_PATHS of scripts/lib/digests.py (scripts/tests/test_setup_update_runner.py keeps the two equal).
RN_DEPLOYABLE_PATHS="crates infra images engine statemachines schemas fixtures/policy accounts.json"

# rn_target_tree: the SHA-256 that deploy.sh records as /hamh/<stage>/deployed-source-tree for SRC_COMMIT, made with git from this clone as scripts/lib/digests.py source_tree
# makes it ("<path>:<git tree hash, or none>" and a newline for each deployable path, hashed).
rn_target_tree() {
  local path tree
  for path in $RN_DEPLOYABLE_PATHS; do
    tree=$(git -C "$SELF_DIR" rev-parse "$SRC_COMMIT:$path" 2>/dev/null) || tree=none
    printf '%s:%s\n' "$path" "$tree"
  done | setup_sha256
}

# rn_same_deployment: 0 when the stage already runs the target: its record /hamh/<stage>/settings says status=deployed, names this commit or this source tree, the account file
# this update uploads (ACCT_DIGEST) and every explicit setting with the value it has, and every stack of the stage is CREATE_COMPLETE or UPDATE_COMPLETE (STAGE_STACKS of
# pf_stage). The explicit values are in the form the deploy records (pf_canonical), so another spelling of the recorded value is the recorded value; an explicit value of a
# setting the stage does not keep (KEPT no in the registry) has no line in the record and is applied or removed only by a deploy, so it always counts as a change (A4.8).
# With --build-on local the two parameters in which the stage itself names the deployed source tree and account file must be the record's too (rn_live_matches; A4.9).
# --force-deploy (SETUP_FORCE_DEPLOY=1) always deploys. RN_SAME_WHY says why not, for the log.
rn_same_deployment() {
  local rec line name value recorded stack status
  RN_SAME_WHY=""
  if [ "${SETUP_FORCE_DEPLOY:-0}" = 1 ]; then RN_SAME_WHY="--force-deploy"; return 1; fi
  if ! aws_run ssm get-parameter --name "${GEN_ROOT:-/hamh}/$STAGE/settings" --query Parameter.Value --output text; then
    if aws_missing; then RN_SAME_WHY="the stage has no record of its deploy"; else RN_SAME_WHY="the record of the stage could not be read: ${AWS_ERR:-no answer}"; fi
    return 1
  fi
  rec=$AWS_OUT
  [ "$(rn_kv "$rec" status)" = deployed ] || { RN_SAME_WHY="the record of the stage says status $(rn_kv "$rec" status)"; return 1; }
  if [ "$(rn_kv "$rec" commit)" != "$SRC_COMMIT" ] && [ "$(rn_kv "$rec" tree)" != "$(rn_target_tree)" ]; then
    RN_SAME_WHY="the stage runs commit $(rn_kv "$rec" commit)"
    return 1
  fi
  [ "$(rn_kv "$rec" accounts)" = "$ACCT_DIGEST" ] || { RN_SAME_WHY="the stage was deployed from another account file"; return 1; }
  while IFS= read -r line; do
    [ -n "$line" ] || continue
    name=${line%%=*}
    value=${line#*=}
    if [ "$(pf_reg_get "$name" kept)" != yes ]; then
      RN_SAME_WHY="$name is exported and the stage does not keep it: only a deploy applies it"
      return 1
    fi
    recorded=$(rn_kv "$rec" "set.$name")
    if [ "$value" = default ]; then
      [ -z "$recorded" ] || { RN_SAME_WHY="$name returns from $recorded to its default"; return 1; }
    elif [ "$value" != "$recorded" ]; then
      RN_SAME_WHY="$name changes from ${recorded:-its default} to $value"
      return 1
    fi
  done <<EOF
$SETUP_EXPLICIT_LINES
EOF
  # A read that could not tell keeps the shortcut (the plan says so and names --force-deploy).
  pf_unkept_read
  while IFS= read -r name; do
    [ -n "$name" ] && [ "$(pf_unkept_get "$name" state)" = on ] || continue
    RN_SAME_WHY="the stage runs $name=$(pf_unkept_get "$name" value), which it does not keep: only a deploy takes it off"
    return 1
  done <<EOF
$(pf_unkept_names)
EOF
  for stack in network security data packages control orchestration runtimes delivery observability; do
    status=$(printf '%s\n' "${STAGE_STACKS:-}" | awk -F '\t' -v n="hamh-$STAGE-$stack" '$1 == n { print $2; exit }')
    case $status in
      CREATE_COMPLETE|UPDATE_COMPLETE) ;;
      *) RN_SAME_WHY="the stack hamh-$STAGE-$stack is ${status:-not there}"; return 1 ;;
    esac
  done
  if [ "${BUILD_ON:-runner}" = local ]; then
    # The build of the runner route looks at the account again before it skips its deploy (phase_client_only of runner-build.sh). The local route has no build, so the two
    # parameters in which the stage itself names what was deployed are read here (A4.9): a deploy that writes no record (an earlier release) changes them and leaves the
    # record as it was.
    rn_live_matches deployed-source-tree "$(rn_kv "$rec" tree)" || return 1
    rn_live_matches deployment-config-digest "$(rn_kv "$rec" accounts)" || return 1
  fi
  return 0
}

# rn_live_matches <parameter> <value of the record>: 0 when the stage's parameter /hamh/<stage>/<parameter> holds that value; else 1 and RN_SAME_WHY.
rn_live_matches() {
  if ! aws_run ssm get-parameter --name "${GEN_ROOT:-/hamh}/$STAGE/$1" --query Parameter.Value --output text; then
    RN_SAME_WHY="the stage's parameter $1 could not be read (${AWS_ERR:-no answer})"
    return 1
  fi
  [ "$AWS_OUT" != "$2" ] || return 0
  RN_SAME_WHY="the stage's $1 is $(rn_first12 "$AWS_OUT"), and its record names $(rn_first12 "$2"): a deploy changed the stage after the record was written"
  return 1
}

# rn_version_pair <text>: 0 when the text is N.NN, with RN_VP set to the two numbers as one integer (the counter has two digits), else 1.
RN_VP=0
rn_version_pair() {
  local text=$1 major minor
  case $text in
    *[!0-9.]*|''|.*|*.|*.*.*) return 1 ;;
    *.*) ;;
    *) return 1 ;;
  esac
  major=${text%.*}
  minor=${text#*.}
  [ "${#major}" -le 6 ] && [ "${#minor}" = 2 ] || return 1
  RN_VP=$((10#$major * 100 + 10#$minor))
}

# rn_label_plan [deploy]: the release label of an update: what the backend reports now (RN_LABEL_NOW: the stage's label parameter when it names the source tree the
# stage runs, else the VERSION of the stage's record, which is what control-api was compiled with) and this clone's VERSION (RN_LABEL_NEXT). Both are empty when the plan has
# nothing to say (equal versions, or a version this function cannot read). The source tree the stage runs is the target's for an update that deploys nothing, and the one the
# stage's record names for an update that deploys. When the label is newer than this clone's VERSION, an update that deploys nothing never lowers it
# (RN_LABEL_KEEP is 1), and a deploy sets it to the version it deploys (RN_LABEL_LOWER is 1; lower_release_label and write_release_label of scripts/lib/deploy.py).
# RN_LABEL_SAME is the version the backend reports when it equals this clone's VERSION; it is set
# only when that version comes from a release label that names the source tree of the stage's record (`named`). A deploy of a new version writes the record
# (status=deploying, its own tree and version) before it writes its label, so until it ends the label names the earlier tree, and the backend reports the label's version
# or, once the deploy has replaced the API function with a newer version, that version (control-api version.rs reported_version): setup cannot tell which.
# It stays empty there, and when either version cannot be read, so the plan names no label rather than guess. RN_LABEL_NOW and RN_LABEL_NEXT stay empty there too:
# a record at status=deploying whose tree the label does not name gives no version the backend reports, so the plan has no will-report line.
RN_LABEL_NOW=""
RN_LABEL_NEXT=""
RN_LABEL_SAME=""
RN_LABEL_KEEP=0
RN_LABEL_LOWER=0
rn_label_plan() {
  local held now="" named=0 next=${SRC_VERSION_TEXT:-} at_now at_next tree
  RN_LABEL_NOW=""
  RN_LABEL_NEXT=""
  RN_LABEL_SAME=""
  RN_LABEL_KEEP=0
  RN_LABEL_LOWER=0
  rn_version_pair "$next" || return 0
  at_next=$RN_VP
  if [ "${1:-}" = deploy ]; then tree=$(pf_rec_get tree); else tree=$(rn_target_tree); fi
  if [ -n "$tree" ] && aws_run ssm get-parameter --name "${GEN_ROOT:-/hamh}/$STAGE/release-version" --query Parameter.Value --output text; then
    held=$AWS_OUT
    [ "${held#* }" != "$tree" ] || now=${held%% *}
  fi
  if rn_version_pair "$now"; then named=1; else now=$(pf_rec_get version); fi
  [ "$named" = 1 ] || [ "$(pf_rec_get status)" != deploying ] || return 0
  rn_version_pair "$now" || return 0
  at_now=$RN_VP
  if [ "$at_now" = "$at_next" ]; then [ "$named" = 0 ] || RN_LABEL_SAME=$now; return 0; fi
  RN_LABEL_NOW=$now
  RN_LABEL_NEXT=$next
  [ "$at_now" -gt "$at_next" ] || return 0
  if [ "${1:-}" = deploy ]; then RN_LABEL_LOWER=1; else RN_LABEL_KEEP=1; fi
  return 0
}

# rn_same_deployment_check: for an update (full_run calls it before the active-runs check): when the stage already runs the target, the build only makes the client
# (SETUP_CLIENT_ONLY=1: no stage resource changes, so runs on the stage do not stop the update) and the run says so.
rn_same_deployment_check() {
  local runs rec
  SETUP_CLIENT_ONLY=0
  RN_LABEL_NOW=""
  RN_LABEL_NEXT=""
  RN_LABEL_SAME=""
  RN_LABEL_KEEP=0
  RN_LABEL_LOWER=0
  if rn_same_deployment; then
    SETUP_CLIENT_ONLY=1
    rn_label_plan
    # The record names this commit, or another commit with the source tree of this one (a release that changes no file the stage runs): the sentence says which
    rec=$(pf_rec_get commit)
    if [ "$rec" = "$SRC_COMMIT" ]; then
      runs="the stage already runs this commit (its record names this commit, the same account file and the same settings)"
    else
      runs="the stage already runs this source tree (its record names commit $(rn_first12 "$rec"), which has the same source tree as this commit, the same account file and the same settings)"
    fi
    if [ -n "$RN_LABEL_NEXT" ] && [ "$RN_LABEL_KEEP" != 1 ]; then
      # The one thing the update writes to the stage is the release label (a single parameter), and it says so
      say_log "This update builds only the client: $runs, so no stack, image or run changes, only the release label of the backend is written, and active runs do not stop it. --force-deploy deploys anyway."
    else
      say_log "This update builds only the client: $runs, so nothing on the stage changes and active runs do not stop it. --force-deploy deploys anyway."
    fi
  else
    log_line "the update deploys: $RN_SAME_WHY"
    # The deploy writes the label of the version it deploys, also when that is older than the label the stage holds; the plan names the change
    rn_label_plan deploy
  fi
}

# rn_stage_runs_words: what a line after the sentence of rn_same_deployment_check says the stage runs: `the stage already runs this commit`, or `the stage already
# runs this source tree` when the stage's record names another commit and nothing this run saw put this commit there: the update deploys nothing (SETUP_CLIENT_ONLY), or the
# run attached to or read a build that another run started, and did not see whether that build deployed (either way the stage runs the source tree of this commit). A build
# of this run that deployed wrote this commit into the record, and a first setup has no record.
rn_stage_runs_words() {
  local rec
  rec=$(pf_rec_get commit)
  if [ -z "$rec" ] || [ "$rec" = "$SRC_COMMIT" ]; then
    printf 'the stage already runs this commit'
    return 0
  fi
  case ${SETUP_CLIENT_ONLY:-0}:${RN_MODE:-new} in
    1:*|*:attach|*:finish) printf 'the stage already runs this source tree' ;;
    *) printf 'the stage already runs this commit' ;;
  esac
}

# ---- the build -----------------------------------------------------------------------------------------------------

# rn_start [nolease]: starts the build of RN_ACTION. The build of the bootstrap template takes no lease: it is repeatable and writes one object named by its hash.
rn_start() {
  local over nolease=${1:-} hint _over
  local -a extra=()
  local -a source_args
  RN_TEMPLATE_STARTING=0
  # The project's source is the placeholder object of the template: the build reads the archive setup.sh uploaded only when it is named here.
  source_args=(--source-location-override "$RN_BUCKET/$SRC_KEY")
  [ -z "$SRC_VERSION" ] || source_args+=(--source-version "$SRC_VERSION")
  over="name=SETUP_SOURCE_KEY,value=$SRC_KEY,type=PLAINTEXT name=SETUP_CONFIG_KEY,value=$ACCT_KEY,type=PLAINTEXT"
  over="$over name=SETUP_STAGE,value=$STAGE,type=PLAINTEXT name=SETUP_AZS,value=$AZS,type=PLAINTEXT"
  over="$over name=SETUP_BINARY_NAME,value=$HAMH_CLIENT_BIN,type=PLAINTEXT"
  # the SHA-256 of what was uploaded: the build hashes the bytes it reads from the bucket and stops when they differ
  over="$over name=SETUP_SOURCE_SHA256,value=$SRC_SHA256,type=PLAINTEXT name=SETUP_CONFIG_SHA256,value=$ACCT_DIGEST,type=PLAINTEXT"
  [ "${RN_ACTION:-deploy}" = deploy ] || over="$over name=SETUP_ACTION,value=$RN_ACTION,type=PLAINTEXT"
  if [ -z "$nolease" ]; then
    # The settings the user chose, as pf_explicit_settings encoded them (C4), the token of the deploy lock for deploy.py (C6), a build that only makes the
    # client (C7) and --force-deploy, which keeps the build from skipping a deploy that an earlier build of this commit finished
    [ -z "$SETUP_EXPLICIT_SETTINGS" ] || over="$over name=SETUP_EXPLICIT_SETTINGS,value=$SETUP_EXPLICIT_SETTINGS,type=PLAINTEXT"
    [ "$RN_LOCK_HELD" != 1 ] || [ "$RN_LOCK_LEGACY" = 1 ] || over="$over name=SETUP_DEPLOY_LOCK_TOKEN,value=$RN_LOCK_TOKEN,type=PLAINTEXT"
    [ "${SETUP_CLIENT_ONLY:-0}" != 1 ] || over="$over name=SETUP_CLIENT_ONLY,value=1,type=PLAINTEXT"
    [ "${SETUP_FORCE_DEPLOY:-0}" != 1 ] || over="$over name=SETUP_FORCE_DEPLOY,value=1,type=PLAINTEXT"
    rn_lock_verify
    # shellcheck disable=SC2064  # the variable holds the handler's command; its text is read now on purpose
    [ "$RN_LOCK_HELD" != 1 ] || trap "$RN_LOCK_INTERRUPTED_TRAP" INT TERM
  fi
  # RN_STARTING: the build of the lock may have started, so a run that ends now leaves its lock to it. The build that prints the bootstrap template takes
  # no lease and carries no token of the lock, so no later run could find it: a run that is stopped while it starts that build gives its lock back.
  [ -n "$nolease" ] || RN_STARTING=1
  # the build that prints the bootstrap template: a run that is stopped from here until rn_follow has its handler says that this build may be running
  [ -z "$nolease" ] || RN_TEMPLATE_STARTING=1
  # $_over is the list of the environment overrides, one name=...,value=...,type=PLAINTEXT word each, split on purpose
  _over=$over
  # shellcheck disable=SC2086
  if ! aws_run codebuild start-build --project-name "$RN_PROJECT" "${source_args[@]}" --environment-variables-override $_over --query build.id --output text; then
    RN_STARTING=0
    RN_TEMPLATE_STARTING=0
    [ -n "$nolease" ] || rn_fail_before_build "could not start the build"
    hint=$(rn_aws_hint)
    [ -z "$hint" ] || extra=("$hint")
    setup_exit 5 "could not start the build: ${AWS_ERR:-no answer}" ${extra[@]+"${extra[@]}"}
  fi
  RN_BUILD_ID=$AWS_OUT
  # RN_STARTING stays 1 until the build of the lock is noted (RN_LOCK_BUILD): a run that ends in between leaves the lock to the build that has started (rn_lock_on_exit)
  setup_safe_word "$RN_BUILD_ID" || { RN_STARTING=0; [ -n "$nolease" ] || rn_lease_release; setup_exit 5 "CodeBuild answered with a build id setup does not trust: $RN_BUILD_ID"; }
  [ -n "$nolease" ] || RN_LOCK_BUILD=$RN_BUILD_ID
  RN_STARTING=0
  if [ -z "$nolease" ]; then
    rn_lease_record
    st_set buildId "$RN_BUILD_ID" || true
    st_set sourceCommit "$SRC_COMMIT" || true
    st_set configDigest "$ACCT_DIGEST" || true
    st_set state started || true
    st_save || true
  fi
  say_log "Build started: $RN_BUILD_ID"
}

# rn_interrupted: Ctrl-C or a TERM while the run follows a build. No further INT, TERM or HUP is taken from the first line on (SETUP_STOPPING of lib.sh), so
# the lines are said to their end and a lock without a build goes back as the run ends (rn_lock_on_exit).
rn_interrupted() {
  trap '' INT TERM HUP
  SETUP_STOPPING=1
  rn_stopped_following "you stopped it"
}

# rn_stopped_following <why>: ends the run with exit 6; the build is not cancelled.
rn_stopped_following() {
  err "Stopped following the build ($1)."
  detail "The build $RN_BUILD_ID keeps running in your AWS account; it is not cancelled."
  case ${AWS_ERR:-} in
    *xpired*|*"Unable to locate credentials"*|*SSO*|*sso*)
      detail "Your AWS sign-in may have run out. Sign in again (for an IAM Identity Center profile:  aws sso login --profile NAME) before you run setup.sh again." ;;
  esac
  if [ "${RN_ACTION:-deploy}" = bootstrap-template ]; then
    detail "Run ./setup.sh again with the same options in a few minutes. The build that prints the CDK bootstrap template takes no lease and can be repeated, so the next run starts it again."
  else
    detail "Run ./setup.sh again with the same options to attach to it, or ./setup.sh --status to look."
  fi
  if [ "${RN_ACTION:-deploy}" != bootstrap-template ]; then
    if rn_lock_take_out; then
      detail "Another setup follows the same build: this run took itself out of the deploy lock, so that setup removes the runner when it ends."
    else
      detail "$(rn_runner_now_text) The deploy lock keeps the build for that run."
      # The lock closes the stage to new runs, and the build's deploy keeps it that way (renew_caller_lock of scripts/lib/deploy.py). That deploy opens the
      # lock itself when it has finished, so the lock is read once more here: a build that is past its deploy has opened the stage already.
      if rn_lock_see_open; then
        if [ "${SETUP_CLIENT_ONLY:-0}" = 1 ]; then
          :
        elif rn_lock_kept_open; then
          # A lock with the line starts=yes never closed the stage
          detail "The deploy of this build has finished. The stage kept starting runs while it deployed (--allow-new-runs), and the build goes on."
        else
          detail "The deploy of this build has finished, so the stage starts runs again while the build goes on."
        fi
      elif [ "$RN_LOCK_HELD" = 1 ] && [ "$RN_LOCK_LEGACY" != 1 ] && rn_lock_closes; then
        detail "The stage starts no new runs while this build deploys: the build renews the deploy lock by itself."
        detail "The stage starts runs again when the deploy of this build has finished: the build then writes that into the lock. If that write fails, the stage starts runs again when that run sees the build end, or $((RN_LOCK_STALE_SECONDS / 60)) minutes after the build's last write of the lock."
      fi
    fi
  fi
  # the build that prints the bootstrap template is no build of the lock: a lock this run holds goes back as the run ends (rn_lock_on_exit)
  log_line "stopped following $RN_BUILD_ID: $1"
  exit 6
}

# rn_note_phase <line of the build log>: the runner says `setup-runner: phase <name>` when one of its phases starts and `setup-runner: phase <name>: <how it ended>`
# when it ends. RN_RUNNER_PHASE keeps the name of the phase that is working, for the waiting line; it is empty between two phases. No call is made for it: the
# lines are the ones this run reads anyway.
rn_note_phase() {
  local name
  case $1 in
    "setup-runner: phase "*": "*) RN_RUNNER_PHASE="" ;;
    "setup-runner: phase "*)
      name=${1#setup-runner: phase }
      case $name in
        '' | *[!a-z-]*) ;;
        *) RN_RUNNER_PHASE=$name ;;
      esac ;;
  esac
}

# rn_show_log <message>: one line of the build log goes to the log of this run; the marker lines of the runner (SETUP-, DEPLOY-) and
# every line with --verbose go to the screen too.
rn_show_log() {
  log_line "build: $1"
  rn_note_phase "$1"
  case $1 in
    SETUP-*|DEPLOY-*) say "  $1" ;;
    *) [ "${VERBOSE:-0}" != 1 ] || say "  $1" ;;
  esac
}

# rn_logs: the new lines of the build log (events are asked for by time; the ones already shown are skipped).
rn_logs() {
  local out line ts msg skip
  [ -n "$RN_LOG_GROUP" ] || return 0
  out=$(awsx logs get-log-events --log-group-name "$RN_LOG_GROUP" --log-stream-name "$RN_LOG_STREAM" --start-time "$RN_LOG_TS" --start-from-head \
    --query 'events[].[timestamp,message]' --output text 2>/dev/null) || return 0
  [ -n "$out" ] && [ "$out" != None ] || return 0
  skip=$RN_LOG_SKIP
  while IFS= read -r line; do
    case $line in
      [0-9]*"$TAB"*)
        ts=${line%%"$TAB"*}
        msg=${line#*"$TAB"}
        case $ts in *[!0-9]*) rn_show_log "$line"; continue ;; esac
        if [ "$ts" = "$RN_LOG_TS" ] && [ "$skip" -gt 0 ]; then
          skip=$((skip - 1))
          continue
        fi
        if [ "$ts" = "$RN_LOG_TS" ]; then
          RN_LOG_SKIP=$((RN_LOG_SKIP + 1))
        else
          RN_LOG_TS=$ts
          RN_LOG_SKIP=1
          skip=0
        fi
        [ -z "$msg" ] || rn_show_log "$msg" ;;
      '') ;;
      *) rn_show_log "$line" ;;
    esac
  done <<EOF
$out
EOF
}

# rn_log_location: the log group and stream CodeBuild names for the build, once it has them (the defaults are the stack's LogGroup and the build's UUID).
rn_log_location() {
  local group stream
  aws_run codebuild batch-get-builds --ids "$RN_BUILD_ID" --query 'builds[0].logs.[groupName,streamName]' --output text || return 0
  group=${AWS_OUT%%"$TAB"*}
  stream=${AWS_OUT#*"$TAB"}
  [ -n "$group" ] && [ "$group" != None ] && [ -n "$stream" ] && [ "$stream" != None ] || return 0
  RN_LOG_GROUP=$group
  RN_LOG_STREAM=$stream
  RN_LOG_RESOLVED=1
}

# rn_progress: a line for each phase the runner has finished (results/<buildId>/phases.jsonl) and the new lines of the log.
rn_progress() {
  local text n=0 line name state secs
  if text=$(awsx s3 cp "s3://$RN_BUCKET/results/$RN_BUILD_ID/phases.jsonl" - 2>/dev/null); then
    while IFS= read -r line; do
      [ -n "$line" ] || continue
      n=$((n + 1))
      [ "$n" -gt "$RN_PHASES_SHOWN" ] || continue
      name=$(printf '%s' "$line" | json_value name)
      state=$(printf '%s' "$line" | json_value state)
      secs=$(printf '%s' "$line" | json_value seconds)
      say_log "  phase $n: $name $state${secs:+ (${secs}s)}"
      RN_LAST_SAID=$(setup_epoch)
      # The build's deploy has finished and has written deploys=no into the lock, so the stage starts runs again while the build makes the client. The line of
      # the bucket is only the moment to look: what counts is the lock itself, which this run reads.
      # (the read of the lock gets no input: this loop reads the phases from its own)
      if [ "$name" = deploy ] && [ "$state" = ok ] && [ "${RN_ACTION:-deploy}" = deploy ] && [ "$RN_LOCK_OPEN" != 1 ] && rn_lock_see_open </dev/null; then
        if rn_lock_kept_open; then
          # A lock with the line starts=yes never closed the stage; the write of the build's deploy kept that line
          say_log "  the deploy has finished: the stage kept starting runs (--allow-new-runs), and the build goes on"
        else
          say_log "  the deploy has finished: the stage starts runs again while the build goes on"
        fi
      fi
    done <<EOF
$text
EOF
    [ "$n" -le "$RN_PHASES_SHOWN" ] || RN_PHASES_SHOWN=$n
  fi
  rn_logs
}

# rn_heartbeat <CodeBuild phase>: a line every two minutes in which nothing else was said, so a long compile does not look like a hang. It names the runner's
# phase that is working when the build log has said one (rn_note_phase), because CodeBuild's own phase is BUILD for almost the whole build.
rn_heartbeat() {
  local now working=""
  now=$(setup_epoch)
  if [ $((now - RN_LAST_SAID)) -ge 120 ]; then
    RN_LAST_SAID=$now
    [ -z "$RN_RUNNER_PHASE" ] || working=", the runner's phase $RN_RUNNER_PHASE"
    say_log "  still running: CodeBuild phase $1$working, $(((now - RN_STARTED_AT) / 60)) minutes since you started following it"
  fi
}

# rn_follow: looks at the build until it ends. Sets RN_FINAL to its status. A look that fails is tried again; HAMH_SETUP_POLL_RETRIES in a row end the
# run with exit 6 (the build is not affected).
rn_follow() {
  local fails=0 retries=${HAMH_SETUP_POLL_RETRIES:-20} status phase uuid
  uuid=${RN_BUILD_ID#*:}
  RN_PHASES_SHOWN=0
  RN_LOG_TS=0
  RN_LOG_SKIP=0
  RN_LOG_GROUP=${RN_LOGGROUP:-/aws/codebuild/$SETUP_RUNNER_STACK}
  RN_LOG_STREAM=$uuid
  RN_LOG_RESOLVED=0
  RN_LAST_PHASE=""
  RN_RUNNER_PHASE=""
  RN_STARTED_AT=$(setup_epoch)
  RN_LAST_SAID=$RN_STARTED_AT
  # shellcheck disable=SC2064  # the variable holds the handler's command; its text is read now on purpose
  trap "$RN_INTERRUPTED_TRAP" INT TERM
  RN_TEMPLATE_STARTING=0
  while :; do
    if aws_run codebuild batch-get-builds --ids "$RN_BUILD_ID" --query 'builds[0].[buildStatus,currentPhase]' --output text; then
      fails=0
      status=${AWS_OUT%%"$TAB"*}
      phase=${AWS_OUT#*"$TAB"}
      if [ -z "$AWS_OUT" ] || [ "$status" = None ]; then
        trap - INT TERM
        setup_exit 5 "CodeBuild does not know the build $RN_BUILD_ID" "It may have been deleted. Run setup.sh again to start a new build."
      fi
      if [ "$phase" != "$RN_LAST_PHASE" ] && [ "$status" = IN_PROGRESS ]; then
        RN_LAST_PHASE=$phase
        log_line "build $RN_BUILD_ID: $status $phase"
      fi
      [ "$RN_LOG_RESOLVED" = 1 ] || rn_log_location
      rn_progress
      [ "$status" = IN_PROGRESS ] || { RN_FINAL=$status; break; }
      rn_heartbeat "$phase"
      rn_lock_keep
    else
      fails=$((fails + 1))
      log_line "looking at the build failed ($fails of $retries): ${AWS_ERR:-no answer}"
      if [ "$fails" -ge "$retries" ]; then
        trap - INT TERM
        rn_stopped_following "$retries looks at the build failed in a row: ${AWS_ERR:-no answer}"
      fi
    fi
    setup_sleep
  done
  # No handler is set again here, also not the lock's after the build that prints the bootstrap template. From here to the start of the build of the
  # stage the run ends by the signal itself, and rn_lock_on_exit gives the lock back and says so. A handler was tried and measured: bash 5.2 can run a pending
  # handler inside the parse of a command substitution, its text then does not parse and the flow is cut at the top level (1 to 2.5 of 100 signals here).
  trap - INT TERM
  return 0
}

# ---- the result --------------------------------------------------------------------------------------------------------

rn_res() { cl_flat_get "$RES_FLAT" "$1"; }

# rn_read_result: results/<buildId>/result.json into RES_FLAT (empty when the build wrote none) and the SHA-256 of its bytes into RES_SHA256. The file is downloaded
# whole, because a hash of text that went through a shell variable would lose its trailing newlines.
rn_read_result() {
  local file=$ST_DIR/result.json
  RES_FLAT=""
  RES_SHA256=""
  if aws_run s3 cp "s3://$RN_BUCKET/results/$RN_BUILD_ID/result.json" "$file"; then
    RES_SHA256=$(setup_sha256 <"$file")
    RES_FLAT=$(json_flat <"$file")
  elif ! aws_missing; then
    # a read that failed is not a build that wrote no result
    rn_read_failed "the result of build $RN_BUILD_ID (s3://$RN_BUCKET/results/$RN_BUILD_ID/result.json)"
  fi
}

# rn_anchor: the bucket can have been written by another principal of the account, so what result.json says is believed only when its SHA-256 is the one the build
# recorded in CodeBuild (the exported variable SETUP_RESULT_SHA256 of the build, set by images/codebuild/setup-runner.yml after the runner wrote the file). The result
# carries the SHA-256 of the client, the endpoint and the commit that was built, so it is the one value that decides what is installed and run here. A look that fails
# is exit 6 and leaves the lease, so the next run finishes from the same build; a missing or different value releases the lease and is exit 7, nothing installed.
rn_anchor() {
  local want
  aws_run codebuild batch-get-builds --ids "$RN_BUILD_ID" --query "builds[0].exportedEnvironmentVariables[?name=='SETUP_RESULT_SHA256'].value" --output text ||
    setup_exit 6 "could not look at the record of build $RN_BUILD_ID in CodeBuild to check its result: ${AWS_ERR:-no answer}" \
      "Nothing was installed. The build is not affected: run $(rn_retry_command) again in a minute."
  want=$AWS_OUT
  case $want in
    ''|None|none|*[!0-9a-f]*)
      rn_lease_release
      setup_exit 7 "the build $RN_BUILD_ID recorded no SHA-256 of its result in CodeBuild, so the result.json in your bucket is not believed" \
        "Something other than the runner may have written it, or the build did not finish its last step. Nothing was installed. Run $(rn_retry_command) again to build once more." ;;
  esac
  if [ "$want" != "$RES_SHA256" ]; then
    rn_lease_release
    setup_exit 7 "the result.json in your bucket (SHA-256 ${RES_SHA256:-none}) is not the one build $RN_BUILD_ID recorded in CodeBuild ($want)" \
      "An object of the bucket was changed after the build wrote it. Nothing was installed. Run $(rn_retry_command) again to build once more." \
      "Who may write the bucket: only the runner role and the identity that ran this setup; look at the CloudTrail events of s3://$RN_BUCKET."
  fi
}

# rn_refusal <reason|wait|action>: a part of a refusal before any stack change. Its detail is what deploy.py printed after
# DEPLOY-REFUSED: `reason=<id> wait=<yes|no> stage=unchanged :: <one sentence with the action>`.
rn_refusal() {
  local d
  d=$(json_text "$(rn_res detail)")
  case $1 in
    reason) d=${d#*reason=}; printf '%s' "${d%% *}" ;;
    wait) case " $d " in *" wait=yes "*) printf yes ;; *) printf no ;; esac ;;
    action) case $d in *" :: "*) printf '%s' "${d#*" :: "}" ;; *) printf '%s' "$d" ;; esac ;;
  esac
}

# rn_fail_code: the exit code of a build that ended badly: 7 when the deploy guard refused (runs are active) or a refusal that waiting cures, else 5.
rn_fail_code() {
  case $(rn_res failedPhase) in
    guard)
      echo 7 ;;
    refused) if [ "$(rn_refusal wait)" = yes ]; then echo 7; else echo 5; fi ;;
    *) echo 5 ;;
  esac
}

# rn_ended_mid_deploy: 0 when a build that wrote no result ended in its deploy phase (its phases.jsonl lists account-file and no deploy that finished): CodeBuild killed it (a
# timeout, a stop) while CloudFormation may still be changing a stack.
rn_ended_mid_deploy() {
  local text
  text=$(awsx s3 cp "s3://$RN_BUCKET/results/$RN_BUILD_ID/phases.jsonl" - 2>/dev/null) || return 1
  printf '%s\n' "$text" | grep -q '"name": *"account-file"' || return 1
  ! printf '%s\n' "$text" | grep -E '"name": *"deploy"' | grep -qE '"state": *"(ok|skipped)"'
}

# rn_excerpt <lines|kind> <log file> [lines]: the lines of the build log that hold the cause of a failed build, or the kind of excerpt they are. The log of a run
# (RUN_LOG) holds every line of the build log as `<time> build: <line>` between lines of the program's own. The runner prints its own failure line (`SETUP-FAIL ...`,
# and `DEPLOY-FAIL ...` before it for a deploy) after the output that caused it, and CodeBuild adds its closing lines (`[Container] ... Phase complete: POST_BUILD`)
# after that, so the last lines of the log are never the cause. The kinds:
#   before  the build printed a failure line with output ahead of it: the last [lines] (15) lines before the first failure line. When none of them looks like an
#           error but one in the 45 before them does (an error message followed by a long stack), the window starts at that line instead.
#   tail    no failure line, or one with nothing ahead of it (CodeBuild stopped the build): the last [lines] lines of the build log.
#   raw     the log holds no build line at all (the build log could not be read): the last [lines] lines of the log itself.
#   none    the log is empty or missing.
# A line is cut at 240 characters and control characters other than the tab are dropped, so a build cannot write on the user's terminal.
# An awk program: its $ belong to awk.
# shellcheck disable=SC2016
RN_EXCERPT_AWK='
function cause(s) { return s ~ /([Ee]rror|ERROR|ENOENT|EACCES|[Ff]ailed|FAILED|[Ff]atal|FATAL|[Dd]enied|DENIED|[Pp]anicked|[Ee]xception|Traceback|[Cc]annot|[Nn]o such file|not found)/ }
function cut(s) { return length(s) > 240 ? substr(s, 1, 240) : s }
{
  total++
  raw[total] = $0
  if (match($0, /^[^ ]+ build: /)) {
    msg = substr($0, RLENGTH + 1)
    if (msg ~ /^[ \t]*$/) next
    n++
    line[n] = msg
    if (!marker && msg ~ /^(SETUP|DEPLOY)-FAIL( |$)/) marker = n
  }
}
END {
  if (total == 0) kind = "none"
  else if (n == 0) kind = "raw"
  else if (marker > 1) kind = "before"
  else kind = "tail"
  if (want == "kind") { print kind; exit }
  if (kind == "none") exit
  if (kind == "raw") { for (i = (total > max ? total - max + 1 : 1); i <= total; i++) print cut(raw[i]); exit }
  if (kind == "tail") { for (i = (n > max ? n - max + 1 : 1); i <= n; i++) print cut(line[i]); exit }
  last = marker - 1
  first = last > max ? last - max + 1 : 1
  found = 0
  for (i = first; i <= last; i++) if (cause(line[i])) { found = 1; break }
  if (!found) {
    low = last - 3 * max + 1
    if (low < 1) low = 1
    for (i = first - 1; i >= low; i--) if (cause(line[i])) { first = i; if (first + max - 1 < last) last = first + max - 1; break }
  }
  for (i = first; i <= last; i++) print cut(line[i])
}'

rn_excerpt() {
  local want=$1 log=$2 max=${3:-15}
  case $max in '' | *[!0-9]* | 0) max=15 ;; esac
  if [ ! -f "$log" ]; then
    [ "$want" != kind ] || echo none
    return 0
  fi
  LC_ALL=C awk -v want="$want" -v max="$max" "$RN_EXCERPT_AWK" "$log" | LC_ALL=C tr -d '\000-\010\013-\037\177'
}

rn_failure_excerpt() { rn_excerpt lines "$1" "${2:-15}"; }
rn_failure_kind() { rn_excerpt kind "$1" 15; }

# rn_report_failure [local]: the build ended badly. Prints the phase, the detail, where the log is and the lines of the build log that hold the cause; rn_fail_result goes on from
# there. With `local` the CloudWatch log group is not named, because it goes with the runner that is about to be removed; the heading of the excerpt names the setup log.
rn_report_failure() {
  local phase detail_text tail_lines line where kind heading
  phase=$(rn_res failedPhase)
  detail_text=$(json_text "$(rn_res detail)")
  [ -n "$RES_FLAT" ] || detail_text="the build ended ($RN_FINAL) and wrote no result"
  where=""
  [ -z "$phase" ] || where=" in phase '$phase'"
  err "the build $RN_BUILD_ID ${RN_FINAL:+($RN_FINAL) }failed$where: ${detail_text:-no detail}"
  [ "${1:-}" = local ] || detail "Build log: CloudWatch log group ${RN_LOGGROUP:-/aws/codebuild/$SETUP_RUNNER_STACK}, stream ${RN_BUILD_ID#*:}"
  if [ -n "$RUN_LOG" ] && [ -f "$RUN_LOG" ]; then
    kind=$(rn_failure_kind "$RUN_LOG")
    case $kind in
      before) heading="Lines before the build's failure message follow. The full log is here ($RUN_LOG):" ;;
      tail) heading="The last lines of the build log follow. The full log is here ($RUN_LOG):" ;;
      raw) heading="The local log contains no build output. Its last lines follow. The full log is here ($RUN_LOG):" ;;
      *) heading="" ;;
    esac
    if [ -n "$heading" ]; then
      tail_lines=$(rn_failure_excerpt "$RUN_LOG" 15)
      detail "$heading"
      while IFS= read -r line; do detail "  $line"; done <<EOF
$tail_lines
EOF
    fi
  fi
  log_line "failed: $RN_BUILD_ID phase=$phase $detail_text"
  RN_FAILED_PHASE=$phase
  RN_FAILED_TEXT=$detail_text
}

# rn_before_deploy <failed phase>: 0 when a build that failed in this phase had not touched the stage. The deploy guard refuses before the Lambda build, and the phases inputs,
# fetch, toolchain and account-file run before the deploy. A failure in the deploy or after it, and a build that left no result, may have changed the stage.
rn_before_deploy() {
  case $1 in
    guard|refused|inputs|fetch|toolchain|account-file) return 0 ;;
  esac
  return 1
}

# rn_finish_command: what finishes a run whose deploy finished and whose later step failed: the stage runs the commit, so an update builds only what is missing
# (C7); `./setup.sh --full` on that stage builds nothing (full_existing).
rn_finish_command() {
  printf '%s' "./setup.sh --update"
  [ "${BUILD_ON:-runner}" != local ] || printf ' --build-on local'
}

# rn_fail_result: the build ended badly. Reports it, writes the receipt, releases the lease and exits. An update that failed before it changed the stage removes the runner it
# installed, and says the stage is unchanged; one that may have changed the stage keeps the runner for the retry, and says the stage may hold partial changes. A first setup keeps
# its runner for the retry.
rn_fail_result() {
  local code phase detail_text unchanged=0 until="" cdk_window="" interrupted=0 action="" step stage_same=0 gone="The runner is removed." shared_rc=0
  code=$(rn_fail_code)
  phase=$(rn_res failedPhase)
  step=$(rn_res failedStep)
  # the stage is unchanged when the build stopped before the deploy, or the deploy stopped before its first stack change
  if rn_before_deploy "$phase" || [ "$(rn_res stageUnchanged)" = true ]; then stage_same=1; fi
  if [ "${FULL_ACTION:-full}" = update ] && [ "$stage_same" = 1 ]; then unchanged=1; fi
  if [ -z "$RES_FLAT" ] && [ "${RN_ACTION:-deploy}" = deploy ] && rn_ended_mid_deploy; then interrupted=1; fi
  if [ "$phase" = refused ]; then
    action=$(rn_refusal action)
  elif [ "$phase" = deploy ] && [ "$stage_same" = 1 ]; then
    action="The deploy stopped in its step ${step:-unknown} before it changed any stack; the lines above say why."
  fi
  if [ "$unchanged" = 1 ]; then rn_report_failure local; else rn_report_failure; fi
  phase=$RN_FAILED_PHASE
  detail_text=$RN_FAILED_TEXT
  st_set state failed || true
  st_set failedPhase "${phase:-unknown}" || true
  st_set detail "$(printf '%s' "$detail_text" | tr -c '[:print:]' ' ' | tr -d '\042\134' | cut -c1-200)" || true
  st_save || true
  # issue 1134: a runner that another setup of this build uses stays for now; the release decides whether this run is the last one (rn_release_end)
  [ "$unchanged" != 1 ] || rn_remove shared || shared_rc=$?
  # a build that ended while it was changing the stage keeps the lock with a mark, so the next run names it and waits for a stack that is still changing (U33)
  if [ "$interrupted" = 1 ]; then rn_lock_mark deploy-interrupted; else rn_release_end "$shared_rc" "$unchanged"; fi
  # a runner that another setup uses stays (rn_remove_blocked); that is no RETAINED
  if [ "$unchanged" = 1 ] && [ "$RUNNER_LEFT" != 1 ] && [ "$RN_EXISTS" = 1 ]; then gone="The runner stays installed: $RN_BLOCKED_WHY."; fi
  [ -z "$RN_EXPIRES" ] || until=" Its role can assume the CDK roles until $RN_EXPIRES UTC."
  [ -z "$RN_EXPIRES" ] || cdk_window="; its role can assume the CDK roles until $RN_EXPIRES UTC and not after"
  if [ "$phase" = refused ] || { [ "$phase" = deploy ] && [ "$stage_same" = 1 ]; }; then
    # refused, or a failed step, before any stack change (C5, A2.3): the stage is unchanged on every route, and the sentence of the refusal or the step is the way on
    if [ "$unchanged" = 1 ] && [ "$RUNNER_LEFT" = 1 ]; then
      detail "The stage is unchanged. $action The runner could not be removed and stays installed; it is listed above as RETAINED.$until"
    elif [ "$unchanged" = 1 ]; then
      detail "The stage is unchanged. $action $gone"
    else
      detail "The stage is unchanged. $action The runner stays installed$cdk_window."
    fi
  elif [ "$phase" = deploy ] && [ "$step" = release-label ]; then
    # The build deployed nothing and was writing the release label alone (deploy.sh --relabel) when it failed; the label may or may not have been written, the stage runs what it ran
    detail "The stage runs the source tree it ran before: nothing was deployed, and only its version label is in question. The runner stays installed$cdk_window. You run $(rn_retry_command) to try again; it writes the label and builds only the client."
  elif { [ "$phase" = gomod ] || [ "$phase" = scanner-rules ] || [ "$phase" = client ] || [ "$phase" = outputs ]; } && [ "${SETUP_CLIENT_ONLY:-0}" = 1 ]; then
    # The build deployed nothing (the stage ran this source tree before it, and its record may name another commit), so no deploy finished; only this step is to do again
    detail "Nothing was deployed: $(rn_stage_runs_words), and only the step $phase failed. The runner stays installed$cdk_window. You run $(rn_finish_command) to finish; the retry deploys nothing. You run ./setup.sh --teardown to delete the stage and the runner."
  elif [ "$phase" = gomod ] || [ "$phase" = scanner-rules ] || [ "$phase" = client ] || [ "$phase" = outputs ]; then
    # the deploy finished before this phase (A2.3): the stage runs the new commit, and only this step is to do again
    detail "The stage runs commit $SRC_COMMIT: its deploy finished, and only the step $phase failed. The runner stays installed$cdk_window. You run $(rn_finish_command) to finish; the stage already runs this commit, so the retry does not deploy it again. You run ./setup.sh --teardown to delete the stage and the runner."
  elif [ "$interrupted" = 1 ]; then
    detail "The build ended while it was changing the stage, and wrote no result. The stage may contain partial deployment changes. CloudFormation may still be finishing or rolling back that change. The runner stays installed$cdk_window, and the deploy lock keeps a mark of this build. Run ./setup.sh --status to see the stacks. $(rn_retry_command) names this build as yours, waits for a stack that is still changing and then deploys again."
  elif [ "$unchanged" = 1 ] && [ "$RUNNER_LEFT" = 1 ]; then
    detail "The stage is unchanged. The runner could not be removed and stays installed. The runner is listed above as RETAINED.$until You run $(rn_retry_command) to retry. You run ./setup.sh --teardown to delete the stage and the runner."
  elif [ "$unchanged" = 1 ] && [ "$code" = 7 ]; then
    detail "The stage is unchanged. $gone You wait until the active runs end. You run $(rn_retry_command) to retry the update."
  elif [ "$unchanged" = 1 ]; then
    detail "The stage is unchanged. $gone You run $(rn_retry_command) to retry."
  elif [ "$code" = 7 ]; then
    detail "The runner stays installed$cdk_window. The stage is unchanged. You wait until the active runs end. You run $(rn_retry_command) to retry the update. You run ./setup.sh --teardown to delete the stage and the runner."
  else
    detail "The runner stays installed$cdk_window. The stage may contain partial deployment changes. You run $(rn_retry_command) to retry. You run ./setup.sh --teardown to delete the stage and the runner."
  fi
  exit "$code"
}

# rn_verify: the build succeeded; its result must say so and must be for this source and this account file.
rn_verify() {
  local state commit digest
  state=$(rn_res state)
  [ "$state" = SETUP-PASS ] || rn_fail_result
  rn_anchor
  commit=$(rn_res sourceCommit)
  digest=$(rn_res configDigest)
  if [ "$(rn_first12 "$commit")" != "$(rn_first12 "$SRC_COMMIT")" ]; then
    rn_lease_release
    setup_exit 7 "source mismatch: the result of the build names sourceCommit ${commit:-none}, this run uploaded $SRC_COMMIT" "Nothing was installed."
  fi
  if [ "$(rn_first12 "$digest")" != "$(rn_first12 "$ACCT_DIGEST")" ]; then
    rn_lease_release
    setup_exit 7 "configuration mismatch: the result of the build names configDigest ${digest:-none}, this run uploaded $ACCT_DIGEST" "Nothing was installed."
  fi
}

# rn_settle: the build has ended (RN_FINAL). Reads its result and judges it; returns only for a result that passed.
rn_settle() {
  rn_read_result
  [ "$RN_FINAL" = SUCCEEDED ] || rn_fail_result
  rn_verify
}

# ---- taking the runner away -----------------------------------------------------------------------------------------------

# rn_empty_bucket [bucket]: every object version and delete marker of the setup bucket (or of the bucket named, a bucket of the stage), because a versioned bucket
# cannot be deleted while it holds any. The work is scripts/setup/empty-bucket.sh, which accepts only those buckets and names the account of the bucket as its
# expected owner on every call; it runs with the Region of this run and, like every other call of the run, with its profile as --profile (HAMH_EMPTY_BUCKET_PROFILE), so
# that exported access keys cannot make this step another identity than the one the plan names. The script reads the identity of its credentials and stops when it is not
# CALLER_ARN (HAMH_EXPECT_CALLER_ARN). A bucket that is already gone is nothing to empty. On a failure AWS_ERR holds the reason.
rn_empty_bucket() {
  local out last who rc n bucket=${1:-$RN_BUCKET}
  out=$(
    export AWS_PAGER="" AWS_CLI_PROG="${AWS_CLI_PROG:-aws}" AWS_REGION="$REGION" HAMH_EXPECT_CALLER_ARN="${CALLER_ARN:-}"
    if [ -n "${PROFILE_EFF:-}" ]; then export HAMH_EMPTY_BUCKET_PROFILE="$PROFILE_EFF"; else unset HAMH_EMPTY_BUCKET_PROFILE; fi
    "${BASH:-bash}" "$SELF_DIR/scripts/setup/empty-bucket.sh" "$bucket" 2>&1
    echo "EMPTY-BUCKET-EXIT $?"
  )
  rc=$(printf '%s\n' "$out" | awk '/^EMPTY-BUCKET-EXIT / { r = $2 } END { print r }')
  last=$(printf '%s\n' "$out" | awk 'NF && !/^EMPTY-BUCKET-EXIT / { l = $0 } END { print l }')
  who=$(printf '%s\n' "$out" | awk '/^EMPTY-BUCKET identity / { print substr($0, 23); exit }')
  [ -z "$who" ] || log_line "empty-bucket.sh: identity $who"
  log_line "empty-bucket.sh: $last"
  # only the script's own success lines count, and only with its exit code 0: a failure line that happens to name an S3 error in a key is a failure
  if [ "$rc" = 0 ]; then
    case $last in
      "EMPTY-BUCKET PASS "*)
        n=${last##*deleted=}
        case $n in
          ''|*[!0-9]*) ;;
          *) say "emptied $bucket: $n versions and delete markers" ;;
        esac
        return 0 ;;
      "EMPTY-BUCKET GONE "*) return 0 ;;
    esac
  fi
  AWS_ERR=${last#EMPTY-BUCKET FAIL }
  [ -n "$AWS_ERR" ] || AWS_ERR="empty-bucket.sh gave no answer"
  return 1
}

# rn_is_denial <text>: 0 when a failure text says that THIS caller (CALLER_ARN, the identity the run printed) was refused an IAM action ("User: <caller> is not authorized to perform:
# iam:DeleteRole ... with an explicit deny in a session policy"), which a role that may do it can get around. A refusal of another principal (a role CloudFormation uses, a handler
# role), a bucket policy, a key policy or a service control policy is not that, and is not worked around.
rn_is_denial() {
  [ -n "${CALLER_ARN:-}" ] || return 1
  case $1 in
    *"service control policy"*) return 1 ;;
    *"$CALLER_ARN is not authorized to perform: iam:"*) return 0 ;;
  esac
  return 1
}

# rn_failed_reasons <stack>: RN_FAIL_WHY is what the latest delete of a stack failed to delete and why, from its events (newest first, up to the event that started that delete, each
# resource once, three at most); empty when the events could not be read or none failed. Returns 1 then. The events of an earlier try are not read: a denial that an earlier try met
# does not decide what the latest one needs.
rn_failed_reasons() {
  RN_FAIL_WHY=""
  RN_FAIL_FULL=""
  aws_run cloudformation describe-stack-events --stack-name "$1" --query "StackEvents[].[ResourceStatus,LogicalResourceId,ResourceType,ResourceStatusReason]" --output text || return 1
  # the whole text of every failure of the latest delete decides whether the caller was refused; the three shortened ones are for the screen
  RN_FAIL_FULL=$(printf '%s\n' "$AWS_OUT" | awk -F'\t' '
    $3 == "AWS::CloudFormation::Stack" && $1 == "DELETE_IN_PROGRESS" { exit }
    NF >= 4 && $1 == "DELETE_FAILED" && $3 != "AWS::CloudFormation::Stack" { r = $4; for (i = 5; i <= NF; i++) r = r " " $i; print r }')
  RN_FAIL_WHY=$(printf '%s\n' "$AWS_OUT" | awk -F'\t' '
    $3 == "AWS::CloudFormation::Stack" && $1 == "DELETE_IN_PROGRESS" { exit }
    NF >= 4 && $1 == "DELETE_FAILED" && $3 != "AWS::CloudFormation::Stack" && !seen[$2]++ && n < 3 {
      n++
      r = $4
      for (i = 5; i <= NF; i++) r = r " " $i
      if (length(r) > 400) r = substr(r, 1, 400) "..."
      printf "%s%s (%s): %s", (n > 1 ? "; " : ""), $2, $3, r
    }')
  [ -n "$RN_FAIL_WHY" ]
}

# rn_wait_deleted: waits for the runner stack to be gone and says so every few minutes. Returns the waiter's status (AWS_ERR holds its text).
rn_wait_deleted() {
  local rc
  setup_ticker_start "CloudFormation to delete the stack $SETUP_RUNNER_STACK"
  aws_run cloudformation wait stack-delete-complete --stack-name "$SETUP_RUNNER_STACK"
  rc=$?
  setup_ticker_stop
  return "$rc"
}

# rn_delete_runner [role arn]: deletes the runner stack (as that role, when one is given) and waits. Returns 0 when it is gone. Otherwise RN_LEFT_WHY is the reason and RN_LEFT_STATUS
# the status of the stack ("DELETE_FAILED" when CloudFormation tried and failed; empty when it never started).
rn_delete_runner() {
  local waiter
  RN_LEFT_WHY=""
  RN_LEFT_STATUS=""
  RN_LEFT_DENIED=0
  if [ -n "${1:-}" ]; then
    aws_run cloudformation delete-stack --stack-name "$SETUP_RUNNER_STACK" --role-arn "$1" || {
      RN_LEFT_WHY="CloudFormation refused the delete with the role $1: ${AWS_ERR:-no answer}"
      return 1
    }
  else
    aws_run cloudformation delete-stack --stack-name "$SETUP_RUNNER_STACK" || {
      RN_LEFT_WHY="the stack could not be deleted: ${AWS_ERR:-no answer}"
      return 1
    }
  fi
  rn_wait_deleted && return 0
  waiter=${AWS_ERR:-no answer}
  if rn_stack_status "$SETUP_RUNNER_STACK"; then
    case $RN_STATUS in
      '') return 0 ;;
      DELETE_FAILED)
        RN_LEFT_STATUS=DELETE_FAILED
        if rn_failed_reasons "$SETUP_RUNNER_STACK"; then
          RN_LEFT_WHY=$RN_FAIL_WHY
          if rn_is_denial "$RN_FAIL_FULL"; then RN_LEFT_DENIED=1; fi
        else
          RN_LEFT_WHY="the stack did not finish deleting: $waiter"
        fi
        return 1 ;;
    esac
  fi
  RN_LEFT_WHY="the stack did not finish deleting: $waiter"
  return 1
}

# rn_bucket_exists [bucket]: 0 unless S3 says the runner bucket is not there (a failed look counts as there: the line names it). With a name it looks at
# that bucket: the one the receipt's word names (full_runner_word of full.sh). After a return of 0, AWS_RC says whether the look itself worked.
rn_bucket_exists() {
  local bucket=${1:-${RN_BUCKET:-}}
  [ -n "$bucket" ] || return 1
  aws_run s3api head-bucket --bucket "$bucket" --expected-bucket-owner "$ACCOUNT" && return 0
  ! aws_missing
}

# rn_remove_blocked: 0, with RN_BLOCKED_WHY, when the runner must stay for now (A4.4): a deploy lock exists that is not this run's (another setup installs, builds or finishes
# with this runner), or this run's lock names another setup that follows the same build and is still at work (rn_lock_others: it downloads its client from the runner's
# bucket), or a build of the runner's project is running (the ten newest builds are looked at; a build that prints the CDK bootstrap template takes no lock). A look
# that fails counts as blocked: the runner is never removed on a guess. 1 when nothing uses the runner.
rn_remove_blocked() {
  local ids id n=0 some="" _some
  RN_BLOCKED_WHY=""
  RN_BLOCKED_FAILED=0
  RN_BLOCKED_SHARED=0
  if ! rn_lock_read; then
    RN_BLOCKED_FAILED=1
    RN_BLOCKED_WHY="the deploy lock $(rn_lock_name) could not be read (${AWS_ERR:-no answer})"
    return 0
  fi
  if [ -n "$RN_LOCK_TEXT" ] && { [ "$RN_LOCK_HELD" != 1 ] || [ "$(rn_lock_get token)" != "$RN_LOCK_TOKEN" ]; }; then
    RN_BLOCKED_WHY="another setup holds the deploy lock $(rn_lock_name) ($(rn_lock_holder_text))"
    return 0
  fi
  if [ -n "$RN_LOCK_TEXT" ] && rn_lock_others; then
    RN_BLOCKED_WHY="another setup follows the same build and still uses the runner ($(printf '%s' "$RN_LOCK_OTHERS" | sed 's/@[^,]*//g; s/,/, /g'))"
    RN_BLOCKED_SHARED=1
    return 0
  fi
  [ -n "$RN_PROJECT" ] || return 1
  if ! aws_run codebuild list-builds-for-project --project-name "$RN_PROJECT" --sort-order DESCENDING --query ids --output text; then
    aws_missing && return 1
    RN_BLOCKED_FAILED=1
    RN_BLOCKED_WHY="the builds of the runner project $RN_PROJECT could not be listed (${AWS_ERR:-no answer})"
    return 0
  fi
  ids=$AWS_OUT
  [ -n "$ids" ] && [ "$ids" != None ] || return 1
  for id in $ids; do
    n=$((n + 1))
    [ "$n" -le 10 ] || break
    setup_safe_word "$id" || continue
    some="$some $id"
  done
  [ -n "$some" ] || return 1
  # $_some is the list of the build ids, each one a safe word, split on purpose
  _some=$some
  # shellcheck disable=SC2086
  if ! aws_run codebuild batch-get-builds --ids $_some --query "builds[?buildStatus=='IN_PROGRESS'].id" --output text; then
    RN_BLOCKED_FAILED=1
    RN_BLOCKED_WHY="the builds of the runner project $RN_PROJECT could not be looked at (${AWS_ERR:-no answer})"
    return 0
  fi
  case $AWS_OUT in
    ''|None) return 1 ;;
  esac
  for id in $AWS_OUT; do
    RN_BLOCKED_WHY="the build $id of the runner is running"
    return 0
  done
  return 1
}

# rn_remove_blocked_said: the one warning that the runner stays because the removal guard found it in use (RN_BLOCKED_WHY), and its line in the log.
rn_remove_blocked_said() {
  warn "the runner stack $SETUP_RUNNER_STACK is not removed: $RN_BLOCKED_WHY. The setup that uses the runner removes it when it ends; ./setup.sh --full removes a runner that stays on a deployed stage."
  log_line "runner not removed: $RN_BLOCKED_WHY"
}

# rn_release_end <code of `rn_remove shared`> <1 when this run meant to remove the runner> (issue 1134): the end of a run under its deploy lock. The release decides on
# the read that would delete the lock: a run whose guard kept the runner only for another setup at work (code 3) and that is alone under the lock by then (that
# setup has left it to this run in between) is the last one: it removes the runner and then releases the lock. A run that left the lock to the other setup reads it
# once more (rn_lock_left_back): named again with no other setup at work, it is the last one too. The one warning that the runner stays (rn_remove_blocked_said)
# comes after these looks, while the runner still stays for a setup at work. A removal made here says its own warning when a third setup has joined meanwhile.
rn_release_end() {
  local rc=$1 wanted=$2
  RN_LOCK_LEFT=0
  [ "$rc" != 3 ] || RN_RELEASE_LAST=1
  rn_lease_release
  if [ "$RN_RELEASE" = last ]; then
    log_line "the setup this run waited for has left the deploy lock to it: this run is the last one under it"
    rc=0
    rn_remove || true
    rn_lease_release
  elif [ "$wanted" = 1 ] && [ "$RN_LOCK_LEFT" = 1 ] && [ "$RN_EXISTS" = 1 ] && rn_lock_left_back; then
    log_line "the setup this run left the deploy lock to ended at the same moment and left it back: this run is the last one under it"
    rc=0
    RN_LOCK_HELD=1
    rn_remove || true
    rn_lease_release
  fi
  [ "$rc" != 3 ] || [ "$RN_EXISTS" != 1 ] || rn_remove_blocked_said
  return 0
}

# rn_retain_unchecked: the runner stays because a look or a write of the removal guard failed (RN_BLOCKED_WHY), not because another setup uses it. A runner is
# never removed on a guess, and one that stays for that reason is a runner left behind: RETAINED, RUNNER_LEFT=1 (setup.sh ends with exit 8), and the way to remove it is
# `./setup.sh --full`, which on a deployed stage builds nothing and runs the guard again.
rn_retain_unchecked() {
  RUNNER_LEFT=1
  RN_LEFT_WHY="it was not removed because $RN_BLOCKED_WHY, and a runner is never removed on a guess"
  RN_LEFT_STATUS=""
  RN_LEFT_COMMAND="./setup.sh --full"
  say "RETAINED stack $SETUP_RUNNER_STACK: $RN_LEFT_WHY"
  say "      Run $RN_LEFT_COMMAND once the look works: on a deployed stage it builds nothing and removes the runner."
  log_line "RETAINED $SETUP_RUNNER_STACK ${RN_BUCKET:-none}: $RN_LEFT_WHY"
  st_set retained "stack $SETUP_RUNNER_STACK" || true
  st_save || true
}

# rn_remove [unguarded]: the bucket is emptied and the runner stack deleted. When CloudFormation fails on a refusal of the caller's own session (an IAM or session policy that denies deleting
# a role that has been used), the delete is made again with the CDK CloudFormation execution role, the role that deletes the stage's stacks. Returns 1, with RUNNER_LEFT set and the
# reason printed as RETAINED, when it cannot; RN_LEFT_WHY and RN_LEFT_COMMAND hold the reason and the command that removes the stack.
# A runner that another setup uses is not removed (rn_remove_blocked; A4.4): the run says so in one warning, RN_EXISTS stays 1 and the return value is 2; that is no RETAINED,
# because the setup that uses the runner removes it. `unguarded` is the teardown's word: it has looked at the lock and its build before its plan (td_busy), and the
# stage it removes is the one the runner serves. `shared` is the word of full_runner_end (issue 1134): when the runner stays because another setup is at work under
# this run's own lock, the return value is 3 and nothing is said yet, because that setup may leave the lock to this run before the release; the caller says it
# (rn_remove_blocked_said) once the release has decided that the runner stays.
rn_remove() {
  local why="" role first second="" bucket_part="" status="" status_part="" retried=0 word=""
  RUNNER_LEFT=0
  RN_LEFT_WHY=""
  RN_LEFT_STATUS=""
  RN_LEFT_COMMAND=""
  if [ "$RN_EXISTS" != 1 ]; then return 0; fi
  if [ "${1:-}" != unguarded ] && rn_remove_blocked; then
    if [ "$RN_BLOCKED_FAILED" = 1 ]; then
      rn_retain_unchecked
      return 1
    fi
    if [ "${1:-}" = shared ] && [ "${RN_BLOCKED_SHARED:-0}" = 1 ]; then
      log_line "the runner stays for now: $RN_BLOCKED_WHY; this run reads the deploy lock again when it gives it back"
      return 3
    fi
    rn_remove_blocked_said
    return 2
  fi
  # A stack in ROLLBACK_COMPLETE that names no bucket and carries setup's tag (rn_runner_bare) is deleted as the run that installs a runner deletes it
  # (rn_prepare_stack), under the deploy lock that this run holds, with no bucket step: the stack names no bucket. It is looked at once more first, because
  # the client was installed since the read: a stack that is no longer in that state is not deleted.
  if [ -z "$RN_BUCKET" ] && [ "$RN_BARE_ACT" = delete ]; then
    if ! rn_stack_status "$SETUP_RUNNER_STACK" || [ "$RN_STATUS" != ROLLBACK_COMPLETE ]; then
      warn "the stack $SETUP_RUNNER_STACK is not deleted: it was ROLLBACK_COMPLETE when this run read it, and the look before the delete did not find it so (${RN_STATUS:-no state read}). Run $(rn_retry_command) again."
      return 2
    fi
    if ! rn_prepare_stack "$SETUP_RUNNER_STACK" gone; then
      # the delete was refused or did not finish: the stack stands. It is named as a removal that failed is named (RETAINED with the reason and the
      # command, the word in the receipt, exit 8 at the end of the run), and the run goes on to its end. A word that already names a bucket stays as it
      # stands: this stack names none, and the bucket of that word is not this delete's to judge (full_runner_word of full.sh looks at it later).
      RUNNER_LEFT=1
      RN_LEFT_COMMAND="aws cloudformation delete-stack --stack-name $SETUP_RUNNER_STACK"
      say "RETAINED stack $SETUP_RUNNER_STACK: $RN_LEFT_WHY"
      say "      You can remove the stack yourself (account $ACCOUNT, Region $REGION) with: $RN_LEFT_COMMAND"
      log_line "RETAINED $SETUP_RUNNER_STACK none: $RN_LEFT_WHY"
      word=$(st_get retained) || word=""
      case $word in
        "stack $SETUP_RUNNER_STACK and bucket "*) ;;
        *) st_set retained "stack $SETUP_RUNNER_STACK" || true ;;
      esac
      st_save || true
      return 1
    fi
    RN_EXISTS=0
    ok "the stack $SETUP_RUNNER_STACK is deleted"
    return 0
  fi
  role="arn:aws:iam::$ACCOUNT:role/cdk-$SETUP_BOOTSTRAP_QUALIFIER-cfn-exec-role-$ACCOUNT-$REGION"
  say_log "Removing the runner stack $SETUP_RUNNER_STACK and its bucket $RN_BUCKET ..."
  if ! rn_empty_bucket; then
    why="the bucket could not be emptied: ${AWS_ERR:-no answer}"
    RUNNER_LEFT=1
  elif ! rn_delete_runner ""; then
    RUNNER_LEFT=1
    why=$RN_LEFT_WHY
    status=$RN_LEFT_STATUS
    if [ "$status" = DELETE_FAILED ] && [ "$RN_LEFT_DENIED" = 1 ]; then
      retried=1
      first=$why
      say_log "CloudFormation cannot delete the runner stack with your own permissions: $first"
      say_log "Deletion is retried with the CDK CloudFormation execution role $role. This role deletes the stage's stacks."
      if rn_delete_runner "$role"; then
        RUNNER_LEFT=0
        why=""
        status=""
      else
        why=$first
        second=$RN_LEFT_WHY
        status=DELETE_FAILED
      fi
    fi
  fi
  if [ "$RUNNER_LEFT" = 1 ]; then
    if rn_bucket_exists; then bucket_part=" and bucket $RN_BUCKET"; fi
    RN_LEFT_WHY=$why
    RN_LEFT_COMMAND=""
    # the command that removes the stack: the plain delete; with a role that may delete the stack's IAM role when the caller was refused and the execution role did not work either;
    # none when the bucket must be emptied first
    case $why in
      "the bucket could not be emptied"*) ;;
      *)
        if [ "$retried" = 1 ]; then
          RN_LEFT_COMMAND="aws cloudformation delete-stack --stack-name $SETUP_RUNNER_STACK --role-arn <ARN of a role that may delete the stack's IAM role>"
        else
          RN_LEFT_COMMAND="aws cloudformation delete-stack --stack-name $SETUP_RUNNER_STACK"
        fi ;;
    esac
    status_part=""
    if [ -n "$status" ]; then status_part=" ($status)"; fi
    say "RETAINED stack $SETUP_RUNNER_STACK$status_part$bucket_part: $why"
    [ -z "$second" ] || say "      Deletion with the CDK CloudFormation execution role also fails: $second"
    [ -z "$RN_LEFT_COMMAND" ] || say "      You can remove the stack yourself (account $ACCOUNT, Region $REGION) with: $RN_LEFT_COMMAND"
    log_line "RETAINED $SETUP_RUNNER_STACK ${RN_BUCKET:-none}: $why"
    st_set retained "stack $SETUP_RUNNER_STACK$bucket_part" || true
    st_save || true
    return 1
  fi
  RN_EXISTS=0
  ok "runner removed"
  return 0
}
