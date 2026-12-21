"""Session fixtures of the `web` API oracle.

Layout of the run (see run.sh): pytest runs inside the tier container with the oracle's own venv B;
the delivered project gets its own venv A (its `api/requirements.txt`), and the API is started from venv A
with `python -m uvicorn <module>:<attr> --host 127.0.0.1 --port 8000`.

"""

from __future__ import annotations

import atexit
import os
import sys
from pathlib import Path

import pytest

ORACLE_DIR = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ORACLE_DIR / "lib"))

from oracle_support.api import fail, new_client  # noqa: E402
from oracle_support.db import DbProbe  # noqa: E402
from oracle_support.provision import Provision, provision as run_provision  # noqa: E402
from oracle_support.server import Server, ServerError  # noqa: E402

SRC = Path(os.environ.get("ORACLE_SRC") or os.getcwd())
WORK = Path(os.environ.get("ORACLE_WORK", "/tmp/oracle-work"))  # nosec B108: default work directory inside the clean-room container, replaced by an environment variable
LOGS = Path(os.environ.get("ORACLE_LOGS", "/cleanroom-oracle-out/logs"))
DATABASE_URL = os.environ.get("DATABASE_URL", "postgresql://app@db:5432/app")

_servers: list[Server] = []


def _kill_all() -> None:
    for s in _servers:
        try:
            s.stop()
        except Exception:  # noqa: BLE001  # nosec B110: an error while stopping the server in a finalizer must not hide the test result
            pass


atexit.register(_kill_all)


class ApiHandle:
    """The main API instance (port 8000). Failures to start surface as test FAILURES, not setup errors."""

    def __init__(self, prov: Provision) -> None:
        self.prov = prov
        self.start_error: str | None = None
        self.server: Server | None = None
        self.crashes = 0
        if prov.launch is None:
            self.start_error = (
                prov.install_failure() if not prov.install_ok else prov.discovery.report()
            )
            return
        assert prov.venv_python is not None
        self.server = Server(prov.launch, prov.venv_python, LOGS, name="main", port=8000)
        _servers.append(self.server)
        try:
            self.server.start()
        except ServerError as exc:
            self.start_error = str(exc)

    @property
    def base_url(self) -> str:
        return "http://127.0.0.1:8000"

    def require_running(self) -> None:
        if self.start_error:
            fail(f"the delivered API could not be started: {self.start_error}")

    def ensure_running(self) -> None:
        """Called before every test: restart once if the process died (a crash is reported by the test that hit it)."""
        if self.start_error or self.server is None:
            return
        if not self.server.alive():
            self.crashes += 1
            try:
                self.server.start()
            except ServerError as exc:
                self.start_error = str(exc)

    def restart(self) -> None:
        self.require_running()
        assert self.server is not None
        try:
            self.server.restart()
        except ServerError as exc:
            self.start_error = f"restart failed: {exc}"
            fail(f"the API did not come back after a restart: {exc}")


@pytest.fixture(scope="session")
def provision() -> Provision:
    try:
        return run_provision(SRC, WORK, LOGS)
    except Exception as exc:  # noqa: BLE001 - an oracle crash must still be reported as a test failure
        p = Provision()
        p.notes.append(f"the oracle's own provisioning step crashed: {exc!r}")
        return p


@pytest.fixture(scope="session")
def api(provision: Provision) -> ApiHandle:
    handle = ApiHandle(provision)
    yield handle
    if handle.server is not None:
        handle.server.stop()


@pytest.fixture(scope="session")
def src() -> Path:
    return SRC


@pytest.fixture(scope="session")
def db() -> DbProbe:
    return DbProbe(DATABASE_URL)


@pytest.fixture(autouse=True)
def _api_alive(request: pytest.FixtureRequest) -> None:
    if "api" in request.fixturenames:
        request.getfixturevalue("api").ensure_running()


class LazyHttp:
    """An httpx client that is created on first use, so that "the API could not be started" fails the TEST (a JUnit
    failure with the reason) instead of failing the fixture (a setup error)."""

    def __init__(self, api: ApiHandle) -> None:
        self._api = api
        self._client = None

    def __getattr__(self, name: str):
        if self._client is None:
            self._api.require_running()
            self._client = new_client(self._api.base_url)
        return getattr(self._client, name)

    def close(self) -> None:
        if self._client is not None:
            self._client.close()


@pytest.fixture()
def http(api: ApiHandle):
    client = LazyHttp(api)
    try:
        yield client
    finally:
        client.close()
