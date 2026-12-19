#!/usr/bin/env bash
# Run the read-only deployment preflight for a stage: `--stage direct`, or `--stage <name>` for a stage of another name (issue 1168). Usage: deploy-preflight.sh --stage <name>
# [--profile <AWS CLI profile>], the two options in either order, each at most once. HAMH_AWS_PROFILE selects the account entry (unset: the active entry), as for deploy.sh.
# `--profile` (issue 1425) names the AWS CLI profile of every AWS read and nothing else: without it the reads use the entry's profile. For a stage setup deployed with its
# runner, whose generated account file names the profile hamh-setup, leave HAMH_AWS_PROFILE unset and run HAMH_ACCOUNTS_FILE=<that file> scripts/deploy-preflight.sh --stage
# <name> --profile <your profile>. A `--profile` value that is empty, starts with `-` or holds a character other than letters, digits and . _ - + = @ (at most 128 characters)
# is `USAGE arguments`. Last line of standard output: DEPLOY-PREFLIGHT READY (exit 0), NOT-READY (exit 1), or USAGE (exit 2): `USAGE arguments`, `USAGE target-config`, or
# `USAGE python` when the machine has no Python 3.11 or later (the reason is on standard error). After `USAGE target-config` one fixed line on standard error says that
# HAMH_AWS_PROFILE names an entry by its profile and that `--profile` sets the profile of the reads; it names no path and no value. The deploy makes its other checks (the lock,
# the owner, the stage settings) when it runs. Test hooks: DEPLOY_AWS_BIN (the AWS CLI) and DEPLOY_DOCKER_BIN (the Docker program).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
set +e
# shellcheck source=lib/python.sh
. "$here/lib/python.sh"
source_rc=$?
set -e
if [ "$source_rc" -ne 0 ]
then
  echo "DEPLOY-PREFLIGHT USAGE python"
  exit 2
fi
if ! py="$(ham_pick_python 11)"
then
  echo "DEPLOY-PREFLIGHT USAGE python"
  exit 2
fi
exec "$py" "$here/lib/deploy_preflight.py" "$@"
