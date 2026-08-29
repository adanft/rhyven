#!/usr/bin/env bash
#
# resource-sweep.sh — what every surface of this shell costs, measured.
#
# ---------------------------------------------------------------------------
# WHAT IT DOES
#
#   Starts a second Hyprland nested inside the one you are already running,
#   runs the shell inside it, opens one surface at a time, and samples the
#   kernel's own accounting for every wayface process five times a second.
#   Then it says what each surface costs against a baseline of the shell
#   sitting there doing nothing.
#
#   It measures rather than screenshots. `control-centre-sweep.sh` is the one
#   that looks at pixels; this one looks at /proc, and the two share nothing
#   but the harness that makes a nested session.
#
# ---------------------------------------------------------------------------
# WHY NESTED
#
#   Because the alternative is measuring the shell you are using while you use
#   it. A nested session is empty, identical between runs, and cannot be
#   polluted by the bar already on your screen or the wallpaper daemon behind
#   it. The cost is that the numbers are of a shell on one 1920x1080 output
#   with nothing else running — comparable to each other, and lower than a
#   three-monitor session in daily use.
#
#   The nested compositor's own cost is reported separately, so nothing it
#   spends is attributed here to the shell.
#
# ---------------------------------------------------------------------------
# WHAT IT MEASURES, AND WHY THOSE
#
#   PSS               Resident set lies: it counts every shared library in
#                     full, for every process that maps it, so five overlays
#                     look like five copies of glibc. PSS divides a shared
#                     page by the number of processes sharing it, which is the
#                     only memory number that can be added up.
#   Private dirty     What this process alone would free if it exited. The
#                     honest floor.
#   CPU               utime + stime, differenced across the window, as a
#                     percentage of one core.
#   Context switches  The number a shell lives or dies by. An event loop that
#                     sleeps until something happens shows almost none; one
#                     that wakes on a timer to ask a question nobody asked
#                     shows thousands, and that is battery.
#   Threads           This shell runs twelve named workers. A surface that
#                     starts one says so here.
#   Descriptors       Sockets, timers, inotify watches. A leak shows as drift.
#   Children          Processes spawned. Bluetooth stopped spawning any; audio
#                     and backlight have not.
#
# ---------------------------------------------------------------------------
# WHAT IT DOES NOT COVER YET, AND WHY
#
#   A surface is a command, so opening one needs no pointer at all — which is
#   why everything below runs without the input injector. Two things do need
#   one, and neither is here yet:
#
#   Scanning.       A Wi-Fi or Bluetooth sweep starts when its section opens,
#                   and opening a section means pressing a row. Where that row
#                   is depends on which rows are above it, which is a layout
#                   `control-centre-sweep.sh` already models in detail. Copying
#                   that model here would be two descriptions of one layout,
#                   and the copy would be the one that goes stale. Measuring
#                   interactions belongs in the script that already drives them.
#
#   Notification    The shell takes org.freedesktop.Notifications on the
#   traffic.        session bus, and the session already has a shell holding
#                   it — so the nested one gets the name only if the real one
#                   is stopped. `smoke.sh` solves this by giving each scenario
#                   a private session bus; doing that here would cut the shell
#                   off from the system services every other number depends on.
#                   Opening the centre is measured; filling it is not.
#
# ---------------------------------------------------------------------------
# REQUIREMENTS
#
#   Hyprland (already running), hyprctl, cargo, python3, and one 1920x1080
#   output to put the nested session on.
#
#   Run it from the repository root:
#
#       ./scripts/resource-sweep.sh
#
#   It leaves nothing behind: every process it starts it stops, every window
#   rule it installs it withdraws, and everything it writes goes under one
#   temporary directory it deletes on the way out.
# ---------------------------------------------------------------------------

set -u

REPO=$(cd "$(dirname "$0")/.." && pwd)
SECONDS_PER_SCENARIO=${WAYFACE_SWEEP_SECONDS:-8}
SETTLE=${WAYFACE_SWEEP_SETTLE:-2}

# ---------------------------------------------------------------------------
# Preflight
# ---------------------------------------------------------------------------

fail() {
    printf '\n  %s\n' "$1" >&2
    [ $# -gt 1 ] && printf '  %s\n' "$2" >&2
    exit 1
}

need_command() {
    command -v "$1" >/dev/null 2>&1 || fail "$1 is not installed." "${2:-}"
}

need_command Hyprland "this harness nests a second one inside your session."
need_command hyprctl "it ships with Hyprland."
need_command cargo "the shell is built from source."
need_command python3 "it reads /proc and does the arithmetic."

[ -n "${HYPRLAND_INSTANCE_SIGNATURE:-}" ] ||
    fail "this is not a Hyprland session." "the harness nests a compositor inside the running one."
[ -n "${WAYLAND_DISPLAY:-}" ] || fail "WAYLAND_DISPLAY is not set."
[ -n "${XDG_RUNTIME_DIR:-}" ] || fail "XDG_RUNTIME_DIR is not set."

printf '\nwayface resource sweep\n\n'

# A 1920x1080 output to put the nested window on, and where it sits.
read -r TARGET_OUTPUT TARGET_X TARGET_Y <<EOF
$(hyprctl monitors -j | python3 -c '
import json, sys
for monitor in json.load(sys.stdin):
    if monitor["width"] == 1920 and monitor["height"] == 1080:
        print(monitor["name"], monitor["x"], monitor["y"])
        break
')
EOF
[ -n "${TARGET_OUTPUT:-}" ] ||
    fail "no 1920x1080 output to nest on." "the harness sizes the nested screen from a window on one."

printf '  target output        %s at %s,%s\n' "$TARGET_OUTPUT" "$TARGET_X" "$TARGET_Y"

printf '  building             '
if ! (cd "$REPO" && cargo build --bin wayface >/dev/null 2>&1); then
    printf 'failed\n'
    fail "the shell did not build." "run cargo build --bin wayface and read the errors."
fi
WAYFACE_BIN="$REPO/target/debug/wayface"
printf 'wayface\n'

# ---------------------------------------------------------------------------
# Somewhere to work, short enough for a Unix socket address
# ---------------------------------------------------------------------------

ROOT=$(mktemp -d "${TMPDIR:-/tmp}/wfr.XXXXXX")
mkdir -p "$ROOT/run" "$ROOT/out"
chmod 700 "$ROOT/run"
OUT="$ROOT/out"

NESTED_PID=""
SHELL_PID=""
SURFACE_PID=""
RULES_INSTALLED=0
PARENT_MODE=""
NESTED_WINDOW_CLASS="aquamarine"

rules_withdraw() {
    [ "$RULES_INSTALLED" = 1 ] || return 0
    if [ "$PARENT_MODE" = lua ]; then
        hyprctl repl '
for _, rule in ipairs(_G.WAYFACE_RESOURCE_RULES or {}) do pcall(function() rule:remove() end) end
_G.WAYFACE_RESOURCE_RULES = nil
return "withdrawn"' >/dev/null 2>&1
    else
        printf '  note: this Hyprland takes runtime window rules through the older\n' >&2
        printf '        parser, which cannot withdraw them. They match only the nested\n' >&2
        printf '        compositor'"'"'s window class and expire when you reload your config.\n' >&2
    fi
    RULES_INSTALLED=0
}

cleanup() {
    [ -n "$SURFACE_PID" ] && kill "$SURFACE_PID" 2>/dev/null
    [ -n "$SHELL_PID" ] && kill "$SHELL_PID" 2>/dev/null
    [ -n "$NESTED_PID" ] && kill "$NESTED_PID" 2>/dev/null
    sleep 0.3
    [ -n "$NESTED_PID" ] && kill -9 "$NESTED_PID" 2>/dev/null
    rules_withdraw
    rm -rf "$ROOT"
}
trap cleanup EXIT
trap 'printf "\ninterrupted\n" >&2; exit 130' INT TERM

# ---------------------------------------------------------------------------
# Parent-side placement: the nested output is exactly as big as its window
# ---------------------------------------------------------------------------

rules_install() {
    local answer
    answer=$(hyprctl repl "
_G.WAYFACE_RESOURCE_RULES = _G.WAYFACE_RESOURCE_RULES or {}
local function add(spec)
  local ok, rule = pcall(function() return hl.window_rule(spec) end)
  if ok then _G.WAYFACE_RESOURCE_RULES[#_G.WAYFACE_RESOURCE_RULES + 1] = rule end
end
local match = { class = '$NESTED_WINDOW_CLASS' }
add({ match = match, float = true })
add({ match = match, monitor = '$TARGET_OUTPUT' })
add({ match = match, size = { 1920, 1080 } })
add({ match = match, move = { $TARGET_X, $TARGET_Y } })
add({ match = match, no_initial_focus = true })
return #_G.WAYFACE_RESOURCE_RULES
" 2>&1 | head -1)
    case "$answer" in
        [1-9] | [1-9][0-9])
            PARENT_MODE=lua
            RULES_INSTALLED=1
            return 0
            ;;
    esac
    local matcher="class:^(${NESTED_WINDOW_CLASS})\$"
    hyprctl keyword windowrulev2 "float, $matcher" >/dev/null 2>&1
    hyprctl keyword windowrulev2 "monitor $TARGET_OUTPUT, $matcher" >/dev/null 2>&1
    hyprctl keyword windowrulev2 "size 1920 1080, $matcher" >/dev/null 2>&1
    hyprctl keyword windowrulev2 "move $TARGET_X $TARGET_Y, $matcher" >/dev/null 2>&1
    hyprctl keyword windowrulev2 "noinitialfocus, $matcher" >/dev/null 2>&1
    PARENT_MODE=legacy
    RULES_INSTALLED=1
}
rules_install
printf '  placement            %s window rules\n' "$PARENT_MODE"

# ---------------------------------------------------------------------------
# The nested compositor
# ---------------------------------------------------------------------------

cat >"$ROOT/hyprland.conf" <<'NESTED_CONFIG'
monitor = , preferred, 0x0, 1
general {
    border_size = 0
    gaps_in = 0
    gaps_out = 0
}
decoration {
    rounding = 0
    blur {
        enabled = false
    }
    shadow {
        enabled = false
    }
}
animations {
    enabled = false
}
misc {
    disable_hyprland_logo = true
    disable_splash_rendering = true
    force_default_wallpaper = 0
    disable_autoreload = true
}
input {
    kb_layout = us
}
debug {
    disable_logs = false
    suppress_errors = true
}
NESTED_CONFIG

PARENT_SOCKET="$WAYLAND_DISPLAY"
case "$PARENT_SOCKET" in
    /*) ;;
    *) PARENT_SOCKET="$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ;;
esac

env -u HYPRLAND_INSTANCE_SIGNATURE -u HYPRLAND_CMD \
    XDG_RUNTIME_DIR="$ROOT/run" \
    WAYLAND_DISPLAY="$PARENT_SOCKET" \
    Hyprland --config "$ROOT/hyprland.conf" >"$OUT/hyprland.log" 2>&1 &
NESTED_PID=$!

NESTED_SIGNATURE=""
for _ in $(seq 1 200); do
    NESTED_SIGNATURE=$(ls "$ROOT/run/hypr" 2>/dev/null | head -1)
    if [ -n "$NESTED_SIGNATURE" ] && [ -S "$ROOT/run/hypr/$NESTED_SIGNATURE/.socket.sock" ]; then
        break
    fi
    kill -0 "$NESTED_PID" 2>/dev/null || {
        tail -20 "$OUT/hyprland.log" >&2
        fail "the nested compositor exited before it was ready."
    }
    sleep 0.1
done
[ -n "$NESTED_SIGNATURE" ] || fail "the nested compositor never published a control socket."

NESTED_DISPLAY=$(cd "$ROOT/run" && ls wayland-* 2>/dev/null | grep -v '\.lock$' | head -1)
[ -n "$NESTED_DISPLAY" ] || fail "the nested compositor never published a Wayland socket."

sleep "$SETTLE"

PULSE_ADDRESS="unix:$XDG_RUNTIME_DIR/pulse/native"
nested() {
    env XDG_RUNTIME_DIR="$ROOT/run" \
        WAYLAND_DISPLAY="$NESTED_DISPLAY" \
        HYPRLAND_INSTANCE_SIGNATURE="$NESTED_SIGNATURE" \
        PULSE_SERVER="$PULSE_ADDRESS" \
        "$@"
}

NESTED_MODE=$(nested hyprctl monitors -j | python3 -c '
import json, sys
monitors = json.load(sys.stdin)
print("%dx%d" % (monitors[0]["width"], monitors[0]["height"])) if monitors else print("?")
')
printf '  nested session       %s at %s\n' "$NESTED_DISPLAY" "$NESTED_MODE"
nested hyprctl dismissnotify >/dev/null 2>&1

# ---------------------------------------------------------------------------
# The sampler
#
# Reads the kernel's own accounting for every process running the binary under
# test, five times a second, into one line per sample per process. It knows
# nothing about scenarios: the shell below starts one, runs it for a window,
# and stops it.
# ---------------------------------------------------------------------------

cat >"$ROOT/sample.py" <<'SAMPLER'
"""Samples /proc for every process running one binary, at a fixed cadence."""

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
    "at", "pid", "utime", "stime", "threads",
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
            out.write(",".join(str(row[column]) for column in COLUMNS) + "\n")
        out.flush()
        time.sleep(max(0.0, CADENCE - (time.monotonic() - now)))
SAMPLER

# ---------------------------------------------------------------------------
# The reporter
# ---------------------------------------------------------------------------

cat >"$ROOT/report.py" <<'REPORTER'
"""Turns one directory of samples into the table this harness exists to print."""

import os
import sys

TICKS = os.sysconf("SC_CLK_TCK")
DIRECTORY = sys.argv[1]
ORDER = sys.argv[2:]


def load(path):
    with open(path, encoding="utf-8") as handle:
        header = handle.readline().strip().split(",")
        rows = []
        for line in handle:
            values = line.strip().split(",")
            if len(values) != len(header):
                continue
            row = dict(zip(header, values))
            row["at"] = float(row["at"])
            for key in header[1:]:
                row[key] = int(row[key])
            rows.append(row)
    return rows


def summarise(rows):
    """One scenario's numbers, read as a whole rather than per process.

    Everything the shell runs is counted together, because that is what the
    machine pays: an overlay is a second process, and a report that showed one
    of them would be answering a question nobody asked.
    """
    if not rows:
        return None
    by_time = {}
    for row in rows:
        by_time.setdefault(row["at"], []).append(row)
    stamps = sorted(by_time)
    span = stamps[-1] - stamps[0]

    def total(stamp, key):
        return sum(row[key] for row in by_time[stamp])

    # CPU is a difference, and only over the processes alive at both ends: one
    # that started mid-window has no earlier reading to subtract, and counting
    # its whole lifetime as having happened inside the window would say a
    # surface spent more than the window was long.
    first = {row["pid"]: row for row in by_time[stamps[0]]}
    last = {row["pid"]: row for row in by_time[stamps[-1]]}
    both = set(first) & set(last)
    ticks = sum(
        (last[pid]["utime"] + last[pid]["stime"]) - (first[pid]["utime"] + first[pid]["stime"])
        for pid in both
    )
    switches = sum(
        (last[pid]["vctx"] + last[pid]["nvctx"]) - (first[pid]["vctx"] + first[pid]["nvctx"])
        for pid in both
    )
    return {
        "processes": max(len(by_time[stamp]) for stamp in stamps),
        "pss_peak": max(total(stamp, "pss") for stamp in stamps) / 1024.0,
        "pss_end": total(stamps[-1], "pss") / 1024.0,
        "private": max(total(stamp, "private") for stamp in stamps) / 1024.0,
        "cpu": (ticks / TICKS) / span * 100.0 if span > 0 else 0.0,
        "switches": switches / span if span > 0 else 0.0,
        "threads": max(total(stamp, "threads") for stamp in stamps),
        "fds": max(total(stamp, "fds") for stamp in stamps),
        "span": span,
    }


scenarios = []
for name in ORDER:
    path = os.path.join(DIRECTORY, name + ".csv")
    if not os.path.exists(path):
        continue
    summary = summarise(load(path))
    if summary:
        scenarios.append((name, summary))

if not scenarios:
    print("nothing was sampled")
    raise SystemExit(1)

baseline = dict(scenarios).get("idle")

HEAD = "%-26s %5s %8s %8s %7s %9s %7s %6s"
ROW = "%-26s %5d %7.1fM %+7.1fM %6.1f%% %9.0f %7d %6d"
print()
print(HEAD % ("scenario", "procs", "pss", "vs idle", "cpu", "ctx/s", "thr", "fds"))
print("-" * 82)
for name, summary in scenarios:
    delta = summary["pss_peak"] - baseline["pss_peak"] if baseline else 0.0
    print(
        ROW % (
            name,
            summary["processes"],
            summary["pss_peak"],
            delta,
            summary["cpu"],
            summary["switches"],
            summary["threads"],
            summary["fds"],
        )
    )
print()
print("pss     peak proportional set size across every wayface process at once")
print("vs idle the same, against the shell sitting there with nothing open")
print("cpu     percentage of one core, over the window")
print("ctx/s   context switches per second: what a shell pays in battery")
REPORTER

# ---------------------------------------------------------------------------
# Running one scenario
# ---------------------------------------------------------------------------

SCENARIOS=""

# measure <name> [command to run for the window]
#
# The shell under test is already up. Anything named here is a surface opened
# on top of it, torn down when the window closes — which is what makes the
# difference against the idle line the cost of having it open.
measure() {
    local name=$1
    shift
    printf '  %-26s' "$name"
    if [ $# -gt 0 ]; then
        nested "$@" >"$OUT/$name.log" 2>&1 &
        SURFACE_PID=$!
        sleep "$SETTLE"
    fi
    python3 "$ROOT/sample.py" "$WAYFACE_BIN" "$ROOT/run" "$OUT/$name.csv" \
        "$SECONDS_PER_SCENARIO"
    if [ -n "$SURFACE_PID" ]; then
        kill "$SURFACE_PID" 2>/dev/null
        wait "$SURFACE_PID" 2>/dev/null
        SURFACE_PID=""
    fi
    # Torn down by pid against the set that was there before, rather than by
    # killing what was launched. A surface is started through a shell function,
    # and a function put in the background is a subshell — so the pid the shell
    # hands back is the subshell's, not the surface's, and killing it leaves the
    # surface running. It ran on into the next scenario, and its memory was read
    # there as the cost of whatever opened next: the first run of this reported
    # a launcher, a screenshot and a wallpaper all being carried by the theme
    # selector. The process count never came back down, which was the tell.
    reap
    SCENARIOS="$SCENARIOS $name"
    printf 'done\n'
}

# Stops everything this shell has running in the nested session except what was
# running before the scenarios began.
reap() {
    local pid rest
    for _ in $(seq 1 3); do
        local left=0
        while read -r pid rest; do
            [ -n "$pid" ] || continue
            case " $BASELINE_PIDS " in
                *" $pid "*) continue ;;
            esac
            kill "$pid" 2>/dev/null
            left=1
        done <<EOF
$(nested_pids)
EOF
        [ "$left" = 0 ] && return 0
        sleep 0.4
    done
    # Anything still standing after three rounds of asking is named rather than
    # left to be read as the next scenario's cost.
    while read -r pid rest; do
        [ -n "$pid" ] || continue
        case " $BASELINE_PIDS " in
            *" $pid "*) continue ;;
        esac
        printf '\n    left behind: %s %s\n' "$pid" "$rest" >&2
        kill -9 "$pid" 2>/dev/null
    done <<EOF
$(nested_pids)
EOF
}

# Every process of this shell alive inside the nested session, one pid per line,
# each with what it was asked to be.
#
# By pid rather than by count, because the count only ever said that something
# had been left behind. Killing what a scenario started means knowing which of
# these was not there before it.
nested_pids() {
    python3 - "$WAYFACE_BIN" "$ROOT/run" <<'PIDS'
import os, sys
binary, runtime = sys.argv[1], sys.argv[2]
marker = f"XDG_RUNTIME_DIR={runtime}".encode()
for entry in sorted(os.listdir("/proc"), key=lambda e: int(e) if e.isdigit() else 0):
    if not entry.isdigit():
        continue
    try:
        if os.readlink(f"/proc/{entry}/exe") != binary:
            continue
        with open(f"/proc/{entry}/environ", "rb") as handle:
            if marker not in handle.read().split(b"\0"):
                continue
        with open(f"/proc/{entry}/cmdline", "rb") as handle:
            argv = handle.read().split(b"\0")
    except OSError:
        continue
    said = b" ".join(part for part in argv[1:] if part).decode(errors="replace")
    print(entry, said or "(the shell itself)")
PIDS
}

# ---------------------------------------------------------------------------
# The shell under test
# ---------------------------------------------------------------------------

nested "$WAYFACE_BIN" >"$OUT/shell.log" 2>&1 &
SHELL_PID=$!
sleep 3
kill -0 "$SHELL_PID" 2>/dev/null || {
    tail -20 "$OUT/shell.log" >&2
    fail "the shell exited before anything could be measured."
}
BASELINE_PIDS=$(nested_pids | cut -d' ' -f1 | tr '\n' ' ')
printf '  shell                up\n'
nested_pids | while read -r pid rest; do
    printf '    %-8s %s\n' "$pid" "$rest"
done
printf '\n'
printf 'measuring %ss per scenario\n\n' "$SECONDS_PER_SCENARIO"

# The line everything else is read against: the bar, the tray, the notification
# service and every worker they own, with nothing open on top.
measure idle

measure notification-centre "$WAYFACE_BIN" notifications
measure launcher "$WAYFACE_BIN" launcher
measure control-centre "$WAYFACE_BIN" controlcenter
measure screenshot "$WAYFACE_BIN" screenshot
measure wallpaper "$WAYFACE_BIN" wallpaper
measure power-menu "$WAYFACE_BIN" powermenu
measure theme-selector "$WAYFACE_BIN" theme

python3 "$ROOT/report.py" "$OUT" $SCENARIOS

printf '\nnested compositor cost, for subtraction:\n'
python3 - "$NESTED_PID" <<'COMPOSITOR'
import os, sys
pid = sys.argv[1]
try:
    with open(f"/proc/{pid}/smaps_rollup", encoding="utf-8") as handle:
        for line in handle:
            if line.startswith("Pss:"):
                print("  Hyprland (nested)          %.1fM" % (int(line.split()[1]) / 1024.0))
                break
except OSError:
    print("  the nested compositor is already gone")
COMPOSITOR
printf '\n'
