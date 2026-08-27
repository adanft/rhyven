#!/usr/bin/env bash
#
# control-centre-sweep.sh — drive the whole Wayface control centre on a real
# screen, screenshot every step, and report what worked and what did not.
#
# ---------------------------------------------------------------------------
# WHAT IT DOES
#
#   Starts a second Hyprland *nested inside* the one you are already running,
#   places that nested session on your 1920x1080 output at exactly that size,
#   runs the Wayface control centre inside it, and drives it with synthetic
#   pointer and keyboard input: hovering every kind of control, opening and
#   closing every section, scrolling a long list to its end and back, the
#   Wi-Fi list and its rescan, the password modal, Bluetooth and its scan, the
#   audio device lists and the application mixer, the sliders, and the
#   connection-profile rows. It captures the screen after every single step
#   and writes a report saying, step by step, whether anything happened.
#
# WHAT IT NEEDS
#
#   Hyprland (already running), hyprctl, grim, cargo, python3, and one output
#   whose current mode is exactly 1920x1080. That output is found BY MODE, not
#   by name, so this works on any machine that has one. `imagemagick` is
#   optional and only sharpens one check. Nothing else: the input injection is
#   done by ./examples/wayland_input_injector.rs, which this script builds, so
#   no wlrctl / ydotool / wtype / dotool is needed.
#
# WHAT IT TOUCHES
#
#   Your session, as little as possible:
#
#     * Exactly three variables are overridden, because sharing them would be
#       dangerous: XDG_RUNTIME_DIR (the shell's IPC socket lives there, and
#       sharing it would make this drive your REAL panel instead of a nested
#       one), WAYLAND_DISPLAY and HYPRLAND_INSTANCE_SIGNATURE. The nested
#       compositor's sockets live in a temp directory this script creates and
#       deletes. Your shell, your windows, your focus and your clipboard are
#       never touched, and your monitor layout is never changed.
#     * Everything that only affects APPEARANCE is inherited from your session
#       on purpose — HOME, and with it your wayface theme and wallpaper, your
#       fonts, your icon and cursor themes, your locale. Isolating those made
#       the nested shell render in the wrong palette and the wrong font, which
#       made every screenshot worthless. See the Isolation section below.
#     * It adds a few parent-side window rules matched *only* on the nested
#       compositor's own window (class "aquamarine"), installed before that
#       window exists so it is never briefly tiled among your real windows.
#       They are switched off again on the way out.
#     * The nested session shares your D-Bus session bus, your system bus and
#       your PipeWire sound server, because a control centre with no
#       NetworkManager, no BlueZ and no audio would not be worth testing.
#       Nothing it runs can take over a bus name you already own: the resident
#       service queues for org.freedesktop.Notifications rather than replacing
#       its owner (QUEUE_NAME_REQUEST in src/notification/dbus.rs).
#
#   Steps that change real machine state — joining a Wi-Fi scan, turning
#   Bluetooth on, moving the default audio device, moving a volume or the
#   backlight — are marked CHANGES-STATE in the report, and `--safe` skips
#   every one of them. Ethernet enable/disable never runs unless you pass
#   --live-ethernet, because it can drop your wired link.
#
# HOW TO READ THE OUTPUT
#
#   Everything lands in ./target/control-centre-sweep/<timestamp>/ :
#
#     report.txt      the summary, also printed at the end
#     NN-<step>.png   the screen right after step NN
#     wayface.err     everything the shell wrote to stderr
#     hyprland.log    the nested compositor's log
#     injector.log    every command the input injector was given
#
#   Each step is one line in the report. The SCREEN column says what changed
#   between that step's capture and the one before it:
#
#     changed       the shell repainted something
#     cursor only   the frame differs only where the pointer moved, so the
#                   shell did not react — the nested compositor draws its
#                   cursor into the framebuffer, which is why a naive
#                   comparison would call every pointer move a success
#     NO CHANGE     the two frames are byte-identical
#
#   Anything but "changed" on a step that was meant to do something is reported
#   as SUSPECT, and that is the failure to look for: a click that lands one
#   pixel outside a button looks exactly like a click that was never sent. The
#   screenshots are the ground truth; the report only points at them. A hover
#   whose entire effect fits inside the 64px box blacked out around the pointer
#   can read as "cursor only" — check that step's screenshot before believing
#   it.
#
#   The coordinates are derived from the shell's own layout constants (see the
#   Coordinates section below), so they follow those constants rather than a
#   remembered screenshot. What they cannot follow is content: a Wi-Fi section
#   that also lists a connected or a saved network pushes its available list
#   further down, and steps aimed at that list will then report a miss. That is
#   the harness telling the truth about a miss, not hiding it.
#
# USAGE
#
#   ./scripts/control-centre-sweep.sh [--safe] [--live-ethernet] [--keep]
#
# ---------------------------------------------------------------------------

set -uo pipefail

# ---------------------------------------------------------------------------
# Options
# ---------------------------------------------------------------------------

SAFE=0
LIVE_ETHERNET=0
KEEP=0
RENDER_CHECK=0

usage() {
    printf 'Usage: %s [--safe] [--live-ethernet] [--render-check] [--keep]\n\n' "$0"
    printf '  --safe            skip every step that changes machine state\n'
    printf '  --live-ethernet   also exercise the Ethernet enable/disable rows\n'
    printf '  --render-check    capture the bar, the panel, an expanded section\n'
    printf '                    and the password modal, then stop. Use this to\n'
    printf '                    confirm the nested session looks like the real\n'
    printf '                    one before trusting a whole sweep.\n'
    printf '  --keep            leave the nested session running at the end\n\n'
    printf 'See the comment block at the top of this file for the full story.\n'
}

while [ $# -gt 0 ]; do
    case "$1" in
        --safe) SAFE=1 ;;
        --live-ethernet) LIVE_ETHERNET=1 ;;
        --render-check) RENDER_CHECK=1 ;;
        --keep) KEEP=1 ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            printf 'control-centre-sweep: unknown option %s\n\n' "$1" >&2
            usage >&2
            exit 2
            ;;
    esac
    shift
done

REPO=$(cd -- "$(dirname -- "$0")/.." && pwd)
OUT="$REPO/target/control-centre-sweep/$(date +%Y%m%d-%H%M%S)"

# ---------------------------------------------------------------------------
# Preflight
#
# Every requirement is checked before anything starts, and every failure says
# what to do about it rather than only what went wrong.
# ---------------------------------------------------------------------------

fail() {
    printf '\n  PREFLIGHT FAILED: %s\n' "$1" >&2
    printf '  To fix it: %s\n\n' "$2" >&2
    exit 1
}

need_command() {
    command -v "$1" >/dev/null 2>&1 || fail "\`$1\` is not on PATH." "$2"
}

printf 'Preflight\n'

need_command Hyprland "install Hyprland; this harness nests a second one inside your session."
need_command hyprctl "install hyprctl; it ships with Hyprland."
need_command grim "install grim (for example: pacman -S grim). Every step is captured with it."
need_command cargo "install Rust with rustup; the shell and the injector are built from source."
need_command python3 "install python3; it is used only to read hyprctl's JSON."

[ -n "${WAYLAND_DISPLAY:-}" ] || fail \
    "WAYLAND_DISPLAY is unset, so no Wayland session is running here." \
    "run this from inside your graphical session, not from a bare TTY or a plain SSH shell."
[ -n "${XDG_RUNTIME_DIR:-}" ] || fail \
    "XDG_RUNTIME_DIR is unset." \
    "run this from inside your normal desktop session."
[ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ] || [ -S "${WAYLAND_DISPLAY}" ] || fail \
    "there is no Wayland socket at \$XDG_RUNTIME_DIR/\$WAYLAND_DISPLAY." \
    "check that WAYLAND_DISPLAY ($WAYLAND_DISPLAY) names a socket in $XDG_RUNTIME_DIR."
hyprctl version >/dev/null 2>&1 || fail \
    "hyprctl cannot reach a running Hyprland." \
    "this harness needs Hyprland as the parent compositor; start it first."

# One small reader for hyprctl's JSON, so there is a single place that knows it.
monitor_field() { # field-name [monitor-name]
    hyprctl monitors -j | python3 -c '
import json, sys
field = sys.argv[1]
wanted = sys.argv[2] if len(sys.argv) > 2 else None
for monitor in json.load(sys.stdin):
    if wanted is None or monitor["name"] == wanted:
        print(monitor[field])
        break
' "$@"
}

# The Full HD output is found by mode, never by name, so this stays portable.
TARGET_OUTPUT=$(hyprctl monitors -j | python3 -c '
import json, sys
for monitor in json.load(sys.stdin):
    if monitor["width"] == 1920 and monitor["height"] == 1080:
        print(monitor["name"])
        break
')
[ -n "$TARGET_OUTPUT" ] || fail \
    "no connected output is running at 1920x1080." \
    "every coordinate in the scenario is derived for a 1920x1080 screen. Set one of your outputs to that mode, or run this where one exists."
TARGET_X=$(monitor_field x "$TARGET_OUTPUT")
TARGET_Y=$(monitor_field y "$TARGET_OUTPUT")

# imagemagick only sharpens the "did this frame paint at all" check.
UNIFORM_CHECK=1
command -v magick >/dev/null 2>&1 || UNIFORM_CHECK=0

# The sound server lives in your real runtime directory, which the nested
# session deliberately does not share, so it is reached by an explicit address.
PULSE_ADDRESS="unix:$XDG_RUNTIME_DIR/pulse/native"
AUDIO_PRESENT=1
PULSE_SERVER="$PULSE_ADDRESS" pactl info >/dev/null 2>&1 || AUDIO_PRESENT=0

printf '  parent compositor    %s\n' "$(hyprctl version | head -1)"
printf '  target output        %s at 1920x1080, found by mode\n' "$TARGET_OUTPUT"
if [ "$AUDIO_PRESENT" -eq 1 ]; then
    printf '  sound server         reachable at %s\n' "$PULSE_ADDRESS"
else
    printf '  sound server         NOT reachable — the audio rows will be absent\n'
fi
if [ "$UNIFORM_CHECK" -eq 1 ]; then
    printf '  blank-frame check    imagemagick\n'
else
    printf '  blank-frame check    file size only (install imagemagick to sharpen it)\n'
fi

# Build before anything is started, so a compile error costs nothing.
printf '  building             '
BUILD_LOG=$(mktemp)
if ! (cd "$REPO" && cargo build --bin wayface --example wayland_input_injector) \
    >"$BUILD_LOG" 2>&1; then
    printf 'FAILED\n'
    cat "$BUILD_LOG" >&2
    rm -f "$BUILD_LOG"
    fail "the workspace does not build." "fix the build, then run this again."
fi
rm -f "$BUILD_LOG"
printf 'ok\n'
WAYFACE_BIN="$REPO/target/debug/wayface"
INJECTOR_BIN="$REPO/target/debug/examples/wayland_input_injector"

mkdir -p "$OUT"
REPORT="$OUT/report.txt"
: >"$REPORT"
: >"$OUT/wayface.err"
: >"$OUT/wayface.out"

# ---------------------------------------------------------------------------
# Isolation
#
# Isolate what must be isolated for safety, and NOTHING else.
#
# Three variables are genuinely dangerous to share, and they are the only ones
# this harness overrides:
#
#   XDG_RUNTIME_DIR   The shell's single-instance IPC socket lives at
#                     $XDG_RUNTIME_DIR/wayface/. Share it and `wayface
#                     controlcenter` in here would not start a nested panel at
#                     all — it would reach through the socket and toggle the
#                     panel on the user's REAL screen. It also keeps the nested
#                     compositor's own sockets out of the real runtime dir.
#   WAYLAND_DISPLAY   Points clients at the nested compositor.
#   HYPRLAND_INSTANCE_SIGNATURE
#                     Points hyprctl and the shell's Hyprland IPC at the nested
#                     compositor rather than the real one.
#
# Everything else is inherited, on purpose. An earlier version of this harness
# also gave the nested session its own HOME, XDG_CONFIG_HOME, XDG_DATA_HOME and
# XDG_CACHE_HOME, and the result was a shell that did not look like the shell:
#
#   * ~/.config/wayface/theme names the user's palette. Cut off from it, the
#     shell fell back to its built-in default and every colour was wrong.
#   * ~/.config/wayface/wallpaper names the wallpaper behind it.
#   * The shell asks Pango for "SF Pro Display" (src/shared/ui/text/model.rs).
#     That font is installed under ~/.local/share/fonts, so with a private HOME
#     `fc-match "SF Pro Display"` answered "Noto Sans" and every label was set
#     in the wrong face at the wrong metrics.
#   * ~/.local/share/icons and ~/.icons hold the icon and cursor themes.
#
# None of those affect anything but appearance, and a harness that screenshots
# a differently-themed, differently-fonted build is testing a program the user
# does not run. So HOME is the real HOME, and XDG_CONFIG_HOME / XDG_DATA_HOME /
# XDG_CACHE_HOME / XDG_DATA_DIRS are left unset exactly as the real session
# leaves them, so they resolve under it.
#
# Sharing HOME is safe here because the control centre never writes to it: the
# only writers under ~/.config/wayface are the theme chooser and the wallpaper
# picker (src/platform/preferences.rs), and this harness runs neither.
# ---------------------------------------------------------------------------

# The name is curt on purpose. Hyprland's request socket ends up at
# $XDG_RUNTIME_DIR/hypr/<signature>/.socket.sock, the signature alone is about
# 61 characters, and a Unix socket address is capped at 107. A friendlier
# directory name overflows that, connect() fails with ENAMETOOLONG, and the
# only symptom is the bar quietly reporting "no compositor socket" and dropping
# its workspaces module. SOCKET_BUDGET below turns that into a real error.
ROOT=$(mktemp -d "${TMPDIR:-/tmp}/wfs.XXXXXX")
mkdir -p "$ROOT/run"
chmod 700 "$ROOT/run" # a runtime directory must be private, as the real one is

# The longest path anything will try to bind or connect inside the runtime dir.
SOCKET_BUDGET=107
socket_path_fits() { # signature
    local path="$ROOT/run/hypr/$1/.socket.sock"
    [ "${#path}" -le "$SOCKET_BUDGET" ]
}

# Appearance variables the session sets for its children rather than for
# itself. Hyprland applies `env =` to the processes it spawns, so they are not
# in the compositor's own environment and this script may not have inherited
# them either — it depends on how it was launched. Harvest them from a process
# that really is running in this Hyprland session, which is the only way to
# learn the values the user's shell genuinely runs with.
APPEARANCE_VARIABLES="XCURSOR_THEME XCURSOR_SIZE HYPRCURSOR_THEME HYPRCURSOR_SIZE
GTK_THEME QT_QPA_PLATFORMTHEME XDG_CURRENT_DESKTOP XDG_SESSION_TYPE XDG_BACKEND
GDK_BACKEND LANG LC_ALL LC_TIME LC_NUMERIC LC_MEASUREMENT LC_MONETARY LC_PAPER
LC_NAME LC_ADDRESS LC_TELEPHONE LC_IDENTIFICATION"

harvest_session_environment() {
    python3 - "$HYPRLAND_INSTANCE_SIGNATURE" $APPEARANCE_VARIABLES <<'HARVEST'
import os, sys

signature = sys.argv[1]
wanted = sys.argv[2:]
found = {}

for entry in os.listdir("/proc"):
    if not entry.isdigit() or len(found) == len(wanted):
        continue
    try:
        with open("/proc/%s/environ" % entry, "rb") as handle:
            raw = handle.read()
    except OSError:
        continue  # not ours, or gone between listdir and open
    environment = {}
    for item in raw.split(b"\0"):
        key, sep, value = item.partition(b"=")
        if sep:
            environment[key.decode("utf-8", "replace")] = value.decode("utf-8", "replace")
    # Only trust a process that is really running in this compositor.
    if environment.get("HYPRLAND_INSTANCE_SIGNATURE") != signature:
        continue
    for key in wanted:
        if key not in found and environment.get(key):
            found[key] = environment[key]

for key, value in sorted(found.items()):
    print("%s=%s" % (key, value))
HARVEST
}

# The current environment wins where it has a value; the session fills the rest.
SESSION_ENVIRONMENT=""
while IFS='=' read -r key value; do
    [ -n "$key" ] || continue
    # `${!key}` reads the variable this key names.
    if [ -z "${!key:-}" ]; then
        SESSION_ENVIRONMENT="$SESSION_ENVIRONMENT $key=$value"
        export "$key=$value"
    fi
done <<<"$(harvest_session_environment)"

NESTED_PID=""
INJECTOR_PID=""
WAYFACE_PID=""
BAR_PID=""
RULES_INSTALLED=0
PARENT_MODE="" # lua or legacy; decided by rules_install
NESTED_WINDOW_CLASS="aquamarine"

# ---------------------------------------------------------------------------
# Parent-side placement
#
# The nested compositor's output is exactly as big as the window the parent
# gives it, so the only way to get a 1920x1080 nested screen is to make that
# window exactly that. These rules match the nested compositor's own window
# and nothing else.
#
# Hyprland has two config parsers and they take runtime rules differently: the
# Lua one through `hyprctl repl`, the older one through `hyprctl keyword`.
# Both are handled. The Lua rules are objects kept in a global so they can be
# switched off again; the older parser cannot withdraw a runtime keyword, so
# that path says so instead of pretending it cleaned up.
# ---------------------------------------------------------------------------

rules_install() {
    local answer
    answer=$(hyprctl repl "
_G.WAYFACE_SWEEP_RULES = _G.WAYFACE_SWEEP_RULES or {}
local function add(spec)
  local ok, rule = pcall(function() return hl.window_rule(spec) end)
  if ok then _G.WAYFACE_SWEEP_RULES[#_G.WAYFACE_SWEEP_RULES + 1] = rule end
end
local match = { class = '$NESTED_WINDOW_CLASS' }
add({ match = match, float = true })
add({ match = match, monitor = '$TARGET_OUTPUT' })
add({ match = match, size = { 1920, 1080 } })
add({ match = match, move = { $TARGET_X, $TARGET_Y } })
add({ match = match, no_initial_focus = true })
return #_G.WAYFACE_SWEEP_RULES
" 2>&1 | head -1)

    case "$answer" in
        [1-9] | [1-9][0-9])
            PARENT_MODE=lua
            RULES_INSTALLED=1
            printf '  placement            %s Lua window rules on class "%s"\n' \
                "$answer" "$NESTED_WINDOW_CLASS"
            return 0
            ;;
    esac

    local matcher="class:^(${NESTED_WINDOW_CLASS})\$"
    local reply
    reply=$(hyprctl keyword windowrulev2 "float, $matcher" 2>&1)
    case "$reply" in
        ok | "")
            hyprctl keyword windowrulev2 "monitor $TARGET_OUTPUT, $matcher" >/dev/null 2>&1
            hyprctl keyword windowrulev2 "size 1920 1080, $matcher" >/dev/null 2>&1
            hyprctl keyword windowrulev2 "move $TARGET_X $TARGET_Y, $matcher" >/dev/null 2>&1
            hyprctl keyword windowrulev2 "noinitialfocus, $matcher" >/dev/null 2>&1
            PARENT_MODE=legacy
            RULES_INSTALLED=1
            printf '  placement            legacy windowrulev2 keywords on class "%s"\n' \
                "$NESTED_WINDOW_CLASS"
            return 0
            ;;
    esac

    fail "neither \`hyprctl repl\` nor \`hyprctl keyword\` accepted a window rule." \
        "the nested compositor's window has to be placed on $TARGET_OUTPUT; check that hyprctl really talks to your Hyprland."
}

rules_remove() {
    [ "$RULES_INSTALLED" -eq 1 ] || return 0
    RULES_INSTALLED=0
    if [ "$PARENT_MODE" = lua ]; then
        hyprctl repl '
if _G.WAYFACE_SWEEP_RULES then
  for _, rule in ipairs(_G.WAYFACE_SWEEP_RULES) do
    pcall(function() rule:set_enabled(false) end)
  end
  _G.WAYFACE_SWEEP_RULES = nil
end
return "removed"' >/dev/null 2>&1
    else
        printf '\nNote: the parent window rules on class "%s" stay until your next\n' \
            "$NESTED_WINDOW_CLASS"
        printf '`hyprctl reload`. They only ever match a nested Hyprland window.\n'
    fi
}

# ---------------------------------------------------------------------------
# Teardown — runs on success, on error and on interrupt alike.
# ---------------------------------------------------------------------------

torn_down=0
teardown() {
    [ "$torn_down" -eq 1 ] && return
    torn_down=1

    # Closing the command pipe lets the injector exit on its own.
    exec 9>&- || true
    if [ -n "$INJECTOR_PID" ]; then
        kill -TERM "$INJECTOR_PID" 2>/dev/null
        wait "$INJECTOR_PID" 2>/dev/null
    fi
    # The bar outlives the panel, so it needs asking separately.
    for pid in "$BAR_PID" "$WAYFACE_PID"; do
        [ -n "$pid" ] && kill -TERM "$pid" 2>/dev/null
    done

    rules_remove

    if [ "$KEEP" -eq 1 ] && [ -n "$NESTED_PID" ] && kill -0 "$NESTED_PID" 2>/dev/null; then
        printf '\n--keep: the nested session is still running (pid %s).\n' "$NESTED_PID"
        printf 'Stop it with:  kill %s && rm -rf %s\n' "$NESTED_PID" "$ROOT"
        return
    fi

    if [ -n "$NESTED_PID" ] && kill -0 "$NESTED_PID" 2>/dev/null; then
        kill -TERM "$NESTED_PID" 2>/dev/null
        # Three seconds to close its own sockets before insisting.
        for _ in $(seq 1 30); do
            kill -0 "$NESTED_PID" 2>/dev/null || break
            sleep 0.1
        done
        kill -KILL "$NESTED_PID" 2>/dev/null
    fi
    rm -rf "$ROOT"
}
trap teardown EXIT
trap 'printf "\ninterrupted\n" >&2; exit 130' INT TERM

# ---------------------------------------------------------------------------
# Start the nested compositor
# ---------------------------------------------------------------------------

# A deliberately plain configuration: no animations (they would make every
# capture a race), no rounding or blur (they smear the frame comparison), no
# autoreload, and nothing that could reach back into the real session.
#
# Every block is written out longhand. Hyprland's older parser — the one an
# explicit --config file always gets — does not read a nested block written
# inline as `blur { enabled = false }`; it takes the whole thing for an option
# name, rejects it, and paints a red error banner across the top of the screen.
# That banner is in every screenshot and breaks every frame comparison, so the
# config is verified with --verify-config before the compositor ever starts.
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

# A config Hyprland dislikes shows up as a banner over every capture, so refuse
# to start rather than screenshot a hundred frames with an error box in them.
CONFIG_CHECK=$(Hyprland --config "$ROOT/hyprland.conf" --verify-config 2>&1)
case "$CONFIG_CHECK" in
    *"config ok"*) ;;
    *)
        printf '\nThe nested compositor config was rejected by this Hyprland:\n\n' >&2
        printf '%s\n' "$CONFIG_CHECK" | grep -i 'error' >&2
        fail "the nested Hyprland configuration is not valid for Hyprland $(hyprctl version | head -1)." \
            "edit the NESTED_CONFIG block in this script so it only uses options your Hyprland has."
        ;;
esac

printf '\nStarting the nested session on %s\n' "$TARGET_OUTPUT"
rules_install

# The parent's socket is handed over as an absolute path, because the child's
# XDG_RUNTIME_DIR is its own and a bare socket name would resolve there.
PARENT_SOCKET="$WAYLAND_DISPLAY"
case "$PARENT_SOCKET" in
    /*) ;;
    *) PARENT_SOCKET="$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ;;
esac

# The nested compositor keeps the real HOME so it resolves the same cursor
# theme the session uses; `--config` is what keeps it off the user's own
# Hyprland configuration. Its instance signature is dropped so it mints a new
# one instead of impersonating the parent.
env -u HYPRLAND_INSTANCE_SIGNATURE -u HYPRLAND_CMD \
    XDG_RUNTIME_DIR="$ROOT/run" \
    WAYLAND_DISPLAY="$PARENT_SOCKET" \
    Hyprland --config "$ROOT/hyprland.conf" >"$OUT/hyprland.log" 2>&1 &
NESTED_PID=$!

# Wait for both of the nested compositor's sockets: the Wayland one clients
# connect to, and the control one hyprctl talks to.
NESTED_SIGNATURE=""
for _ in $(seq 1 200); do
    NESTED_SIGNATURE=$(ls "$ROOT/run/hypr" 2>/dev/null | head -1)
    if [ -n "$NESTED_SIGNATURE" ] && [ -S "$ROOT/run/hypr/$NESTED_SIGNATURE/.socket.sock" ]; then
        break
    fi
    if ! kill -0 "$NESTED_PID" 2>/dev/null; then
        printf '\nThe nested compositor exited before it was ready. Its log:\n\n' >&2
        tail -30 "$OUT/hyprland.log" >&2
        exit 1
    fi
    sleep 0.1
done
[ -n "$NESTED_SIGNATURE" ] || {
    printf '\nThe nested compositor never published a control socket. Its log:\n\n' >&2
    tail -30 "$OUT/hyprland.log" >&2
    exit 1
}
NESTED_DISPLAY=$(cd "$ROOT/run" && ls wayland-* 2>/dev/null | grep -v '\.lock$' | head -1)
[ -n "$NESTED_DISPLAY" ] || {
    printf '\nThe nested compositor never published a Wayland socket.\n' >&2
    exit 1
}

# The shell reaches the compositor through that socket by absolute path. If the
# path is too long for a Unix address the shell does not crash — it just loses
# its workspaces module and says so once in a log nobody reads. Catch it here.
if ! socket_path_fits "$NESTED_SIGNATURE"; then
    printf '\n  The nested compositor control socket path is %d characters, over the\n' \
        "${#ROOT}" >&2
    printf '  %d-character limit for a Unix socket address:\n\n    %s\n\n' \
        "$SOCKET_BUDGET" "$ROOT/run/hypr/$NESTED_SIGNATURE/.socket.sock" >&2
    printf '  The shell would silently lose its Hyprland IPC.\n' >&2
    fail "the temporary directory name is too long for Hyprland's socket path." \
        "set TMPDIR to something shorter than $(pwd), or shorten the mktemp template in this script."
fi

sleep 2 # let the window map and the parent's rules settle before measuring

# Everything below is derived for a 1920x1080 screen, so if the placement did
# not take, say so with the numbers rather than clicking blindly for a minute.
NESTED_MODE=$(env XDG_RUNTIME_DIR="$ROOT/run" \
    HYPRLAND_INSTANCE_SIGNATURE="$NESTED_SIGNATURE" hyprctl monitors -j |
    python3 -c '
import json, sys
monitors = json.load(sys.stdin)
if monitors:
    print("%dx%d" % (monitors[0]["width"], monitors[0]["height"]))
')
printf '  nested session       display %s, output %s\n' "$NESTED_DISPLAY" "$NESTED_MODE"
if [ "$NESTED_MODE" != "1920x1080" ]; then
    printf '\n  The nested output came up at %s, not 1920x1080, which means the\n' "$NESTED_MODE" >&2
    printf '  parent window rules did not place its window on %s.\n' "$TARGET_OUTPUT" >&2
    printf '  To fix it: look for a window of class "%s" in `hyprctl clients`\n' \
        "$NESTED_WINDOW_CLASS" >&2
    printf '  and check that your Hyprland accepts runtime window rules.\n' >&2
    exit 1
fi

# ---------------------------------------------------------------------------
# The environment every client in the sweep runs in
# ---------------------------------------------------------------------------

# Only the three dangerous variables are overridden. PULSE_SERVER is the one
# consequence of overriding XDG_RUNTIME_DIR: the sound server's socket lives in
# the real one, so it has to be named explicitly or the audio rows vanish.
# Everything else — HOME, the theme, the fonts, the cursor, the locale, the
# session and system buses — is the real session's, so what this renders is
# what the user actually runs.
nested() {
    env XDG_RUNTIME_DIR="$ROOT/run" \
        WAYLAND_DISPLAY="$NESTED_DISPLAY" \
        HYPRLAND_INSTANCE_SIGNATURE="$NESTED_SIGNATURE" \
        PULSE_SERVER="$PULSE_ADDRESS" \
        "$@"
}

# The nested compositor greets every start with its own notifications — that
# the .conf format is deprecated, that it was not launched by start-hyprland.
# They are drawn into the output, so they land in the captures and make the
# first frames differ for reasons that have nothing to do with the shell.
dismiss_nested_notifications() {
    nested hyprctl dismissnotify >/dev/null 2>&1
}

# ---------------------------------------------------------------------------
# The input injector
# ---------------------------------------------------------------------------

INJECTOR_FIFO="$ROOT/injector.fifo"
mkfifo "$INJECTOR_FIFO"
nested "$INJECTOR_BIN" <"$INJECTOR_FIFO" >"$OUT/injector.out" 2>"$OUT/injector.err" &
INJECTOR_PID=$!
# Holding the write end open keeps one injector alive for the whole run, which
# matters: a virtual pointer recreated per click would lose its position.
exec 9>"$INJECTOR_FIFO"

for _ in $(seq 1 50); do
    grep -q '^ready ' "$OUT/injector.out" 2>/dev/null && break
    sleep 0.1
done
if ! grep -q '^ready 1920 1080' "$OUT/injector.out" 2>/dev/null; then
    printf '\nThe input injector did not come up on a 1920x1080 output.\n' >&2
    printf 'It said: %s\n' "$(head -1 "$OUT/injector.out" 2>/dev/null)" >&2
    cat "$OUT/injector.err" >&2
    printf '\nTo fix it: it needs a compositor advertising zwlr_virtual_pointer_manager_v1\n' >&2
    printf 'and zwp_virtual_keyboard_manager_v1. Hyprland does, so read the message above.\n' >&2
    exit 1
fi
printf '  input injector       ready\n'

: >"$OUT/injector.log"
inject() {
    printf '%s\n' "$1" >>"$OUT/injector.log"
    printf '%s\n' "$1" >&9
}

# ---------------------------------------------------------------------------
# Coordinates
#
# Every number here is derived from the shell's own layout constants, named
# after them, so a change to those constants moves these too instead of
# silently drifting. The screenshots remain the ground truth: a click that
# lands wrong shows up in the report as NO CHANGE.
# ---------------------------------------------------------------------------

SCREEN_W=1920
SCREEN_H=1080

# --- src/features/controlcenter/scene.rs ---
PANEL_WIDTH=420   # PANEL_WIDTH
PANEL_PADDING=12  # PANEL_PADDING
PANEL_TOP=45      # PANEL_TOP
HEADER_HEIGHT=88  # HEADER_HEIGHT, the user card
ROW_GAP=6         # ROW_GAP
ROW_HEIGHT=54     # ROW_HEIGHT
HEADING_HEIGHT=18 # HEADING_HEIGHT
INFO_HEIGHT=64    # INFO_HEIGHT, a non-compact adapter report
DEVICE_HEIGHT=48  # DEVICE_HEIGHT, one list entry
DEVICE_GAP=4      # DEVICE_GAP, the frame inset around a non-audio list
GLYPH_BOX=38      # GLYPH_BOX, the badge behind a card's mark
CONTROL_SIZE=24   # control::SIZE, the circular glyph controls
SWITCH_WIDTH=44   # SWITCH_WIDTH

# The panel is opened with an explicit anchor so its x is deterministic.
# scene.rs: x = clamp(anchor_x - PANEL_WIDTH/2, EDGE_MARGIN, width - PANEL_WIDTH - EDGE_MARGIN)
ANCHOR_X=960
PANEL_X=$((ANCHOR_X - PANEL_WIDTH / 2)) # 750; the clamp does not bite here
PANEL_Y=$PANEL_TOP                      # 45; nor at 1080 tall

# The content column: the panel inset by its padding on both sides.
CONTENT_X=$((PANEL_X + PANEL_PADDING))         # 762
CONTENT_W=$((PANEL_WIDTH - PANEL_PADDING * 2)) # 396
HALF_W=$(((CONTENT_W - ROW_GAP) / 2))          # 195, a paired row's width
COL0_X=$CONTENT_X                              # 762
COL1_X=$((CONTENT_X + HALF_W + ROW_GAP))       # 963

# The first row line sits under the header card.
BODY_TOP=$((PANEL_Y + PANEL_PADDING + HEADER_HEIGHT + ROW_GAP)) # 151

line_top() { echo $((BODY_TOP + $1 * (ROW_HEIGHT + ROW_GAP))); }
line_mid() { echo $(($(line_top "$1") + ROW_HEIGHT / 2)); }

# A card's badge sits at row.x + 6, vertically centred in the row's band.
badge_x() { echo $(($1 + 6 + GLYPH_BOX / 2)); }
# A card's body is everything right of the badge; pressing it opens the section.
body_x() { echo $(($1 + GLYPH_BOX + 6 + (HALF_W - GLYPH_BOX - 6) / 2)); }

# A quick slider's track runs from row.x + 40 to row.x + row.width - 12.
track_x() { # row_x row_width percent
    local start=$(($1 + 40)) end=$(($1 + $2 - PANEL_PADDING))
    echo $((start + (end - start) * $3 / 100))
}

# --- the top block, in the order src/features/controlcenter/model.rs builds it
#
#   OutputVolume, Brightness   both quick sliders, so they share a line
#   Ethernet, Wireless         both cards, so they share a line
#   Output, Input              both cards, so they share a line
#   Bluetooth                  alone, so it spans its line
#
# With no reachable sound server the audio rows are simply absent and
# everything below moves up two lines, which is why these are variables.
if [ "$AUDIO_PRESENT" -eq 1 ]; then
    LINE_SLIDERS=0
    LINE_NETWORK=1
    LINE_AUDIO=2
    LINE_BLUETOOTH=3
else
    LINE_SLIDERS=0 # brightness alone, spanning the line
    LINE_NETWORK=1
    LINE_AUDIO=-1 # absent
    LINE_BLUETOOTH=2
fi
LAST_TOP_LINE=$LINE_BLUETOOTH

# --- the detail region -------------------------------------------------------
#
# An open section's rows are folded in after the whole top block, so the detail
# always starts on the line after the last card. Verified against a capture:
# with no audio rows the Wi-Fi heading lands at y=331, its adapter report at
# 355..419, the "Available networks" heading at 425..443 and the first network
# entry at 453..501 — exactly what these formulas give.
DETAIL_TOP=$(line_top $((LAST_TOP_LINE + 1)))

# Every section opens with a heading and then an adapter report or a slider.
DETAIL_HEADING_1=$DETAIL_TOP
DETAIL_ROW_1=$((DETAIL_TOP + HEADING_HEIGHT + ROW_GAP))
# The second heading, depending on whether an Info row or a slider preceded it.
HEADING_AFTER_INFO=$((DETAIL_ROW_1 + INFO_HEIGHT + ROW_GAP))
HEADING_AFTER_ROW=$((DETAIL_ROW_1 + ROW_HEIGHT + ROW_GAP))

# The centre of entry N in the list that follows a heading at $1.
# A non-audio list is inset by DEVICE_GAP; an audio list is not.
list_entry_y() { echo $(($1 + HEADING_HEIGHT + ROW_GAP + DEVICE_GAP + $2 * (DEVICE_HEIGHT + ROW_GAP) + DEVICE_HEIGHT / 2)); }
audio_entry_y() { echo $(($1 + HEADING_HEIGHT + ROW_GAP + $2 * (DEVICE_HEIGHT + ROW_GAP) + DEVICE_HEIGHT / 2)); }

# An entry's trailing action pill is right-aligned inside the entry.
# pill::budgeted = pill::PADDING(16) + chars * pill::CHAR_BUDGET(7.5), so
# "Connect" is 68, "Use" 38 and "Disconnect" 91. Half of the widest is enough
# to land inside any of them.
PILL_X=$((CONTENT_X + CONTENT_W - DEVICE_GAP - PANEL_PADDING - 34))
AUDIO_PILL_X=$((CONTENT_X + CONTENT_W - PANEL_PADDING - 24))
# The name area of an entry, which only ever hovers.
ENTRY_BODY_X=$((CONTENT_X + 120))

# The Wi-Fi rescan control is a 24px circle at the right end of its heading row.
RESCAN_X=$((CONTENT_X + CONTENT_W - CONTROL_SIZE / 2))
rescan_y() { echo $(($1 + HEADING_HEIGHT / 2)); }
# The Bluetooth "Scan for devices" switch is a 44x24 switch on a full-width row.
SCAN_SWITCH_X=$((CONTENT_X + CONTENT_W - PANEL_PADDING - SWITCH_WIDTH / 2))

# --- the password modal, from src/features/controlcenter/prompt.rs -----------
#
# Centred on the whole surface and 420 wide, the panel's width. A WPA password
# question stacks header(30) + field(42) + buttons(28) with modal::GAP between
# them and modal::PADDING on each side: 156 tall.
MODAL_W=$PANEL_WIDTH
MODAL_PADDING=16 # modal::PADDING
MODAL_GAP=12     # modal::GAP
FIELD_HEIGHT=42  # field::HEIGHT
PILL_HEIGHT=28   # pill::HEIGHT
MODAL_HEADER=30  # TITLE_SIZE + TITLE_GAP + SUBTITLE_SIZE
MODAL_H=$((MODAL_HEADER + MODAL_GAP + FIELD_HEIGHT + MODAL_GAP + PILL_HEIGHT + MODAL_PADDING * 2))
MODAL_X=$(((SCREEN_W - MODAL_W) / 2)) # 750
MODAL_Y=$(((SCREEN_H - MODAL_H) / 2)) # 462
MODAL_CONTENT_X=$((MODAL_X + MODAL_PADDING))
MODAL_CONTENT_W=$((MODAL_W - MODAL_PADDING * 2))

MODAL_FIELD_Y=$((MODAL_Y + MODAL_PADDING + MODAL_HEADER + MODAL_GAP))
MODAL_FIELD_MID=$((MODAL_FIELD_Y + FIELD_HEIGHT / 2))
MODAL_FIELD_X=$((MODAL_CONTENT_X + 60)) # well inside the editable band
# The reveal control is inset into the right end of the field band.
REVEAL_INSET=$(((FIELD_HEIGHT - CONTROL_SIZE) / 2)) # REVEAL_INSET, 9
MODAL_REVEAL_X=$((MODAL_CONTENT_X + MODAL_CONTENT_W - REVEAL_INSET - CONTROL_SIZE / 2))
# The close control sits at the right end of the header band.
MODAL_CLOSE_X=$((MODAL_CONTENT_X + MODAL_CONTENT_W - CONTROL_SIZE / 2))
MODAL_CLOSE_Y=$((MODAL_Y + MODAL_PADDING + MODAL_HEADER / 2))
# The answer pills are right-aligned: accept first, then Cancel to its left.
MODAL_ANSWERS_Y=$((MODAL_Y + MODAL_H - MODAL_PADDING - PILL_HEIGHT / 2))
ACCEPT_W=76 # "Connect"
CANCEL_W=69 # "Cancel"
MODAL_CANCEL_X=$((MODAL_CONTENT_X + MODAL_CONTENT_W - ACCEPT_W - MODAL_GAP - CANCEL_W / 2))
# Any press outside the dialog abandons the question.
SCRIM_X=300
SCRIM_Y=900

# A neutral resting place: the panel's own header card, which is inert, so
# parking the pointer there can never press anything.
PARK_X=$((PANEL_X + PANEL_WIDTH / 2))
PARK_Y=$((PANEL_Y + PANEL_PADDING + HEADER_HEIGHT / 2))
# Somewhere clearly outside the panel, for the dismiss-by-clicking-away step.
OUTSIDE_X=200
OUTSIDE_Y=900

# ---------------------------------------------------------------------------
# Step machinery
# ---------------------------------------------------------------------------

STEP_INDEX=0
PREVIOUS_SHOT=""
SUSPECT=0
SKIPPED=0
BLOCKED=0
# Set when the shell process disappears, so the rest of the run reports itself
# blocked instead of clicking at an empty screen and blaming the coordinates.
PANEL_GONE=0
PANEL_GONE_AT=0

# The nested compositor draws its cursor into the framebuffer, so every pointer
# move changes the captured frame whether or not the shell reacted. Comparing
# frames with a box blacked out at both the old and the new pointer position
# separates "the shell repainted" from "only the cursor moved" — without which
# every hover step would report success for free.
#
# The box is sized to the cursor and no larger. A cursor is XCURSOR_SIZE
# pixels (24 by default) drawn from its hotspot, and no hotspot sits more than
# a cursor's width from the drawn image, so one cursor-width up and left plus
# two down and right covers every shape without swallowing the row around it.
# An earlier version used a fixed 64x64 box, which was wide enough to hide the
# hover highlight on a 38px badge and reported half the hovers as misses.
CURSOR_SIZE=${XCURSOR_SIZE:-24}
MASK_BEFORE=$CURSOR_SIZE
MASK_AFTER=$((CURSOR_SIZE * 2))
POINTER_X=$((SCREEN_W / 2))
POINTER_Y=$((SCREEN_H / 2))

# The pixel signature of a frame with both cursor positions blacked out.
masked_signature() { # file from_x from_y to_x to_y
    magick "$1" -fill black \
        -draw "rectangle $(($2 - MASK_BEFORE)),$(($3 - MASK_BEFORE)) $(($2 + MASK_AFTER)),$(($3 + MASK_AFTER))" \
        -draw "rectangle $(($4 - MASK_BEFORE)),$(($5 - MASK_BEFORE)) $(($4 + MASK_AFTER)),$(($5 + MASK_AFTER))" \
        -format '%#' info: 2>/dev/null
}

record() { printf '%s\n' "$1" | tee -a "$REPORT"; }

# step <name> <expect: change|any> <marks: plain|STATE> <settle> -- <commands...>
step() {
    local name=$1 expect=$2 marks=$3 settle=$4
    shift 5 # name expect marks settle --

    STEP_INDEX=$((STEP_INDEX + 1))
    local label
    label=$(printf '%02d-%s' "$STEP_INDEX" "$name")

    if [ "$marks" = STATE ] && [ "$SAFE" -eq 1 ]; then
        SKIPPED=$((SKIPPED + 1))
        record "$(printf '%-34s %-8s %-12s%s' "$label" skipped - '--safe: this step changes machine state')"
        return 0
    fi

    # Once the shell is gone every later step is aimed at an empty screen, and
    # reporting eighty of them as missed clicks buries the one failure that
    # actually happened. Stop driving and say so instead.
    if [ "$PANEL_GONE" -eq 1 ]; then
        BLOCKED=$((BLOCKED + 1))
        record "$(printf '%-34s %-8s %-12s%s' "$label" blocked - \
            "the shell was no longer running (it went at step $PANEL_GONE_AT)")"
        return 0
    fi

    local before_err
    before_err=$(wc -l <"$OUT/wayface.err")

    # Where the pointer was when the previous frame was captured.
    local from_x=$POINTER_X from_y=$POINTER_Y

    local command rest
    for command in "$@"; do
        # Track the pointer so the frame comparison can discount the cursor.
        if [ "${command%% *}" = move ]; then
            rest=${command#move }
            POINTER_X=${rest%% *}
            POINTER_Y=${rest##* }
        fi
        inject "$command"
        sleep 0.12
    done
    sleep "$settle"

    local shot="$OUT/$label.png"
    if ! nested grim "$shot" 2>>"$OUT/grim.err"; then
        SUSPECT=$((SUSPECT + 1))
        record "$(printf '%-34s %-8s %-12s%s' "$label" FAILED - 'grim could not capture the nested output')"
        return 0
    fi

    local notes=""
    [ "$marks" = STATE ] && notes=" [CHANGES-STATE]"

    # Three outcomes, not two: the frame is identical, only the cursor moved,
    # or the shell really repainted something.
    local screen=changed
    if [ -n "$PREVIOUS_SHOT" ]; then
        if cmp -s "$shot" "$PREVIOUS_SHOT"; then
            screen="NO CHANGE"
        elif [ "$UNIFORM_CHECK" -eq 1 ]; then
            local now before
            now=$(masked_signature "$shot" "$from_x" "$from_y" "$POINTER_X" "$POINTER_Y")
            before=$(masked_signature "$PREVIOUS_SHOT" "$from_x" "$from_y" "$POINTER_X" "$POINTER_Y")
            if [ -n "$now" ] && [ "$now" = "$before" ]; then
                screen="cursor only"
            fi
        fi
    fi

    # A frame that is one flat colour means the surface never painted.
    if [ "$UNIFORM_CHECK" -eq 1 ]; then
        case "$(magick "$shot" -format '%[fx:maxima-minima]' info: 2>/dev/null)" in
            0 | 0.0 | 0.000000) notes="$notes [the frame is a single flat colour]" ;;
        esac
    else
        # Without imagemagick a flat frame is still betrayed by its size: PNG
        # squeezes one colour into almost nothing.
        [ "$(wc -c <"$shot")" -lt 20000 ] &&
            notes="$notes [the frame is suspiciously small; it may be blank]"
    fi

    # Anything new on the shell's stderr belongs to this step.
    local after_err
    after_err=$(wc -l <"$OUT/wayface.err")
    if [ "$after_err" -gt "$before_err" ]; then
        notes="$notes [stderr: $((after_err - before_err)) new line(s)]"
    fi

    # The shell dying mid-sweep is the loudest failure there is, and it also
    # ends the run: everything after it would be driving a screen with nothing
    # on it.
    if [ -n "$WAYFACE_PID" ] && ! kill -0 "$WAYFACE_PID" 2>/dev/null; then
        wait "$WAYFACE_PID" 2>/dev/null
        local status=$?
        WAYFACE_PID=""
        PANEL_GONE=1
        PANEL_GONE_AT=$STEP_INDEX
        if [ "$status" -gt 128 ]; then
            notes="$notes [the shell was killed by signal $((status - 128)) — see the report footer]"
            SUSPECT=$((SUSPECT + 1))
        elif [ "$status" -ne 0 ]; then
            notes="$notes [the shell exited with status $status]"
            SUSPECT=$((SUSPECT + 1))
        else
            notes="$notes [the shell exited]"
        fi
    fi

    local verdict=ok
    if [ "$expect" = change ] && [ "$screen" != changed ]; then
        verdict=SUSPECT
        notes="$notes [nothing repainted; a click that missed its target looks exactly like this]"
        SUSPECT=$((SUSPECT + 1))
    elif [ -n "$notes" ]; then
        verdict=note
    fi

    record "$(printf '%-34s %-8s %-12s%s' "$label" "$verdict" "$screen" "$notes")"
    PREVIOUS_SHOT="$shot"
}

# Records a step that was never run, so the numbering stays honest.
skip_step() {
    STEP_INDEX=$((STEP_INDEX + 1))
    SKIPPED=$((SKIPPED + 1))
    record "$(printf '%02d-%-31s %-8s %-12s%s' "$STEP_INDEX" "$1" skipped - "$2")"
}

open_panel() {
    nested "$WAYFACE_BIN" controlcenter "$ANCHOR_X" \
        >>"$OUT/wayface.out" 2>>"$OUT/wayface.err" &
    WAYFACE_PID=$!
    # A fresh panel clears the block: steps after this one have something to
    # aim at again.
    PANEL_GONE=0
    sleep 2.5
}

# ---------------------------------------------------------------------------
# --render-check
#
# Before trusting a hundred screenshots, prove that the nested session renders
# the same shell the user runs: same palette, same font, same icons, same
# cursor. This captures the four frames worth comparing against a real screen
# and stops. Every capture is the full uncropped nested output.
# ---------------------------------------------------------------------------

render_check() {
    local shot
    shot() {
        nested grim "$OUT/$1.png" 2>>"$OUT/grim.err"
        printf '  %-28s %s\n' "$1" "$OUT/$1.png"
    }

    printf '\nRender check — full-resolution captures of the nested output\n'

    # The bar is the resident shell, the same process the user runs with no
    # arguments. It is safe to start here: it queues for the notification bus
    # name rather than replacing whoever owns it.
    nested "$WAYFACE_BIN" >>"$OUT/wayface.out" 2>>"$OUT/wayface.err" &
    BAR_PID=$!
    sleep 4
    dismiss_nested_notifications
    sleep 0.5
    shot render-1-bar-only

    open_panel
    shot render-2-control-centre

    # Wi-Fi has the richest section: an adapter report, a heading, a list with
    # icons and action pills.
    inject "move $(body_x "$COL1_X") $(line_mid $LINE_NETWORK)"
    sleep 0.3
    inject "click left"
    sleep 3.5
    shot render-3-wifi-section-expanded

    # The password modal, which is also where the keyboard questions live.
    inject "move $PILL_X $(list_entry_y "$HEADING_AFTER_INFO" 0)"
    sleep 0.3
    inject "click left"
    sleep 5
    shot render-4-password-modal

    # --- the three steps that reported NO CHANGE in the last sweep ----------
    #
    # Typing and the reveal control. Each is captured on its own so the answer
    # is visible rather than argued: if the field fills, the injector delivers
    # keys and the shell accepts them.
    inject "move $MODAL_FIELD_X $MODAL_FIELD_MID"
    sleep 0.3
    inject "click left"
    sleep 0.6
    shot render-5-modal-field-focused

    inject "type Sweep-Test_2026"
    sleep 1.0
    shot render-6-modal-typed

    inject "move $MODAL_REVEAL_X $MODAL_FIELD_MID"
    sleep 0.5
    shot render-7-modal-reveal-hover

    inject "click left"
    sleep 1.0
    shot render-8-modal-revealed

    inject "click left"
    sleep 1.0
    shot render-9-modal-hidden-again

    # Leave the machine as it was found: abandon the question, close the panel.
    inject "move $MODAL_CANCEL_X $MODAL_ANSWERS_Y"
    sleep 0.3
    inject "click left"
    sleep 1.5
    shot render-10-modal-cancelled
    inject "key escape"
    sleep 1.0
    shot render-11-panel-closed

    inject "quit"
    sleep 0.3

    printf '\nStderr from the shell:\n'
    if [ -s "$OUT/wayface.err" ]; then
        sed 's/^/  /' "$OUT/wayface.err"
    else
        printf '  (empty)\n'
    fi
    printf '\nAll captures: %s\n' "$OUT"
}

if [ "$RENDER_CHECK" -eq 1 ]; then
    render_check
    exit 0
fi

# ---------------------------------------------------------------------------
# The scenario
# ---------------------------------------------------------------------------

{
    printf 'Wayface control centre sweep\n'
    printf '  when          %s\n' "$(date -Is)"
    printf '  commit        %s\n' "$(cd "$REPO" && git rev-parse --short HEAD 2>/dev/null || echo unknown)"
    printf '  screen        %s, 1920x1080, nested inside your session\n' "$TARGET_OUTPUT"
    if [ "$SAFE" -eq 1 ]; then
        printf '  mode          safe — every state-changing step is skipped\n'
    else
        printf '  mode          live — state-changing steps run and are marked CHANGES-STATE\n'
    fi
    if [ "$LIVE_ETHERNET" -eq 1 ]; then
        printf '  ethernet      enable/disable rows ARE exercised\n'
    else
        printf '  ethernet      enable/disable rows are not touched\n'
    fi
    if [ "$AUDIO_PRESENT" -eq 1 ]; then
        printf '  audio rows    present\n'
    else
        printf '  audio rows    ABSENT — no sound server was reachable\n'
    fi
    printf '\n'
    printf '%-34s %-8s %-12s%s\n' STEP VERDICT SCREEN NOTES
    printf -- '-------------------------------------------------------------------------------\n'
} | tee -a "$REPORT"

printf '\n'

# The compositor's own start-up notices would otherwise sit in the first
# frames and make them differ for reasons that are not the shell's.
dismiss_nested_notifications
sleep 0.5

# --- opening ----------------------------------------------------------------

step baseline any plain 0.3 -- "move $PARK_X $PARK_Y"
open_panel
step panel-opens change plain 0.8 -- "move $PARK_X $PARK_Y"

# --- hovering every kind of control on the top block -------------------------

if [ "$AUDIO_PRESENT" -eq 1 ]; then
    step hover-volume-track change plain 0.4 -- \
        "move $(track_x "$COL0_X" "$HALF_W" 50) $(line_mid $LINE_SLIDERS)"
    step hover-brightness-track change plain 0.4 -- \
        "move $(track_x "$COL1_X" "$HALF_W" 50) $(line_mid $LINE_SLIDERS)"
else
    step hover-brightness-track change plain 0.4 -- \
        "move $(track_x "$COL0_X" "$CONTENT_W" 50) $(line_mid $LINE_SLIDERS)"
fi
step hover-ethernet-badge change plain 0.4 -- \
    "move $(badge_x "$COL0_X") $(line_mid $LINE_NETWORK)"
step hover-ethernet-body change plain 0.4 -- \
    "move $(body_x "$COL0_X") $(line_mid $LINE_NETWORK)"
step hover-wifi-badge change plain 0.4 -- \
    "move $(badge_x "$COL1_X") $(line_mid $LINE_NETWORK)"
step hover-wifi-body change plain 0.4 -- \
    "move $(body_x "$COL1_X") $(line_mid $LINE_NETWORK)"
if [ "$AUDIO_PRESENT" -eq 1 ]; then
    step hover-output-badge change plain 0.4 -- \
        "move $(badge_x "$COL0_X") $(line_mid $LINE_AUDIO)"
    step hover-output-body change plain 0.4 -- \
        "move $(body_x "$COL0_X") $(line_mid $LINE_AUDIO)"
    step hover-input-badge change plain 0.4 -- \
        "move $(badge_x "$COL1_X") $(line_mid $LINE_AUDIO)"
    step hover-input-body change plain 0.4 -- \
        "move $(body_x "$COL1_X") $(line_mid $LINE_AUDIO)"
fi
step hover-bluetooth-badge change plain 0.4 -- \
    "move $(badge_x "$COL0_X") $(line_mid $LINE_BLUETOOTH)"
step hover-bluetooth-body change plain 0.4 -- \
    "move $(body_x "$COL0_X") $(line_mid $LINE_BLUETOOTH)"
step park-pointer any plain 0.3 -- "move $PARK_X $PARK_Y"

# --- the keyboard walk -------------------------------------------------------
#
# Tab steps the focus ring through every target in layout order; Home and End
# jump to the first and the last.

step keyboard-tab-1 change plain 0.4 -- "key tab"
step keyboard-tab-2 change plain 0.4 -- "key tab"
step keyboard-tab-3 change plain 0.4 -- "key tab"
step keyboard-end change plain 0.4 -- "key end"
step keyboard-home change plain 0.4 -- "key home"

# --- the sliders -------------------------------------------------------------
#
# These move real values: the backlight and the output volume.

if [ "$AUDIO_PRESENT" -eq 1 ]; then
    BRIGHT_ROW_X=$COL1_X
    BRIGHT_ROW_W=$HALF_W
else
    BRIGHT_ROW_X=$COL0_X
    BRIGHT_ROW_W=$CONTENT_W
fi
step brightness-drag change STATE 0.7 -- \
    "move $(track_x "$BRIGHT_ROW_X" "$BRIGHT_ROW_W" 30) $(line_mid $LINE_SLIDERS)" \
    "press left" \
    "move $(track_x "$BRIGHT_ROW_X" "$BRIGHT_ROW_W" 50) $(line_mid $LINE_SLIDERS)" \
    "move $(track_x "$BRIGHT_ROW_X" "$BRIGHT_ROW_W" 70) $(line_mid $LINE_SLIDERS)" \
    "release left"
step brightness-click change STATE 0.7 -- \
    "move $(track_x "$BRIGHT_ROW_X" "$BRIGHT_ROW_W" 45) $(line_mid $LINE_SLIDERS)" \
    "click left"
if [ "$AUDIO_PRESENT" -eq 1 ]; then
    step volume-click change STATE 0.7 -- \
        "move $(track_x "$COL0_X" "$HALF_W" 40) $(line_mid $LINE_SLIDERS)" "click left"
    step volume-arrow-keys change STATE 0.6 -- "key right" "key right" "key right"
fi

# --- the audio sections: device lists and the application mixer --------------

if [ "$AUDIO_PRESENT" -eq 1 ]; then
    step open-output-section change plain 1.5 -- \
        "move $(body_x "$COL0_X") $(line_mid $LINE_AUDIO)" "click left"
    # Output detail: heading, the output slider, heading, the device list,
    # heading, then one slider per application stream.
    step hover-output-slider-track change plain 0.4 -- \
        "move $(track_x "$CONTENT_X" "$CONTENT_W" 50) $((DETAIL_ROW_1 + ROW_HEIGHT / 2))"
    step hover-output-slider-badge change plain 0.4 -- \
        "move $(badge_x "$CONTENT_X") $((DETAIL_ROW_1 + ROW_HEIGHT / 2))"
    step hover-output-device change plain 0.4 -- \
        "move $ENTRY_BODY_X $(audio_entry_y "$HEADING_AFTER_ROW" 0)"
    step hover-output-device-pill change plain 0.4 -- \
        "move $AUDIO_PILL_X $(audio_entry_y "$HEADING_AFTER_ROW" 0)"
    step press-output-device change STATE 1.5 -- \
        "move $AUDIO_PILL_X $(audio_entry_y "$HEADING_AFTER_ROW" 1)" "click left"
    step output-scroll-to-mixer change plain 0.8 -- "scroll 5"
    step hover-app-mixer-track change plain 0.5 -- \
        "move $(track_x "$CONTENT_X" "$CONTENT_W" 50) $((DETAIL_ROW_1 + ROW_HEIGHT / 2))"
    step press-app-mixer-slider change STATE 0.8 -- \
        "move $(track_x "$CONTENT_X" "$CONTENT_W" 35) $((DETAIL_ROW_1 + ROW_HEIGHT / 2))" \
        "click left"
    step press-app-mixer-mute change STATE 0.8 -- \
        "move $(badge_x "$CONTENT_X") $((DETAIL_ROW_1 + ROW_HEIGHT / 2))" "click left"
    step output-scroll-to-end change plain 0.8 -- "scroll 12"
    step output-scroll-back change plain 0.8 -- "scroll -20"
    step close-output-section change plain 1.2 -- \
        "move $(body_x "$COL0_X") $(line_mid $LINE_AUDIO)" "click left"

    step open-input-section change plain 1.5 -- \
        "move $(body_x "$COL1_X") $(line_mid $LINE_AUDIO)" "click left"
    step hover-input-slider-track change plain 0.4 -- \
        "move $(track_x "$CONTENT_X" "$CONTENT_W" 50) $((DETAIL_ROW_1 + ROW_HEIGHT / 2))"
    step hover-input-device change plain 0.4 -- \
        "move $ENTRY_BODY_X $(audio_entry_y "$HEADING_AFTER_ROW" 0)"
    step press-input-device change STATE 1.2 -- \
        "move $AUDIO_PILL_X $(audio_entry_y "$HEADING_AFTER_ROW" 1)" "click left"
    # A machine with one microphone has a section too short to scroll, so
    # these are allowed to do nothing.
    step input-scroll any plain 0.6 -- "scroll 4"
    step input-scroll-back any plain 0.6 -- "scroll -4"
    step close-input-section change plain 1.2 -- \
        "move $(body_x "$COL1_X") $(line_mid $LINE_AUDIO)" "click left"
fi

# --- Wi-Fi: the list, the long scroll, the rescan, the modal -----------------

step open-wifi-section change plain 3.0 -- \
    "move $(body_x "$COL1_X") $(line_mid $LINE_NETWORK)" "click left"

# Wi-Fi detail: "Wi-Fi info" heading, the adapter report, then the "Available
# networks" heading that carries the rescan control, then the network list. A
# machine that is connected or has saved networks inserts blocks before the
# available list, and the steps aimed at it will then report NO CHANGE.
WIFI_SCAN_HEADING=$HEADING_AFTER_INFO
step hover-wifi-adapter change plain 0.4 -- \
    "move $ENTRY_BODY_X $((DETAIL_ROW_1 + INFO_HEIGHT / 2))"
step hover-wifi-network-row change plain 0.5 -- \
    "move $ENTRY_BODY_X $(list_entry_y "$WIFI_SCAN_HEADING" 0)"
step hover-wifi-connect-pill change plain 0.4 -- \
    "move $PILL_X $(list_entry_y "$WIFI_SCAN_HEADING" 0)"
step hover-wifi-second-row change plain 0.4 -- \
    "move $ENTRY_BODY_X $(list_entry_y "$WIFI_SCAN_HEADING" 1)"

# Scroll the list to its end and back. Twelve notches is more rows than any
# Wi-Fi list has, so what stops it is the clamp, not running out of wheel.
step wifi-scroll-to-end change plain 1.0 -- "scroll 12"
step wifi-scroll-past-end any plain 0.8 -- "scroll 12"
step wifi-scroll-back-to-top change plain 1.0 -- "scroll -24"

step hover-wifi-rescan change plain 0.5 -- \
    "move $RESCAN_X $(rescan_y "$WIFI_SCAN_HEADING")"
step wifi-rescan change STATE 4.0 -- "click left"
step wifi-after-rescan any plain 3.0 -- "move $PARK_X $PARK_Y"

# --- the password modal ------------------------------------------------------
#
# Pressing Connect on a secured network the machine does not already know opens
# the password question. That question is not drawn by the click: the shell
# asks NetworkManager to join, NetworkManager asks the shell's secret agent for
# a password, and only then does the dialog appear — about three seconds later
# on a normal machine, which is why these steps wait so much longer than the
# rest. It also means pressing Connect really does start a join, so opening the
# dialog counts as changing machine state.
#
# Everything below exercises the dialog and then abandons it three different
# ways: Escape, a press on the scrim, and Cancel. The accept button is
# deliberately never pressed, so no join is ever completed with a made-up
# password.

MODAL_WAIT=5.0
CONNECT_PILL_Y=$(list_entry_y "$WIFI_SCAN_HEADING" 0)

step modal-open change STATE "$MODAL_WAIT" -- \
    "move $PILL_X $CONNECT_PILL_Y" "click left"
step modal-hover-field change plain 0.4 -- "move $MODAL_FIELD_X $MODAL_FIELD_MID"
step modal-click-field any plain 0.4 -- "click left"
step modal-type change plain 0.7 -- "type Sweep-Test_2026"
step modal-hover-reveal change plain 0.4 -- "move $MODAL_REVEAL_X $MODAL_FIELD_MID"
step modal-reveal-on change plain 0.7 -- "click left"
step modal-reveal-off change plain 0.7 -- "click left"
step modal-hover-cancel change plain 0.4 -- "move $MODAL_CANCEL_X $MODAL_ANSWERS_Y"
step modal-hover-close change plain 0.4 -- "move $MODAL_CLOSE_X $MODAL_CLOSE_Y"
step modal-escape change plain 1.5 -- "key escape"

step modal-reopen change STATE "$MODAL_WAIT" -- \
    "move $PILL_X $CONNECT_PILL_Y" "click left"
step modal-type-again change plain 0.7 -- "type second-attempt"
step modal-press-scrim change plain 1.5 -- "move $SCRIM_X $SCRIM_Y" "click left"

step modal-reopen-again change STATE "$MODAL_WAIT" -- \
    "move $PILL_X $CONNECT_PILL_Y" "click left"
step modal-cancel change plain 1.5 -- \
    "move $MODAL_CANCEL_X $MODAL_ANSWERS_Y" "click left"

step close-wifi-section change plain 1.2 -- \
    "move $(body_x "$COL1_X") $(line_mid $LINE_NETWORK)" "click left"

# --- Bluetooth: the switch, the section, the scan ----------------------------

step bluetooth-toggle-on change STATE 2.5 -- \
    "move $(badge_x "$COL0_X") $(line_mid $LINE_BLUETOOTH)" "click left"
step open-bluetooth-section change plain 2.5 -- \
    "move $(body_x "$COL0_X") $(line_mid $LINE_BLUETOOTH)" "click left"
step hover-bluetooth-adapter change plain 0.4 -- \
    "move $ENTRY_BODY_X $((DETAIL_ROW_1 + INFO_HEIGHT / 2))"
step bluetooth-discoverable change STATE 1.5 -- \
    "move $(badge_x "$CONTENT_X") $((DETAIL_ROW_1 + INFO_HEIGHT / 2))" "click left"
# The "Scan for devices" switch sits under the "Available" heading, which is
# preceded by a "Connected" and a "Paired" block only when this machine has
# such devices. On a machine that has them the switch is further down and this
# step will report a miss rather than pretending it pressed something.
BT_SCAN_SWITCH_Y=$((HEADING_AFTER_INFO + HEADING_HEIGHT + ROW_GAP + ROW_HEIGHT / 2))
step hover-bluetooth-scan-switch change plain 0.5 -- \
    "move $SCAN_SWITCH_X $BT_SCAN_SWITCH_Y"
step bluetooth-scan-on change STATE 5.0 -- "click left"
step bluetooth-scan-results any plain 5.0 -- "move $PARK_X $PARK_Y"
# How much there is to scroll depends on what the radio finds, so these two and
# the two hovers below them are allowed to find an empty list.
step bluetooth-scroll-to-end any plain 1.0 -- "scroll 12"
step hover-bluetooth-device any plain 0.5 -- "move $ENTRY_BODY_X $((DETAIL_ROW_1 + 30))"
step hover-bluetooth-device-pill any plain 0.4 -- "move $PILL_X $((DETAIL_ROW_1 + 30))"
step bluetooth-scroll-back any plain 1.0 -- "scroll -12"
step bluetooth-scan-off change STATE 2.5 -- \
    "move $SCAN_SWITCH_X $BT_SCAN_SWITCH_Y" "click left"
step close-bluetooth-section change plain 1.2 -- \
    "move $(body_x "$COL0_X") $(line_mid $LINE_BLUETOOTH)" "click left"
step bluetooth-toggle-off change STATE 2.5 -- \
    "move $(badge_x "$COL0_X") $(line_mid $LINE_BLUETOOTH)" "click left"

# --- Ethernet: the section and its connection-profile rows -------------------
#
# Opening the section and hovering its rows only reads. Pressing an
# Enable/Disable pill really brings a wired link up or down, so that stays
# behind --live-ethernet.

step open-ethernet-section change plain 2.0 -- \
    "move $(body_x "$COL0_X") $(line_mid $LINE_NETWORK)" "click left"
step hover-ethernet-adapter change plain 0.4 -- \
    "move $ENTRY_BODY_X $((DETAIL_ROW_1 + INFO_HEIGHT / 2))"
step hover-ethernet-profile change plain 0.5 -- \
    "move $ENTRY_BODY_X $(list_entry_y "$HEADING_AFTER_INFO" 0)"
step hover-ethernet-profile-pill change plain 0.4 -- \
    "move $PILL_X $(list_entry_y "$HEADING_AFTER_INFO" 0)"
# One wired profile is a section too short to scroll, so these may do nothing.
step ethernet-scroll any plain 0.7 -- "scroll 4"
step ethernet-scroll-back any plain 0.7 -- "scroll -4"
if [ "$LIVE_ETHERNET" -eq 1 ]; then
    step ethernet-profile-toggle change STATE 4.0 -- \
        "move $PILL_X $(list_entry_y "$HEADING_AFTER_INFO" 0)" "click left"
    step ethernet-badge-toggle change STATE 4.0 -- \
        "move $(badge_x "$COL0_X") $(line_mid $LINE_NETWORK)" "click left"
else
    skip_step ethernet-profile-toggle 'pass --live-ethernet to exercise it'
    skip_step ethernet-badge-toggle 'pass --live-ethernet to exercise it'
fi
step close-ethernet-section change plain 1.2 -- \
    "move $(body_x "$COL0_X") $(line_mid $LINE_NETWORK)" "click left"

# --- scrolling with nothing open ---------------------------------------------
#
# With no section open it is the whole body that scrolls, not a detail region.
# A short panel has nothing to scroll, so neither of these is required to move.

step collapsed-scroll-down any plain 0.7 -- "scroll 4"
step collapsed-scroll-up any plain 0.7 -- "scroll -4"

# --- closing -----------------------------------------------------------------

step press-outside-panel change plain 1.2 -- "move $OUTSIDE_X $OUTSIDE_Y" "click left"
step panel-gone any plain 0.8 -- "move $OUTSIDE_X $OUTSIDE_Y"

# Reopen once and close with Escape, so both exits are covered.
open_panel
step reopen-panel change plain 0.8 -- "move $PARK_X $PARK_Y"
step escape-closes-panel change plain 1.2 -- "key escape"

# ---------------------------------------------------------------------------
# Report
# ---------------------------------------------------------------------------

inject "quit"
sleep 0.4

{
    printf -- '-------------------------------------------------------------------------------\n\n'
    printf '%d steps: %d suspect, %d skipped, %d blocked\n' \
        "$STEP_INDEX" "$SUSPECT" "$SKIPPED" "$BLOCKED"
    if [ "$BLOCKED" -gt 0 ]; then
        printf 'The blocked steps are not failures of their own: the shell stopped running\n'
        printf 'at step %d and everything after it had nothing to aim at. Fix that first.\n' \
            "$PANEL_GONE_AT"
    fi
    printf '\n'

    if [ -s "$OUT/wayface.err" ]; then
        printf 'Shell stderr — %d line(s):\n\n' "$(wc -l <"$OUT/wayface.err")"
        sed 's/^/  /' "$OUT/wayface.err"
        printf '\n'
    else
        printf 'Shell stderr: empty.\n'
    fi

    if [ -s "$OUT/injector.err" ]; then
        printf 'Injector stderr — %d line(s):\n\n' "$(wc -l <"$OUT/injector.err")"
        sed 's/^/  /' "$OUT/injector.err"
        printf '\n'
    else
        printf 'Injector stderr: empty.\n'
    fi

    if grep -q '^error:' "$OUT/injector.out" 2>/dev/null; then
        printf '\nThe injector refused these commands:\n'
        grep '^error:' "$OUT/injector.out" | sed 's/^/  /'
        printf '\n'
    fi

    printf '\nKnown coverage gap: the control centre has no power-profile row. Power\n'
    printf 'profiles are a bar module (src/bar/model.rs), not a panel control, so no\n'
    printf 'step here can reach them. The Ethernet connection-profile rows are what\n'
    printf 'this sweep covers instead.\n'
    printf '\nScreenshots and logs: %s\n' "$OUT"
} | tee -a "$REPORT"

printf '\nReport written to %s\n' "$REPORT"
[ "$SUSPECT" -gt 0 ] && exit 1
exit 0
