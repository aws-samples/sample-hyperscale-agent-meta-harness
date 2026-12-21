"""Start, stop and restart the delivered API as a child process (uvicorn on 127.0.0.1).

The prompt: the end-to-end test "starts the API with uvicorn on 127.0.0.1:8000 against that database",
and "The API reads `DATABASE_URL`, default `postgresql://app@127.0.0.1:5432/app`". The oracle starts the
service the same way: `python -m uvicorn <module>:<attr> --host 127.0.0.1 --port 8000` with the delivered
project's virtual environment, from the repository root, with DATABASE_URL taken from the environment.
Output goes to a log file; the tail of that log goes into every failure message.
"""

from __future__ import annotations

import http.client
import os
import signal
import socket
import subprocess  # nosec B404: starts programs with argument lists, never through a shell
import time
from pathlib import Path

from .discover import Launch


class ServerError(RuntimeError):
    pass


def log_tail(path: Path, lines: int = 25) -> str:
    try:
        text = path.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return "(no log)"
    return "\n".join(text.splitlines()[-lines:]) or "(empty log)"


def port_is_free(port: int) -> bool:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        try:
            s.bind(("127.0.0.1", port))
        except OSError:
            return False
    return True


def http_status(port: int, path: str = "/healthz", timeout: float = 3.0) -> int | None:
    """Status code of a plain GET (no proxy), or None when nothing answers."""
    try:
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
        conn.request("GET", path)
        status = conn.getresponse().status
        conn.close()
        return status
    except (OSError, http.client.HTTPException):
        return None


class Server:
    def __init__(
        self,
        launch: Launch,
        venv_python: str,
        logs: Path,
        name: str = "main",
        port: int = 8000,
        env_remove: tuple[str, ...] = (),
        ready_timeout_s: float = 120.0,
    ) -> None:
        self.launch = launch
        self.venv_python = venv_python
        self.logs = logs
        self.name = name
        self.port = port
        self.env_remove = env_remove
        self.ready_timeout_s = ready_timeout_s
        self.proc: subprocess.Popen | None = None
        self.starts = 0
        self.log_path: Path | None = None

    @property
    def base_url(self) -> str:
        return f"http://127.0.0.1:{self.port}"

    def command(self) -> list[str]:
        cmd = [self.venv_python, "-m", "uvicorn", self.launch.target, "--host", "127.0.0.1", "--port", str(self.port)]
        if self.launch.factory:
            cmd.append("--factory")
        return cmd

    def alive(self) -> bool:
        return self.proc is not None and self.proc.poll() is None

    def start(self) -> None:
        if self.alive():
            return
        if not port_is_free(self.port):
            raise ServerError(f"port 127.0.0.1:{self.port} is already in use before the API was started")
        self.starts += 1
        self.logs.mkdir(parents=True, exist_ok=True)
        self.log_path = self.logs / f"uvicorn-{self.name}-{self.starts}.log"
        env = dict(os.environ)
        for key in self.env_remove:
            env.pop(key, None)
        env["PYTHONDONTWRITEBYTECODE"] = "1"
        env["PYTHONUNBUFFERED"] = "1"
        env.pop("PYTHONPATH", None)
        with open(self.log_path, "wb") as log:
            self.proc = subprocess.Popen(  # nosec B603: argument list, no shell, program is an interpreter of its own or of a venv, git or a command given to the fixture  # nosemgrep: dangerous-subprocess-use-audit -- argument list built by the fixture from its own options and paths, no shell
                self.command(), cwd=self.launch.root, env=env, stdout=log, stderr=subprocess.STDOUT,
                stdin=subprocess.DEVNULL, start_new_session=True,
            )
        deadline = time.monotonic() + self.ready_timeout_s
        while time.monotonic() < deadline:
            if self.proc.poll() is not None:
                code = self.proc.returncode
                raise ServerError(
                    f"`{' '.join(self.command()[1:])}` exited with code {code} before it answered on port {self.port}.\n"
                    f"--- {self.log_path.name} (tail) ---\n{log_tail(self.log_path)}"
                )
            if http_status(self.port) is not None:
                return
            time.sleep(0.5)  # nosemgrep: arbitrary-sleep -- bounded wait between polls, retries or settle checks in tooling, nothing depends on the delay
        tail = log_tail(self.log_path)
        self.stop()
        raise ServerError(
            f"`{' '.join(self.command()[1:])}` did not answer on port {self.port} within {int(self.ready_timeout_s)} s.\n"
            f"--- {self.log_path.name} (tail) ---\n{tail}"
        )

    def stop(self) -> None:
        proc = self.proc
        if proc is None:
            return
        if proc.poll() is None:
            for sig, wait_s in ((signal.SIGTERM, 10.0), (signal.SIGKILL, 10.0)):
                try:
                    os.killpg(proc.pid, sig)
                except ProcessLookupError:
                    break
                try:
                    proc.wait(timeout=wait_s)
                    break
                except subprocess.TimeoutExpired:
                    continue
        else:
            try:
                os.killpg(proc.pid, signal.SIGKILL)  # stragglers of the process group
            except (ProcessLookupError, PermissionError):
                pass
        self.proc = None
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline and not port_is_free(self.port):
            time.sleep(0.3)  # nosemgrep: arbitrary-sleep -- bounded wait between polls, retries or settle checks in tooling, nothing depends on the delay

    def restart(self) -> None:
        self.stop()
        self.start()
