#!/usr/bin/env python3
"""toolchain_store.py: the operator step behind scripts/toolchain-store.sh. It fills and audits the toolchain store (issue 1188).

The store is the S3 bucket `hamh-<stage>-toolchain-<account>` (packages stack). It holds toolchains the package proxy does not serve (Lean
with Mathlib, for example) as `archives/<sha256>.tar.zst`, each with its record `archives/<sha256>.json`. A run asks for them in its
committed file `.ham/toolchains` (one digest a line), and agentd unpacks each at `$HAMH_TOOLCHAINS_DIR/<sha256>`. Workers read the bucket
through the stage's S3 gateway endpoint; the role `hamh-<stage>-toolchain-filler` is its only writer.

usage: toolchain-store.sh fill  --stage <s> --archive FILE.tar.zst --name NAME [--bin DIR]... [--dry-run] [--bucket NAME] [--no-assume-role] [--zstd PATH]
       toolchain-store.sh check --stage <s> [--sha256 HEX] [--bucket NAME] [--no-assume-role]

fill, in order:
 1. Refuses, exit 2 with one line, before any AWS call: a stage name scripts/lib/aws_target.py refuses, an archive that is not a regular
    file, is empty or holds more than 5,368,709,120 bytes (one S3 PUT, so S3 keeps the full SHA-256 of the archive), a name outside
    ^[a-z0-9][a-z0-9._-]{0,63}$, a --bin that is not a plain relative path of ASCII, a --bin given twice, more than 8 --bin, a bucket outside
    hamh-<stage>-toolchain-*, no zstd program, TMPDIR unset (scratch goes only under TMPDIR; check refuses it too).
 2. One pass: the archive is read once; every byte goes to SHA-256 and to `zstd -d -c --memory=128MB` (a window over 2^27 bytes fails as
    it does in agentd), and the decoded stream is read with tarfile in stream mode, every decoded byte counted to the decoder's end. The
    first four bytes must be the zstd frame magic 28 B5 2F FD, checked in that read before the decoder starts: a zstd program built with
    zlib, xz or lz4 also decodes those formats, and agentd's decoder takes only zstd. The gap that stays: a zstd frame followed by a frame
    of another format is fed to the decoder whole, so such a zstd program could decode the second part where agentd refuses it. Every
    member must pass the archive dialect of the contract (`scan_tar`; a name is ASCII with no control character, U+0080 to U+009F
    included, as agentd reads it); every --bin must be a directory of the archive. A decoder that exits
    non-zero, a truncated stream, non-zero bytes after the end blocks or a refused member is `TOOLCHAIN-FILL FAIL archive <reason>` (exit 1)
    with no AWS call. A zstd program that cannot start is `TOOLCHAIN-FILL FAIL zstd <reason>`. The record is built from what this pass
    measured (the `RECORD <json>` line).
 3. The account of the credentials must be the selected accounts.json entry's (`TOOLCHAIN-FILL FAIL account <id>`, exit 1).
 4. Uploads as the role hamh-<stage>-toolchain-filler (`--no-assume-role`: the selected entry's profile as it is). The archive first, then
    the record, each with one create-only put (`--if-none-match '*'`, `--checksum-sha256`, SSE-S3). A 412 is compared with head-object
    (`--checksum-mode ENABLED`): the same ContentLength and ChecksumSHA256 is `exists`, anything else `TOOLCHAIN-FILL FAIL CONFLICT`
    (nothing is overwritten). A 409 ConditionalRequestConflict is tried again, at most 3 times.
 5. The line a repository commits in `.ham/toolchains` (`<sha256>  # <name>`), then the last line
    `TOOLCHAIN-FILL PASS stage=<s> sha256=<hex> bytes=<n> unpacked=<n> members=<n> files=<n> name=<name> bucket=<b> archive=put|exists record=put|exists`.
    --dry-run runs steps 1 and 2, prints the record and `PLAN put` lines, makes no AWS call and ends `TOOLCHAIN-FILL DRY-RUN ...` (exit 0).

check lists archives/ page by page. Every record must parse to the contract exactly and name its own key's digest, and its archive must
exist with ContentLength = bytes and ChecksumSHA256 = the digest (head-object, no download). An archive with no record is a line
`INCOMPLETE <sha12>` and no failure (a fill that stopped between its two puts; the next fill of that archive completes it). A record with no
archive, a record that does not parse, another key under archives/ or a --sha256 the store does not hold complete fails. Last line
`TOOLCHAIN-CHECK PASS stage=<s> toolchains=<n>` or `TOOLCHAIN-CHECK FAIL <reason>` (exit 1).

Beyond the words of the contract the scan refuses a link or directory header with a size other than 0 (readers disagree on whether its
data follows, so two readers could see two different archives) and a path below a regular file (it cannot be unpacked).

The lead's decisions of the dialect, which agentd's unpack holds too:
 - The root entry `./` (`tar --format=posix -C <dir> -cf - .` writes it first) is one member: counted in members, not in files, allowed
   only once, only as the first entry and only as a directory; it creates nothing. Any other empty path segment is refused.
 - Names are checked as the header carries them, before tarfile strips trailing slashes (the ustar name and prefix, a GNU long name, a
   PAX `path`): a trailing / only on a directory entry, never on an old-style regular entry (type 0 or NUL); a bare / and a//b are refused.
 - A PAX global header may hold only the key `comment`: tarfile applies a global header to every later member, and a reader that
   ignores it would unpack something else.
A run of extension headers too long for Python's recursion limit (a few hundred in a row before one member) is refused as well.

The shared vectors of the contract, which agentd's unpack tests too (the tests build them; SharedVectors in tests/test_toolchain_store.py):
 1. The record line, byte for byte (sorted keys, no spaces, one newline).
 2. The store URL `https://hamh-<stage>-toolchain-<account>.s3.<Region>.amazonaws.com` and the record URL `<store URL>/archives/<sha256>.json`.
 3. The six-member tar: bin/, bin/tool (0755, 20 bytes), lib/, lib/a.txt (12 bytes), lib/b.txt (a hard link to lib/a.txt),
    bin/link -> tool: members=6 files=3 unpackedBytes=44.
 4. The root-entry tar: a PAX global header with only comment, ./ (the root entry), ./lib/, ./lib/tool (12 bytes), ./lib/a.txt (a hard
    link to ./lib/tool): members=4 files=2 unpackedBytes=24 (the global header is no member, ./ is a member and no file, the hard link
    is a file at full size), and tarBytes=10240 as Python's tarfile writes it (one record of 10,240 bytes).

Every failure is one line: an AWS CLI that cannot start or answers with text that is not JSON, a decoder that cannot start and a scratch folder or record file that cannot be
written end in `TOOLCHAIN-FILL FAIL ...` or `TOOLCHAIN-CHECK FAIL ...`, never a traceback.

Test hooks (environment): TOOLCHAIN_STORE_AWS_BIN (the aws binary), TOOLCHAIN_STORE_ZSTD (the zstd binary when --zstd is not given),
TOOLCHAIN_STORE_RETRY_S (a factor on the waits between tries; 0 in tests). The account, Region and profile come from the environment that
scripts/lib/aws-target.sh sets (HAMH_ACCOUNT, HAMH_REGION, HAMH_PROFILE). Assumed-role credentials live only in the environment of the
aws child process. Standard library only, Python 3.8+.
"""

from __future__ import annotations

import argparse
import base64
import dataclasses
import datetime
import hashlib
import json
import os
import re
import secrets
import shutil
import subprocess  # nosec B404: starts aws and zstd with argument lists, never through a shell
import sys
import tarfile
import tempfile
import threading
import time
from pathlib import Path
from stat import S_ISREG
from typing import Dict, List, Optional, Sequence, Set, Tuple

sys.path.insert(0, str(Path(__file__).resolve().parent))
import gomod_store as gs  # noqa: E402  the Go module store's AWS wrapper, bucket reads and helpers, reused unchanged

SCHEMA = 1
MAX_ARCHIVE = 5368709120          # one S3 PUT: S3 keeps the full SHA-256 of the archive
MAX_RECORD = 16 * 1024
MAX_MEMBERS = 2000000
MAX_DECODED = 128 * 1024 ** 3
MAX_FILE = 16 * 1024 ** 3
MAX_EXT = 64 * 1024               # the payload of one PAX or GNU long-name header
MAX_PATH = 4096
MAX_SEGMENT = 255
MAX_SEGMENTS = 128
MAX_LINKS = 40
MAX_BINS = 8
READ_CHUNK = 1 << 20
TAR_BUFSIZE = 1 << 20          # what tarfile reads from the decoder at a time in stream mode
CONFLICT_RETRIES = 3
RECORD_KEYS = frozenset({"schema", "sha256", "bytes", "name", "tarBytes", "unpackedBytes", "members", "files", "bin"})
NAME = re.compile(r"^[a-z0-9][a-z0-9._-]{0,63}$")
DIGEST = re.compile(r"^[0-9a-f]{64}$")
KEY = re.compile(r"^archives/([0-9a-f]{64})\.(tar\.zst|json)$")
PREFIX = "archives/"
# The passing errors of gomod_store without ConditionalRequestConflict: a 409 is tried again here, at most CONFLICT_RETRIES times.
TRANSIENT = re.compile(
    r"Could not connect to the endpoint URL|Connection was closed|Read timeout|Connect timeout|SlowDown|Throttling|RequestLimitExceeded|"
    r"RequestTimeout|ServiceUnavailable|InternalError|Error when retrieving credentials|credential_process|unsupported protocol scheme",
    re.IGNORECASE)
NO_ZSTD = "no zstd program: install zstd, for example dnf install zstd, or pass --zstd"
ZSTD_MAGIC = b"\x28\xb5\x2f\xfd"   # the zstd frame magic; agentd's decoder takes nothing else
NO_TMPDIR = "TMPDIR is not set: scratch goes only under the folder TMPDIR names; set TMPDIR to a folder of your own"
KINDS = {tarfile.CHRTYPE: "a character device", tarfile.BLKTYPE: "a block device", tarfile.FIFOTYPE: "a fifo",
         tarfile.CONTTYPE: "a contiguous file", tarfile.GNUTYPE_SPARSE: "a sparse file"}
EXTENSIONS = (tarfile.GNUTYPE_LONGNAME, tarfile.GNUTYPE_LONGLINK, tarfile.XHDTYPE, tarfile.XGLTYPE)
ZERO_BLOCK = bytes(tarfile.BLOCKSIZE)

tail = gs.tail


class ListError(Exception):
    """A refusal before any work: exit 2."""


class Fail(Exception):
    """A failure: `TOOLCHAIN-FILL FAIL <message>` or `TOOLCHAIN-CHECK FAIL <message>`, exit 1."""


class Refused(Exception):
    """The archive does not pass the dialect: `TOOLCHAIN-FILL FAIL archive <message>`, exit 1."""


@dataclasses.dataclass
class Measure:
    """What one pass over the decoded stream measured. `dirs` holds every directory of the archive, explicit or implied (not the root)."""
    tar_bytes: int
    unpacked_bytes: int
    members: int
    files: int
    dirs: Set[str] = dataclasses.field(default_factory=set)


def say(msg: str) -> None:
    print(msg, flush=True)


# ---------------------------------------------------------------- names, keys and the record

def bucket_name(stage: str, account: str) -> str:
    return f"hamh-{stage}-toolchain-{account}"


def filler_role(stage: str) -> str:
    return f"hamh-{stage}-toolchain-filler"


def store_url(bucket: str, region: str) -> str:
    return f"https://{bucket}.s3.{region}.amazonaws.com"


def archive_key(sha256: str) -> str:
    return f"archives/{sha256}.tar.zst"


def record_key(sha256: str) -> str:
    return f"archives/{sha256}.json"


def record_url(url: str, sha256: str) -> str:
    return f"{url}/{record_key(sha256)}"


def bin_ok(path: str) -> bool:
    """A plain relative path of ASCII: segments of no control character and no backslash, none empty, `.` or `..`; no leading or trailing slash."""
    if not path or len(path.encode("utf-8", "surrogatepass")) > MAX_PATH or path_problem(path) is not None:
        return False
    return True


def build_record(sha256: str, size: int, name: str, bins: Sequence[str], measure: Measure) -> dict:
    return {"schema": SCHEMA, "sha256": sha256, "bytes": size, "name": name, "tarBytes": measure.tar_bytes,
            "unpackedBytes": measure.unpacked_bytes, "members": measure.members, "files": measure.files, "bin": list(bins)}


def record_text(record: dict) -> str:
    return json.dumps(record, sort_keys=True, separators=(",", ":")) + "\n"


def _count(rec: dict, key: str, low: int, high: Optional[int]) -> None:
    v = rec[key]
    if not isinstance(v, int) or isinstance(v, bool) or v < low or (high is not None and v > high):
        raise ValueError(f"{key} is {v!r}: an integer from {low}" + (f" to {high}" if high is not None else ""))


def parse_record(data: bytes, sha256: str) -> dict:
    """The record of the archive `sha256`, held to the contract exactly; ValueError says what differs."""
    if len(data) > MAX_RECORD:
        raise ValueError(f"the record holds {len(data)} bytes, over 16 KiB")
    try:
        rec = json.loads(data.decode("utf-8"))
    except (UnicodeDecodeError, ValueError) as e:
        raise ValueError(f"the record is not JSON ({e})") from None
    if not isinstance(rec, dict):
        raise ValueError("the record is not a JSON object")
    if set(rec) != RECORD_KEYS:
        raise ValueError(f"the record keys differ: missing {sorted(RECORD_KEYS - set(rec))}, extra {sorted(set(rec) - RECORD_KEYS)}")
    if type(rec["schema"]) is not int or rec["schema"] != SCHEMA:   # 1.0 == 1 and True == 1: only the integer 1
        raise ValueError(f"schema is {rec['schema']!r}, not the integer {SCHEMA}")
    if not isinstance(rec["sha256"], str) or rec["sha256"] != sha256:
        raise ValueError(f"sha256 is {str(rec['sha256'])[:70]!r}, not the digest of its key")
    _count(rec, "bytes", 1, MAX_ARCHIVE)
    if not isinstance(rec["name"], str) or not NAME.match(rec["name"]):
        raise ValueError(f"name {str(rec['name'])[:70]!r} does not match {NAME.pattern}")
    _count(rec, "tarBytes", 1024, MAX_DECODED)
    _count(rec, "unpackedBytes", 0, None)
    _count(rec, "members", 0, MAX_MEMBERS)
    _count(rec, "files", 0, rec["members"])
    bins = rec["bin"]
    if (not isinstance(bins, list) or len(bins) > MAX_BINS or not all(isinstance(b, str) and bin_ok(b) for b in bins)
            or len(set(bins)) != len(bins)):
        raise ValueError(f"bin is not a list of 0 to {MAX_BINS} distinct plain relative paths")
    if record_text(rec).encode() != data:
        raise ValueError("the record is not in the canonical form (sorted keys, no spaces, one newline)")
    return rec


# ---------------------------------------------------------------- the archive dialect

def _is_control(c: str) -> bool:
    """A character of the general category Cc (U+0000 to U+001F and U+007F to U+009F): what Rust's char::is_control, which agentd uses, refuses."""
    return ord(c) < 0x20 or 0x7F <= ord(c) <= 0x9F


def path_problem(p: str) -> Optional[str]:
    """Why `p` (with the one leading ./ already dropped) is no member path, or None. A path is ASCII: agentd refuses any other name, and
    json.dumps would write another character of a bin path as an escape that is not agentd's canonical record line."""
    try:
        raw = p.encode("utf-8")
    except UnicodeEncodeError:
        return "a path that is not UTF-8"
    if p.startswith("/"):
        return "an absolute path"
    if "\\" in p:
        return "a path with a backslash"
    if any(_is_control(c) for c in p):
        return "a path with a control character"
    if not p.isascii():
        return "a path that is not ASCII"
    if len(raw) > MAX_PATH:
        return f"a path of {len(raw)} bytes, over 4096"
    segs = p.split("/")
    if len(segs) > MAX_SEGMENTS:
        return f"a path of {len(segs)} segments, over 128"
    for s in segs:
        if s == "":
            return "a path with an empty segment"
        if s == ".":
            return "a path with a '.' segment"
        if s == "..":
            return "a path with a '..' segment"
        if len(s.encode("utf-8")) > MAX_SEGMENT:
            return f"a path segment of {len(s.encode('utf-8'))} bytes, over 255"
    return None


def _show(p: str) -> str:
    return repr(p[:120] + ("..." if len(p) > 120 else ""))


def member_path(name: str, is_dir: bool) -> str:
    """The root-relative path of a hard link's target: one leading ./ dropped, a directory's one trailing /; "" is the root itself."""
    p = name
    if p.startswith("./"):
        p = p[2:]
    elif p == ".":
        p = ""
    if is_dir and p.endswith("/"):
        p = p[:-1]
    if p == "" and not is_dir:
        raise Refused(f"{_show(name)}: the root of the archive is no file")
    if p:
        why = path_problem(p)
        if why:
            raise Refused(f"{_show(name)}: {why}")
    return p


OK_TYPES = (tarfile.REGTYPE, tarfile.AREGTYPE, tarfile.LNKTYPE, tarfile.SYMTYPE, tarfile.DIRTYPE)
_FILE, _HARD, _SYM, _DIR = "file", "hard link", "symlink", "directory"


def entry_path(raw: str, kind: str, first: bool, root_seen: bool) -> str:
    """The root-relative path of a member from its name as the header carries it (`raw`, trailing slashes kept). The root entry ./ is ""
    and comes once, first and as a directory (decision 1); one leading ./ is dropped; a trailing / only on a directory (decision 2);
    any other empty segment, a bare / and a//b are refused."""
    if raw == "./":
        if kind != _DIR:
            raise Refused(f"'./': the root entry ./ comes only as a directory, this one is a {kind}")
        if root_seen:
            raise Refused("'./': a path seen before (the root entry ./ comes only once)")
        if not first:
            raise Refused("'./': the root entry ./ comes only as the first entry")
        return ""
    p = raw[2:] if raw.startswith("./") else raw
    if p == "":
        raise Refused("a member with an empty name")
    if p.startswith("/"):
        raise Refused(f"{_show(raw)}: an absolute path")
    if p.endswith("/"):
        if kind != _DIR:
            raise Refused(f"{_show(raw)}: a trailing / on a {kind}: only a directory entry may end in /")
        p = p[:-1]
    why = path_problem(p)
    if why:
        raise Refused(f"{_show(raw)}: {why}")
    return p


class _Info(tarfile.TarInfo):
    """tarfile's header reader with the dialect's checks of what comes before a member: an extension payload of at most 64 KiB, no sparse
    header and no Solaris extended header. tarfile calls this for every header block, the ones after a long-name header included.

    It also keeps what tarfile throws away: `raw_name`, the name as the header carries it (the ustar prefix and name fields, a GNU long
    name or a PAX path, whichever tarfile applied last, with every trailing slash), and `raw_type`, the type byte before tarfile turns an
    old-style regular entry whose name ends in / into a directory."""

    raw_name = ""
    raw_type = b""

    @classmethod
    def _keep_raw(cls, obj, buf: bytes, encoding: str, errors: str):  # noqa: ANN001, ANN206  tarfile's own objects
        name = tarfile.nts(buf[0:100], encoding, errors)
        prefix = tarfile.nts(buf[345:500], encoding, errors)
        if prefix and obj.type not in tarfile.GNU_TYPES:   # the same join tarfile makes, before its strip
            name = prefix + "/" + name
        obj.raw_name, obj.raw_type = name, buf[156:157]
        return obj

    @classmethod
    def frombuf(cls, buf, encoding, errors):  # noqa: ANN001, ANN206  tarfile's own hook
        return cls._keep_raw(super().frombuf(buf, encoding, errors), buf, encoding, errors)

    @classmethod
    def _frombuf(cls, buf, encoding, errors, **kw):  # noqa: ANN001, ANN003, ANN206  tarfile's own hook (Python 3.12 and later fixes)
        return cls._keep_raw(super()._frombuf(buf, encoding, errors, **kw), buf, encoding, errors)

    def _proc_gnulong(self, tf):  # noqa: ANN001, ANN202  tarfile's own hook
        # tarfile's first read here is the payload; it removes a directory's trailing / after it, so the payload is kept as it was read.
        stream, before = tf.fileobj, tf.fileobj.__dict__.get("read")
        real, payload = stream.read, []

        def read(n: int = -1) -> bytes:
            data = real(n)
            if not payload:
                payload.append(data)
            return data

        stream.read = read
        try:
            nxt = super()._proc_gnulong(tf)
        finally:
            if before is None:
                del stream.read
            else:
                stream.read = before
        if self.type == tarfile.GNUTYPE_LONGNAME and payload:
            nxt.raw_name = tarfile.nts(payload[0], tf.encoding, tf.errors)
        return nxt

    def _apply_pax_info(self, pax_headers, encoding, errors):  # noqa: ANN001, ANN202  tarfile's own hook
        super()._apply_pax_info(pax_headers, encoding, errors)
        if "path" in pax_headers:   # tarfile strips the trailing slashes of the copy it sets as the name
            self.raw_name = pax_headers["path"]

    def _proc_member(self, tf):  # noqa: ANN001  tarfile's own hook
        if self.type in EXTENSIONS and self.size > MAX_EXT:
            raise Refused(f"an extension header of {self.size} bytes, over 64 KiB")
        if self.type == tarfile.GNUTYPE_SPARSE:
            raise Refused("a sparse file")
        if self.type == tarfile.SOLARIS_XHDTYPE:
            raise Refused("a Solaris extended header")
        return super()._proc_member(tf)


class _Decoded:
    """The decoded stream as tarfile reads it: every byte counted, the 128 GiB ceiling held, and the last KEEP bytes kept (whole chunks, no
    copy) so the bytes after the end blocks can be checked. tarfile reads at most TAR_BUFSIZE ahead of its offset, and a pipe may answer a
    read with fewer bytes than asked, so the window is measured in bytes, never in chunks."""

    KEEP = 2 * (1 << 20)   # twice TAR_BUFSIZE

    def __init__(self, raw) -> None:  # noqa: ANN001  a binary stream
        self.raw, self.pos, self.chunks, self.window_start, self.kept = raw, 0, [], 0, 0

    def read(self, n: int = -1) -> bytes:
        data = self.raw.read(n) if n is not None and n >= 0 else self.raw.read()
        self.pos += len(data)
        if self.pos > MAX_DECODED:
            raise Refused(f"the decoded stream holds more than {MAX_DECODED} bytes, over the ceiling of decoded bytes")
        if data:
            self.chunks.append(data)
            self.kept += len(data)
            while len(self.chunks) > 1 and self.kept - len(self.chunks[0]) >= self.KEEP:
                first = self.chunks.pop(0)
                self.kept -= len(first)
                self.window_start += len(first)
        return data

    def since(self, offset: int) -> bytes:
        """The bytes read from `offset` on (an offset inside the kept chunks)."""
        if offset < self.window_start:
            raise Refused("the end of the tar stream fell out of the kept chunks")
        return b"".join(self.chunks)[offset - self.window_start:]


def _target_problem(target: str) -> Optional[str]:
    if not target:
        return "an empty target"
    if target.startswith("/"):
        return "an absolute target (make links relative when you build the archive)"
    if "\\" in target or any(_is_control(c) for c in target):
        return "a target with a backslash or a control character"
    if len(target.encode("utf-8")) > MAX_PATH:
        return "a target over 4096 bytes"
    return None


def _resolve(link: str, symlinks: Dict[str, str], kinds: Dict[str, str], implied: Set[str]) -> Optional[str]:
    """Why the symlink `link` does not end inside the root at a member of the archive, or None. One segment at a time from the link's own
    directory; a symlink met on the way is followed (at most MAX_LINKS in all) from the directory that holds it."""
    cur = link.split("/")[:-1]
    rest = symlinks[link].split("/")
    follows = 1
    while rest:
        s = rest.pop(0)
        if s in ("", "."):
            continue
        if s == "..":
            if not cur:
                return "escapes the root of the archive"
            cur.pop()
            continue
        here = "/".join(cur + [s])
        kind = kinds.get(here) or (_DIR if here in implied else None)
        if kind is None:
            return f"is dangling: {here!r} is no member"
        if kind == _SYM:
            follows += 1
            if follows > MAX_LINKS:
                return f"follows more than {MAX_LINKS} links (a cycle?)"
            rest = symlinks[here].split("/") + rest
            continue
        if kind in (_FILE, _HARD) and rest:
            return f"is dangling: it goes on below the file {here!r}"
        cur.append(s)
    if not cur:
        return "resolves to the root of the archive itself"
    end = "/".join(cur)
    if end not in kinds:
        return f"is dangling: it ends at {end!r}, a directory no member names"
    return None


def _kind_name(t: bytes) -> str:
    return KINDS.get(t, f"an entry of kind {t!r}")


def scan_tar(raw) -> Measure:  # noqa: ANN001  a binary stream: the decoder's output, or a BytesIO in tests
    """Reads one decoded tar stream to its end with tarfile in stream mode and holds it to the archive dialect of the contract. Returns
    what it measured; raises Refused with the reason for the first rule an entry breaks."""
    dec = _Decoded(raw)
    kinds: Dict[str, str] = {}          # explicit member path -> kind ("" is the root entry)
    implied: Set[str] = set()           # parents no member names
    sizes: Dict[str, int] = {}          # regular files -> size, for hard links
    symlinks: Dict[str, str] = {}
    members = files = unpacked = 0
    try:
        with tarfile.open(fileobj=dec, mode="r|", tarinfo=_Info, encoding="utf-8", errors="strict", bufsize=TAR_BUFSIZE) as tf:
            while True:
                m = tf.next()
                tf.members.clear()   # stream mode keeps every TarInfo it read; the scan needs none of them
                bad_globals = sorted(k for k in tf.pax_headers if k != "comment")
                if bad_globals:
                    raise Refused(f"a PAX global header with the key {bad_globals[0]!r}: a global header may hold only comment")
                if m is None:
                    break
                if m.type not in OK_TYPES:
                    raise Refused(f"{_show(m.name)}: {_kind_name(m.type)}")
                if m.sparse is not None or any(k.startswith("GNU.sparse.") for k in m.pax_headers):
                    raise Refused(f"{_show(m.name)}: a sparse file")
                kind = {tarfile.LNKTYPE: _HARD, tarfile.SYMTYPE: _SYM, tarfile.DIRTYPE: _DIR}.get(m.type, _FILE)
                if kind == _DIR and m.raw_type in (tarfile.AREGTYPE, tarfile.REGTYPE):
                    raise Refused(f"{_show(m.raw_name)}: a trailing / on an old-style regular entry (type 0 or NUL): only a directory "
                                  "entry may end in /")
                p = entry_path(m.raw_name or m.name, kind, members == 0, "" in kinds)
                if kind == _FILE and m.size > MAX_FILE:
                    raise Refused(f"{_show(p)}: a file of {m.size} bytes, over the 16 GiB ceiling of one file")
                if kind != _FILE and m.size != 0:
                    raise Refused(f"{_show(p)}: a {kind} header with a size of {m.size} bytes")
                members += 1
                if members > MAX_MEMBERS:
                    raise Refused(f"more than {MAX_MEMBERS} members")
                segs = p.split("/") if p else []
                parents = ["/".join(segs[:i]) for i in range(1, len(segs))]
                for parent in parents:
                    if kinds.get(parent) == _SYM:
                        raise Refused(f"{_show(p)}: a path below a symlink ({parent!r})")
                    if kinds.get(parent) in (_FILE, _HARD):
                        raise Refused(f"{_show(p)}: a path below a file ({parent!r})")
                if p in implied and kind == _SYM:
                    raise Refused(f"{_show(p)}: a symlink at a path that is a parent of another member")
                if p in kinds or p in implied:
                    raise Refused(f"{_show(p)}: a path seen before")
                if kind == _HARD:
                    target = member_path(m.linkname, False) if not m.linkname.startswith("/") else None
                    if target is None:
                        raise Refused(f"{_show(p)}: a hard link with an absolute target")
                    if target not in sizes:
                        raise Refused(f"{_show(p)}: a hard link that names no earlier regular file ({_show(m.linkname)})")
                    files += 1
                    unpacked += sizes[target]
                elif kind == _SYM:
                    why = _target_problem(m.linkname)
                    if why:
                        raise Refused(f"{_show(p)}: a symlink with {why}")
                    symlinks[p] = m.linkname
                elif kind == _FILE:
                    files += 1
                    unpacked += m.size
                    sizes[p] = m.size
                if p == "" and kind != _DIR:
                    raise Refused("the root of the archive is no directory")
                implied.update(x for x in parents if x not in kinds)
                kinds[p] = kind
            end = tf.offset
    except UnicodeDecodeError:
        raise Refused("a header with a name that is not UTF-8") from None
    except RecursionError:
        raise Refused("a run of extension headers too long to read (more than Python's recursion limit allows before one member)") from None
    except (tarfile.TarError, EOFError, ValueError) as e:
        raise Refused(f"the tar stream is truncated or malformed ({e})") from None
    _check_end(dec, end)
    for link in sorted(symlinks):
        why = _resolve(link, symlinks, kinds, implied)
        if why:
            raise Refused(f"{_show(link)}: the symlink to {_show(symlinks[link])} {why}")
    dirs = {k for k, v in kinds.items() if v == _DIR and k} | implied
    return Measure(tar_bytes=dec.pos, unpacked_bytes=unpacked, members=members, files=files, dirs=dirs)


def _check_end(dec: _Decoded, end: int) -> None:
    """After the last member: at least the two end blocks, and nothing but zero bytes to the end of the decoded stream."""
    rest = dec.since(end)
    trailing = len(rest)
    nonzero = rest.strip(b"\0") != b""
    while True:
        chunk = dec.read(READ_CHUNK)
        if not chunk:
            break
        trailing += len(chunk)
        nonzero = nonzero or chunk.strip(b"\0") != b""
    if nonzero:
        raise Refused("non-zero bytes after the end of the tar stream (or a header tarfile cannot read)")
    if trailing < 2 * tarfile.BLOCKSIZE:
        raise Refused(f"the tar stream is truncated: {trailing} bytes after the last member, not the two end blocks")


def check_bins(m: Measure, bins: Sequence[str]) -> None:
    for b in bins:
        if b not in m.dirs:
            raise Refused(f"--bin {b}: no directory of the archive has that path")


# ---------------------------------------------------------------- the one pass: SHA-256, zstd and the tar scan from one read

def one_pass(archive: Path, zstd: str) -> Tuple[str, int, Measure]:
    """Reads `archive` once. Every byte goes to SHA-256 and to the decoder's standard input; the decoder's output goes to scan_tar.
    Returns (hex digest, bytes read, measure). The first chunk is read before the decoder starts: input that does not open with the zstd
    frame magic is refused there, and the decoder never sees it. A decoder that exits non-zero is reported as such, before any reason of
    the scan."""
    h = hashlib.sha256()
    count = [0]
    feed_error: List[str] = []
    err_tail = bytearray()
    try:
        with open(archive, "rb") as probe:
            first = probe.read(READ_CHUNK)
    except OSError as e:
        raise Refused(f"reading the archive: {e.strerror or e}") from None
    if not first.startswith(ZSTD_MAGIC):
        raise Refused(f"the archive does not start with the zstd frame magic 28 B5 2F FD (it starts {first[:4].hex(' ').upper() or 'empty'}), "
                      "refused before the decoder runs: the fill and agentd take only zstd, not gzip, xz, lz4 or a skippable frame first")
    try:
        proc = subprocess.Popen([zstd, "-d", "-c", "--memory=128MB"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)  # nosec B603: argument list, no shell, the zstd program the operator named  # nosemgrep: dangerous-subprocess-use-audit -- argument list built here from its own options and paths, no shell
    except OSError as e:
        raise Fail(f"zstd {zstd} cannot start: {e.strerror or e}") from None

    def feed() -> None:
        # The first chunk was read above; the rest is read from where it ended, so every byte is read once and hashed in order.
        try:
            with open(archive, "rb") as f:
                f.seek(len(first))
                chunk = first
                while chunk:
                    h.update(chunk)
                    count[0] += len(chunk)
                    proc.stdin.write(chunk)
                    chunk = f.read(READ_CHUNK)
        except BrokenPipeError:
            feed_error.append("the decoder stopped reading")
        except OSError as e:
            feed_error.append(f"reading the archive: {e}")
        finally:
            try:
                proc.stdin.close()
            except OSError:
                pass

    def drain() -> None:
        for chunk in iter(lambda: proc.stderr.read(4096), b""):
            err_tail.extend(chunk)
            del err_tail[:-4096]

    threads = [threading.Thread(target=feed, daemon=True), threading.Thread(target=drain, daemon=True)]
    for t in threads:
        t.start()
    refused: Optional[Refused] = None
    measure: Optional[Measure] = None
    try:
        measure = scan_tar(proc.stdout)
    except Refused as e:
        refused = e
    if refused is not None:
        try:
            rc = proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()   # the scan stopped early: the decoder still has output that nobody reads
            proc.wait()
            rc = 0
    else:
        rc = proc.wait()
    for t in threads:
        t.join()
    proc.stdout.close()
    proc.stderr.close()
    if rc != 0 and not (refused is not None and rc < 0):
        msg = tail(err_tail.decode("utf-8", "replace"), 2) or "no message"
        raise Refused(f"the zstd decoder exited {rc} (a window over 2^27 bytes, a corrupt or truncated frame, or no zstd frame): {msg}")
    if refused is not None:
        raise refused
    if feed_error:
        raise Refused(feed_error[0])
    if measure is None:
        raise Refused("the tar scan returned nothing")
    return h.hexdigest(), count[0], measure


# ---------------------------------------------------------------- AWS

def answer(out: str, what: str, show: bool = True) -> dict:
    """The JSON object an AWS CLI call printed, or Fail with one line when it printed something else (a proxy page, a text answer). With
    show=False (an answer that may carry credentials) the line names the length of the answer, never its text."""
    seen = repr(out.strip()[:80]) if show else f"{len(out)} characters, not shown"
    try:
        doc = json.loads(out)
    except ValueError:
        raise Fail(f"{what}: the AWS CLI answer is not JSON ({seen})") from None
    if not isinstance(doc, dict):
        raise Fail(f"{what}: the AWS CLI answer is not a JSON object ({seen})")
    return doc


def _creds(out: str, what: str) -> dict:
    creds = answer(out, what, show=False).get("Credentials")
    if not isinstance(creds, dict) or not all(isinstance(creds.get(k), str) for k in ("AccessKeyId", "SecretAccessKey", "SessionToken")):
        raise Fail(f"{what}: the AWS CLI answer names no credentials")
    return creds


class Aws(gs.Aws):
    """gomod_store's AWS wrapper (the profile of the selected entry, assumed-role credentials only in the child's environment) with this
    script's own list of passing errors: a 409 ConditionalRequestConflict is not tried again here, the put loop tries it at most 3 times.
    An answer that is not JSON is one Fail line."""

    def call(self, args: Sequence[str], attempts: int = 5) -> Tuple[int, str, str]:
        self._refresh()
        rc, out, err = 1, "", ""
        for i in range(attempts):
            try:
                p = subprocess.run([self.aws_bin, "--output", "json", "--region", self.region, *args], capture_output=True, text=True, env=self._env())  # nosec B603: argument list built here, no shell, program is the configured aws binary  # nosemgrep: dangerous-subprocess-use-audit -- argument list built here from its own options and paths, no shell
            except OSError as e:
                raise Fail(f"the AWS CLI {self.aws_bin} cannot start: {e.strerror or e}") from None
            rc, out, err = p.returncode, p.stdout, p.stderr
            if rc == 0 or not TRANSIENT.search(err) or i == attempts - 1:
                break
            self.sleep(min(30.0, (2 ** i) + 0.5))
        return rc, out, err

    def assume(self, role_arn: str) -> None:
        self.role_arn = role_arn
        self.creds = None
        rc, out, err = self.call(["sts", "assume-role", "--role-arn", role_arn, "--role-session-name", "toolchain-fill-" + secrets.token_hex(3)])
        if rc != 0:
            raise Fail(f"assume-role {role_arn.rsplit('/', 1)[-1]}: {tail(err, 2)}")
        self.creds = _creds(out, f"assume-role {role_arn.rsplit('/', 1)[-1]}")
        self.assumed_at = time.time()

    def _refresh(self) -> None:
        if self.role_arn and self.creds and time.time() - self.assumed_at > gs.ASSUME_REFRESH_S:
            arn = self.role_arn
            self.creds = None
            rc, out, err = self.call(["sts", "assume-role", "--role-arn", arn, "--role-session-name", "toolchain-fill-" + secrets.token_hex(3)])
            if rc != 0:
                raise Fail(f"assume-role refresh: {tail(err, 2)}")
            self.creds = _creds(out, "assume-role refresh")
            self.assumed_at = time.time()


class Bucket(gs.Bucket):
    """gomod_store's bucket reads, with an answer that is not JSON as one Fail line."""

    def head(self, key: str) -> Optional[dict]:
        rc, out, err = self.aws.call(["s3api", "head-object", *self._base(key), "--checksum-mode", "ENABLED"])
        if rc == 0:
            return answer(out, f"head {key}")
        if "404" in err or "Not Found" in err or "NoSuchKey" in err:
            return None
        raise Fail(f"head {key}: {tail(err, 2)}")

    def get(self, key: str, scratch: Path) -> Optional[Tuple[bytes, str]]:
        dst = scratch / ("get-" + secrets.token_hex(4))
        rc, out, err = self.aws.call(["s3api", "get-object", *self._base(key), str(dst)])
        if rc == 0:
            try:
                data = dst.read_bytes()
            except OSError as e:
                raise Fail(f"get {key}: the downloaded copy under TMPDIR cannot be read ({e.strerror or e})") from None
            return data, str(answer(out, f"get {key}").get("ETag", ""))
        if "NoSuchKey" in err or "404" in err or "Not Found" in err:
            return None
        raise Fail(f"get {key}: {tail(err, 2)}")


def put_create_only(bucket: Bucket, key: str, body: Path, size: int, sha_hex: str, content_type: str) -> str:
    """One create-only put of `body` at `key`; `put` or `exists` (the same ContentLength and ChecksumSHA256), else Fail CONFLICT."""
    b64 = base64.b64encode(bytes.fromhex(sha_hex)).decode()
    args = ["s3api", "put-object", "--bucket", bucket.name, "--key", key, "--expected-bucket-owner", bucket.account, "--body", str(body),
            "--if-none-match", "*", "--checksum-sha256", b64, "--server-side-encryption", "AES256", "--content-type", content_type]
    for attempt in range(1 + CONFLICT_RETRIES):
        rc, _, err = bucket.aws.call(args)
        if rc == 0:
            return "put"
        if "PreconditionFailed" in err or "(412)" in err:
            head = bucket.head(key)
            if head is None:
                raise Fail(f"{key}: the create-only put was refused and the key cannot be read back")
            if head.get("ContentLength") == size and head.get("ChecksumSHA256") == b64:
                return "exists"
            hint = (" (a fill of this archive with another --name or --bin: the record cannot change, only a new archive resolves it)"
                    if key.endswith(".json") else "")
            raise Fail(f"CONFLICT {key}: the store holds other bytes at this key (ContentLength {head.get('ContentLength')}); "
                       f"nothing was overwritten{hint}")
        if ("ConditionalRequestConflict" in err or "(409)" in err) and attempt < CONFLICT_RETRIES:
            bucket.aws.sleep(1.0 + attempt)
            continue
        raise Fail(f"put {key}: {tail(err, 2)}")
    raise Fail(f"put {key}: no answer")  # pragma: no cover  the loop always returns or raises


# ---------------------------------------------------------------- commands

def settings(args: argparse.Namespace, env: Dict[str, str]) -> dict:
    account, region = env.get("HAMH_ACCOUNT", ""), env.get("HAMH_REGION", "")
    if not account or not region:
        raise ListError("HAMH_ACCOUNT and HAMH_REGION are not set: run through scripts/toolchain-store.sh (it selects the accounts.json entry)")
    if not env.get("TMPDIR"):
        raise ListError(NO_TMPDIR)
    bucket = args.bucket or bucket_name(args.stage, account)
    if not bucket.startswith(f"hamh-{args.stage}-toolchain-"):
        raise ListError(f"--bucket {bucket}: a store bucket is named hamh-{args.stage}-toolchain-*")
    factor = float(env.get("TOOLCHAIN_STORE_RETRY_S", "1") or "1")
    return {"account": account, "region": region, "profile": env.get("HAMH_PROFILE") or env.get("AWS_PROFILE", ""), "bucket": bucket,
            "role": f"arn:aws:iam::{account}:role/{filler_role(args.stage)}", "aws_bin": env.get("TOOLCHAIN_STORE_AWS_BIN", "aws"),
            "sleep": (lambda s: time.sleep(s * factor))}


def connect(args: argparse.Namespace, st: dict) -> Bucket:
    aws = Aws(st["aws_bin"], st["region"], st["profile"], sleep=st["sleep"])
    rc, out, err = aws.call(["sts", "get-caller-identity"])
    if rc != 0:
        raise Fail(f"sts get-caller-identity: {tail(err, 2)}")
    got = str(answer(out, "sts get-caller-identity").get("Account", ""))
    if got != st["account"]:
        raise Fail(f"account {got} is not the selected entry's ({st['account']}); nothing was changed")
    if not args.no_assume_role:
        aws.assume(st["role"])
    return Bucket(aws, st["bucket"], st["account"])


def fresh_dir(env: Dict[str, str], what: str) -> Path:
    """A fresh directory under $TMPDIR/<what>; never the system temp folder. A folder that cannot be made is one Fail line."""
    if not env.get("TMPDIR"):
        raise ListError(NO_TMPDIR)
    base = Path(env["TMPDIR"]) / what
    try:
        base.mkdir(parents=True, exist_ok=True)
        return Path(tempfile.mkdtemp(prefix=datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M%SZ-"), dir=str(base)))
    except OSError as e:
        raise Fail(f"scratch: cannot make a folder under {base} (TMPDIR): {e.strerror or e}") from None


def find_zstd(explicit: Optional[str], env: Dict[str, str]) -> str:
    cand = explicit or env.get("TOOLCHAIN_STORE_ZSTD") or shutil.which("zstd", path=env.get("PATH", ""))
    if not cand or not (os.path.isfile(cand) and os.access(cand, os.X_OK)):
        raise ListError(NO_ZSTD + (f" ({cand} is not an executable file)" if cand else ""))
    return cand


def check_archive(path: str) -> int:
    try:
        st = os.stat(path)
    except OSError:
        st = None
    if st is None or not S_ISREG(st.st_mode):
        raise ListError(f"--archive {path}: not a regular file")
    if st.st_size == 0:
        raise ListError(f"--archive {path}: empty")
    if st.st_size > MAX_ARCHIVE:
        raise ListError(f"--archive {path}: {st.st_size} bytes, over 5368709120 (one S3 PUT, so S3 keeps the full SHA-256)")
    return st.st_size


def check_fill_args(args: argparse.Namespace) -> List[str]:
    if not NAME.match(args.name):
        raise ListError(f"--name {args.name!r}: a name matches {NAME.pattern}")
    bins = args.bin or []
    if len(bins) > MAX_BINS:
        raise ListError(f"{len(bins)} --bin given: at most 8")
    for b in bins:
        if not bin_ok(b):
            raise ListError(f"--bin {b!r}: not a plain relative path of ASCII (no leading or trailing /, no empty, '.' or '..' segment, no backslash, no control character)")
    if len(set(bins)) != len(bins):
        raise ListError("a --bin given twice")
    return bins


def cmd_fill(args: argparse.Namespace, env: Dict[str, str]) -> int:
    st = settings(args, env)
    bins = check_fill_args(args)
    size = check_archive(args.archive)
    zstd = find_zstd(args.zstd, env)
    archive = Path(args.archive)
    say(f"PRECHECK stage={args.stage} account={st['account']} bucket={st['bucket']} archive={archive} bytes={size} name={args.name} "
        f"bin={','.join(bins) or '-'} zstd={zstd}")
    started = time.time()
    digest, read, measure = one_pass(archive, zstd)
    if read != size:
        raise Refused(f"read {read} bytes, the file held {size} when the fill started: the archive changed")
    check_bins(measure, bins)
    record = build_record(digest, read, args.name, bins, measure)
    text = record_text(record)
    parse_record(text.encode(), digest)
    say(f"ARCHIVE ok sha256={digest} bytes={read} tarBytes={measure.tar_bytes} unpacked={measure.unpacked_bytes} members={measure.members} "
        f"files={measure.files} seconds={time.time() - started:.1f}")
    say("RECORD " + text.rstrip("\n"))
    say(f"URL {record_url(store_url(st['bucket'], st['region']), digest)}")
    counts = (f"sha256={digest} bytes={read} unpacked={measure.unpacked_bytes} members={measure.members} files={measure.files} "
              f"name={args.name} bucket={st['bucket']}")
    if args.dry_run:
        say(f"PLAN put s3://{st['bucket']}/{archive_key(digest)}")
        say(f"PLAN put s3://{st['bucket']}/{record_key(digest)}")
        say(f"{digest}  # {args.name}")
        say(f"TOOLCHAIN-FILL DRY-RUN stage={args.stage} {counts}")
        return 0
    bucket = connect(args, st)
    say(f"ACCOUNT ok {st['account']} writer={'profile ' + st['profile'] if args.no_assume_role else 'role ' + filler_role(args.stage)}")
    scratch = fresh_dir(env, "toolchain-fill")
    rec_file = scratch / "record.json"
    try:
        rec_file.write_text(text)
    except OSError as e:
        raise Fail(f"scratch: cannot write {rec_file} (under TMPDIR): {e.strerror or e}") from None
    a_state = put_create_only(bucket, archive_key(digest), archive, read, digest, "application/zstd")
    say(f"OBJECT {a_state} {archive_key(digest)}")
    r_state = put_create_only(bucket, record_key(digest), rec_file, len(text.encode()), hashlib.sha256(text.encode()).hexdigest(), "application/json")
    say(f"OBJECT {r_state} {record_key(digest)}")
    say(f"{digest}  # {args.name}")
    say(f"TOOLCHAIN-FILL PASS stage={args.stage} {counts} archive={a_state} record={r_state}")
    return 0


def list_store(bucket: Bucket) -> List[str]:
    """Every key under archives/, page by page (the CLI's --max-items and --starting-token)."""
    keys: List[str] = []
    token: Optional[str] = None
    while True:
        args = ["s3api", "list-objects-v2", "--bucket", bucket.name, "--expected-bucket-owner", bucket.account, "--prefix", PREFIX,
                "--max-items", "1000"]
        if token:
            args += ["--starting-token", token]
        rc, out, err = bucket.aws.call(args)
        if rc != 0:
            raise Fail(f"list {bucket.name}: {tail(err, 2)}")
        doc = answer(out, f"list {bucket.name}") if out.strip() else {}
        contents = doc.get("Contents") or []
        if not isinstance(contents, list) or not all(isinstance(o, dict) and isinstance(o.get("Key"), str) for o in contents):
            raise Fail(f"list {bucket.name}: the AWS CLI answer holds no list of keys")
        keys += [o["Key"] for o in contents]
        token = doc.get("NextToken")
        if not token:
            return keys


def audit(bucket: Bucket, digest: str, keys: Set[str], scratch: Path) -> Optional[str]:
    """Why the toolchain `digest` of the store is not complete and sound, or None."""
    sha12 = digest[:12]
    if record_key(digest) not in keys:
        return f"{sha12}: no record ({record_key(digest)})" + ("" if archive_key(digest) in keys else "; the store does not hold it")
    got = bucket.get(record_key(digest), scratch)
    if got is None:
        return f"{sha12}: the record cannot be read"
    try:
        rec = parse_record(got[0], digest)
    except ValueError as e:
        return f"{sha12}: the record does not parse to the contract: {e}"
    head = bucket.head(archive_key(digest)) if archive_key(digest) in keys else None
    if head is None:
        return f"{sha12}: a record with no archive ({archive_key(digest)})"
    if head.get("ContentLength") != rec["bytes"]:
        return f"{sha12}: the archive holds {head.get('ContentLength')} bytes, the record says {rec['bytes']}"
    if head.get("ChecksumSHA256") != base64.b64encode(bytes.fromhex(digest)).decode():
        return f"{sha12}: the archive's ChecksumSHA256 is {'absent' if not head.get('ChecksumSHA256') else 'another digest'}"
    return None


def cmd_check(args: argparse.Namespace, env: Dict[str, str]) -> int:
    st = settings(args, env)
    bucket = connect(args, st)
    scratch = fresh_dir(env, "toolchain-check")
    keys = list_store(bucket)
    held = set(keys)
    if args.sha256:
        why = audit(bucket, args.sha256, held, scratch)
        if why:
            say(f"TOOLCHAIN-CHECK FAIL stage={args.stage} {why}")
            return 1
        say(f"TOOLCHAIN-CHECK PASS stage={args.stage} toolchains=1")
        return 0
    problems: List[str] = []
    digests: Set[str] = set()
    for k in keys:
        m = KEY.match(k)
        if m:
            digests.add(m.group(1))
        else:
            problems.append(f"{k}: a key under archives/ that is no archive and no record")
    good = 0
    for d in sorted(digests):
        if record_key(d) not in held:
            say(f"INCOMPLETE {d[:12]} (an archive with no record: fill that archive again)")
            continue
        why = audit(bucket, d, held, scratch)
        if why:
            problems.append(why)
        else:
            good += 1
            say(f"TOOLCHAIN ok {d}")
    for p in problems:
        say(f"CHECK FAIL {p}")
    if problems:
        say(f"TOOLCHAIN-CHECK FAIL stage={args.stage} problems={len(problems)} bucket={st['bucket']}")
        return 1
    say(f"TOOLCHAIN-CHECK PASS stage={args.stage} toolchains={good}")
    return 0


class _Parser(argparse.ArgumentParser):
    """A usage error is one line (ListError), not argparse's usage text and message."""

    def error(self, message: str):  # noqa: ANN201  argparse's hook
        raise ListError(message)


def _stage_word(text: str) -> str:
    import aws_target  # noqa: PLC0415  the script's own folder is on the path, as for gomod_store
    if not aws_target.is_stage_name(text):
        raise argparse.ArgumentTypeError(f"{text!r} is not a stage name (direct, or a lowercase letter and at most 10 lowercase letters or digits)")
    return text


def _digest(text: str) -> str:
    if not DIGEST.match(text):
        raise argparse.ArgumentTypeError(f"{text!r} is not 64 lowercase hex digits")
    return text


def parser() -> argparse.ArgumentParser:
    p = _Parser(prog="toolchain-store.sh", description="Fill and audit the toolchain store of a stage (issue 1188). fill checks one .tar.zst "
                "in one pass and uploads it with its record, create-only, as the filler role; check audits every record and archive of the store.")
    sub = p.add_subparsers(dest="cmd", required=True, parser_class=_Parser, metavar="{fill,check}")
    for name, text in (("fill", "check a .tar.zst in one pass, then upload it and its record"), ("check", "audit the store")):
        s = sub.add_parser(name, help=text)
        s.add_argument("--stage", required=True, type=_stage_word)
        s.add_argument("--bucket")
        s.add_argument("--no-assume-role", action="store_true", help="use the current credentials as they are, not the filler role")
    f = sub.choices["fill"]
    f.add_argument("--archive", required=True)
    f.add_argument("--name", required=True)
    f.add_argument("--bin", action="append", help="a directory of the archive that goes on PATH (0 to 8, in this order)")
    f.add_argument("--dry-run", action="store_true")
    f.add_argument("--zstd", help="the zstd program (default: zstd on PATH)")
    sub.choices["check"].add_argument("--sha256", type=_digest)
    return p


def main(argv: Optional[Sequence[str]] = None, env: Optional[Dict[str, str]] = None) -> int:
    env = dict(os.environ if env is None else env)
    cmd = "FILL"
    try:
        args = parser().parse_args(argv)
        cmd = "FILL" if args.cmd == "fill" else "CHECK"
        return cmd_fill(args, env) if args.cmd == "fill" else cmd_check(args, env)
    except SystemExit as e:
        return 0 if e.code in (0, None) else 2
    except ListError as e:
        print(f"toolchain-store: refused: {e}", file=sys.stderr)
        return 2
    except Refused as e:
        say(f"TOOLCHAIN-FILL FAIL archive {e}")
        return 1
    except Fail as e:
        say(f"TOOLCHAIN-{cmd} FAIL {e}")
        return 1


if __name__ == "__main__":
    sys.exit(main())
