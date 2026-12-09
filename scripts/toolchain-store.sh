#!/usr/bin/env bash
# Fill and audit the toolchain store (issue 1188): the create-only S3 bucket hamh-<stage>-toolchain-<account> of .tar.zst toolchains and
# their records that agentd unpacks for a run whose repository commits .ham/toolchains. Run on a Linux machine with zstd and the AWS CLI.
# usage: scripts/toolchain-store.sh fill  --stage <s> --archive FILE.tar.zst --name NAME [--bin DIR]... [--dry-run] [--bucket NAME]
#                                         [--no-assume-role] [--zstd PATH]
#        scripts/toolchain-store.sh check --stage <s> [--sha256 HEX] [--bucket NAME] [--no-assume-role]
#
# fill reads the archive once (the zstd frame magic checked first, then SHA-256 and `zstd -d -c --memory=128MB` from the same read, the
# tar in stream mode), holds every member to the archive dialect agentd unpacks, then uploads archive then record create-only as the role
# hamh-<stage>-toolchain-filler. Last line:
#   TOOLCHAIN-FILL PASS stage=<s> sha256=<hex> bytes=<n> unpacked=<n> members=<n> files=<n> name=<name> bucket=<b> archive=put|exists record=put|exists  (exit 0)
#   TOOLCHAIN-FILL DRY-RUN ...                         (exit 0; no AWS call)
#   TOOLCHAIN-FILL FAIL archive|account|CONFLICT|zstd|scratch ...   (exit 1; one line, never a traceback)
# The line before PASS is the one a repository commits in .ham/toolchains: "<sha256>  # <name>".
# check: TOOLCHAIN-CHECK PASS stage=<s> toolchains=<n> | TOOLCHAIN-CHECK FAIL <reason> (exit 1); an archive with no record is INCOMPLETE <sha12>.
# Usage errors and refusals exit 2 with one line before any AWS call; TMPDIR unset is one of them. Scratch goes under $TMPDIR only;
# nothing is deleted.
# Logic, flags and test hooks: lib/toolchain_store.py.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=lib/python.sh
. "$here/lib/python.sh"
# The selected accounts.json entry: its profile, never the instance profile of the machine that runs this script.
# shellcheck source=lib/aws-target.sh
. "$here/lib/aws-target.sh"
exec "$py" "$here/lib/toolchain_store.py" "$@"
