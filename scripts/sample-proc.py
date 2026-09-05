#!/usr/bin/env python3
"""Samples the kernel's accounting for one program's processes, at a cadence.

Used by both sweeps and owned by neither. `resource-sweep.sh` runs it around one
surface at a time; `control-center-sweep.sh` runs it once for a whole session and
slices the result by step afterwards. Every row carries the wall clock as well as
the offset, because the second of those has to line up with timestamps a shell
took, and a shell has no access to the monotonic clock this process reads.

    sample-proc.py <binary> <runtime-dir> <output.csv> <seconds>

`binary` is the executable to match, read through /proc/<pid>/exe. `runtime-dir`
is the XDG_RUNTIME_DIR the processes under test were started with, which is what
tells them apart from the same binary running elsewhere on the same machine.
"""

import os
import sys
import time

BINARY, RUNTIME, OUTPUT, SECONDS = (
    sys.argv[1], sys.argv[2], sys.argv[3], float(sys.argv[4])
)
CADENCE = 0.2
MARKER = f"XDG_RUNTIME_DIR={RUNTIME}".encode()


def matching_pids():
    """Every live process of this shell inside the nested session, and no other.

    Two tests, and both are needed. The executable, read through /proc/<pid>/exe
    rather than the command line, because the command line is what a process was
    asked to be and the link is what it is. And this run's own runtime directory,
    read out of the process environment, because whoever runs this very likely
    has the same binary from the same checkout already running on their real
    screen — and counting that reports their desktop as the cost of opening a
    launcher in here. It did, the first two times this was run.

    The runtime directory and not the Wayland display, which was the second
    attempt and no better: a nested compositor names its socket by the first
    number free in its own runtime directory, and the first number free is one.
    So does the session outside. Both are `wayland-1`, and the marker matched
    the shell it was meant to exclude. The runtime directory is a fresh mktemp
    per run, which nothing else on the machine can be inside.
    """
    found = []
    for entry in os.listdir("/proc"):
        if not entry.isdigit():
            continue
        try:
            if os.readlink(f"/proc/{entry}/exe") != BINARY:
                continue
            with open(f"/proc/{entry}/environ", "rb") as handle:
                if MARKER not in handle.read().split(b"\0"):
                    continue
        except OSError:
            continue
        found.append(int(entry))
    return found


def read(path):
    try:
        with open(path, encoding="utf-8", errors="replace") as handle:
            return handle.read()
    except OSError:
        return ""


def fields(text, *names):
    """The named lines of a colon-separated /proc file, as integers."""
    wanted = {name: 0 for name in names}
    for line in text.splitlines():
        key, _, value = line.partition(":")
        if key in wanted:
            digits = "".join(ch for ch in value if ch.isdigit())
            wanted[key] = int(digits) if digits else 0
    return wanted


def sample(pid):
    stat = read(f"/proc/{pid}/stat")
    if not stat:
        return None
    # The command sits in parentheses and may contain spaces, so everything is
    # counted from the closing one rather than from the start of the line.
    tail = stat[stat.rfind(")") + 2:].split()
    if len(tail) < 20:
        return None
    rollup = fields(read(f"/proc/{pid}/smaps_rollup"), "Pss", "Private_Dirty", "Rss")
    status = fields(
        read(f"/proc/{pid}/status"),
        "Threads",
        "voluntary_ctxt_switches",
        "nonvoluntary_ctxt_switches",
    )
    try:
        descriptors = len(os.listdir(f"/proc/{pid}/fd"))
    except OSError:
        descriptors = 0
    return {
        "pid": pid,
        "utime": int(tail[11]),
        "stime": int(tail[12]),
        "threads": status["Threads"],
        "vctx": status["voluntary_ctxt_switches"],
        "nvctx": status["nonvoluntary_ctxt_switches"],
        "pss": rollup["Pss"],
        "private": rollup["Private_Dirty"],
        "rss": rollup["Rss"],
        "fds": descriptors,
    }


COLUMNS = [
    "epoch", "at", "pid", "utime", "stime", "threads",
    "vctx", "nvctx", "pss", "private", "rss", "fds",
]

started = time.monotonic()
with open(OUTPUT, "w", encoding="utf-8") as out:
    out.write(",".join(COLUMNS) + "\n")
    while True:
        now = time.monotonic()
        elapsed = now - started
        if elapsed > SECONDS:
            break
        for pid in matching_pids():
            row = sample(pid)
            if row is None:
                continue
            row["at"] = round(elapsed, 3)
            row["epoch"] = round(time.time(), 3)
            out.write(",".join(str(row[column]) for column in COLUMNS) + "\n")
        out.flush()
        time.sleep(max(0.0, CADENCE - (time.monotonic() - now)))