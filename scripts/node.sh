#!/usr/bin/env bash
# COMPAT-CAH: this wrapper forwards and folds the previous variable names (CAH_*) for the window of the previous names.
# Run Node, npm, npx, pnpm or the CDK CLI in the digest-pinned container from tools.lock, or (node, npm, npx and pnpm only) on a host whose Node
# and pnpm equal the pins. Node 18+ needs glibc 2.28 and an older Linux machine has 2.26, so the container is the way Node runs there.
# usage: scripts/node.sh <node|npm|npx|pnpm|cdk> [args...]    exit code: the wrapped command's
#
# - Two ways (issue 1448), chosen by NODE_SH_MODE: `auto` (the default, also unset or empty), `container` or `direct`; any other value exits 2
#   before anything else runs. `container` is the container alone and runs no host probe. `auto` and `direct` probe the host for node, npm, npx
#   and pnpm: `node --version` and `pnpm --version` run with the environment of the direct call (below), and the first line of stdout, trimmed,
#   must be exactly v<tools.lock [node].host_node> and <tools.lock [node].pnpm>; a missing command or one that exits non-zero is not found.
#   A pnpm file without the exec bit whose first line is a node shebang (pnpm 12's bin/pnpm.mjs) runs as `node <file>`.
#   auto: both match -> the direct mode, after one stderr line that names both versions; else the container. `cdk` always takes the container
#   in auto, with no probe. When auto takes the container and the docker command is not found, it exits 1 before any credential is fetched.
#   direct: a mismatch exits 1 with one line that names the pins and what it found; `cdk` exits 2 (it runs only in the container).
#   The direct call is `exec env -i <list> <tool> <args>` in the working directory: no credential fetch, no refresher, no image pull. The list:
#   PATH, TMPDIR and CI from the host when set; every exported HAMH_*, CAH_*, npm_config_* and pnpm_config_* variable; then HOME, the npm cache
#   and the pnpm store under <workspace tmp>/node-sh, npm_config_update_notifier=false, AWS_CONFIG_FILE and AWS_SHARED_CREDENTIALS_FILE at two
#   files under <workspace tmp>/node-sh/aws/direct that are emptied on every direct call, AWS_PROFILE and AWS_REGION as the container gets them,
#   AWS_EC2_METADATA_DISABLED=true and CDK_DISABLE_CLI_TELEMETRY=true; no other host variable. The container runs the Node of its image and the
#   direct mode the host's Node (the host_node pin), so the full CI stays the gate. pnpm records its store in node_modules/.modules.yaml: a direct install puts
#   infra/node_modules on the store under <workspace tmp>/node-sh, another than the container's /hamh path, so after a change of mode run
#   `node.sh pnpm install` again before the tests (pnpm reinstalled such a node_modules in place in a test of issue 1448).
# - The container runs as the host uid:gid, unprivileged, with the git top-level mounted at its host path (outside a git checkout: the tree that
#   holds this script when the working directory is in it, else the working directory alone).
# - Caches and HOME live under <workspace tmp>/node-sh; pnpm and aws-cdk install once, at the
#   tools.lock versions and integrity, into HAMH_TOOLS/node.
# - AWS access: a mounted credential_process shim reads credentials.json from a 0700 per-invocation
#   directory mounted read-only at /hamh/creds. The script replaces the file by atomic rename every
#   NODE_SH_REFRESH_SECS (900) from NODE_SH_CREDS_CMD (default: AWS CLI v2 `configure
#   export-credentials --profile <profile> --format process`) and deletes the directory on exit. The profile,
#   Region and account are the accounts.json entry HAMH_AWS_PROFILE selects, else the active one;
#   an inherited AWS_PROFILE, AWS_REGION or AWS_DEFAULT_REGION never names them.
#   NODE_SH_REFRESH_SECS is a whole number of seconds, 1 or more (anything else exits 2). The refresher ends with the call: the cleanup
#   stops it with TERM, and it also looks every second whether node.sh and the credentials directory are still there, so it ends within
#   about a second even when TERM does not reach it (a parent that ignores TERM; node.sh killed with -9).
# - Environment: a fixed list plus every exported HAMH_* variable by name (the CDK app's inputs,
#   HAMH_LAMBDA_DIR and HAMH_WORKER_IMAGE) and, for the window of the previous names, every exported CAH_* variable (COMPAT-CAH); nothing else from the host environment.
# - The account-file override: HAMH_ACCOUNTS_FILE (or, for the window of the previous names, CAH_ACCOUNTS_FILE, which is folded into it), an absolute path, is read by the CDK app inside the container, so
#   the file is mounted read-only at its host path unless the git checkout (already mounted) holds it. Both paths are resolved first
#   (lib/path-canon.sh: `..` and links are followed), so the file is judged by where it really is, and the container gets the resolved path in
#   HAMH_ACCOUNTS_FILE. A path with a colon, as written or once resolved, is refused (exit 2).
# - Image source: the pin in tools.lock [containers].node, pulled by `docker run` as needed. The pull retries a throttle, a 5xx or a
#   network error (NODE_SH_PULL_ATTEMPTS, default 4, pauses of NODE_SH_PULL_SLEEP x attempt squared seconds, default 5), never a missing
#   manifest; a mirror that stays down falls back to the pinned reference. Unset or empty, node.sh pulls nothing itself.
# Test hooks: NODE_SH_DOCKER_BIN, NODE_SH_CREDS_CMD, NODE_SH_TMP, NODE_SH_TOOLS, NODE_SH_REFRESH_SECS, NODE_SH_PULL_ATTEMPTS, NODE_SH_PULL_SLEEP.
set -euo pipefail
# NODE_SH_MODE (issue 1448): auto (also unset or empty), container or direct; any other value is refused before anything else runs.
node_mode="${NODE_SH_MODE:-auto}"
case "$node_mode" in
  auto|container|direct) ;;
  *) echo "node.sh: NODE_SH_MODE must be auto, container or direct (got '$node_mode')" >&2; exit 2 ;;
esac
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/.." && pwd)"
# shellcheck source=lib/python.sh
. "$here/lib/python.sh"
# shellcheck source=lib/aws-target.sh
. "$here/lib/aws-target.sh"
# shellcheck source=lib/path-canon.sh
. "$here/lib/path-canon.sh"

# COMPAT-CAH: the previous spelling of the account-file override is folded into the new one, and then dropped, so the container never sees two spellings of one selector
# with different text (the path as written and the path as resolved below). aws-target.sh has already refused two different values (exit 2) and printed the notice.
if [ -z "${HAMH_ACCOUNTS_FILE:-}" ] && [ -n "${CAH_ACCOUNTS_FILE:-}" ]; then
  HAMH_ACCOUNTS_FILE=$CAH_ACCOUNTS_FILE
  export HAMH_ACCOUNTS_FILE
fi
unset CAH_ACCOUNTS_FILE
# COMPAT-CAH: the host-level previous name of the tools folder
if [ -z "${HAMH_TOOLS:-}" ] && [ -n "${CAH_TOOLS:-}" ]; then HAMH_TOOLS=$CAH_TOOLS; fi

case "${HAMH_ACCOUNTS_FILE:-}" in
  *:*) echo "node.sh: HAMH_ACCOUNTS_FILE must not contain a colon (it is mounted by its path)" >&2; exit 2 ;;
esac

case "${1:-}" in
  node|npm|npx|pnpm|cdk) tool=$1; shift ;;
  *) echo "usage: node.sh <node|npm|npx|pnpm|cdk> [args...]" >&2; exit 2 ;;
esac

lockget() { "$py" "$here/lib/tools_lock.py" get --lock "$repo/tools.lock" "$1"; }
image=$(lockget containers.node)
pnpm_v=$(lockget node.pnpm) pnpm_i=$(lockget node.pnpm_integrity)
cdk_v=$(lockget node.aws_cdk) cdk_i=$(lockget node.aws_cdk_integrity)

docker_bin="${NODE_SH_DOCKER_BIN:-docker}"
work="${NODE_SH_TMP:-${XDG_CACHE_HOME:-${HOME:-/nonexistent}/.cache}/ham}/node-sh"
global="${NODE_SH_TOOLS:-${HAMH_TOOLS:-${XDG_CACHE_HOME:-${HOME:-/nonexistent}/.cache}/ham}}/node"
refresh="${NODE_SH_REFRESH_SECS:-900}"
case "$refresh" in
  ''|0*|*[!0-9]*) echo "node.sh: NODE_SH_REFRESH_SECS must be a whole number of seconds, 1 or more (got '$refresh')" >&2; exit 2 ;;
esac

# The direct mode (issue 1448): node, npm, npx and pnpm run on the host when its Node equals tools.lock [node].host_node and its pnpm equals
# [node].pnpm. It is chosen here, before the mirror pull, the credentials directory, the credential fetch, the refresher and the EXIT trap, so a
# direct call reaches none of them. NODE_SH_MODE=container skips this block and runs no host probe.
if [ "$node_mode" != container ]; then
  if [ "$tool" = cdk ]; then
    if [ "$node_mode" = direct ]; then echo "node.sh: cdk runs only in the container; NODE_SH_MODE=direct takes node, npm, npx and pnpm" >&2; exit 2; fi
    if ! command -v "$docker_bin" >/dev/null 2>&1; then
      echo "node.sh: cdk runs only in the container, and the docker command '$docker_bin' was not found" >&2; exit 1
    fi
  else
    host_node=$(lockget node.host_node)
    # The environment of a direct call and of its probe, as quoted name=value elements; a later element wins. Nothing else of the host reaches the tool.
    exported=()
    while IFS= read -r name; do exported+=("$name"); done < <(compgen -e)
    kv=()
    for name in PATH TMPDIR CI; do
      for e in "${exported[@]}"; do [ "$e" = "$name" ] && kv+=("$name=${!name}"); done
    done
    for e in "${exported[@]}"; do case "$e" in HAMH_*|CAH_*) kv+=("$e=${!e}") ;; esac; done
    for e in "${exported[@]}"; do case "$e" in npm_config_*|pnpm_config_*) kv+=("$e=${!e}") ;; esac; done
    mkdir -p "$work/home" "$work/cache/npm" "$work/cache/pnpm-store" "$work/aws/direct"
    : >"$work/aws/direct/config"
    : >"$work/aws/direct/credentials"
    kv+=("HOME=$work/home" "npm_config_cache=$work/cache/npm" "npm_config_store_dir=$work/cache/pnpm-store"
      "pnpm_config_store_dir=$work/cache/pnpm-store" "npm_config_update_notifier=false"
      "AWS_CONFIG_FILE=$work/aws/direct/config" "AWS_SHARED_CREDENTIALS_FILE=$work/aws/direct/credentials"
      "AWS_PROFILE=$AWS_PROFILE" "AWS_REGION=$HAMH_REGION" "AWS_EC2_METADATA_DISABLED=true" "CDK_DISABLE_CLI_TELEMETRY=true")
    direct_path=""
    for e in "${kv[@]}"; do case "$e" in PATH=*) direct_path=${e#PATH=} ;; esac; done
    # <name> -> host_argv: the name itself when the PATH of the call holds an executable file of that name (env -i finds it), else
    # `node <file>` for the first readable file of that name whose first line is a node shebang (pnpm 12's bin/pnpm.mjs is installed without
    # the exec bit); 1 when there is neither.
    host_cmd() {
      local d f first dirs=()
      IFS=: read -r -a dirs <<<"$direct_path"
      for d in ${dirs[@]+"${dirs[@]}"}; do
        [ -n "$d" ] && [ -f "$d/$1" ] && [ -x "$d/$1" ] && { host_argv=("$1"); return 0; }
      done
      for d in ${dirs[@]+"${dirs[@]}"}; do
        f="$d/$1"
        [ -n "$d" ] && [ -f "$f" ] && [ -r "$f" ] || continue
        first=
        IFS= read -r first <"$f" || true
        if [[ $first =~ ^\#!.*[/[:space:]]node([[:space:]].*)?$ ]]; then host_argv=(node "$f"); return 0; fi
      done
      return 1
    }
    # <name> -> the first line of `<name> --version` with spaces trimmed, run with the environment of the call; 1 when the command is
    # missing or exits non-zero (even after it printed a version). The status is read before the line is taken; stderr is left out, and stdin
    # is /dev/null, so the probe takes no byte of the input that belongs to the call.
    host_version() {
      local out line
      host_cmd "$1" || return 1
      out=$(env -i "${kv[@]}" "${host_argv[@]}" --version 2>/dev/null </dev/null) || return 1
      line=${out%%$'\n'*}
      line=${line//$'\r'/}
      line=${line#"${line%%[![:space:]]*}"}
      line=${line%"${line##*[![:space:]]}"}
      [ -n "$line" ] || return 1
      printf '%s\n' "$line"
    }
    found_node=$(host_version node) || found_node=none
    found_pnpm=$(host_version pnpm) || found_pnpm=none
    if [ "$found_node" = "v$host_node" ] && [ "$found_pnpm" = "$pnpm_v" ]; then
      host_cmd "$tool" || { echo "node.sh: the host has no $tool beside its Node v$host_node and pnpm $pnpm_v" >&2; exit 1; }
      echo "node.sh: running the host's Node v$host_node and pnpm $pnpm_v (tools.lock [node].host_node and pnpm); no container" >&2
      exec env -i "${kv[@]}" "${host_argv[@]}" "$@"
    fi
    if [ "$node_mode" = direct ]; then
      echo "node.sh: NODE_SH_MODE=direct needs the host's node v$host_node and pnpm $pnpm_v; found node $found_node and pnpm $found_pnpm" >&2
      exit 1
    fi
    if ! command -v "$docker_bin" >/dev/null 2>&1; then
      echo "node.sh: the docker command '$docker_bin' was not found, and the host's Node and pnpm do not equal the pins (found node $found_node and pnpm $found_pnpm; tools.lock [node].host_node v$host_node and pnpm $pnpm_v)" >&2
      exit 1
    fi
  fi
fi

mkdir -p "$work/home" "$work/cache/npm" "$work/cache/pnpm-store" "$work/aws" "$work/creds" "$global"
chmod 700 "$work/creds"

# <mirror>/<name>@<digest> for a pin of the form <name>[:<tag>]@sha256:<digest> (an official image: no namespace); 1 when it cannot be mirrored.
mirror_ref() { # <pin> <mirror prefix>
  local re='^([a-z0-9][a-z0-9._-]*)(:[A-Za-z0-9._-]+)?@(sha256:[0-9a-f]{64})$'
  [[ $1 =~ $re ]] || return 1
  printf '%s/%s@%s\n' "${2%/}" "${BASH_REMATCH[1]}" "${BASH_REMATCH[3]}"
}

# 0 once the daemon holds <ref>: nothing to do when it does, else `docker pull` with retries. A manifest that does not exist is permanent;
# anything else (429 toomanyrequests, 5xx, a reset connection, a timeout) is tried again after unit x attempt squared seconds.
pull_image() { # <ref>
  local ref=$1 attempts=${NODE_SH_PULL_ATTEMPTS:-4} unit=${NODE_SH_PULL_SLEEP:-5} i=1 out last pause
  if "$docker_bin" image inspect "$ref" >/dev/null 2>&1; then return 0; fi
  while :; do
    if out=$("$docker_bin" pull -q "$ref" 2>&1); then echo "node.sh: pulled $ref" >&2; return 0; fi
    last=$(printf '%s\n' "$out" | tail -n 1 | cut -c1-200)
    # Matched on a here-string: this script sets pipefail, and a pipeline into `grep -q` reports a writer that the match left behind (SIGPIPE) as a failed
    # lookup, so a long error that names a missing manifest first was retried.
    if grep -Eiq 'manifest unknown|name unknown|not found|invalid reference|no matching manifest' <<<"$out"; then
      echo "node.sh: docker pull $ref failed and is not retried: $last" >&2
      return 1
    fi
    if [ "$i" -ge "$attempts" ]; then
      echo "node.sh: docker pull $ref failed after $i attempts: $last" >&2
      return 1
    fi
    pause=$(awk -v u="$unit" -v i="$i" 'BEGIN { printf "%g", u * i * i }')
    echo "node.sh: docker pull $ref attempt $i failed ($last); retrying in ${pause}s" >&2
    sleep "$pause"
    i=$((i + 1))
  done
}

if [ -n "${NODE_SH_IMAGE_MIRROR:-}" ]; then
  [[ ${NODE_SH_PULL_ATTEMPTS:-4} =~ ^[1-9][0-9]*$ && ${NODE_SH_PULL_SLEEP:-5} =~ ^[0-9]+(\.[0-9]+)?$ ]] ||
    { echo "node.sh: NODE_SH_PULL_ATTEMPTS must be a positive integer and NODE_SH_PULL_SLEEP a number of seconds" >&2; exit 2; }
  [[ $NODE_SH_IMAGE_MIRROR =~ ^[a-z0-9][a-z0-9.-]*(:[0-9]+)?(/[a-z0-9][a-z0-9._-]*)*/?$ ]] ||
    { echo "node.sh: NODE_SH_IMAGE_MIRROR is not a registry prefix like public.ecr.aws/docker/library" >&2; exit 2; }
  mirror_image=$(mirror_ref "$image" "$NODE_SH_IMAGE_MIRROR") ||
    { echo "node.sh: no mirror reference can be derived from the tools.lock pin $image (it must be <name>[:tag]@sha256:<digest>, no namespace)" >&2; exit 2; }
  if pull_image "$mirror_image"; then
    image=$mirror_image
  else
    echo "node.sh: falling back to the pinned reference $image" >&2
    pull_image "$image" || { echo "node.sh: neither $mirror_image nor $image could be pulled" >&2; exit 1; }
  fi
fi

fetch_creds() {
  if [ -n "${NODE_SH_CREDS_CMD:-}" ]; then "$NODE_SH_CREDS_CMD"
  else aws configure export-credentials --profile "$AWS_PROFILE" --format process; fi
}

creds_dir=$(mktemp -d "$work/creds/node-sh.XXXXXX")
chmod 700 "$creds_dir"
# Replace by rename inside the mounted directory: a reader sees the old or the new file, never a
# partial one (a single-file bind mount would pin the first inode instead).
write_creds() {
  local fresh tmp
  fresh=$(fetch_creds) || return 1
  tmp=$(mktemp "$creds_dir/.credentials.XXXXXX")
  chmod 600 "$tmp"
  printf '%s\n' "$fresh" >"$tmp" && mv -f "$tmp" "$creds_dir/credentials.json"
}
write_creds || { echo "node.sh: could not fetch AWS credentials" >&2; rm -rf "$creds_dir"; exit 1; }

cat >"$work/aws/credential-shim.js" <<'JS'
// credential_process shim: print the host-refreshed credentials (replaced by rename; retries cover a slow host).
const fs = require("fs");
const f = "/hamh/creds/credentials.json";
for (let i = 0; i < 40; i++) {
  try {
    const s = fs.readFileSync(f, "utf8");
    if (JSON.parse(s).Version === 1) { process.stdout.write(s); process.exit(0); }
  } catch (e) { /* partial write; retry */ }
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 50);
}
console.error("credential shim: no valid credentials at " + f);
process.exit(1);
JS
region="$HAMH_REGION"
printf '[default]\ncredential_process = node /hamh/aws/credential-shim.js\nregion = %s\n\n[profile %s]\ncredential_process = node /hamh/aws/credential-shim.js\nregion = %s\n' \
  "$region" "$AWS_PROFILE" "$region" >"$work/aws/config"

# The refresher ends with the call, and the cleanup below stops it with TERM. TERM cannot be counted on, though: a parent that ignores it
# (a Python runner inside its own cleanup, a launcher with `trap '' TERM`) hands that setting down, bash cannot trap a signal that was
# ignored when it started, and a refresher that could not be told to stop looped for ever with the init process as its parent.
# So it also looks every second whether node.sh is still alive and its credentials directory is
# still there, and ends when either is gone, which covers a node.sh killed with -9 as well. It sleeps one second at a time in the background
# and waits for the sleep: a TERM that does arrive ends it at once and takes the sleep along, because an orphaned sleep would hold the caller's pipes open.
node_pid=$$
(
  nap=
  trap 'kill "$nap" 2>/dev/null; exit 0' TERM
  waited=0
  while :; do
    sleep 1 & nap=$!
    wait "$nap"
    [ -d "$creds_dir" ] && kill -0 "$node_pid" 2>/dev/null || exit 0
    waited=$((waited + 1))
    if [ "$waited" -ge "$refresh" ]; then
      waited=0
      write_creds || echo "node.sh: credential refresh failed" >&2
    fi
  done
) &
refresher=$!
# A refresher inside write_creds runs its TERM trap only after the command in hand, so it can add its next temp file while rm empties the
# directory ("Directory not empty"): the remove is tried again, a tenth of a second apart, and once more with its error shown.
cleanup() {
  local i
  kill "$refresher" 2>/dev/null || true
  for i in 1 2 3 4 5 6 7 8 9 10; do rm -rf "$creds_dir" 2>/dev/null && break; sleep 0.1; done
  [ ! -e "$creds_dir" ] || rm -rf "$creds_dir"
}
trap cleanup EXIT

# The checkout is mounted at its physical path, so every path that is compared with it or mounted next to it is resolved first (lib/path-canon.sh). A string test on
# the path as written took `<checkout>/../hamh-setup-work/account/accounts.json` for a file of the checkout (the setup runner names its work folder that way):
# no mount was added and the CDK app found no file. The working directory is the physical one for the same reason.
root=$(git -C "$PWD" rev-parse --show-toplevel 2>/dev/null || true)
if [ -z "$root" ]; then
  # Issue 654: a tree without .git (an exported or unzipped copy). The tree that holds this script is the checkout when the working directory is inside it,
  # so a command run from infra/ still reads ../accounts.json and other sibling paths in the container; anywhere else the working directory is mounted alone.
  root=$(pwd -P)
  if ham_path_is_under "$repo" "$root" || [ "$(ham_canon_path "$repo")" = "$(ham_canon_path "$root")" ]; then root=$repo; fi
fi
root=$(ham_canon_path "$root") || { echo "node.sh: cannot resolve the path of the checkout ($root)" >&2; exit 2; }
workdir=$(pwd -P)
accounts_mount=()
if [ -n "${HAMH_ACCOUNTS_FILE:-}" ]; then
  ham_file_mount_args "$root" "$HAMH_ACCOUNTS_FILE" || { echo "node.sh: cannot resolve HAMH_ACCOUNTS_FILE ($HAMH_ACCOUNTS_FILE)" >&2; exit 2; }
  case "$ham_file_canon" in
    *:*) echo "node.sh: HAMH_ACCOUNTS_FILE must not contain a colon ($ham_file_canon once resolved; it is mounted by its path)" >&2; exit 2 ;;
  esac
  HAMH_ACCOUNTS_FILE=$ham_file_canon
  export HAMH_ACCOUNTS_FILE
  if [ "${#ham_mount_args[@]}" -gt 0 ]; then accounts_mount=("${ham_mount_args[@]}"); fi
fi
tty=()
if [ -t 0 ] && [ -t 1 ]; then tty=(-t); fi

case "$tool" in
  node|npm|npx) cmd=("$tool" "$@") ;;
  pnpm|cdk)
    # Install the pinned CLIs once; the registry integrity must equal the tools.lock value.
    install='set -e; P=/hamh/node-global; want="pnpm@'"$pnpm_v"' aws-cdk@'"$cdk_v"'"
if [ "$(cat "$P/.versions" 2>/dev/null)" != "$want" ]; then
  [ "$(npm view pnpm@'"$pnpm_v"' dist.integrity)" = "'"$pnpm_i"'" ] || { echo "pnpm integrity mismatch" >&2; exit 3; }
  [ "$(npm view aws-cdk@'"$cdk_v"' dist.integrity)" = "'"$cdk_i"'" ] || { echo "aws-cdk integrity mismatch" >&2; exit 3; }
  npm install -g --prefix "$P" --no-fund --no-audit --loglevel=error pnpm@'"$pnpm_v"' aws-cdk@'"$cdk_v"' >&2
  echo "$want" > "$P/.versions"
fi
t=$1; shift; exec "$P/bin/$t" "$@"'
    cmd=(sh -c "$install" node.sh "$tool" "$@") ;;
esac

# The CDK app's inputs pass through by name; any other host variable stays outside. The app reads both spellings of an input for the window of the previous names
# (COMPAT-CAH, infra/lib/env.ts), so the container is given every exported variable of either prefix.
app_env=()
while IFS= read -r name; do app_env+=(-e "$name"); done < <(compgen -e | grep -E '^(CAH|HAMH)_' || true)

set +e
"$docker_bin" run --rm -i ${tty[@]+"${tty[@]}"} --init \
  --user "$(id -u):$(id -g)" \
  -e HOME=/hamh/home \
  -e npm_config_cache=/hamh/cache/npm \
  -e npm_config_store_dir=/hamh/cache/pnpm-store \
  -e pnpm_config_store_dir=/hamh/cache/pnpm-store \
  -e npm_config_update_notifier=false \
  -e AWS_CONFIG_FILE=/hamh/aws/config \
  -e AWS_SHARED_CREDENTIALS_FILE=/hamh/aws/no-credentials \
  -e AWS_PROFILE="$AWS_PROFILE" \
  -e AWS_REGION="$region" \
  -e AWS_EC2_METADATA_DISABLED=true \
  -e CDK_DISABLE_CLI_TELEMETRY=true \
  ${app_env[@]+"${app_env[@]}"} \
  -v "$work/home:/hamh/home" \
  -v "$work/cache:/hamh/cache" \
  -v "$work/aws:/hamh/aws:ro" \
  -v "$creds_dir:/hamh/creds:ro" \
  -v "$global:/hamh/node-global" \
  -v "$root:$root" \
  ${accounts_mount[@]+"${accounts_mount[@]}"} \
  -w "$workdir" \
  "$image" "${cmd[@]}"
rc=$?
set -e
# nosemgrep: unquoted-variable-expansion-in-command -- rc holds the numeric exit status saved earlier from the last command and exit takes one number, so word splitting cannot change it
exit $rc
