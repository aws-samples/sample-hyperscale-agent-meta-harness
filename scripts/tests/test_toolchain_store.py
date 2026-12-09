"""Tests for scripts/toolchain-store.sh (scripts/lib/toolchain_store.py): the operator step that fills the toolchain store (issue 1188).

The store is a create-only S3 bucket of `.tar.zst` archives, each with a JSON record, that agentd unpacks for a run whose repository commits
`.ham/toolchains`. `fill` reads an archive once (SHA-256 and the zstd decoder fed from the same read, the decoded tar read in stream mode),
holds every member to the archive dialect of the contract, measures the record's counts and uploads archive then record with create-only
puts as the filler role. `check` audits a store. AWS is a fake `aws` that enforces what the bucket policy enforces, and zstd is a fake that
passes a plain tar behind the zstd frame magic through, so no test needs AWS or a zstd program. Two more tests use a real zstd when one is
on PATH, and print a skip with the reason when none is.
"""

from __future__ import annotations

import base64
import hashlib
import io
import json
import os
import shutil
import subprocess  # nosec B404: tests start the scripts under test and zstd with argument lists, never a shell
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path
from typing import List, Optional, Sequence
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "scripts" / "lib"))
import toolchain_store as ts  # noqa: E402

SCRIPT = REPO / "scripts" / "lib" / "toolchain_store.py"
WRAPPER = REPO / "scripts" / "toolchain-store.sh"
ACCOUNT = "222222222222"
STAGE = "direct"
BUCKET = f"hamh-{STAGE}-toolchain-{ACCOUNT}"
MAGIC = b"\x28\xb5\x2f\xfd"   # the zstd frame magic; the fake decoder wants it in front of the plain tar it passes through
REAL_ZSTD = shutil.which("zstd")
NO_ZSTD_REASON = "no zstd program on PATH in this session: install zstd (for example dnf install zstd) to run this test"

# The fake AWS CLI: objects in a directory with the conditional-write and bucket-policy semantics of the store bucket
# (create-only, SSE-S3, the SHA-256 checksum checked and kept for head-object), so a filler the bucket would refuse is refused here.
FAKE_AWS = r'''#!/usr/bin/env python3
import base64, hashlib, json, os, sys
root = os.environ["FAKE_S3_ROOT"]; log = os.environ["FAKE_LOG"]; acct = os.environ["FAKE_ACCOUNT"]
args = sys.argv[1:]
while args and args[0] in ("--output", "--region"): args = args[2:]
with open(log, "a") as f:
    f.write(json.dumps({"argv": args, "key": os.environ.get("AWS_ACCESS_KEY_ID", ""), "profile": os.environ.get("AWS_PROFILE", "")}) + "\n")
def fail(code, op, msg, rc=254):
    sys.stderr.write(f"\nAn error occurred ({code}) when calling the {op} operation: {msg}\n"); sys.exit(rc)
def opts(spec, rest):
    out = {}; i = 0
    while i < len(rest):
        a = rest[i]
        if a in spec:
            if spec[a]: out[a] = rest[i + 1]; i += 2
            else: out[a] = True; i += 1
        else:
            sys.stderr.write(f"aws: error: unrecognized arguments: {a}\n"); sys.exit(252)
    return out
def path(bucket, key): return os.path.join(root, bucket, key)
def meta(bucket, key):
    p = path(bucket, key) + ".fakemeta"
    return json.load(open(p)) if os.path.exists(p) else None
is_filler = os.environ.get("AWS_ACCESS_KEY_ID") == "FAKEFILLERKEY" or os.environ.get("FAKE_PROFILE_WRITES") == "1"
svc, op, rest = args[0], args[1], args[2:]
if op == os.environ.get("FAKE_GARBLE"):   # an answer that is not JSON (a proxy page, a CLI that prints text), exit 0
    print(os.environ.get("FAKE_GARBLE_TEXT", "<html><body>proxy error</body></html>")); sys.exit(0)
if (svc, op) == ("sts", "get-caller-identity"):
    print(json.dumps({"Account": acct, "Arn": f"arn:aws:sts::{acct}:assumed-role/Admin/x"})); sys.exit(0)
if (svc, op) == ("sts", "assume-role"):
    o = opts({"--role-arn": 1, "--role-session-name": 1}, rest)
    if not o["--role-arn"].endswith(":role/hamh-direct-toolchain-filler"):
        fail("AccessDenied", "AssumeRole", "not authorized to perform: sts:AssumeRole")
    word = "fake-filler-"   # the stand-in credentials are built at run time, never a literal
    print(json.dumps({"Credentials": {"AccessKeyId": "FAKEFILLERKEY", "Secret" + "AccessKey": word + "s3cr" + "et", "Session" + "Token": word + "session", "Expiration": "2099-01-01T00:00:00Z"}})); sys.exit(0)
if svc != "s3api": sys.stderr.write("aws: unknown service\n"); sys.exit(252)
def bucket_ok(b, owner, opname):
    if not os.path.isdir(os.path.join(root, b)): fail("NoSuchBucket", opname, "The specified bucket does not exist")
    if owner != acct: fail("AccessDenied", opname, "bucket owner mismatch")
if op == "put-object":
    o = opts({"--bucket": 1, "--key": 1, "--body": 1, "--if-none-match": 1, "--checksum-sha256": 1, "--server-side-encryption": 1,
              "--content-type": 1, "--expected-bucket-owner": 1}, rest)
    b, k = o["--bucket"], o["--key"]
    bucket_ok(b, o.get("--expected-bucket-owner"), "PutObject")
    denied = lambda: fail("AccessDenied", "PutObject", f"User is not authorized to perform: s3:PutObject on resource: arn:aws:s3:::{b}/{k} with an explicit deny in a resource-based policy")
    if not is_filler: denied()
    if o.get("--server-side-encryption") != "AES256": denied()
    if o.get("--if-none-match") != "*": denied()
    if "--checksum-sha256" not in o: denied()
    body = open(o["--body"], "rb").read()
    if o["--checksum-sha256"] != base64.b64encode(hashlib.sha256(body).digest()).decode():
        fail("BadDigest", "PutObject", "The SHA256 you specified did not match the calculated checksum.")
    want = int(os.environ.get("FAKE_409", "0"))
    counter = os.path.join(root, f"conflicts-{want}-" + k.replace("/", "_"))
    seen = int(open(counter).read()) if os.path.exists(counter) else 0
    if seen < want:
        open(counter, "w").write(str(seen + 1))
        fail("ConditionalRequestConflict", "PutObject", "A conflicting conditional operation is currently in progress against this resource. Please try again.")
    if meta(b, k) is not None: fail("PreconditionFailed", "PutObject", "At least one of the pre-conditions you specified did not hold")
    os.makedirs(os.path.dirname(path(b, k)), exist_ok=True)
    open(path(b, k), "wb").write(body)
    m = {"size": len(body), "sha256": o["--checksum-sha256"], "sse": "AES256"}
    json.dump(m, open(path(b, k) + ".fakemeta", "w"))
    print(json.dumps({"ETag": '"e"', "ChecksumSHA256": m["sha256"], "ServerSideEncryption": "AES256"})); sys.exit(0)
if op == "head-object":
    o = opts({"--bucket": 1, "--key": 1, "--checksum-mode": 1, "--expected-bucket-owner": 1}, rest)
    bucket_ok(o["--bucket"], o.get("--expected-bucket-owner"), "HeadObject")
    m = meta(o["--bucket"], o["--key"])
    if m is None: fail("404", "HeadObject", "Not Found")
    doc = {"ETag": '"e"', "ContentLength": m["size"], "ServerSideEncryption": m.get("sse", "AES256")}
    if m.get("sha256") and o.get("--checksum-mode") == "ENABLED": doc["ChecksumSHA256"] = m["sha256"]
    print(json.dumps(doc)); sys.exit(0)
if op == "get-object":
    o = opts({"--bucket": 1, "--key": 1, "--expected-bucket-owner": 1}, rest[:-1])
    bucket_ok(o["--bucket"], o.get("--expected-bucket-owner"), "GetObject")
    m = meta(o["--bucket"], o["--key"])
    if m is None: fail("NoSuchKey", "GetObject", "The specified key does not exist.")
    open(rest[-1], "wb").write(open(path(o["--bucket"], o["--key"]), "rb").read())
    print(json.dumps({"ETag": '"e"', "ContentLength": m["size"]})); sys.exit(0)
if op == "list-objects-v2":
    o = opts({"--bucket": 1, "--prefix": 1, "--expected-bucket-owner": 1, "--max-items": 1, "--starting-token": 1}, rest)
    bucket_ok(o["--bucket"], o.get("--expected-bucket-owner"), "ListObjectsV2")
    base = os.path.join(root, o["--bucket"]); items = []
    for d, _, fs in os.walk(base):
        for f in fs:
            if f.endswith(".fakemeta"): continue
            k = os.path.relpath(os.path.join(d, f), base)
            if k.startswith(o.get("--prefix", "")): items.append({"Key": k, "Size": os.path.getsize(os.path.join(d, f))})
    items = sorted(items, key=lambda x: x["Key"])
    page = min(int(o.get("--max-items", "1000")), int(os.environ.get("FAKE_PAGE", "1000")))
    start = int(o.get("--starting-token", "0"))
    doc = {"Contents": items[start:start + page]} if items[start:start + page] else {}
    if start + page < len(items): doc["NextToken"] = str(start + page)
    with open(os.path.join(root, "list-pages"), "a") as f: f.write("page\n")
    print(json.dumps(doc) if doc else ""); sys.exit(0)
sys.stderr.write(f"aws: unknown operation {op}\n"); sys.exit(252)
'''

# The fake zstd: `zstd -d -c --memory=128MB` over a plain tar that follows the zstd frame magic. It records its arguments and what it read,
# refuses input without the magic as zstd does, and on request exits non-zero after part of the output or appends bytes.
FAKE_ZSTD = r'''#!/usr/bin/env python3
import hashlib, json, os, sys
data = sys.stdin.buffer.read()
log = os.environ.get("FAKE_ZSTD_LOG")
if log:
    with open(log, "a") as f: f.write(json.dumps({"argv": sys.argv[1:], "sha256": hashlib.sha256(data).hexdigest(), "bytes": len(data)}) + "\n")
if os.environ.get("FAKE_ZSTD_EXIT"):
    sys.stdout.buffer.write(data[4:4 + 512]); sys.stdout.flush()
    sys.stderr.write("zstd: /*stdin*\\ : Decoding error (36) : Corrupted block detected\n"); sys.exit(int(os.environ["FAKE_ZSTD_EXIT"]))
if not data.startswith(b"\x28\xb5\x2f\xfd"):
    sys.stderr.write("zstd: /*stdin*\\: unsupported format\n"); sys.exit(1)
sys.stdout.buffer.write(data[4:] + bytes.fromhex(os.environ.get("FAKE_ZSTD_APPEND", "")))
'''


# ---------------------------------------------------------------- archives made in the test

def ti(name: str, kind: bytes = tarfile.REGTYPE, size: int = 0, mode: int = 0o644, link: str = "") -> tarfile.TarInfo:
    t = tarfile.TarInfo(name)
    t.type, t.size, t.mode, t.linkname, t.mtime = kind, size, mode, link, 1700000000
    return t


def make_tar(entries: Sequence[tuple], fmt: int = tarfile.PAX_FORMAT, global_headers: Optional[dict] = None) -> bytes:
    """entries: ("dir", name) | ("file", name, data[, mode]) | ("hard", name, target) | ("sym", name, target) | ("info", TarInfo[, data]).
    global_headers: the keys of one PAX global header written before the first entry."""
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w", format=fmt, encoding="utf-8", errors="surrogateescape", pax_headers=global_headers) as tf:
        for e in entries:
            if e[0] == "dir":
                tf.addfile(ti(e[1], tarfile.DIRTYPE, mode=0o755))
            elif e[0] == "file":
                tf.addfile(ti(e[1], tarfile.REGTYPE, len(e[2]), e[3] if len(e) > 3 else 0o644), io.BytesIO(e[2]))
            elif e[0] == "hard":
                tf.addfile(ti(e[1], tarfile.LNKTYPE, link=e[2]))
            elif e[0] == "sym":
                tf.addfile(ti(e[1], tarfile.SYMTYPE, mode=0o777, link=e[2]))
            elif e[0] == "info":
                data = e[2] if len(e) > 2 else b""
                tf.addfile(e[1], io.BytesIO(data) if data else None)
            else:
                raise ValueError(e[0])
    return buf.getvalue()


def six_member_tar() -> bytes:
    """The shared vector of the contract: bin/, bin/tool (0755, 20 bytes), lib/, lib/a.txt (12 bytes), lib/b.txt (hard link to lib/a.txt), bin/link -> tool."""
    return make_tar([("dir", "bin/"), ("file", "bin/tool", b"#!/bin/sh\necho tool\n", 0o755), ("dir", "lib/"),
                     ("file", "lib/a.txt", b"hello world\n"), ("hard", "lib/b.txt", "lib/a.txt"), ("sym", "bin/link", "tool")])


def fourth_vector_tar() -> bytes:
    """The fourth shared vector of the contract, laid out as `tar --format=posix -C <dir> -cf - .` writes it: a PAX global header whose only
    key is comment, ./ (the root entry), ./lib/, ./lib/tool (12 bytes), ./lib/a.txt (a hard link to ./lib/tool).
    members=4 files=2 unpackedBytes=24 tarBytes=10240 (one record of 10,240 bytes, as Python's tarfile writes it)."""
    return make_tar([("dir", "./"), ("dir", "./lib/"), ("file", "./lib/tool", b"hello world\n"), ("hard", "./lib/a.txt", "./lib/tool")],
                    global_headers={"comment": "hamh toolchain vector 4"})


def symlink_chain_tar(n: int) -> bytes:
    """l1 -> l2 -> ... -> ln -> f: resolving l1 follows n links."""
    return make_tar([("sym", f"l{i}", f"l{i + 1}") for i in range(1, n)] + [("sym", f"l{n}", "f"), ("file", "f", b"x")])


def extension_run_tar(count: int) -> bytes:
    """`count` PAX extended headers in a row (each with only a comment) before one file: tarfile reads each with one more call level."""
    x = tarfile.TarInfo._create_pax_generic_header({"comment": "c"}, tarfile.XHDTYPE, "utf-8")
    return x * count + make_tar([("file", "f", b"x")])


def raw_name_tar(name: bytes) -> bytes:
    """A ustar stream of a directory lib/ and then a directory whose name field holds `name` byte for byte (tarfile's writer would add a
    slash to a directory name); the header checksum is made again."""
    raw = bytearray(make_tar([("dir", "lib/"), ("dir", "x/")], fmt=tarfile.USTAR_FORMAT))
    hdr = 512
    raw[hdr:hdr + 100] = name.ljust(100, b"\0")
    raw[hdr + 148:hdr + 156] = b" " * 8
    raw[hdr + 148:hdr + 156] = ("%06o\0 " % sum(raw[hdr:hdr + 512])).encode()
    return bytes(raw)


def sized_symlink_tar() -> bytes:
    """A ustar stream whose symlink header carries a size of 512 with a zero block after it: a reader that skips data only for files reads
    that block as the end of the archive and never sees what follows, so the fill refuses a size on any member that is not a file."""
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w", format=tarfile.USTAR_FORMAT) as tf:
        tf.addfile(ti("t", tarfile.REGTYPE, 1), io.BytesIO(b"t"))
        tf.addfile(ti("s", tarfile.REGTYPE, 512, 0o777), io.BytesIO(b"\0" * 512))
    raw = bytearray(buf.getvalue())
    hdr = 1024   # the second header: after the first header and its one data block
    raw[hdr + 156] = ord("2")
    raw[hdr + 157:hdr + 257] = b"t".ljust(100, b"\0")
    raw[hdr + 148:hdr + 156] = b" " * 8
    raw[hdr + 148:hdr + 156] = ("%06o\0 " % sum(raw[hdr:hdr + 512])).encode()
    return bytes(raw)


def scan(data: bytes) -> "ts.Measure":
    return ts.scan_tar(io.BytesIO(data))


# ---------------------------------------------------------------- shared vectors of the contract

class SharedVectors(unittest.TestCase):
    def test_the_record_line_is_the_contract_vector_byte_for_byte(self) -> None:
        rec = ts.build_record(sha256="a" * 64, size=123, name="demo", bins=["bin"],
                              measure=ts.Measure(tar_bytes=10240, unpacked_bytes=44, members=6, files=3))
        want = ('{"bin":["bin"],"bytes":123,"files":3,"members":6,"name":"demo","schema":1,'
                '"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","tarBytes":10240,"unpackedBytes":44}\n')
        self.assertEqual(ts.record_text(rec), want)
        self.assertEqual(ts.parse_record(want.encode(), "a" * 64), rec)

    def test_the_store_url_and_the_record_url_have_the_contract_form(self) -> None:
        url = ts.store_url(ts.bucket_name("direct", "123456789012"), "us-east-1")
        self.assertEqual(url, "https://hamh-direct-toolchain-123456789012.s3.us-east-1.amazonaws.com")
        self.assertEqual(ts.record_url(url, "a" * 64), url + "/archives/" + "a" * 64 + ".json")
        self.assertEqual(ts.archive_key("a" * 64), "archives/" + "a" * 64 + ".tar.zst")
        self.assertEqual(ts.record_key("a" * 64), "archives/" + "a" * 64 + ".json")
        self.assertEqual(ts.filler_role("direct"), "hamh-direct-toolchain-filler")

    def test_the_six_member_tar_counts_members_files_unpacked_and_every_decoded_byte(self) -> None:
        data = six_member_tar()
        m = scan(data)
        self.assertEqual((m.members, m.files, m.unpacked_bytes, m.tar_bytes), (6, 3, 44, len(data)))
        self.assertEqual(len(data) % 512, 0)

    def test_a_long_name_over_100_bytes_is_accepted_in_pax_and_gnu_form_and_its_header_is_no_member(self) -> None:
        top = "d" * 120
        for fmt in (tarfile.PAX_FORMAT, tarfile.GNU_FORMAT):
            with self.subTest(fmt=fmt):
                m = scan(make_tar([("dir", top + "/"), ("file", top + "/" + "f" * 130, b"x"), ("sym", top + "/l" + "k" * 110, "f" * 130)], fmt=fmt))
                self.assertEqual((m.members, m.files, m.unpacked_bytes), (3, 1, 1))

    def test_the_fourth_vector_counts_the_root_entry_as_a_member_and_its_neighbours_are_refused(self) -> None:
        # Vector 4: a ./ root, a directory, a file, a hard link named ./lib/a.txt to that file, a global header with only comment.
        data = fourth_vector_tar()
        m = scan(data)
        self.assertEqual((m.members, m.files, m.unpacked_bytes, m.tar_bytes), (4, 2, 24, 10240))
        self.assertEqual(len(data), 10240)
        self.assertEqual(m.dirs, {"lib"})
        entries = [("dir", "./"), ("dir", "./lib/"), ("file", "./lib/tool", b"hello world\n"), ("hard", "./lib/a.txt", "./lib/tool")]
        with self.assertRaises(ts.Refused) as cm:
            scan(make_tar(entries, global_headers={"comment": "hamh toolchain vector 4", "mtime": "5"}))
        self.assertIn("global header", str(cm.exception))
        with self.assertRaises(ts.Refused) as cm:
            scan(make_tar(entries[1:2] + entries[:1] + entries[2:], global_headers={"comment": "c"}))
        self.assertIn("first entry", str(cm.exception))


# The one byte fixture both suites read (review finding 2 of issue 1188): a tar written by GNU tar (--format=gnu, -C <dir> -cf - .) with the
# root entry ./, a name of 128 bytes in a GNU long-name header, a symlink, a hard link and the padding of one 10,240-byte record. It is kept as
# base64 text because the repository tracks no archive (scripts/lib/third_party_scan.py). crates/agentd/tests/i1188_toolchains.rs unpacks
# the same bytes; both compare them with fixtures/toolchains/gnu-tar-root-long-name.json.
SHARED_TAR = REPO / "fixtures" / "toolchains" / "gnu-tar-root-long-name.tar.b64"
SHARED_COUNTS = REPO / "fixtures" / "toolchains" / "gnu-tar-root-long-name.json"
FILL_ENTRY = REPO / "fixtures" / "toolchains" / "fill-entry.txt"


def shared_tar() -> bytes:
    return base64.b64decode("".join(SHARED_TAR.read_text().split()))


class SharedFixture(unittest.TestCase):
    def test_the_shared_gnu_tar_fixture_has_the_counts_agentd_unpacks_it_with(self) -> None:
        data, want = shared_tar(), json.loads(SHARED_COUNTS.read_text())
        m = scan(data)
        self.assertEqual((m.members, m.files, m.unpacked_bytes, m.tar_bytes),
                         (want["members"], want["files"], want["unpackedBytes"], want["tarBytes"]))
        self.assertEqual(len(data), want["tarBytes"])
        self.assertGreater(len(want["longName"]), 100)
        self.assertIn(want["longName"].rsplit("/", 1)[0], m.dirs)
        self.assertTrue(set(want["bin"]) <= m.dirs)
        # GNU tar's own layout: the root entry first, the long name in a ././@LongLink header, the record padding after the end blocks.
        self.assertEqual(data[:2], b"./")
        self.assertIn(b"././@LongLink", data)


# ---------------------------------------------------------------- the dialect, one rule at a time (the scan alone)

class Dialect(unittest.TestCase):
    def refused(self, data: bytes, fragment: str) -> None:
        with self.assertRaises(ts.Refused) as cm:
            scan(data)
        self.assertIn(fragment, str(cm.exception))

    def test_an_absolute_path_is_refused(self) -> None:
        self.refused(make_tar([("file", "/etc/passwd", b"x")]), "absolute")

    def test_a_dot_dot_segment_is_refused(self) -> None:
        self.refused(make_tar([("file", "a/../b", b"x")]), "'..'")
        self.refused(make_tar([("file", "../b", b"x")]), "'..'")

    def test_empty_and_dot_segments_backslashes_and_control_characters_are_refused(self) -> None:
        for name, frag in (("a//b", "empty"), ("a/./b", "'.'"), ("a\\b", "backslash"), ("a\x01b", "control"), ("a\x7fb", "control")):
            with self.subTest(name=name):
                self.refused(make_tar([("file", name, b"x")]), frag)

    def test_a_name_that_is_not_ascii_or_holds_a_c1_control_is_refused_as_agentd_refuses_it(self) -> None:
        # Review finding 1 of issue 1188: agentd's char::is_control also refuses U+0080 to U+009F, and agentd reads a name as ASCII only.
        for name, frag in (("caf\u00e9", "ASCII"), ("lib/\u00e9t\u00e9.txt", "ASCII"), ("a\u0085b", "control"), ("a\u009fb", "control"),
                           ("a\u0080b", "control")):
            with self.subTest(name=ascii(name)):
                self.refused(make_tar([("file", name, b"x")]), frag)
        self.refused(make_tar([("file", "t", b"t"), ("sym", "l", "t\u0085")]), "control")

    def test_one_leading_dot_slash_is_dropped_and_the_root_entry_is_a_member(self) -> None:
        m = scan(make_tar([("dir", "./"), ("dir", "./bin/"), ("file", "./bin/tool", b"abc", 0o755)]))
        self.assertEqual((m.members, m.files, m.unpacked_bytes), (3, 1, 3))
        self.assertIn("bin", m.dirs)
        self.refused(make_tar([("file", "././x", b"x")]), "'.'")
        self.refused(make_tar([("dir", "./"), ("dir", "./")]), "seen before")

    def test_the_root_entry_is_one_member_only_once_only_first_and_only_a_directory(self) -> None:
        # Decision 1: ./ is counted in members, not in files; it may come only once, only as the first entry, and only as a directory.
        m = scan(make_tar([("dir", "./"), ("file", "./a", b"xy")]))
        self.assertEqual((m.members, m.files, m.unpacked_bytes), (2, 1, 2))
        self.assertEqual(m.dirs, set())
        self.refused(make_tar([("dir", "./bin/"), ("dir", "./")]), "first entry")
        self.refused(make_tar([("info", ti("./", tarfile.REGTYPE))], fmt=tarfile.USTAR_FORMAT), "only as a directory")
        self.refused(make_tar([("sym", "./", "x")], fmt=tarfile.USTAR_FORMAT), "only as a directory")
        self.refused(raw_name_tar(b"."), "'.'")   # tarfile writes a directory named . as ./, so the bare . is written by hand
        self.refused(raw_name_tar(b"./"), "first entry")

    def test_the_raw_name_keeps_its_trailing_slash_and_only_a_directory_may_carry_one(self) -> None:
        # Decision 2: the name as the header carries it, before tarfile strips trailing slashes (ustar name, GNU long name, PAX path).
        pax = ti("a", tarfile.REGTYPE, 1)
        pax.pax_headers = {"path": "a/"}
        cases = [
            ("an old-style regular entry", make_tar([("info", ti("lib/", tarfile.AREGTYPE))], fmt=tarfile.USTAR_FORMAT)),
            ("a regular entry", make_tar([("info", ti("lib/", tarfile.REGTYPE))], fmt=tarfile.USTAR_FORMAT)),
            ("a PAX path", make_tar([("info", pax, b"x")])),
            ("a GNU long name", make_tar([("info", ti("d" * 120 + "/", tarfile.REGTYPE))], fmt=tarfile.GNU_FORMAT)),
            ("a symlink", make_tar([("file", "t", b"t"), ("sym", "l/", "t")], fmt=tarfile.USTAR_FORMAT)),
        ]
        for label, data in cases:
            with self.subTest(label):
                self.refused(data, "trailing /")
        self.refused(make_tar([("dir", "/")]), "absolute")
        self.refused(make_tar([("dir", "a//")]), "empty segment")
        self.refused(make_tar([("dir", "a//b/")]), "empty segment")
        self.refused(make_tar([("file", "a//b", b"x")]), "empty segment")
        long_dir = ti("e" * 120, tarfile.DIRTYPE, mode=0o755)
        m = scan(make_tar([("dir", "lib/"), ("dir", "./share/"), ("info", long_dir)], fmt=tarfile.GNU_FORMAT))
        self.assertEqual(m.dirs, {"lib", "share", "e" * 120})

    def test_a_global_header_may_hold_only_comment(self) -> None:
        # Decision 3: tarfile applies a global header to every later member; a reader that ignores it would unpack something else.
        self.assertEqual(scan(make_tar([("file", "a", b"x")], global_headers={"comment": "built by hand"})).files, 1)
        for key, value in (("path", "b"), ("size", "1"), ("linkpath", "a"), ("mtime", "5"), ("uname", "root")):
            with self.subTest(key=key):
                self.refused(make_tar([("file", "a", b"x")], global_headers={"comment": "c", key: value}), "global header")

    def test_a_long_run_of_extension_headers_is_refused_not_a_crash(self) -> None:
        self.assertEqual(scan(extension_run_tar(20)).files, 1)
        self.refused(extension_run_tar(3000), "extension headers")

    def test_exactly_one_end_block_is_refused_and_two_are_the_end(self) -> None:
        body = make_tar([("file", "a", b"x")])[:1024]   # one header and one data block
        self.refused(body + bytes(512), "two end blocks")
        self.assertEqual(scan(body + bytes(1024)).tar_bytes, 2048)

    def test_the_64_kib_cap_holds_for_gnu_long_name_and_long_link_payloads(self) -> None:
        # A GNU long-name payload is the name and one NUL: 65,535 name bytes are 65,536 payload bytes, at the cap.
        for kind, entries in (("long name", lambda n: [("file", "x" * n, b"x")]), ("long link", lambda n: [("sym", "l", "x" * n)])):
            with self.subTest(kind):
                with self.assertRaises(ts.Refused) as cm:
                    scan(make_tar(entries(65535), fmt=tarfile.GNU_FORMAT))
                self.assertNotIn("64 KiB", str(cm.exception), "at the cap the payload passes and the path rule refuses it")
                self.assertIn("4096", str(cm.exception))
                self.refused(make_tar(entries(65536), fmt=tarfile.GNU_FORMAT), "64 KiB")

    def test_a_symlink_chain_of_40_links_resolves_and_41_is_refused(self) -> None:
        self.assertEqual(scan(symlink_chain_tar(40)).members, 41)
        self.refused(symlink_chain_tar(41), "40 links")

    def test_the_scan_keeps_no_list_of_the_members_it_has_read(self) -> None:
        # In stream mode tarfile appends every TarInfo to tf.members; the scan clears it after each member.
        seen: List[int] = []
        real = tarfile.TarFile.next

        def spy(tf: tarfile.TarFile):  # noqa: ANN202  stands in for TarFile.next
            out = real(tf)
            seen.append(len(tf.members))
            return out

        with mock.patch.object(tarfile.TarFile, "next", spy):
            self.assertEqual(scan(make_tar([("file", f"f{i}", b"x") for i in range(50)])).files, 50)
        self.assertLessEqual(max(seen), 1, seen)

    def test_a_path_that_is_not_utf8_is_refused(self) -> None:
        self.refused(make_tar([("file", "caf\udce9", b"x")], fmt=tarfile.GNU_FORMAT), "UTF-8")

    def test_segment_path_and_depth_limits(self) -> None:
        self.assertEqual(scan(make_tar([("file", "s" * 255, b"x")])).files, 1)
        self.refused(make_tar([("file", "s" * 256, b"x")]), "255")
        self.assertEqual(scan(make_tar([("file", "/".join(["d"] * 128), b"x")])).files, 1)
        self.refused(make_tar([("file", "/".join(["d"] * 129), b"x")]), "128")
        self.refused(make_tar([("file", "/".join(["p" * 200] * 21), b"x")]), "4096")

    def test_a_path_seen_before_is_refused_also_an_implied_parent(self) -> None:
        self.refused(make_tar([("file", "a", b"x"), ("file", "a", b"y")]), "seen before")
        self.refused(make_tar([("file", "lib/a.txt", b"x"), ("dir", "lib/")]), "seen before")

    def test_a_path_below_a_symlink_is_refused(self) -> None:
        self.refused(make_tar([("dir", "real/"), ("sym", "link", "real"), ("file", "link/x", b"x")]), "below a symlink")

    def test_a_symlink_at_a_parent_of_another_member_is_refused(self) -> None:
        self.refused(make_tar([("file", "d/x", b"x"), ("file", "t", b"t"), ("sym", "d", "t")]), "parent of another member")

    def test_a_path_below_a_regular_file_is_refused(self) -> None:
        self.refused(make_tar([("file", "f", b"x"), ("file", "f/x", b"x")]), "below a file")

    def test_a_symlink_with_an_absolute_target_is_refused(self) -> None:
        self.refused(make_tar([("sym", "l", "/usr/bin/env")]), "absolute target")

    def test_a_symlink_that_escapes_the_root_is_refused(self) -> None:
        self.refused(make_tar([("dir", "bin/"), ("sym", "bin/l", "../../etc/passwd")]), "escapes")

    def test_a_chain_of_symlinks_that_escapes_is_refused(self) -> None:
        self.refused(make_tar([("dir", "a/"), ("dir", "a/b/"), ("sym", "a/b/up", ".."), ("sym", "a/l2", "b/up/../.."), ("sym", "top", "a/l2/x")]), "escapes")

    def test_a_dangling_symlink_is_refused(self) -> None:
        self.refused(make_tar([("dir", "bin/"), ("sym", "bin/l", "missing")]), "dangling")
        self.refused(make_tar([("file", "f", b"x"), ("sym", "l", "f/x")]), "dangling")

    def test_a_symlink_cycle_is_refused(self) -> None:
        self.refused(make_tar([("sym", "a", "b"), ("sym", "b", "a")]), "40 links")

    def test_a_symlink_to_the_root_itself_is_refused(self) -> None:
        self.refused(make_tar([("dir", "bin/"), ("sym", "bin/up", "..")]), "root")

    def test_a_symlink_may_point_at_a_later_member_and_through_other_links(self) -> None:
        m = scan(make_tar([("dir", "bin/"), ("sym", "bin/a", "b"), ("sym", "bin/b", "../lib/tool"), ("dir", "lib/"), ("file", "lib/tool", b"t", 0o755),
                           ("sym", "bin/d", "../lib")]))
        self.assertEqual((m.members, m.files), (6, 1))

    def test_a_hard_link_names_an_earlier_regular_file_and_counts_at_full_size(self) -> None:
        m = scan(make_tar([("file", "./a", b"12345"), ("hard", "./b", "./a"), ("hard", "c", "a")]))
        self.assertEqual((m.files, m.unpacked_bytes), (3, 15))
        self.refused(make_tar([("hard", "b", "a"), ("file", "a", b"x")]), "earlier regular file")
        self.refused(make_tar([("dir", "d/"), ("hard", "b", "d")]), "earlier regular file")
        self.refused(make_tar([("file", "a", b"x"), ("hard", "b", "/a")]), "absolute")

    def test_a_device_is_refused(self) -> None:
        self.refused(make_tar([("info", ti("dev/null", tarfile.CHRTYPE))]), "character device")
        self.refused(make_tar([("info", ti("dev/sda", tarfile.BLKTYPE))]), "block device")

    def test_a_fifo_is_refused(self) -> None:
        self.refused(make_tar([("info", ti("pipe", tarfile.FIFOTYPE))]), "fifo")

    def test_a_contiguous_file_is_refused(self) -> None:
        self.refused(make_tar([("info", ti("c", tarfile.CONTTYPE))]), "contiguous")

    def test_a_sparse_member_is_refused_in_gnu_and_pax_form(self) -> None:
        self.refused(make_tar([("info", ti("s", tarfile.GNUTYPE_SPARSE))], fmt=tarfile.GNU_FORMAT), "sparse")
        t = ti("p", tarfile.REGTYPE, 4)
        t.pax_headers = {"GNU.sparse.size": "10", "GNU.sparse.map": "0,4"}
        self.refused(make_tar([("info", t, b"abcd")]), "sparse")

    def test_an_extension_payload_over_64_kib_is_refused_and_one_under_it_is_not(self) -> None:
        t = ti("x", tarfile.REGTYPE, 1)
        t.pax_headers = {"comment": "c" * (70 * 1024)}
        self.refused(make_tar([("info", t, b"x")]), "64 KiB")
        ok = ti("x", tarfile.REGTYPE, 1)
        ok.pax_headers = {"comment": "c" * (60 * 1024)}
        self.assertEqual(scan(make_tar([("info", ok, b"x")])).members, 1)

    def test_a_link_or_directory_header_with_a_size_is_refused(self) -> None:
        self.refused(sized_symlink_tar(), "size")

    def test_non_zero_bytes_after_the_end_blocks_are_refused_and_zero_bytes_are_counted(self) -> None:
        data = six_member_tar()
        self.refused(data + b"garbage", "non-zero")
        self.assertEqual(scan(data + bytes(512)).tar_bytes, len(data) + 512)

    def test_a_reader_that_returns_short_reads_is_scanned_to_the_same_counts(self) -> None:
        # A pipe may answer a read with fewer bytes than asked; the bytes after the end blocks must still be checked and counted.
        class Short(io.RawIOBase):
            def __init__(self, data: bytes, step: int) -> None:
                self.data, self.pos, self.step = data, 0, step

            def readable(self) -> bool:
                return True

            def read(self, n: int = -1) -> bytes:
                n = self.step if n is None or n < 0 else min(n, self.step)
                out = self.data[self.pos:self.pos + n]
                self.pos += len(out)
                return out

        data = six_member_tar()
        for step in (1, 100, 512):
            with self.subTest(step=step):
                m = ts.scan_tar(Short(data + bytes(1536), step))
                self.assertEqual((m.members, m.files, m.unpacked_bytes, m.tar_bytes), (6, 3, 44, len(data) + 1536))
                with self.assertRaises(ts.Refused) as cm:
                    ts.scan_tar(Short(data + b"\x01", step))
                self.assertIn("non-zero", str(cm.exception))

    def test_a_truncated_stream_is_refused(self) -> None:
        data = make_tar([("file", "a", b"x" * 4000), ("file", "b", b"y")])
        for cut in (512 + 1000, 512 + 4096 + 100, 512 + 4096 + 1024):
            with self.subTest(cut=cut):
                with self.assertRaises(ts.Refused):
                    scan(data[:cut])
        with self.assertRaises(ts.Refused):
            scan(b"")

    def test_the_ceilings_hold_whatever_the_record_says(self) -> None:
        with mock.patch.object(ts, "MAX_MEMBERS", 2):
            self.refused(six_member_tar(), "members")
        with mock.patch.object(ts, "MAX_FILE", 15):
            self.refused(six_member_tar(), "16 GiB")
        with mock.patch.object(ts, "MAX_DECODED", 4096):
            self.refused(six_member_tar(), "decoded")

    def test_every_bin_must_be_a_directory_of_the_archive(self) -> None:
        m = scan(six_member_tar())
        ts.check_bins(m, ["bin", "lib"])
        for bad in (["bin/tool"], ["nope"], ["bin/link"]):
            with self.subTest(bins=bad):
                with self.assertRaises(ts.Refused):
                    ts.check_bins(m, bad)


class RecordParse(unittest.TestCase):
    def test_a_record_must_be_the_contract_exactly(self) -> None:
        rec = ts.build_record(sha256="b" * 64, size=10, name="lean-4.9", bins=["bin", "x/bin"],
                              measure=ts.Measure(tar_bytes=10240, unpacked_bytes=0, members=1, files=0))
        self.assertEqual(ts.parse_record(ts.record_text(rec).encode(), "b" * 64), rec)
        bad = [
            (json.dumps(rec).encode(), "form"),
            (ts.record_text({**rec, "extra": 1}).encode(), "keys"),
            (ts.record_text({**rec, "schema": 2}).encode(), "schema"),
            (ts.record_text({**rec, "sha256": "c" * 64}).encode(), "sha256"),
            (ts.record_text({**rec, "bytes": 0}).encode(), "bytes"),
            (ts.record_text({**rec, "bytes": 5368709121}).encode(), "bytes"),
            (ts.record_text({**rec, "name": "Lean"}).encode(), "name"),
            (ts.record_text({**rec, "bin": ["../bin"]}).encode(), "bin"),
            (ts.record_text({**rec, "bin": [f"b{i}" for i in range(9)]}).encode(), "bin"),
            (ts.record_text({**rec, "files": True}).encode(), "files"),
            (b"not json\n", "JSON"),
            (b" " * 16385, "16 KiB"),
        ]
        for data, frag in bad:
            with self.subTest(frag=frag):
                with self.assertRaises(ValueError) as cm:
                    ts.parse_record(data, "b" * 64)
                self.assertIn(frag, str(cm.exception))

    def test_schema_is_the_integer_1_never_a_float(self) -> None:
        # 1.0 == 1 in Python, and json.loads reads "1.0" as a float: the record must carry the integer.
        rec = ts.build_record(sha256="b" * 64, size=10, name="lean-4.9", bins=[],
                              measure=ts.Measure(tar_bytes=10240, unpacked_bytes=0, members=1, files=0))
        text = ts.record_text(rec).replace('"schema":1,', '"schema":1.0,')
        self.assertIn('"schema":1.0,', text)
        with self.assertRaises(ValueError) as cm:
            ts.parse_record(text.encode(), "b" * 64)
        self.assertIn("schema", str(cm.exception))


# ---------------------------------------------------------------- the script, end to end with the fakes

class Fixture(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="toolchain-", dir=os.environ.get("TMPDIR")))
        self.addCleanup(shutil.rmtree, self.tmp, ignore_errors=True)
        self.bin = self.tmp / "bin"
        self.bin.mkdir()
        self.aws = self.bin / "aws"
        self.aws.write_text(FAKE_AWS.replace("/usr/bin/env python3", sys.executable, 1))
        self.aws.chmod(0o755)
        self.zstd = self.bin / "fake-zstd"
        self.zstd.write_text(FAKE_ZSTD.replace("/usr/bin/env python3", sys.executable, 1))
        self.zstd.chmod(0o755)
        self.s3 = self.tmp / "s3"
        (self.s3 / BUCKET).mkdir(parents=True)
        self.log = self.tmp / "aws.jsonl"
        self.zlog = self.tmp / "zstd.jsonl"
        (self.tmp / "t").mkdir()
        (self.tmp / "empty-path").mkdir()
        self.env = {
            "PATH": str(self.tmp / "empty-path"), "HOME": str(self.tmp), "TMPDIR": str(self.tmp / "t"),
            "FAKE_S3_ROOT": str(self.s3), "FAKE_LOG": str(self.log), "FAKE_ACCOUNT": ACCOUNT, "FAKE_ZSTD_LOG": str(self.zlog),
            "TOOLCHAIN_STORE_AWS_BIN": str(self.aws), "TOOLCHAIN_STORE_ZSTD": str(self.zstd), "TOOLCHAIN_STORE_RETRY_S": "0",
            "HAMH_ACCOUNT": ACCOUNT, "HAMH_REGION": "us-east-1", "HAMH_PROFILE": "my-profile",
        }

    def archive(self, tar: Optional[bytes] = None, name: str = "demo.tar.zst") -> Path:
        p = self.tmp / name
        p.write_bytes(MAGIC + (six_member_tar() if tar is None else tar))
        return p

    def run_script(self, *args: str, env: Optional[dict] = None) -> subprocess.CompletedProcess:
        return subprocess.run([sys.executable, str(SCRIPT), *args], env={**self.env, **(env or {})},  # nosec B603: argument list, no shell, the interpreter runs the script under test  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell
                              capture_output=True, text=True, timeout=120)

    def fill(self, archive: Optional[Path] = None, *extra: str, env: Optional[dict] = None, name: str = "demo") -> subprocess.CompletedProcess:
        archive = archive or self.archive()
        return self.run_script("fill", "--stage", STAGE, "--archive", str(archive), "--name", name, *extra, env=env)

    def calls(self) -> List[dict]:
        return [json.loads(line) for line in self.log.read_text().splitlines()] if self.log.exists() else []

    def zcalls(self) -> List[dict]:
        return [json.loads(line) for line in self.zlog.read_text().splitlines()] if self.zlog.exists() else []

    def puts(self) -> List[str]:
        return [c["argv"][c["argv"].index("--key") + 1] for c in self.calls() if c["argv"][:2] == ["s3api", "put-object"]]

    def obj(self, key: str) -> bytes:
        return (self.s3 / BUCKET / key).read_bytes()

    def seed(self, key: str, data: bytes) -> None:
        p = self.s3 / BUCKET / key
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_bytes(data)
        (self.s3 / BUCKET / (key + ".fakemeta")).write_text(json.dumps(
            {"size": len(data), "sha256": base64.b64encode(hashlib.sha256(data).digest()).decode(), "sse": "AES256"}))

    def last(self, r: subprocess.CompletedProcess) -> str:
        lines = r.stdout.strip().splitlines()
        return lines[-1] if lines else ""


class FillRefusals(Fixture):
    """Step 1: each refusal exits 2 with one line, before any AWS call and before the decoder starts."""

    def refused(self, r: subprocess.CompletedProcess, fragment: str) -> None:
        self.assertEqual(r.returncode, 2, r.stdout + r.stderr)
        self.assertEqual(len((r.stdout + r.stderr).strip().splitlines()), 1, r.stdout + r.stderr)
        self.assertIn(fragment, r.stdout + r.stderr)
        self.assertEqual(self.calls(), [], "no AWS call")
        self.assertEqual(self.zcalls(), [], "no decoder")

    def test_a_stage_name_that_aws_target_refuses(self) -> None:
        for stage in ("Direct", "a-b", "x" * 12, ""):
            with self.subTest(stage=stage):
                self.refused(self.run_script("fill", "--stage", stage, "--archive", str(self.archive()), "--name", "demo"), "stage")

    def test_an_archive_that_is_missing_a_directory_or_empty(self) -> None:
        self.refused(self.fill(self.tmp / "missing.tar.zst"), "not a regular file")
        self.refused(self.fill(self.tmp), "not a regular file")
        empty = self.tmp / "empty.tar.zst"
        empty.write_bytes(b"")
        self.refused(self.fill(empty), "empty")

    def test_an_archive_over_the_single_put_limit(self) -> None:
        big = self.tmp / "big.tar.zst"
        with open(big, "wb") as f:
            f.truncate(5368709121)
        self.refused(self.fill(big), "5368709120")

    def test_a_bad_name(self) -> None:
        for name in ("Demo", "-demo", "de mo", "a" * 65, ""):
            with self.subTest(name=name):
                self.refused(self.fill(name=name), "name")

    def test_a_bin_that_is_not_a_plain_relative_path_or_more_than_eight(self) -> None:
        for b in ("/bin", "../bin", "bin/", "./bin", "a//b", "a\\b", ""):
            with self.subTest(bin=b):
                self.refused(self.fill(None, "--bin", b), "--bin")
        self.refused(self.fill(None, *[a for i in range(9) for a in ("--bin", f"b{i}")]), "8")
        self.refused(self.fill(None, "--bin", "bin", "--bin", "bin"), "--bin")

    def test_a_bin_that_is_not_ascii_or_holds_a_c1_control_is_refused_as_agentd_refuses_it(self) -> None:
        # Review finding 1 of issue 1188: json.dumps would write such a bin as \uXXXX, which is not agentd's canonical line.
        for b in ("b\u00efn", "bin/\u00e9", "b\u0085", "b\u009f"):
            with self.subTest(bin=ascii(b)):
                self.refused(self.fill(None, "--bin", b), "--bin")
            with self.subTest(record=ascii(b)):
                rec = ts.build_record(sha256="b" * 64, size=10, name="demo", bins=[b],
                                      measure=ts.Measure(tar_bytes=10240, unpacked_bytes=0, members=1, files=0))
                with self.assertRaises(ValueError) as cm:
                    ts.parse_record(ts.record_text(rec).encode(), "b" * 64)
                self.assertIn("bin", str(cm.exception))

    def test_no_zstd_program_names_the_install(self) -> None:
        env = dict(self.env)
        del env["TOOLCHAIN_STORE_ZSTD"]
        r = subprocess.run([sys.executable, str(SCRIPT), "fill", "--stage", STAGE, "--archive", str(self.archive()), "--name", "demo"],  # nosec B603: argument list, no shell, the interpreter runs the script under test  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell
                           env=env, capture_output=True, text=True, timeout=60)
        self.refused(r, "install zstd, for example dnf install zstd, or pass --zstd")
        self.refused(self.fill(None, "--zstd", str(self.tmp / "nozstd")), "zstd")


class FillArchive(Fixture):
    """Step 2: one pass, the dialect, the counts; a refused archive makes no AWS call."""

    def failed(self, r: subprocess.CompletedProcess, fragment: str) -> None:
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertTrue(self.last(r).startswith("TOOLCHAIN-FILL FAIL archive "), r.stdout + r.stderr)
        self.assertIn(fragment, self.last(r))
        self.assertEqual(self.calls(), [], "no AWS call")

    def test_one_pass_feeds_the_decoder_every_byte_with_the_memory_limit_and_hashes_the_same_bytes(self) -> None:
        a = self.archive()
        r = self.fill(a, "--bin", "bin", "--dry-run")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        data = a.read_bytes()
        digest = hashlib.sha256(data).hexdigest()
        z = self.zcalls()
        self.assertEqual(len(z), 1, "the archive is decoded once")
        self.assertEqual(z[0]["argv"], ["-d", "-c", "--memory=128MB"])
        self.assertEqual((z[0]["sha256"], z[0]["bytes"]), (digest, len(data)))
        rec = json.loads([ln for ln in r.stdout.splitlines() if ln.startswith("RECORD ")][0][len("RECORD "):])
        self.assertEqual(rec, {"bin": ["bin"], "bytes": len(data), "files": 3, "members": 6, "name": "demo", "schema": 1, "sha256": digest,
                               "tarBytes": len(six_member_tar()), "unpackedBytes": 44})

    def test_dialect_refusals_end_the_fill_before_any_aws_call(self) -> None:
        cases = [
            (make_tar([("file", "/abs", b"x")]), "absolute"),
            (make_tar([("dir", "bin/"), ("sym", "bin/l", "../../x")]), "escapes"),
            (make_tar([("info", ti("p", tarfile.FIFOTYPE))]), "fifo"),
            (make_tar([("file", "a", b"x"), ("file", "a", b"x")]), "seen before"),
        ]
        for tar, frag in cases:
            with self.subTest(frag=frag):
                self.failed(self.fill(self.archive(tar)), frag)

    def test_non_zero_bytes_after_the_end_blocks_from_the_decoder_fail(self) -> None:
        self.failed(self.fill(None, env={"FAKE_ZSTD_APPEND": "00ff"}), "non-zero")

    def test_a_decoder_that_exits_non_zero_fails(self) -> None:
        self.failed(self.fill(None, env={"FAKE_ZSTD_EXIT": "1"}), "decoder")

    def test_an_archive_that_is_not_a_zstd_frame_fails_in_the_decoder(self) -> None:
        p = self.tmp / "plain.tar.zst"
        p.write_bytes(six_member_tar())
        self.failed(self.fill(p), "decoder")

    def test_input_without_the_zstd_frame_magic_is_refused_before_the_decoder_reads_it(self) -> None:
        # Decision 4: a zstd built with zlib, xz or lz4 decodes those formats too; agentd's decoder takes only zstd. gzip's magic is 1f 8b.
        for label, head in (("gzip", b"\x1f\x8b\x08\x00"), ("xz", b"\xfd7zXZ\x00"), ("a skippable zstd frame", b"\x50\x2a\x4d\x18")):
            with self.subTest(label):
                p = self.tmp / "other.tar.zst"
                p.write_bytes(head + six_member_tar())
                if self.zlog.exists():
                    self.zlog.unlink()
                r = self.fill(p)
                self.failed(r, "zstd frame magic")
                self.assertNotIn("Traceback", r.stdout + r.stderr)
                self.assertEqual([z for z in self.zcalls() if z["bytes"] > 0], [], "the decoder read none of it")

    def test_a_decoder_that_cannot_start_is_one_fail_line(self) -> None:
        bad = self.tmp / "not-a-program"
        bad.write_bytes(b"\x7fELF this is no program")
        bad.chmod(0o755)
        r = self.fill(None, "--zstd", str(bad))
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertNotIn("Traceback", r.stdout + r.stderr)
        self.assertTrue(self.last(r).startswith("TOOLCHAIN-FILL FAIL "), r.stdout + r.stderr)
        self.assertIn("cannot start", self.last(r))
        self.assertEqual(self.calls(), [], "no AWS call")

    def test_a_long_run_of_extension_headers_is_one_fail_line(self) -> None:
        r = self.fill(self.archive(extension_run_tar(3000)))
        self.failed(r, "extension headers")
        self.assertNotIn("Traceback", r.stdout + r.stderr)

    def test_an_archive_that_cannot_be_read_is_one_fail_line(self) -> None:
        # The read fails through a mock, so the test holds for every user (root reads a file of mode 000).
        real_open = open

        def failing_open(path, *a, **kw):  # noqa: ANN001, ANN002, ANN003, ANN202  stands in for open
            if str(path).endswith("demo.tar.zst"):
                raise PermissionError(13, "Permission denied")
            return real_open(path, *a, **kw)

        out = io.StringIO()
        with mock.patch("builtins.open", failing_open), mock.patch("sys.stdout", out):
            rc = ts.main(["fill", "--stage", STAGE, "--archive", str(self.archive()), "--name", "demo"], env=self.env)
        self.assertEqual(rc, 1, out.getvalue())
        last = out.getvalue().strip().splitlines()[-1]
        self.assertTrue(last.startswith("TOOLCHAIN-FILL FAIL archive reading the archive: "), last)
        self.assertEqual(self.zcalls(), [], "no decoder")

    def test_a_global_header_with_a_key_but_comment_fails_the_fill(self) -> None:
        self.failed(self.fill(self.archive(make_tar([("file", "a", b"x")], global_headers={"size": "0"}))), "global header")

    def test_the_fourth_vector_fills_with_its_counts(self) -> None:
        r = self.fill(self.archive(fourth_vector_tar()), "--bin", "lib", "--dry-run")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn(" unpacked=24 members=4 files=2 ", self.last(r))

    def test_the_shared_gnu_tar_fixture_fills_with_the_record_of_its_counts(self) -> None:
        want = json.loads(SHARED_COUNTS.read_text())
        r = self.fill(self.archive(shared_tar(), "shared.tar.zst"), "--bin", *want["bin"], "--dry-run", name="shared")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        record = json.loads(next(ln for ln in r.stdout.splitlines() if ln.startswith("RECORD "))[len("RECORD "):])
        self.assertEqual({k: record[k] for k in ("members", "files", "unpackedBytes", "tarBytes", "bin")},
                         {k: want[k] for k in ("members", "files", "unpackedBytes", "tarBytes", "bin")})

    def test_the_fill_entry_of_the_shared_archive_is_the_vector_byte_for_byte(self) -> None:
        # Issue 1252: the line to commit, printed right before the result, is the line that agentd's reader of .ham/toolchains is held to
        # (`crates/agentd/tests/i1252_toolchain_entry.rs` reads the same file).
        want = json.loads(SHARED_COUNTS.read_text())
        r = self.fill(self.archive(shared_tar(), "shared.tar.zst"), "--bin", *want["bin"], "--dry-run", name="lean-4-mathlib")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        lines = r.stdout.split("\n")
        at = next(i for i, ln in enumerate(lines) if ln.startswith("TOOLCHAIN-FILL DRY-RUN "))
        self.assertEqual((lines[at - 1] + "\n").encode(), FILL_ENTRY.read_bytes())

    def test_a_bin_that_is_no_directory_of_the_archive_fails(self) -> None:
        self.failed(self.fill(None, "--bin", "bin/tool"), "--bin")
        self.failed(self.fill(None, "--bin", "share"), "--bin")


class FillUpload(Fixture):
    """Steps 3 to 5: the account, the filler role, archive then record, create-only."""

    def test_a_fill_puts_the_archive_then_the_record_as_the_filler_role(self) -> None:
        a = self.archive()
        data = a.read_bytes()
        digest = hashlib.sha256(data).hexdigest()
        r = self.fill(a, "--bin", "bin")
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        lines = r.stdout.strip().splitlines()
        self.assertEqual(lines[-1], f"TOOLCHAIN-FILL PASS stage={STAGE} sha256={digest} bytes={len(data)} unpacked=44 members=6 files=3 "
                                    f"name=demo bucket={BUCKET} archive=put record=put")
        self.assertEqual(lines[-2], f"{digest}  # demo")
        self.assertEqual(self.puts(), [f"archives/{digest}.tar.zst", f"archives/{digest}.json"], "archive first, record last")
        calls = self.calls()
        self.assertEqual(calls[0]["argv"][:2], ["sts", "get-caller-identity"])
        assume = [c for c in calls if c["argv"][:2] == ["sts", "assume-role"]]
        self.assertEqual(len(assume), 1)
        self.assertIn(f"arn:aws:iam::{ACCOUNT}:role/hamh-{STAGE}-toolchain-filler", assume[0]["argv"])
        put = [c for c in calls if c["argv"][:2] == ["s3api", "put-object"]][0]["argv"]
        for flag, value in (("--if-none-match", "*"), ("--server-side-encryption", "AES256"), ("--expected-bucket-owner", ACCOUNT),
                            ("--checksum-sha256", base64.b64encode(bytes.fromhex(digest)).decode()), ("--body", str(a))):
            self.assertEqual(put[put.index(flag) + 1], value, flag)
        self.assertEqual(self.obj(f"archives/{digest}.tar.zst"), data)
        self.assertEqual(ts.parse_record(self.obj(f"archives/{digest}.json"), digest)["bin"], ["bin"])

    def test_a_second_fill_of_the_same_archive_finds_both_and_passes(self) -> None:
        a = self.archive()
        self.assertEqual(self.fill(a).returncode, 0)
        r = self.fill(a)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertTrue(self.last(r).endswith("archive=exists record=exists"), self.last(r))

    def test_other_bytes_at_the_archive_key_are_a_conflict_and_nothing_is_overwritten(self) -> None:
        a = self.archive()
        digest = hashlib.sha256(a.read_bytes()).hexdigest()
        self.seed(f"archives/{digest}.tar.zst", b"other bytes")
        r = self.fill(a)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertTrue(self.last(r).startswith("TOOLCHAIN-FILL FAIL CONFLICT"), self.last(r))
        self.assertEqual(self.obj(f"archives/{digest}.tar.zst"), b"other bytes")
        self.assertFalse((self.s3 / BUCKET / f"archives/{digest}.json").exists(), "no record after a conflict")

    def test_filling_a_stored_archive_again_with_another_name_or_bin_is_a_conflict(self) -> None:
        # The archive key holds the same bytes (exists); the record of another --name or --bin is other bytes at the record key.
        a = self.archive()
        self.assertEqual(self.fill(a, "--bin", "bin").returncode, 0)
        for extra, name in (((), "other"), (("--bin", "lib"), "demo")):
            with self.subTest(name=name, extra=extra):
                r = self.fill(a, *extra, name=name)
                self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
                self.assertIn("OBJECT exists archives/", r.stdout)
                self.assertTrue(self.last(r).startswith("TOOLCHAIN-FILL FAIL CONFLICT archives/"), self.last(r))
                self.assertTrue(self.last(r).split()[3].rstrip(":").endswith(".json"), self.last(r))
                self.assertIn("only a new archive", self.last(r))

    def test_bytes_of_the_same_length_with_another_checksum_are_a_conflict(self) -> None:
        # The length half of the exists check alone would call this `exists`; only the checksum half tells the bytes apart.
        a = self.archive()
        digest = hashlib.sha256(a.read_bytes()).hexdigest()
        other = bytes(b ^ 0xFF for b in a.read_bytes())
        self.assertEqual(len(other), a.stat().st_size)
        self.seed(f"archives/{digest}.tar.zst", other)
        r = self.fill(a)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertTrue(self.last(r).startswith("TOOLCHAIN-FILL FAIL CONFLICT"), self.last(r))
        self.assertEqual(self.obj(f"archives/{digest}.tar.zst"), other)
        self.assertFalse((self.s3 / BUCKET / f"archives/{digest}.json").exists(), "no record after a conflict")

    def test_an_aws_answer_that_is_not_json_is_one_fail_line(self) -> None:
        for op in ("get-caller-identity", "assume-role", "head-object"):
            with self.subTest(op=op):
                env = {"FAKE_GARBLE": op}
                if op == "head-object":
                    self.seed(f"archives/{hashlib.sha256(self.archive().read_bytes()).hexdigest()}.tar.zst", b"other bytes")
                r = self.fill(None, env=env)
                self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
                self.assertNotIn("Traceback", r.stdout + r.stderr)
                self.assertTrue(self.last(r).startswith("TOOLCHAIN-FILL FAIL "), r.stdout + r.stderr)
                self.assertIn("not JSON", self.last(r))
        self.seed("archives/" + "e" * 64 + ".tar.zst", b"x")
        r = self.run_script("check", "--stage", STAGE, env={"FAKE_GARBLE": "list-objects-v2"})
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertNotIn("Traceback", r.stdout + r.stderr)
        self.assertTrue(self.last(r).startswith("TOOLCHAIN-CHECK FAIL "), r.stdout + r.stderr)
        self.assertIn("not JSON", self.last(r))

    def test_an_assume_role_answer_that_is_not_json_never_shows_its_text(self) -> None:
        # Such an answer may carry credentials in another form; the FAIL line names its length only. The stand-in is built at run time.
        word = "fake-filler-" + "text" + "-answer"
        r = self.fill(None, env={"FAKE_GARBLE": "assume-role", "FAKE_GARBLE_TEXT": f"FAKEFILLERKEY\t{word}"})
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("not JSON", self.last(r))
        self.assertIn("not shown", self.last(r))
        for w in ("FAKEFILLERKEY", word):
            self.assertNotIn(w, r.stdout + r.stderr)

    def test_json_that_is_no_object_or_names_no_credentials_or_keys_is_one_fail_line(self) -> None:
        for op, text, cmd, frag in (("head-object", "[]", "fill", "not a JSON object"),
                                    ("assume-role", '{"Credentials": {}}', "fill", "names no credentials"),
                                    ("list-objects-v2", '{"Contents": [{"Size": 1}]}', "check", "no list of keys")):
            with self.subTest(op=op):
                if op == "head-object":
                    self.seed(f"archives/{hashlib.sha256(self.archive().read_bytes()).hexdigest()}.tar.zst", b"other bytes")
                env = {"FAKE_GARBLE": op, "FAKE_GARBLE_TEXT": text}
                r = self.fill(None, env=env) if cmd == "fill" else self.run_script("check", "--stage", STAGE, env=env)
                self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
                self.assertNotIn("Traceback", r.stdout + r.stderr)
                self.assertTrue(self.last(r).startswith(f"TOOLCHAIN-{cmd.upper()} FAIL "), r.stdout + r.stderr)
                self.assertIn(frag, self.last(r))

    def test_a_refreshed_assume_role_answer_that_is_not_json_is_one_fail_and_never_shown(self) -> None:
        # The filler role is assumed again after 45 minutes; that answer is checked as the first one is.
        word = "fake-filler-" + "refresh" + "-answer"
        with mock.patch.dict(os.environ, {**self.env, "FAKE_GARBLE": "assume-role", "FAKE_GARBLE_TEXT": word}):
            aws = ts.Aws(str(self.aws), "us-east-1", "my-profile", sleep=lambda s: None)
        aws.role_arn = f"arn:aws:iam::{ACCOUNT}:role/hamh-direct-toolchain-filler"
        aws.creds = {"AccessKeyId": "FAKEFILLERKEY", "SecretAccessKey": "x", "SessionToken": "y"}
        aws.assumed_at = 0.0
        with self.assertRaises(ts.Fail) as cm:
            aws.call(["sts", "get-caller-identity"])
        self.assertIn("assume-role refresh", str(cm.exception))
        self.assertIn("not shown", str(cm.exception))
        self.assertNotIn(word, str(cm.exception))

    def test_a_record_file_that_cannot_be_written_is_one_fail_line(self) -> None:
        out = io.StringIO()
        with mock.patch.object(Path, "write_text", side_effect=PermissionError(13, "Permission denied")), mock.patch("sys.stdout", out), \
                mock.patch.dict(os.environ, self.env):   # the aws child inherits os.environ, as it does from the wrapper
            rc = ts.main(["fill", "--stage", STAGE, "--archive", str(self.archive()), "--name", "demo"], env=self.env)
        self.assertEqual(rc, 1, out.getvalue())
        last = out.getvalue().strip().splitlines()[-1]
        self.assertTrue(last.startswith("TOOLCHAIN-FILL FAIL scratch: cannot write "), last)
        self.assertIn("TMPDIR", last)
        self.assertEqual(self.puts(), [], "no put")

    def test_an_aws_program_that_cannot_start_is_one_fail_line(self) -> None:
        for cmd in ("fill", "check"):
            with self.subTest(cmd=cmd):
                env = {"TOOLCHAIN_STORE_AWS_BIN": str(self.tmp / "no-such-aws")}
                r = self.fill(None, env=env) if cmd == "fill" else self.run_script("check", "--stage", STAGE, env=env)
                self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
                self.assertNotIn("Traceback", r.stdout + r.stderr)
                self.assertTrue(self.last(r).startswith(f"TOOLCHAIN-{cmd.upper()} FAIL "), r.stdout + r.stderr)
                self.assertIn("cannot start", self.last(r))

    def test_tmpdir_unset_is_refused_naming_tmpdir_before_any_aws_call(self) -> None:
        env = dict(self.env)
        del env["TMPDIR"]
        r = subprocess.run([sys.executable, str(SCRIPT), "fill", "--stage", STAGE, "--archive", str(self.archive()), "--name", "demo"],  # nosec B603: argument list, no shell, the interpreter runs the script under test  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell
                           env=env, capture_output=True, text=True, timeout=60)
        self.assertEqual(r.returncode, 2, r.stdout + r.stderr)
        self.assertIn("TMPDIR", r.stdout + r.stderr)
        self.assertEqual(self.calls(), [], "no AWS call")
        r = subprocess.run([sys.executable, str(SCRIPT), "check", "--stage", STAGE],  # nosec B603: argument list, no shell, the interpreter runs the script under test  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell
                           env=env, capture_output=True, text=True, timeout=60)
        self.assertEqual(r.returncode, 2, r.stdout + r.stderr)
        self.assertIn("TMPDIR", r.stdout + r.stderr)
        self.assertEqual(self.calls(), [], "no AWS call")

    def test_a_scratch_folder_that_cannot_be_written_is_one_fail_line(self) -> None:
        (self.tmp / "t" / "toolchain-fill").write_text("a file where the scratch folder goes")
        r = self.fill()
        self.assertNotIn("Traceback", r.stdout + r.stderr)
        self.assertIn(r.returncode, (1, 2), r.stdout + r.stderr)
        self.assertIn("TMPDIR", (r.stdout + r.stderr).strip().splitlines()[-1])
        self.assertEqual(self.puts(), [], "no put")

    def test_an_existing_record_with_other_bytes_is_a_conflict(self) -> None:
        a = self.archive()
        digest = hashlib.sha256(a.read_bytes()).hexdigest()
        self.seed(f"archives/{digest}.json", b'{"other":1}\n')
        r = self.fill(a)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertTrue(self.last(r).startswith("TOOLCHAIN-FILL FAIL CONFLICT"), self.last(r))
        self.assertEqual(self.obj(f"archives/{digest}.json"), b'{"other":1}\n')

    def test_a_409_conflict_is_tried_again_at_most_three_times(self) -> None:
        r = self.fill(None, env={"FAKE_409": "3"})
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        shutil.rmtree(self.s3 / BUCKET)
        (self.s3 / BUCKET).mkdir()
        self.log.unlink()
        r = self.fill(None, env={"FAKE_409": "4"})
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("ConditionalRequestConflict", self.last(r))
        self.assertEqual(len(self.puts()), 4, "one put and three more tries")

    def test_credentials_of_another_account_fail_before_any_put(self) -> None:
        r = self.fill(None, env={"FAKE_ACCOUNT": "333333333333"})
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertTrue(self.last(r).startswith("TOOLCHAIN-FILL FAIL account 333333333333"), self.last(r))
        self.assertEqual(self.puts(), [])

    def test_no_assume_role_writes_with_the_current_credentials(self) -> None:
        r = self.fill(None, "--no-assume-role", env={"FAKE_PROFILE_WRITES": "1"})
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertFalse([c for c in self.calls() if c["argv"][:2] == ["sts", "assume-role"]])
        self.assertTrue(all(c["profile"] == "my-profile" for c in self.calls()))

    def test_without_the_filler_role_the_bucket_policy_refuses_the_put(self) -> None:
        r = self.fill(None, "--no-assume-role")
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("AccessDenied", self.last(r))

    def test_a_bucket_outside_the_store_names_is_refused(self) -> None:
        r = self.fill(None, "--bucket", "some-other-bucket")
        self.assertEqual(r.returncode, 2, r.stdout + r.stderr)
        self.assertEqual(self.calls(), [])

    def test_dry_run_prints_the_record_and_the_plan_and_makes_no_aws_call(self) -> None:
        a = self.archive()
        digest = hashlib.sha256(a.read_bytes()).hexdigest()
        r = self.fill(a, "--dry-run", env={"FAKE_ACCOUNT": "333333333333"})
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.calls(), [])
        self.assertIn(f"PLAN put s3://{BUCKET}/archives/{digest}.tar.zst", r.stdout)
        self.assertIn(f"PLAN put s3://{BUCKET}/archives/{digest}.json", r.stdout)
        self.assertTrue(self.last(r).startswith(f"TOOLCHAIN-FILL DRY-RUN stage={STAGE} sha256={digest} "), self.last(r))

    def test_no_secret_reaches_a_line_and_scratch_is_a_fresh_directory_under_tmpdir(self) -> None:
        r = self.fill()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        for word in ("FAKEFILLERKEY", "fake-filler-" + "s3cr" + "et", "fake-filler-" + "session"):   # the stand-ins of the fake aws
            self.assertNotIn(word, r.stdout + r.stderr)
        scratch = list((self.tmp / "t" / "toolchain-fill").iterdir())
        self.assertEqual(len(scratch), 1)
        for f in scratch[0].rglob("*"):
            if f.is_file():
                self.assertNotIn(b"fake-filler", f.read_bytes())


class Check(Fixture):
    def filled(self, tar: Optional[bytes] = None, name: str = "demo.tar.zst") -> str:
        a = self.archive(tar, name)
        r = self.fill(a)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        return hashlib.sha256(a.read_bytes()).hexdigest()

    def check(self, *extra: str, env: Optional[dict] = None) -> subprocess.CompletedProcess:
        return self.run_script("check", "--stage", STAGE, *extra, env=env)

    def test_a_complete_store_passes_and_reads_every_page(self) -> None:
        self.filled()
        self.filled(make_tar([("dir", "bin/"), ("file", "bin/x", b"x", 0o755)]), "b.tar.zst")
        self.filled(make_tar([("file", "y", b"y")]), "c.tar.zst")
        r = self.check(env={"FAKE_PAGE": "2"})
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.last(r), f"TOOLCHAIN-CHECK PASS stage={STAGE} toolchains=3")
        self.assertEqual(len((self.s3 / "list-pages").read_text().splitlines()), 3, "6 keys at 2 a page")
        heads = [c for c in self.calls() if c["argv"][:2] == ["s3api", "head-object"]]
        self.assertTrue(heads and all("ENABLED" in c["argv"] for c in heads))

    def test_an_archive_without_its_record_is_incomplete(self) -> None:
        digest = self.filled()
        self.seed("archives/" + "e" * 64 + ".tar.zst", b"half a fill")
        r = self.check()
        self.assertIn("INCOMPLETE " + "e" * 12, r.stdout)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.last(r), f"TOOLCHAIN-CHECK PASS stage={STAGE} toolchains=1")
        r = self.check("--sha256", "e" * 64)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertTrue(self.last(r).startswith("TOOLCHAIN-CHECK FAIL"))
        self.assertEqual(self.check("--sha256", digest).returncode, 0)

    def test_a_record_without_its_archive_fails(self) -> None:
        self.filled()
        rec = ts.build_record(sha256="f" * 64, size=5, name="ghost", bins=[], measure=ts.Measure(tar_bytes=1024, unpacked_bytes=0, members=0, files=0))
        self.seed("archives/" + "f" * 64 + ".json", ts.record_text(rec).encode())
        r = self.check()
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("f" * 12, r.stdout)
        self.assertTrue(self.last(r).startswith("TOOLCHAIN-CHECK FAIL"))

    def test_a_record_that_does_not_parse_fails(self) -> None:
        digest = self.filled()
        (self.s3 / BUCKET / f"archives/{digest}.json").unlink()
        (self.s3 / BUCKET / f"archives/{digest}.json.fakemeta").unlink()
        self.seed(f"archives/{digest}.json", b'{"schema":1}\n')
        r = self.check()
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertTrue(self.last(r).startswith("TOOLCHAIN-CHECK FAIL"))

    def test_an_archive_whose_size_or_checksum_differs_from_its_record_fails(self) -> None:
        digest = self.filled()
        meta = self.s3 / BUCKET / f"archives/{digest}.tar.zst.fakemeta"
        m = json.loads(meta.read_text())
        meta.write_text(json.dumps({**m, "size": m["size"] + 1}))
        self.assertEqual(self.check().returncode, 1)
        meta.write_text(json.dumps({**m, "sha256": base64.b64encode(b"x" * 32).decode()}))
        self.assertEqual(self.check().returncode, 1)

    def test_a_sha256_the_store_does_not_hold_fails_and_one_it_holds_passes(self) -> None:
        digest = self.filled()
        r = self.check("--sha256", "d" * 64)
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertIn("d" * 12, self.last(r))
        r = self.check("--sha256", digest)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.last(r), f"TOOLCHAIN-CHECK PASS stage={STAGE} toolchains=1")
        self.assertEqual(self.check("--sha256", "XYZ").returncode, 2)

    def test_an_empty_store_passes_with_no_toolchain_and_a_wrong_account_fails(self) -> None:
        r = self.check()
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertEqual(self.last(r), f"TOOLCHAIN-CHECK PASS stage={STAGE} toolchains=0")
        r = self.check(env={"FAKE_ACCOUNT": "333333333333"})
        self.assertEqual(r.returncode, 1)
        self.assertTrue(self.last(r).startswith("TOOLCHAIN-CHECK FAIL account 333333333333"))


class Wrapper(unittest.TestCase):
    def test_help_names_fill_and_check(self) -> None:
        r = subprocess.run(["bash", str(WRAPPER), "--help"], capture_output=True, text=True, timeout=60)  # nosec B603: argument list, no shell; B607: bash from PATH runs the wrapper under test
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn("fill", r.stdout)
        self.assertIn("check", r.stdout)

    def test_a_missing_archive_exits_2_through_the_wrapper_without_an_aws_call(self) -> None:
        env = {**os.environ, "TOOLCHAIN_STORE_AWS_BIN": "/bin/false"}
        r = subprocess.run(["bash", str(WRAPPER), "fill", "--stage", "direct", "--archive", "/nonexistent", "--name", "x"],  # nosec B603: argument list, no shell; B607: bash from PATH runs the wrapper under test
                           env=env, capture_output=True, text=True, timeout=60)
        self.assertEqual(r.returncode, 2, r.stdout + r.stderr)
        self.assertEqual(len((r.stdout + r.stderr).strip().splitlines()), 1, r.stdout + r.stderr)
        self.assertIn("not a regular file", r.stdout + r.stderr)


class RealZstd(Fixture):
    """With the real decoder: a small archive compressed by zstd fills a fake store and checks; a window over 2^27 is refused."""

    def compress(self, tar: bytes, *flags: str) -> Path:
        # From standard input, so zstd does not know the size and keeps the window the flags ask for.
        out = subprocess.run([str(REAL_ZSTD), "-q", "-c", *flags], input=tar, capture_output=True, timeout=120, check=True).stdout  # nosec B603: argument list, no shell, zstd from PATH  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell
        p = self.tmp / "real.tar.zst"
        p.write_bytes(out)
        return p

    @unittest.skipUnless(REAL_ZSTD, NO_ZSTD_REASON)
    def test_a_real_zstd_archive_fills_and_checks(self) -> None:
        a = self.compress(six_member_tar(), "-19")
        env = {"TOOLCHAIN_STORE_ZSTD": str(REAL_ZSTD)}
        r = self.fill(a, "--bin", "bin", env=env)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertIn(" unpacked=44 members=6 files=3 ", self.last(r))
        r = self.run_script("check", "--stage", STAGE, env=env)
        self.assertEqual(self.last(r), f"TOOLCHAIN-CHECK PASS stage={STAGE} toolchains=1")

    @unittest.skipUnless(REAL_ZSTD, NO_ZSTD_REASON)
    def test_a_window_over_2_27_is_refused_as_agentd_refuses_it(self) -> None:
        a = self.compress(six_member_tar(), "--long=28")
        r = self.fill(a, env={"TOOLCHAIN_STORE_ZSTD": str(REAL_ZSTD)})
        self.assertEqual(r.returncode, 1, r.stdout + r.stderr)
        self.assertTrue(self.last(r).startswith("TOOLCHAIN-FILL FAIL archive "), self.last(r))
        self.assertIn("decoder", self.last(r))
        self.assertEqual(self.calls(), [])


if __name__ == "__main__":
    unittest.main()
