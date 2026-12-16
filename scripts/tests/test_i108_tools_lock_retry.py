"""Issue 108: the last source of a tools.lock entry is fetched again after a failed transfer or a SHA-256 mismatch, with a pause.

`scripts/lib/tools_lock.py install` took the `url` of a tool (its last source) once: one bad transfer, or one proxy page in place of the
archive, failed the tool with `TOOL FAIL` and exit 5 or 4, and the caller had to run the whole install again. The rule is now the one of
`images/tools/fetch.sh`: HAMH_RETRY_ATTEMPTS attempts in all (default 4), HAMH_RETRY_PAUSES seconds between them (default "5 15 45", the last
value repeats), each failed attempt's file removed and one `TOOL RETRY` line printed. The pin never changes: after the last attempt the tool
fails with today's line and exit code, and nothing is installed. The further sources (`mirrors`) keep their one try each.

A server on 127.0.0.1 that this file starts serves wrong bytes and then the archive; `install` runs in this process, because the lock file takes
https and file URLs only. The pauses are 0 or a few milliseconds, and `time.sleep` is recorded, so no case waits.
"""

from __future__ import annotations

import contextlib
import hashlib
import http.server
import io
import os
import re
import shutil
import subprocess  # nosec B404: tests start the script under test with argument lists, never a shell
import sys
import tarfile
import tempfile
import threading
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
CLI = REPO / "scripts" / "lib" / "tools_lock.py"
sys.path.insert(0, str(REPO / "scripts" / "lib"))

PAGE = b"<html><body>502 Bad Gateway from a proxy in the middle</body></html>\n"
BROKEN_CHUNKS = b"broken chunked body"  # a plan entry: the server answers with a chunked body cut by a size line that is not a number
CUT_CHUNKS = b"cut chunked body"  # a plan entry: the server answers with a chunk of 1024 bytes that holds 4 and closes


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def tgz(member: str, content: bytes) -> bytes:
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w:gz") as tar:
        info = tarfile.TarInfo(member)
        info.size = len(content)
        info.mode = 0o755
        tar.addfile(info, io.BytesIO(content))
    return buf.getvalue()


class Planned(http.server.BaseHTTPRequestHandler):
    """Answers the n-th request with the n-th entry of the server's plan (the last one repeats): bytes are a body with status 200, an int a status alone.
    Each request records which download files stand in the installer's download folder at that moment (`stood`)."""

    def log_message(self, *args: object) -> None:  # noqa: D102 (no request log on stderr)
        pass

    def do_GET(self) -> None:  # noqa: N802 (the name the base class calls)
        srv = self.server
        n = len(srv.asked)
        srv.asked.append(self.path)
        srv.stood.append(sorted(p.name for p in srv.watch.glob(".dl-*/download*")))
        answer = srv.plan[min(n, len(srv.plan) - 1)]
        if isinstance(answer, int):
            self.send_error(answer)
            return
        if answer in (BROKEN_CHUNKS, CUT_CHUNKS):
            # A chunked body that breaks: a size line that is not a hex number (http.client raises ValueError) or a chunk cut short before the
            # connection closes (IncompleteRead, an HTTPException). Neither is an OSError.
            self.protocol_version = "HTTP/1.1"
            self.send_response(200)
            self.send_header("Content-Type", "application/octet-stream")
            self.send_header("Transfer-Encoding", "chunked")
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(b"4\r\nabcd\r\nzz\r\n" if answer == BROKEN_CHUNKS else b"400\r\nabcd")
            self.wfile.flush()
            self.close_connection = True
            return
        self.send_response(200)
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Length", str(len(answer)))
        self.end_headers()
        self.wfile.write(answer)


class I108ToolsLockRetry(unittest.TestCase):
    def setUp(self) -> None:
        import tools_lock  # noqa: PLC0415 (imported after sys.path setup)
        self.tl = tools_lock
        self.tmp = Path(tempfile.mkdtemp(prefix="i108-tools-lock-"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.dest = self.tmp / "tools"
        self.dest.mkdir()
        self.data = tgz("pkg/bin/hello", b"#!/bin/sh\necho hi\n")

    def server(self, plan: list) -> tuple:
        srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Planned)
        srv.daemon_threads = True
        srv.plan, srv.asked, srv.stood, srv.watch = plan, [], [], self.dest
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        self.addCleanup(srv.server_close)
        self.addCleanup(srv.shutdown)
        return srv, f"http://127.0.0.1:{srv.server_address[1]}/hello.tgz"

    def tool(self, url: str, mirrors: "list[str] | None" = None) -> dict:
        tool = {"name": "hello", "version": "1.0", "url": url, "sha256": sha(self.data), "kind": "tar.gz", "bin": ["pkg/bin/hello"]}
        if mirrors:
            tool.update(mirrors=mirrors, size=len(self.data))
        return tool

    def install(self, tool: dict, env: "dict[str, str | None]") -> tuple:
        """install() of one tool in this process, with the retry settings of `env` (None removes a variable) and every pause recorded, not waited."""
        out = io.StringIO()
        sleeps: "list[float]" = []
        with mock.patch.dict(os.environ):
            for key, value in env.items():
                os.environ.pop(key, None)
                if value is not None:
                    os.environ[key] = value
            with mock.patch.object(self.tl.time, "sleep", sleeps.append), contextlib.redirect_stdout(out):
                rc = self.tl.install({"schema": "1", "tool": [tool]}, self.dest, None, limit_s=600.0, draw=lambda m: list(m))
        return rc, out.getvalue(), sleeps

    def hello_runs(self) -> str:
        link = self.dest / "bin" / "hello"
        return subprocess.run([str(link)], capture_output=True, text=True).stdout.strip() if link.exists() else ""  # nosec B603: argument list, no shell, the file this test installed  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell string

    def test_i108_wrong_bytes_once_then_the_pinned_archive_installs_after_two_requests(self) -> None:
        srv, url = self.server([PAGE, self.data])
        rc, out, sleeps = self.install(self.tool(url), {"HAMH_RETRY_ATTEMPTS": None, "HAMH_RETRY_PAUSES": "0"})
        self.assertEqual(rc, 0, out)
        self.assertEqual(len(srv.asked), 2, f"one request that got wrong bytes, one that got the archive: {out}")
        self.assertEqual(self.hello_runs(), "hi")
        retries = re.findall(r"^TOOL RETRY .*$", out, re.M)
        self.assertEqual(len(retries), 1, out)
        self.assertRegex(retries[0], rf"^TOOL RETRY hello 127\.0\.0\.1:\d+ attempt 1 of 4: sha256 want={sha(self.data)} got={sha(PAGE)}; fetching again in 0s$")
        self.assertRegex(out.splitlines()[-1], r"^TOOL OK hello 1\.0 \d+\.\ds from 127\.0\.0\.1:\d+$")
        self.assertNotIn("TOOL FAIL", out)
        self.assertEqual(srv.stood[1], [], "the file of the failed attempt was removed before the next request")
        self.assertEqual(sleeps, [0.0])

    def test_i108_a_failed_transfer_once_is_fetched_again(self) -> None:
        srv, url = self.server([503, self.data])
        rc, out, _ = self.install(self.tool(url), {"HAMH_RETRY_ATTEMPTS": None, "HAMH_RETRY_PAUSES": "0"})
        self.assertEqual(rc, 0, out)
        self.assertEqual(len(srv.asked), 2, out)
        self.assertRegex(out, r"(?m)^TOOL RETRY hello 127\.0\.0\.1:\d+ attempt 1 of 4: download HTTP Error 503: .*; fetching again in 0s$")
        self.assertEqual(self.hello_runs(), "hi")

    def test_i108_wrong_bytes_every_time_fail_in_todays_words_after_the_set_attempts(self) -> None:
        srv, url = self.server([PAGE])
        rc, out, sleeps = self.install(self.tool(url), {"HAMH_RETRY_ATTEMPTS": "3", "HAMH_RETRY_PAUSES": "0.002 0.001"})
        self.assertEqual(rc, 4, out)
        self.assertEqual(len(srv.asked), 3, f"exactly the set attempts: {out}")
        self.assertEqual(len(re.findall(r"^TOOL RETRY hello ", out, re.M)), 2, out)
        self.assertRegex(out, r"(?m)^TOOL RETRY hello \S+ attempt 2 of 3: sha256 want=[0-9a-f]{64} got=[0-9a-f]{64}; fetching again in 0\.001s$")
        self.assertEqual(out.splitlines()[-1], f"TOOL FAIL hello sha256 want={sha(self.data)} got={sha(PAGE)}")
        self.assertEqual(sleeps, [0.002, 0.001], "the pause before attempt n+1 is the n-th value of HAMH_RETRY_PAUSES")
        self.assertEqual(self.hello_runs(), "")
        self.assertFalse((self.dest / "pkgs" / "hello-1.0").exists(), "a file that never matched is never put in place")
        self.assertEqual(list(self.dest.glob(".dl-*")), [], "no download is left behind")

    def test_i108_a_transfer_that_never_works_fails_with_exit_5_after_the_set_attempts(self) -> None:
        srv, url = self.server([404])
        rc, out, sleeps = self.install(self.tool(url), {"HAMH_RETRY_ATTEMPTS": "2", "HAMH_RETRY_PAUSES": "0"})
        self.assertEqual(rc, 5, out)
        self.assertEqual(len(srv.asked), 2, out)
        self.assertEqual(out.splitlines()[-1], "TOOL FAIL hello download HTTP Error 404: Not Found")
        self.assertEqual(sleeps, [0.0])

    def test_i108_further_sources_keep_their_one_try_and_the_last_source_gets_the_attempts(self) -> None:
        mirror, murl = self.server([PAGE])
        last, url = self.server([PAGE, self.data])
        rc, out, _ = self.install(self.tool(url, mirrors=[murl]), {"HAMH_RETRY_ATTEMPTS": None, "HAMH_RETRY_PAUSES": "0"})
        self.assertEqual(rc, 0, out)
        self.assertEqual((len(mirror.asked), len(last.asked)), (1, 2), out)
        self.assertEqual(len(re.findall(r"^TOOL SOURCE hello ", out, re.M)), 1, out)
        self.assertEqual(self.hello_runs(), "hi")

    def test_i108_the_default_is_four_attempts_with_pauses_of_5_15_and_45_seconds(self) -> None:
        srv, url = self.server([PAGE])
        rc, out, sleeps = self.install(self.tool(url), {"HAMH_RETRY_ATTEMPTS": None, "HAMH_RETRY_PAUSES": None})
        self.assertEqual(rc, 4, out)
        self.assertEqual(len(srv.asked), 4, out)
        self.assertEqual(sleeps, [5.0, 15.0, 45.0])

    def test_i108_a_malformed_setting_is_refused_before_any_download(self) -> None:
        src = self.tmp / "hello.tgz"
        src.write_bytes(self.data)
        lock = self.tmp / "tools.lock"
        lock.write_text(f'schema = "1"\n[[tool]]\nname = "hello"\nversion = "1.0"\nurl = "file://{src}"\nsha256 = "{sha(self.data)}"\nkind = "tar.gz"\nbin = ["pkg/bin/hello"]\n')
        for key, value in (("HAMH_RETRY_ATTEMPTS", "0"), ("HAMH_RETRY_ATTEMPTS", "two"), ("HAMH_RETRY_PAUSES", "5,15"), ("HAMH_RETRY_PAUSES", "")):
            with self.subTest(key=key, value=value):
                env = {k: v for k, v in os.environ.items() if not k.startswith("HAMH_RETRY_")}
                env.update({key: value, "TOOLS_LOCK_ROOTS": str(self.tmp)})
                proc = subprocess.run([sys.executable, str(CLI), "install", "--lock", str(lock), "--dest", str(self.dest), "--allow-file-urls"],  # nosec B603: argument list, no shell, the script under test and scratch paths  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell string
                                      env=env, capture_output=True, text=True, timeout=120)
                self.assertEqual(proc.returncode, 2, proc.stdout + proc.stderr)
                self.assertIn(key, proc.stderr)
                self.assertNotIn("TOOL GET", proc.stdout)
                self.assertEqual(self.hello_runs(), "")

    def test_i108_a_broken_chunked_body_of_the_last_source_is_fetched_again(self) -> None:
        # http.client raises IncompleteRead (an HTTPException) for a chunk cut short and ValueError for a size line that is no number, neither of
        # them an OSError; fetch_within counts both as a failed transfer, and the last source's retries do too: the second request installs,
        # and after the last attempt the tool fails with exit 5.
        for broken in (CUT_CHUNKS, BROKEN_CHUNKS):
            with self.subTest(broken=broken):
                shutil.rmtree(self.dest)
                self.dest.mkdir()
                srv, url = self.server([broken, self.data])
                rc, out, _ = self.install(self.tool(url), {"HAMH_RETRY_ATTEMPTS": None, "HAMH_RETRY_PAUSES": "0"})
                self.assertEqual(rc, 0, out)
                self.assertEqual(len(srv.asked), 2, out)
                self.assertEqual(len(re.findall(r"^TOOL RETRY hello ", out, re.M)), 1, out)
                self.assertEqual(self.hello_runs(), "hi")
                shutil.rmtree(self.dest)
                self.dest.mkdir()
                srv, url = self.server([broken])
                rc, out, _ = self.install(self.tool(url), {"HAMH_RETRY_ATTEMPTS": "2", "HAMH_RETRY_PAUSES": "0"})
                self.assertEqual(rc, 5, out)
                self.assertEqual(len(srv.asked), 2, out)
                self.assertRegex(out.splitlines()[-1], r"^TOOL FAIL hello download ", out)

    def test_i108_a_refused_last_source_fails_with_exit_5_and_is_not_asked_again(self) -> None:
        """A `url` the URL rule of issue 451 refuses (here ftp) is refused before any connection, so the retries of the last source do not ask it
        again: the tool fails at once with `TOOL FAIL <name> download ...` and exit 5, and no `TOOL RETRY` line is printed."""
        rc, out, sleeps = self.install(self.tool("ftp://127.0.0.1/hello.tgz"), {"HAMH_RETRY_ATTEMPTS": "3", "HAMH_RETRY_PAUSES": "0"})
        self.assertEqual(rc, 5, out)
        self.assertRegex(out.splitlines()[-1], r"^TOOL FAIL hello download ", out)
        self.assertNotIn("TOOL RETRY", out)
        self.assertEqual(sleeps, [], "a refused source is not waited for")
        self.assertEqual(self.hello_runs(), "")


if __name__ == "__main__":
    unittest.main()
