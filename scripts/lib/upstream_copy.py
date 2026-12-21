#!/usr/bin/env python3
"""upstream_copy.py: unpack the stored copy of the pinned Cline tag (issue 1452) or of the semgrep rules commit (issue 1453).

  upstream_copy.py extract <tar> <dest>

The tar is read member by member and nothing is extracted until every member passed: only directories and regular files, each named
`upstream.git` or `upstream.git/...`; no absolute name, no `..` or `.` part, no empty part, no link, device or FIFO, no name twice. `<dest>` must
be an existing empty directory; files are written with mode 0644 (0755 when the member is executable) and directories with 0755, below `<dest>`
only. Exit 0 prints `UPSTREAM-COPY EXTRACTED members=<n>`; exit 6 prints one line `upstream_copy: <tar>: <reason>` on stderr (the code
build-cline-fork.sh uses for a clone failure); exit 2 is usage. Python 3.8+, standard library only.
"""

from __future__ import annotations

import sys
import tarfile
from pathlib import Path
from typing import List

ROOT_MEMBER = "upstream.git"
USAGE = "usage: upstream_copy.py extract <tar> <dest>"


class Refused(Exception):
    pass


def checked_members(tf: tarfile.TarFile) -> List[tarfile.TarInfo]:
    """The members of the copy, every one checked; a Refused names the first member that fails."""
    seen = set()
    out = []
    for m in tf.getmembers():
        name = m.name
        parts = name.split("/")
        if name.startswith("/") or any(p in ("", ".", "..") for p in parts):
            raise Refused(f"member {name!r} is not a plain relative path under {ROOT_MEMBER}/")
        if parts[0] != ROOT_MEMBER:
            raise Refused(f"member {name!r} is outside {ROOT_MEMBER}/")
        if not (m.isdir() or m.isreg()):
            raise Refused(f"member {name!r} is a link, a device or a FIFO, not a directory or a regular file")
        if name in seen:
            raise Refused(f"member {name!r} appears twice")
        seen.add(name)
        out.append(m)
    if not out:
        raise Refused(f"the copy holds no {ROOT_MEMBER}/")
    return out


def extract(tar: Path, dest: Path) -> int:
    """Unpacks the checked members of `tar` into the empty directory `dest`; returns how many members it wrote."""
    if not dest.is_dir() or any(dest.iterdir()):
        raise Refused(f"the destination {dest} is not an empty directory")
    try:
        with tarfile.open(str(tar), "r:") as tf:
            return _write(tf, dest)
    except tarfile.TarError as e:
        raise Refused(f"cannot be read as a tar: {e}")


def _write(tf: tarfile.TarFile, dest: Path) -> int:
    """Writes the checked members of the open copy `tf` below `dest`: each file is created new (mode "xb", never over an existing name)."""
    members = checked_members(tf)
    for m in members:
        target = dest.joinpath(*m.name.split("/"))
        if m.isdir():
            target.mkdir(mode=0o755, parents=True, exist_ok=True)
            continue
        target.parent.mkdir(mode=0o755, parents=True, exist_ok=True)
        src = tf.extractfile(m)
        if src is None:
            raise Refused(f"member {m.name!r} cannot be read")
        with src, open(target, "xb") as f:
            for chunk in iter(lambda: src.read(1 << 20), b""):
                f.write(chunk)
        target.chmod(0o755 if m.mode & 0o111 else 0o644)
    return len(members)


def main(argv: List[str]) -> int:
    if len(argv) != 3 or argv[0] != "extract":
        print(USAGE, file=sys.stderr)
        return 2
    tar, dest = Path(argv[1]), Path(argv[2])
    try:
        n = extract(tar, dest)
    except Refused as e:
        print(f"upstream_copy: {tar}: {e}", file=sys.stderr)
        return 6
    except OSError as e:
        print(f"upstream_copy: {tar}: {type(e).__name__}: {e.strerror or e}", file=sys.stderr)
        return 6
    print(f"UPSTREAM-COPY EXTRACTED members={n}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
