"""The watch of the setup test against the real client (issue 1341): did a setup run write to a place outside its temporary HOME and TMPDIR?

The places are arguments (`Places`), so the real-ham test passes the real HOME, the checkout and /tmp while its own tests pass stand-ins:

  watched_run(argv, ...)       runs a program through the launcher below and returns how it ended with the problems found: each call of the program's
                               own process tree that changes a path in a place outside TMPDIR (a seccomp listener; other processes never reach it).
                               Where the host refuses the listener it prints `WRITES-CHECK fallback=<reason>` on stderr and runs the base's comparison.
  base_snapshot(places)        the base's comparison: the trees of the HOME places, the size and mtime of every checkout file outside the skip set
  base_changes(...)            and the top entries of the system temp folder, listed before a run and compared after it.

As a program (`python3 setup_writes.py ...`): `launch FD -- PROGRAM ARG...` installs the filter, hands the listener over the socket FD and becomes the
program; `writer READY STOP ...` is the other process of the tests; `calls DIR` makes one call of each kind in DIR; `binds DIR` binds a Unix socket of a path in DIR,
an abstract one and a local TCP port. The loader runs no test of this file.

What the listener cannot see: a write through a descriptor opened before the filter, work the tree hands to a process outside it, a call of another ABI (x32).
A Unix socket that a process of the tree binds to a path is watched (bind, its sun_path read from the caller's memory); an abstract one makes no entry.
Before the program runs, the launcher shows the test 16 bytes of its memory at their address and the test reads them back from /proc/<pid>/mem (the
memory probe): where that read is refused (hidepid, a security module), the run falls back with the reason, never a red of every watched call.

"""

from __future__ import annotations

import errno
import fcntl
import os
import platform
import select
import socket
import struct
import subprocess  # nosec B404: the program under test is started with an argument list, never through a shell
import sys
import threading
import time
from pathlib import Path
from typing import Callable, List, NamedTuple, Optional, Sequence

from setup_waits import limit


class Places(NamedTuple):
    """Where a setup that ignored its HOME or TMPDIR would write: places of a HOME, a checkout with the folders it skips, the system temp folder."""

    home: Path
    home_places: Sequence[str]
    checkout: Path
    checkout_skip: frozenset
    system_tmp: Path


class Ended(NamedTuple):
    """How the program ended: the fields of subprocess.CompletedProcess that the tests read."""

    returncode: int
    stdout: str
    stderr: str


class Outcome(NamedTuple):
    proc: object  # Ended, or the subprocess.CompletedProcess of the fallback
    problems: List[str]
    mode: str
    reason: str = ""


def checkout_state(root: Path, skip: frozenset) -> dict:
    """Every file of the checkout outside the skip set with its size and modification time (no hash: the checkout holds thousands of files)."""
    state = {}
    for top, dirs, files in os.walk(root):
        dirs[:] = sorted(d for d in dirs if d not in skip)
        for name in sorted(files):
            p = Path(top) / name
            try:
                st = p.lstat()
            except FileNotFoundError:
                continue
            state[str(p.relative_to(root))] = (st.st_size, st.st_mtime_ns)
    return state


def _tmp_top(places: Places) -> list:
    return sorted(os.listdir(places.system_tmp)) if places.system_tmp.is_dir() else []


def tree_state(root: Path) -> dict:
    from test_setup_script import tree_state as state  # imported when used: the launcher of a run needs none of it
    return state(root)


def base_snapshot(places: Places) -> dict:
    return {
        "home": {rel: tree_state(places.home / rel) for rel in places.home_places},
        "checkout": checkout_state(places.checkout, places.checkout_skip),
        "tmp_top": _tmp_top(places),
    }


def base_changes(places: Places, before: dict, tmpdir: Path) -> List[str]:
    """The base's comparison: each place that differs from `before`. The top of the system temp folder is compared only when TMPDIR is not inside it."""
    problems = []
    for rel, state in before["home"].items():
        if tree_state(places.home / rel) != state:
            problems.append(f"setup changed {places.home / rel} of the real HOME")
    after = checkout_state(places.checkout, places.checkout_skip)
    changed = sorted(k for k in set(after) | set(before["checkout"]) if after.get(k) != before["checkout"].get(k))
    if changed:
        problems.append(f"setup changed files of the checkout {places.checkout}: {', '.join(changed[:5])}")
    if places.system_tmp not in Path(tmpdir).parents:
        new = sorted(set(_tmp_top(places)) ^ set(before["tmp_top"]))
        if new:
            problems.append(f"setup left a file at the top of {places.system_tmp}: {', '.join(new[:5])}")
    return problems


# ---- the listener: a seccomp filter on the program's own process tree -------------------------------------------------------------
# A filter that a process installs is inherited by every child and kept across execve, and only those processes hand their calls to its
# listener; so a write of any other process never reaches it. The filter hands over the calls that create, change or remove a path (openat and
# open only with a write, create or truncate flag; openat2, whose flags sit in the caller's memory, is read by the supervisor and a read is let go) and lets every other call run without a stop; the supervisor reads the path of each call
# from /proc/<pid>/mem, resolves it from the process's working folder or descriptor, notes it when it lies in a watched place outside TMPDIR,
# and lets the call go on (SECCOMP_USER_NOTIF_FLAG_CONTINUE). Nothing is refused: a setup write is named, the run itself is not changed.
WRITE_FLAGS = 0x243  # O_WRONLY | O_RDWR | O_CREAT | O_TRUNC, the same on x86_64 and aarch64
AT_FDCWD = -100
AUDIT_ARCH = {"x86_64": 0xC000003E, "aarch64": 0xC00000B7}
SYS_SECCOMP = {"x86_64": 317, "aarch64": 277}
SYS_PRCTL = {"x86_64": 157, "aarch64": 167}
SECCOMP_SET_MODE_FILTER, SECCOMP_GET_NOTIF_SIZES, SECCOMP_FILTER_FLAG_NEW_LISTENER = 1, 3, 8
PR_SET_NO_NEW_PRIVS = 38
RET_ALLOW, RET_USER_NOTIF = 0x7FFF0000, 0x7FC00000
NOTIF_SIZES = (80, 24, 64)  # struct seccomp_notif, seccomp_notif_resp, seccomp_data of linux/seccomp.h
IOCTL_RECV, IOCTL_SEND, IOCTL_ID_VALID = 0xC0502100, 0xC0182101, 0x40082102
CONTINUE = 1
AF_UNIX, UNIX_PATH_MAX = 1, 108  # linux/un.h: struct sockaddr_un holds sa_family (u16) and sun_path[108]
MEMORY_MARKER_SIZE = 16  # the bytes the launcher shows the test at a known address of its memory (the memory probe)
# The calls by name: the (directory argument, path argument) pairs of the paths they change, ("fd", n) for a call on a descriptor,
# ("sockaddr", n) for the address of a bind (a Unix socket of a path makes an entry; an abstract one or another family makes none), and whether
# the call follows a symbolic link at the end of the path.
CALLS = {
    "openat": ([(0, 1)], True), "openat2": ([(0, 1)], True), "open": ([(None, 0)], True), "creat": ([(None, 0)], True),
    "mkdirat": ([(0, 1)], False), "mkdir": ([(None, 0)], False), "mknodat": ([(0, 1)], False), "mknod": ([(None, 0)], False),
    "unlinkat": ([(0, 1)], False), "unlink": ([(None, 0)], False), "rmdir": ([(None, 0)], False),
    "renameat": ([(0, 1), (2, 3)], False), "renameat2": ([(0, 1), (2, 3)], False), "rename": ([(None, 0), (None, 1)], False),
    "linkat": ([(2, 3)], False), "link": ([(None, 1)], False), "symlinkat": ([(1, 2)], False), "symlink": ([(None, 1)], False),
    "truncate": ([(None, 0)], True), "fchmodat": ([(0, 1)], True), "fchmodat2": ([(0, 1)], True), "chmod": ([(None, 0)], True),
    "fchownat": ([(0, 1)], True), "chown": ([(None, 0)], True), "lchown": ([(None, 0)], False),
    "utimensat": ([(0, 1)], True), "futimesat": ([(0, 1)], True), "utime": ([(None, 0)], True), "utimes": ([(None, 0)], True),
    "setxattr": ([(None, 0)], True), "lsetxattr": ([(None, 0)], False), "removexattr": ([(None, 0)], True), "lremovexattr": ([(None, 0)], False),
    "setxattrat": ([(0, 1)], True), "removexattrat": ([(0, 1)], True),
    "fchmod": ([("fd", 0)], True), "fchown": ([("fd", 0)], True), "fsetxattr": ([("fd", 0)], True), "fremovexattr": ([("fd", 0)], True),
    "bind": ([("sockaddr", 1)], False),
}
# The numbers of those calls (asm-generic/unistd.h for aarch64, the x86_64 table of the kernel); 424 and above are the same on both.
NUMBERS = {
    "aarch64": {"setxattr": 5, "lsetxattr": 6, "fsetxattr": 7, "removexattr": 14, "lremovexattr": 15, "fremovexattr": 16, "mknodat": 33,
                "mkdirat": 34, "unlinkat": 35, "symlinkat": 36, "linkat": 37, "renameat": 38, "truncate": 45, "fchmod": 52, "fchmodat": 53,
                "fchownat": 54, "fchown": 55, "openat": 56, "utimensat": 88, "bind": 200, "renameat2": 276},
    "x86_64": {"open": 2, "bind": 49, "truncate": 76, "rename": 82, "mkdir": 83, "rmdir": 84, "creat": 85, "link": 86, "unlink": 87, "symlink": 88,
               "chmod": 90, "fchmod": 91, "chown": 92, "fchown": 93, "lchown": 94, "utime": 132, "mknod": 133, "setxattr": 188,
               "lsetxattr": 189, "fsetxattr": 190, "removexattr": 197, "lremovexattr": 198, "fremovexattr": 199, "utimes": 235,
               "openat": 257, "mkdirat": 258, "mknodat": 259, "fchownat": 260, "futimesat": 261, "unlinkat": 263, "renameat": 264,
               "linkat": 265, "symlinkat": 266, "fchmodat": 268, "utimensat": 280, "renameat2": 316},
}
COMMON = {"openat2": 437, "fchmodat2": 452, "setxattrat": 463, "removexattrat": 466}
# The offset in struct seccomp_data of the flags of the calls that the filter itself judges: openat (args[2]) and open (args[1]).
FLAG_OFFSET = {"openat": 32, "open": 24}


def _machine() -> str:
    m = platform.machine().lower()
    return "aarch64" if m == "arm64" else m


def _libc():
    import ctypes  # only where the listener is used
    return ctypes, ctypes.CDLL(None, use_errno=True)


def syscall_table() -> tuple:
    """({number: name}, "") where the listener can run, else (None, the reason it cannot)."""
    if not sys.platform.startswith("linux"):
        return None, f"no seccomp listener on {sys.platform}"
    machine = _machine()
    if machine not in NUMBERS:
        return None, f"no syscall table for the machine {machine}"
    try:
        ctypes, libc = _libc()
        sizes = (ctypes.c_uint16 * 3)()
        if libc.syscall(SYS_SECCOMP[machine], SECCOMP_GET_NOTIF_SIZES, 0, sizes) != 0:
            return None, f"seccomp refused SECCOMP_GET_NOTIF_SIZES: {os.strerror(ctypes.get_errno())}"
    except OSError as e:
        return None, f"no C library to ask seccomp: {e}"
    if tuple(sizes) != NOTIF_SIZES:
        return None, f"the seccomp notification sizes are {tuple(sizes)}, not {NOTIF_SIZES}"
    try:
        scope = int(Path("/proc/sys/kernel/yama/ptrace_scope").read_text().strip())
    except (OSError, ValueError):
        scope = 0
    if scope >= 2:
        return None, f"kernel.yama.ptrace_scope is {scope}, so the calls of the program cannot be read from /proc/<pid>/mem"
    names = dict(NUMBERS[machine], **COMMON)
    return {nr: name for name, nr in names.items()}, ""


def build_filter(arch: int, table: dict) -> bytes:
    """The classic BPF program: another ABI and every call outside the table run; openat and open stop only with a write flag; the rest stop."""
    def ins(code: int, k: int, jt: int = 0, jf: int = 0) -> bytes:
        return struct.pack("=HBBI", code, jt, jf, k)
    ld, jeq, jset, ret = 0x20, 0x15, 0x45, 0x06
    checked = sorted((nr, FLAG_OFFSET[name]) for nr, name in table.items() if name in FLAG_OFFSET)
    stop = sorted(nr for nr, name in table.items() if name not in FLAG_OFFSET)
    # layout: [ld arch, jeq arch, ret allow, ld nr] [jeq stop...] [jeq checked...] [ret allow] [ld flags, jset, ret allow]... [ret notif]
    jumps = len(stop) + len(checked)
    out = [ins(ld, 4), ins(jeq, arch, 1, 0), ins(ret, RET_ALLOW), ins(ld, 0)]
    notif_at = 4 + jumps + 1 + 3 * len(checked)
    for i, nr in enumerate(stop):
        out.append(ins(jeq, nr, notif_at - (4 + i) - 1, 0))
    for j, (nr, _off) in enumerate(checked):
        here = 4 + len(stop) + j
        out.append(ins(jeq, nr, (4 + jumps + 1 + 3 * j) - here - 1, 0))
    out.append(ins(ret, RET_ALLOW))
    for j, (_nr, off) in enumerate(checked):
        here = 4 + jumps + 1 + 3 * j
        out += [ins(ld, off), ins(jset, WRITE_FLAGS, notif_at - (here + 1) - 1, 0), ins(ret, RET_ALLOW)]
    out.append(ins(ret, RET_USER_NOTIF))
    if notif_at > 255 or len(out) != notif_at + 1:
        raise ValueError("the filter does not fit the jumps of classic BPF")
    return b"".join(out)


def launch(sock_fd: int, argv: Sequence[str]) -> int:
    """The launcher: install the filter with a listener, hand the listener to the test over the socket, then become `argv`. When the filter
    cannot be installed it says why over the socket and ends without running `argv` (the test then runs it under the base's comparison).
    Before the filter it shows the test 16 bytes of its memory with their address (the memory probe); when the test cannot read them from
    /proc/<pid>/mem it answers "no" and the launcher ends without running `argv` too."""
    sock = socket.socket(fileno=sock_fd)
    table, reason = syscall_table()
    if table is None:
        sock.sendall(b"no:" + reason.encode())
        return 0
    machine = _machine()
    ctypes, libc = _libc()
    # the memory probe: the test reads these bytes at their address in this process's memory, as it will read the arguments of every call
    marker = ctypes.create_string_buffer(b"setup-writes-mem"[:MEMORY_MARKER_SIZE], MEMORY_MARKER_SIZE)
    sock.sendall(b"%d:" % ctypes.addressof(marker) + marker.raw)
    if sock.recv(16) != b"go":
        return 0  # the test could not read this memory: it said so and runs the program under the base's comparison
    prog = build_filter(AUDIT_ARCH[machine], table)
    buf = ctypes.create_string_buffer(prog, len(prog))

    class Fprog(ctypes.Structure):
        _fields_ = [("len", ctypes.c_ushort), ("filter", ctypes.c_void_p)]

    fprog = Fprog(len(prog) // 8, ctypes.addressof(buf))
    if libc.syscall(SYS_PRCTL[machine], PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0:
        sock.sendall(b"no:prctl refused no_new_privs: " + os.strerror(ctypes.get_errno()).encode())
        return 0
    lfd = libc.syscall(SYS_SECCOMP[machine], SECCOMP_SET_MODE_FILTER, SECCOMP_FILTER_FLAG_NEW_LISTENER, ctypes.byref(fprog))
    if lfd < 0:
        sock.sendall(b"no:seccomp refused the filter with a listener: " + os.strerror(ctypes.get_errno()).encode())
        return 0
    socket.send_fds(sock, [b"ok"], [lfd])
    os.close(lfd)
    sock.close()
    os.execv(argv[0], list(argv))  # nosec B606: an argument list and an absolute program, no shell  # nosemgrep: dangerous-os-exec-audit -- the caller names the program
    return 1


def _receive_listener(parent: socket.socket) -> tuple:
    """(listener fd, "", True) or (None, the reason, whether the launcher said it)."""
    parent.settimeout(limit(60))
    try:
        msg, fds, _flags, _addr = socket.recv_fds(parent, 1024, 1)
    except (socket.timeout, OSError) as e:
        return None, f"the launcher sent no listener: {e}", False
    if msg.startswith(b"ok") and fds:
        return fds[0], "", True
    for fd in fds:
        os.close(fd)
    if msg.startswith(b"no:"):
        return None, msg[3:].decode(errors="replace"), True
    return None, "the launcher ended before it sent the listener", False


def read_memory(pid: int, addr: int, size: int) -> bytes:
    """`size` bytes at `addr` of the memory of process `pid` (/proc/<pid>/mem): how the supervisor reads the arguments of a call."""
    fd = os.open(f"/proc/{pid}/mem", os.O_RDONLY)
    try:
        return os.pread(fd, size, addr)
    finally:
        os.close(fd)


def probe_memory(parent: socket.socket, pid: int) -> str:
    """The memory probe of the handshake: the launcher has sent the address of bytes it holds; read them from its memory and tell it whether that
    worked ("go" or "no"). "" when the read gave the bytes, else the reason, so a host that refuses the read falls back before the program runs."""
    parent.settimeout(limit(60))
    try:
        msg = parent.recv(1024)
        if msg.startswith(b"no:"):
            return msg[3:].decode(errors="replace")  # the launcher found no listener before the probe: its reason, and it has ended
        addr, want = int(msg.split(b":", 1)[0]), msg.split(b":", 1)[1]
    except (OSError, ValueError, IndexError) as e:
        reason = f"the launcher sent no address for the memory probe: {e}"
    else:
        if len(want) != MEMORY_MARKER_SIZE:
            # an empty or short marker reads back as what it asked for and proves nothing about the read
            reason = "the launcher sent a short memory probe"
        else:
            try:
                got = read_memory(pid, addr, len(want))
                reason = "" if got == want else f"the memory probe read {len(got)} other bytes from /proc/{pid}/mem"
            except OSError as e:
                reason = f"the memory probe could not read /proc/{pid}/mem of the launcher: {e.strerror or e}"
    try:
        parent.sendall(b"no" if reason else b"go")
    except OSError:
        pass  # the launcher has ended; it runs nothing then
    return reason


class Supervisor:
    """Answers the listener in a thread: each call of the program's tree is judged, noted when it changes a watched place, and let go on."""

    def __init__(self, fd: int, table: dict, places: Places, tmpdir: Path) -> None:
        self.fd, self.table = fd, table
        self.tmpdir = Path(os.path.realpath(tmpdir))
        self.home_places = [(rel, Path(os.path.realpath(places.home / rel))) for rel in places.home_places]
        self.checkout = Path(os.path.realpath(places.checkout))
        self.skip = frozenset(places.checkout_skip)
        self.system_tmp = Path(os.path.realpath(places.system_tmp))
        self.found: List[str] = []
        self.errors: List[str] = []
        self.stopping = threading.Event()
        self.thread = threading.Thread(target=self._serve, name="setup-writes-listener", daemon=True)

    def start(self) -> None:
        self.thread.start()

    def stop(self) -> None:
        """After the program ended: serve until every process of its tree is gone (or the limit), then close the listener; a process that is
        still alive then gets ENOSYS from its next watched call."""
        self.stopping.set()
        self.thread.join(limit(30))
        os.close(self.fd)

    def problems(self) -> List[str]:
        return self.errors + sorted(set(self.found), key=self.found.index)

    # ---- one notification ----------------------------------------------------------------------------------------------------------
    def _serve(self) -> None:
        poller = select.poll()
        poller.register(self.fd, select.POLLIN)
        deadline = None
        while True:
            if self.stopping.is_set() and deadline is None:
                deadline = time.monotonic() + limit(10)
            if deadline is not None and time.monotonic() > deadline:
                return
            events = poller.poll(100)
            if not events:
                continue
            mask = events[0][1]
            if mask & select.POLLIN:
                self._one()
            elif mask & (select.POLLHUP | select.POLLERR | select.POLLNVAL):
                return  # no process of the tree is left

    def _one(self) -> None:
        buf = bytearray(NOTIF_SIZES[0])
        try:
            fcntl.ioctl(self.fd, IOCTL_RECV, buf, True)
        except OSError:
            return  # the caller died before the call was handed over
        nid, pid, _flags, nr, _arch, _ip = struct.unpack_from("=QIIiIQ", buf, 0)
        args = struct.unpack_from("=6Q", buf, 32)
        try:
            self._judge(pid, self.table.get(nr, str(nr)), args)
        except (OSError, ValueError, struct.error) as e:  # a call the supervisor cannot read is a problem of the check, never a pass
            if self._still_waiting(nid):
                self.errors.append(f"the writes check could not read call {nr} of process {pid}: {e}")
            # else the process died while its call was held: the call never ran, so it wrote nothing
        resp = struct.pack("=QqiI", nid, 0, 0, CONTINUE)
        try:
            fcntl.ioctl(self.fd, IOCTL_SEND, resp)
        except OSError:
            pass  # the caller died in the meantime

    def _still_waiting(self, nid: int) -> bool:
        try:
            fcntl.ioctl(self.fd, IOCTL_ID_VALID, struct.pack("=Q", nid))
        except OSError:
            return False
        return True

    def _judge(self, pid: int, name: str, args: tuple) -> None:
        if name == "openat2" and not self._open_how_flags(pid, args[2]) & WRITE_FLAGS:
            return  # a read: the filter cannot see the flags of openat2, which sit in struct open_how in the caller's memory
        pairs, follow = CALLS.get(name, ([], True))
        for i, (dirarg, patharg) in enumerate(pairs):
            if dirarg == "sockaddr":
                raw = self._unix_path(pid, args[patharg], args[patharg + 1])
                if not raw:
                    continue  # not a Unix socket of a path: no entry is made
                path = os.path.join(os.readlink(f"/proc/{pid}/cwd"), raw)
            elif dirarg == "fd":
                path = self._fd_path(pid, args[patharg])
            else:
                raw = self._string(pid, args[patharg])
                if not raw and dirarg is not None:
                    path = self._fd_path(pid, args[dirarg])  # an empty path with AT_EMPTY_PATH (or NULL for utimensat): the descriptor itself
                else:
                    base = os.readlink(f"/proc/{pid}/cwd") if dirarg is None or _signed(args[dirarg]) == AT_FDCWD else self._fd_path(pid, args[dirarg])
                    path = os.path.join(base, raw)
            target = self._resolve(path, follow and i == len(pairs) - 1 and name not in ("rename", "renameat", "renameat2"))
            place = self._place(target)
            if place:
                self.found.append(f"{place}: {name} {target}")

    def _open_how_flags(self, pid: int, addr: int) -> int:
        """The first field of the caller's struct open_how (u64 flags); an address that cannot be read raises, which names the call as a problem."""
        return struct.unpack("=Q", read_memory(pid, addr, 8))[0]

    def _string(self, pid: int, addr: int) -> str:
        if addr == 0:
            return ""
        data = b""
        while b"\0" not in data and len(data) < 4096:
            chunk = read_memory(pid, addr + len(data), 256)
            if not chunk:
                break
            data += chunk
        return data.split(b"\0", 1)[0].decode("utf-8", "surrogateescape")

    def _unix_path(self, pid: int, addr: int, length: int) -> str:
        """The path of a bind's struct sockaddr_un (sa_family, then sun_path), or "" for another family, an abstract name or an unnamed socket."""
        length = min(int(length) & 0xFFFFFFFF, 2 + UNIX_PATH_MAX)
        if addr == 0 or length <= 2:
            return ""
        data = read_memory(pid, addr, length)
        if struct.unpack_from("=H", data, 0)[0] != AF_UNIX:
            return ""
        return data[2:].split(b"\0", 1)[0].decode("utf-8", "surrogateescape")  # "" for an abstract name, whose first byte is NUL

    def _fd_path(self, pid: int, fd: int) -> str:
        return os.readlink(f"/proc/{pid}/fd/{_signed(fd)}")

    def _resolve(self, path: str, follow: bool) -> Path:
        path = os.path.normpath(path)
        if follow:
            return Path(os.path.realpath(path))
        return Path(os.path.realpath(os.path.dirname(path)) or "/") / os.path.basename(path)

    def _place(self, target: Path) -> str:
        if target == self.tmpdir or self.tmpdir in target.parents:
            return ""
        for rel, place in self.home_places:
            if target == place or place in target.parents:
                return f"setup wrote to {place} of the real HOME"
        if target == self.checkout or self.checkout in target.parents:
            if not set(target.relative_to(self.checkout).parts) & self.skip:
                return f"setup wrote to the checkout {self.checkout}"
            return ""
        if target.parent == self.system_tmp and not (target in self.tmpdir.parents):
            return f"setup wrote at the top of {self.system_tmp}"
        return ""


def _signed(value: int) -> int:
    """A descriptor argument as the kernel reads it: the low 32 bits as a signed int (AT_FDCWD is -100)."""
    value &= 0xFFFFFFFF
    return value - (1 << 32) if value & 0x80000000 else value


def watched_run(argv: Sequence[str], *, env: dict, cwd: str, stdin: int, timeout: float, places: Places, tmpdir: Path,
                before_verdict: Optional[Callable[[], None]] = None, listener: bool = True) -> Outcome:
    """Run `argv` and judge the places. With the listener, a problem is a path-changing call of the program's own process tree in a place;
    without it (the caller's `listener=False`, or a host that refuses it), the base's comparison, after the line `WRITES-CHECK fallback=<reason>`
    on stderr. `before_verdict` runs after the program ended and before the places are judged (a test stops its writer there)."""
    reason = "the caller switched the listener off"
    if listener:
        table, reason = syscall_table()
    if listener and table is not None:
        parent, child = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
        with parent:
            with child:
                launcher = [sys.executable, "-B", "-s", str(Path(__file__).resolve()), "launch", str(child.fileno()), "--", *argv]
                proc = subprocess.Popen(launcher, stdin=stdin, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env, cwd=cwd, pass_fds=(child.fileno(),))  # nosec B603: argument list, no shell, the launcher of this file and the program under test  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell string
            reason = probe_memory(parent, proc.pid)
            fd = None
            if not reason:
                fd, reason, _said = _receive_listener(parent)
        if fd is not None:
            supervisor = Supervisor(fd, table, places, tmpdir)
            supervisor.start()
            try:
                out, err = proc.communicate(timeout=timeout)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.communicate(timeout=limit(30))
                supervisor.stop()
                raise
            supervisor.stop()
            if before_verdict is not None:
                before_verdict()
            return Outcome(Ended(proc.returncode, out, err), supervisor.problems(), "listener")
        # the launcher ran nothing: it said why and ended, or it is stopped here
        try:
            out, err = proc.communicate(timeout=limit(60))
        except subprocess.TimeoutExpired:
            proc.kill()
            out, err = proc.communicate(timeout=limit(30))
        if proc.returncode != 0 or err.strip():
            reason = f"{reason} (launcher exit {proc.returncode}: {' '.join(err.split())[:200]})"
    print(f"WRITES-CHECK fallback={reason}", file=sys.stderr)
    before = base_snapshot(places)
    proc = subprocess.run(list(argv), capture_output=True, text=True, env=env, cwd=cwd, stdin=stdin, timeout=timeout, check=False)  # nosec B603: argument list, no shell, the program under test  # nosemgrep: dangerous-subprocess-use-audit -- argv is a list built here, never a shell string
    if before_verdict is not None:
        before_verdict()
    return Outcome(proc, base_changes(places, before, tmpdir), "fallback", reason)


def write_loop(ready: Path, stop: Path, targets: Sequence[str]) -> int:
    """The writer of the tests: another process that keeps changing the places while a setup run works. `targets` are (kind, path) pairs:
    `top` makes a new file in the folder each round, `append` adds a line to the file. It writes one more round after `stop` appears."""
    n = 0
    while True:
        n += 1
        for kind, path in zip(targets[0::2], targets[1::2]):
            if kind == "top":
                (Path(path) / f"other-process-{n}.txt").write_text("a file of another process\n", encoding="utf-8")
            else:
                with open(path, "a", encoding="utf-8") as out:
                    out.write(f"line {n} of another process\n")
        if n == 1:
            ready.write_text("ready\n", encoding="utf-8")
        if stop.exists():
            return 0
        time.sleep(0.02)  # nosemgrep: arbitrary-sleep -- the pace of the writer between rounds, nothing waits on the delay


def calls(folder: Path) -> int:
    """The calls of the tests: one of each kind the filter hands over, in `folder`, and a read that is no write."""
    (folder / "made").mkdir()
    (folder / "first.txt").write_text("first\n", encoding="utf-8")
    os.rename(folder / "first.txt", folder / "second.txt")
    os.link(folder / "second.txt", folder / "linked.txt")
    os.symlink("second.txt", folder / "pointer.txt")
    os.chmod(folder / "second.txt", 0o600)
    os.utime(folder / "second.txt", (1, 1))
    os.unlink(folder / "linked.txt")
    os.rmdir(folder / "made")
    (folder / "pointer.txt").read_text(encoding="utf-8")
    return 0


def binds(folder: Path) -> int:
    """The binds of the bind test, from `folder`: a Unix socket of a path, which makes an entry there, an abstract Unix socket and a local
    TCP port, which make none. The TCP port is a free one that is not 0, so its address bytes are no empty path. The probe that found the
    port stays open and both sockets set SO_REUSEPORT, so no other process can take the port between the probe and the bind."""
    os.chdir(folder)
    probe = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    try:
        probe.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEPORT, 1)
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
        for family, address in ((socket.AF_UNIX, "listen.sock"), (socket.AF_UNIX, "\0setup-writes-" + str(os.getpid())),
                                (socket.AF_INET, ("127.0.0.1", port))):
            s = socket.socket(family, socket.SOCK_STREAM)
            try:
                s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                if family == socket.AF_INET:
                    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEPORT, 1)
                s.bind(address)
            finally:
                s.close()
    finally:
        probe.close()
    return 0


def openat2_errno(path: Path, create: bool = False) -> int:
    """One openat2 call (number 437 on every machine) of `path`, read only or with O_WRONLY | O_CREAT; 0 when it opened, else its errno."""
    import ctypes
    libc = ctypes.CDLL(None, use_errno=True)
    flags = 0x41 if create else 0
    how = struct.pack("=QQQ", flags, 0o600 if flags & 0x40 else 0, 0)  # struct open_how: flags, mode (only with O_CREAT), resolve
    fd = libc.syscall(COMMON["openat2"], AT_FDCWD, str(path).encode(), how, len(how))
    if fd < 0:
        return ctypes.get_errno()
    os.close(fd)
    return 0


def openat2_missing(folder: Path, call: Optional[Callable[[Path], int]] = None) -> str:
    """The probe of the openat2 case: an openat2 read of a file of its own in `folder` (the case's TMPDIR). The reason to skip the case when
    the host answers ENOSYS (a kernel or a container seccomp profile without openat2: no setup process there can make the call), else ""."""
    probe = Path(folder) / f"openat2-probe-{os.getpid()}.txt"
    probe.write_text("the openat2 probe\n", encoding="utf-8")
    try:
        answer = (call or openat2_errno)(probe)
    finally:
        probe.unlink()
    if answer == errno.ENOSYS:
        return f"openat2 answered ENOSYS ({os.strerror(errno.ENOSYS)}) on the host {platform.node()}: no process there can make the call"
    return ""


def openat2(path: Path, flags: int) -> int:
    """One openat2 call (number 437 on every machine) with `flags`, from the folder `path` names a file in; the descriptor is closed."""
    answer = openat2_errno(path, create=bool(flags & 0x40))
    if answer:
        print(f"openat2 {path}: {os.strerror(answer)}", file=sys.stderr)
        return 1
    return 0


def main(argv: Sequence[str]) -> int:
    if len(argv) >= 4 and argv[0] == "launch" and argv[2] == "--":
        return launch(int(argv[1]), argv[3:])
    if len(argv) == 2 and argv[0] == "calls":
        return calls(Path(argv[1]))
    if len(argv) == 2 and argv[0] == "binds":
        return binds(Path(argv[1]))
    if len(argv) == 3 and argv[0] == "openat2" and argv[2] in ("read", "create"):
        return openat2(Path(argv[1]), 0 if argv[2] == "read" else 0x41)  # O_RDONLY, or O_WRONLY | O_CREAT
    if len(argv) >= 3 and argv[0] == "writer":
        return write_loop(Path(argv[1]), Path(argv[2]), argv[3:])
    print("usage: setup_writes.py launch FD -- PROGRAM [ARG]... | calls DIR | binds DIR | writer READY STOP [top DIR | append FILE]...", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
