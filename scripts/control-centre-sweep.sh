#!/usr/bin/env bash
#
# control-centre-sweep.sh — drive the whole Wayface control centre on a real
# screen, screenshot every step, and CHECK what it drew and what it changed.
#
# ---------------------------------------------------------------------------
# WHAT IT DOES
#
#   Starts a second Hyprland *nested inside* the one you are already running,
#   places that nested session on your 1920x1080 output at exactly that size,
#   runs the Wayface control centre inside it, and drives it with synthetic
#   pointer and keyboard input: hovering every kind of control, opening and
#   closing every section, scrolling every scrollable list to its end and back,
#   the Wi-Fi list and its rescan, the password modal, Bluetooth and its scan,
#   the audio device lists and the application mixer, the sliders, and the
#   connection-profile rows.
#
#   It does not merely watch. After every step it reads the pixels it just
#   captured and asserts against them, and where a control stands for a machine
#   fact it asks the machine as well:
#
#     * COLOUR. Anything active wears the theme's accent. The roles are read
#       from the theme the shell would actually resolve — never from a hex
#       written down here — and probed at coordinates derived from the layout,
#       so a lit badge is checked to BE the accent, an unlit one the panel's own
#       floor, a hovered one the hover tone.
#     * CONTENT. Opening a section must reveal the rows that section holds and
#       closing must take them away; both are asserted row by row, and the
#       panel's own height is checked against the sum of what it should be
#       drawing.
#     * STATE. Pressing the Bluetooth badge must leave the adapter powered;
#       picking an output device must move the default sink; starting a scan
#       must leave the adapter discovering. Those are read back from
#       bluetoothctl, nmcli and pactl, not inferred from a repaint.
#
#   It also establishes a KNOWN STARTING STATE before the scenario runs and
#   asserts it, so one run cannot poison the next, and puts the machine back
#   the way it found it at the end.
#
# WHAT IT NEEDS
#
#   Hyprland (already running), hyprctl, grim, cargo, python3, and one output
#   whose current mode is exactly 1920x1080. That output is found BY MODE, not
#   by name, so this works on any machine that has one. `bluetoothctl`, `nmcli`
#   and `pactl` sharpen the state checks and their absence is reported rather
#   than guessed around. Nothing else: the input injection is done by
#   ./examples/wayland_input_injector.rs, which this script builds, so no
#   wlrctl / ydotool / wtype / dotool is needed, and all pixel work is done by
#   ./scripts/sweep-probe.py using only the Python standard library.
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
#   Each step is one line, and the checks made against that step's frame are
#   indented under it:
#
#     PASS  <what was checked>   expected <x> | actual <y>
#     FAIL  <what was checked>   expected <x> | actual <y>
#     SKIP  <what was checked>   expected <x> | why it could not be checked here
#     NOTE  <what was found>     something true for you to judge
#
#   A SKIP is not a failure and not a pass: it is the harness refusing to
#   pretend. An empty application mixer has no row to press, so the steps that
#   would have pressed one say so instead of clicking where a row would have
#   been — which is exactly what the previous version of this script did, and
#   why it reported pressing the "Output devices" heading as a working mixer.
#
#   The step's own SCREEN column still says what moved between two frames:
#
#     changed       the shell repainted something
#     cursor only   the frame differs only where the pointer moved, so the
#                   shell did not react — the nested compositor draws its
#                   cursor into the framebuffer, which is why a naive
#                   comparison would call every pointer move a success
#     NO CHANGE     the two frames are byte-identical
#
#   Some controls give no visual feedback at all. A slider track's only answer
#   to the pointer is the pointer's own shape: `highlighted(ControlTarget::
#   Track(..))` appears nowhere in the drawing code, so nothing repaints. Those
#   steps are marked "cursor-only feedback, not observable here" rather than
#   counted as misses. The previous version counted nine of them as suspect.
#
#   The coordinates follow the shell's layout constants AND what is actually on
#   the screen for this run: how many networks are in range, how many are
#   already known, how many sinks and sources and application streams the sound
#   server reports, how many wired profiles exist. The password-modal steps aim
#   at a secured network this machine does NOT know, because pressing Connect
#   on one it knows joins without asking and the dialog never opens.
#
#   The report ends with one table of every check, readable without knowing any
#   of the above.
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
printf '  pixel probing        python3, on the same capture the report shows\n'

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

# ---------------------------------------------------------------------------
# The palette
#
# Every colour assertion in this sweep is stated as a role — a lit badge wears
# the accent, an unlit one the panel's own floor — and the roles are read from
# the theme the shell would actually resolve, never from a hex written down
# here. `sweep-probe.py palette` applies the shell's own rule
# (src/theme/catalogue.rs): the key stored in ~/.config/wayface/theme is looked
# up in the catalogue in force, and a key naming nothing falls to the
# catalogue's first entry.
# ---------------------------------------------------------------------------

PROBE="$REPO/scripts/sweep-probe.py"
[ -f "$PROBE" ] || fail \
    "scripts/sweep-probe.py is missing." \
    "restore it; the pixel and palette checks in this sweep are all made through it."

CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}"
PALETTE_TEXT=$(python3 "$PROBE" palette "$REPO" "$CONFIG_HOME" 2>&1) || fail \
    "the theme could not be resolved: $PALETTE_TEXT" \
    "check that src/theme/palette.rs and src/theme/mod.rs are intact."

# Named one by one, so a role this sweep asserts against can never be silently
# absent: every use below reads one of these variables and nothing else.
THEME_KEY=""      THEME_SOURCE=""
COLOR_panel=""    COLOR_panel_border=""
COLOR_row=""      COLOR_row_hover=""
COLOR_accent=""   COLOR_danger=""
COLOR_track=""    COLOR_slider_track=""
COLOR_text=""     COLOR_text_muted=""
COLOR_on_accent=""
while IFS='=' read -r role value; do
    case "$role" in
        theme_key) THEME_KEY=$value ;;
        theme_source) THEME_SOURCE=$value ;;
        '') ;;
        *) printf -v "COLOR_$role" '%s' "$value" ;;
    esac
done <<<"$PALETTE_TEXT"

for role in panel row row_hover accent danger track on_accent text_muted; do
    eval "value=\${COLOR_$role:-}"
    [ -n "$value" ] || fail \
        "the theme in force does not state a \`$role\` colour." \
        "this sweep asserts against that role; check src/theme/palette.rs, or the themes.json this machine supplies."
done

printf '  theme                %s -> %s\n' "${THEME_KEY:-(none stored)}" "$THEME_SOURCE"
printf '  accent               #%s, and everything active is asserted to wear it\n' "$COLOR_accent"

# The palette string handed to every probe. A caller narrows it down to the
# roles a given check can legitimately land on: `panel` and `on_accent` are the
# same colour in some themes, and asking "which role is this" across a set that
# cannot be told apart answers nothing.
palette_of() { # role...
    local out="" role value
    for role in "$@"; do
        eval "value=\${COLOR_$role:-}"
        [ -n "$value" ] || continue
        out="${out:+$out,}$role=$value"
    done
    printf '%s' "$out"
}
PALETTE_ALL=$(palette_of panel panel_border row row_hover accent danger track slider_track text text_muted)
PALETTE_FILL=$(palette_of panel row row_hover accent danger track)

# ---------------------------------------------------------------------------
# The machine's own state
#
# Several checks are about a machine fact, not a picture: pressing the
# Bluetooth badge has to leave the adapter powered, not merely repaint. These
# read the state rather than assume it, and they are also what makes the sweep
# idempotent — the scenario drives each control TOWARD a value instead of
# flipping whatever the previous run left behind.
# ---------------------------------------------------------------------------

HAVE_BLUETOOTHCTL=1
command -v bluetoothctl >/dev/null 2>&1 || HAVE_BLUETOOTHCTL=0
HAVE_NMCLI=1
command -v nmcli >/dev/null 2>&1 || HAVE_NMCLI=0

bluetooth_powered() { # -> on | off | unknown
    [ "$HAVE_BLUETOOTHCTL" -eq 1 ] || {
        printf 'unknown'
        return
    }
    case "$(bluetoothctl show 2>/dev/null | sed -n 's/^\s*Powered:\s*//p' | head -1)" in
        yes) printf 'on' ;;
        no) printf 'off' ;;
        *) printf 'unknown' ;;
    esac
}

bluetooth_discovering() { # -> on | off | unknown
    [ "$HAVE_BLUETOOTHCTL" -eq 1 ] || {
        printf 'unknown'
        return
    }
    case "$(bluetoothctl show 2>/dev/null | sed -n 's/^\s*Discovering:\s*//p' | head -1)" in
        yes) printf 'on' ;;
        no) printf 'off' ;;
        *) printf 'unknown' ;;
    esac
}

wifi_radio() { # -> on | off | unknown
    [ "$HAVE_NMCLI" -eq 1 ] || {
        printf 'unknown'
        return
    }
    case "$(nmcli -t radio wifi 2>/dev/null)" in
        enabled) printf 'on' ;;
        disabled) printf 'off' ;;
        *) printf 'unknown' ;;
    esac
}

default_sink() {
    [ "$AUDIO_PRESENT" -eq 1 ] || return 0
    PULSE_SERVER="$PULSE_ADDRESS" pactl info 2>/dev/null |
        sed -n 's/^Default Sink: //p'
}

default_source() {
    [ "$AUDIO_PRESENT" -eq 1 ] || return 0
    PULSE_SERVER="$PULSE_ADDRESS" pactl info 2>/dev/null |
        sed -n 's/^Default Source: //p'
}

sink_volume() { # percent of the default sink, or nothing
    [ "$AUDIO_PRESENT" -eq 1 ] || return 0
    PULSE_SERVER="$PULSE_ADDRESS" pactl get-sink-volume @DEFAULT_SINK@ 2>/dev/null |
        head -1 | grep -o '[0-9]\+%' | head -1 | tr -d '%'
}

sink_input_count() {
    [ "$AUDIO_PRESENT" -eq 1 ] || {
        printf '0'
        return
    }
    PULSE_SERVER="$PULSE_ADDRESS" pactl list short sink-inputs 2>/dev/null | grep -c .
}

sink_count() {
    [ "$AUDIO_PRESENT" -eq 1 ] || {
        printf '0'
        return
    }
    PULSE_SERVER="$PULSE_ADDRESS" pactl list short sinks 2>/dev/null | grep -c .
}

source_count() {
    [ "$AUDIO_PRESENT" -eq 1 ] || {
        printf '0'
        return
    }
    PULSE_SERVER="$PULSE_ADDRESS" pactl list short sources 2>/dev/null |
        grep -vc '\.monitor'
}

# Every wireless network this machine has a saved profile for. The shell shows
# those in their own group, so pressing Connect on one joins outright and no
# password question is ever asked — which is exactly why the modal steps must
# not aim at one.
known_wifi_ssids() {
    [ "$HAVE_NMCLI" -eq 1 ] || return 0
    nmcli -t -f NAME,TYPE connection show 2>/dev/null |
        sed -n 's/:802-11-wireless$//p'
}

# Visible networks, strongest first, as NetworkManager reports them: one
# `ssid<TAB>security` line each. Blank and duplicate names are dropped, because
# neither is something a step can aim at by name.
visible_wifi() {
    [ "$HAVE_NMCLI" -eq 1 ] || return 0
    nmcli -t -f SSID,SECURITY,SIGNAL device wifi list 2>/dev/null |
        python3 -c '
import sys
seen = set()
for line in sys.stdin:
    # nmcli escapes a colon inside a field as "\:", so split on unescaped ones.
    parts, current, escaped = [], "", False
    for character in line.rstrip("\n"):
        if escaped:
            current += character
            escaped = False
        elif character == "\\":
            escaped = True
        elif character == ":":
            parts.append(current)
            current = ""
        else:
            current += character
    parts.append(current)
    if len(parts) < 3 or not parts[0].strip() or parts[0] in seen:
        continue
    seen.add(parts[0])
    print("%s\t%s" % (parts[0], parts[1]))
'
}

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
# The cost sampler and the step timeline it is read against. Declared here with
# everything else the run owns, because `step` writes the timeline and `step`
# runs long before the block that starts the sampler.
COST_TIMELINE="$OUT/cost-timeline.tsv"
COST_SAMPLES="$OUT/cost-samples.csv"
COST_PID=""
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

    # The raw frames are what every assertion was made against, and they are
    # enormous. The PNGs written from them stay; these do not.
    rm -f "$OUT"/.frame-*.ppm "$OUT"/.keep-*.ppm

    # An interrupted run has still moved the radio and the default sink, and
    # leaving them moved is leaving the machine changed. Harmless before the
    # starting state was ever taken: it puts nothing back that it never read.
    command -v restore_starting_state >/dev/null 2>&1 && restore_starting_state

    # The sampler is stopped before anything it was watching, so its last
    # reading is of a session still standing rather than of one being torn down.
    if [ -n "$COST_PID" ]; then
        kill -TERM "$COST_PID" 2>/dev/null
        wait "$COST_PID" 2>/dev/null
    fi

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
GLYPH_BOX=38       # GLYPH_BOX, the badge behind a card's mark
QUICK_ICON_WIDTH=22 # QUICK_ICON_WIDTH, the mark slot on a quick slider and on
# a plateless adapter report — both start REPORT_INSET in from the row's own left
# edge rather than at the plate inset of 6, and on the report that mark is where
# its toggle is pressed
TRACK_INSET=12 # TRACK_INSET, the inset every plated row keeps
REPORT_INSET=24 # REPORT_INSET, the air the plateless rows — the adapter reports
# and the quick sliders — keep at both of their ends, having no plate of their own
# to stand their contents off the panel
CONTROL_SIZE=24   # control::SIZE, the circular glyph controls
SWITCH_WIDTH=44   # SWITCH_WIDTH
EMPTY_HEIGHT=58   # EMPTY_HEIGHT, the "nothing was found" row
# The panel measures itself from its rows and is then held between these two.
PANEL_MAX_HEIGHT=624 # PANEL_MAX_HEIGHT
PANEL_MIN_HEIGHT=360 # the floor `anchored_open` applies while nothing is open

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

# A quick slider is plateless at both ends, so it keeps REPORT_INSET there rather
# than the plated rows' 12: its mark starts at row.x + REPORT_INSET, and the track
# starts half a TRACK_INSET past the mark and runs to row.x + row.width -
# REPORT_INSET. That is row.x + 52 to row.x + row.width - 24 (scene.rs, glyph_for
# and track, the `is_quick` branches).
#
# The application-mixer rows borrow this too. Those are plated two-line sliders
# with their own geometry — their track runs row.x + 48 to row.x + row.width - 44,
# under the words rather than beside them — but every mixer step only needs a
# point somewhere on the track rather than a known fraction of it, and everything
# this yields between 0% and 100% lands inside theirs.
track_x() { # row_x row_width percent
    local start=$(($1 + REPORT_INSET + QUICK_ICON_WIDTH + TRACK_INSET / 2))
    local end=$(($1 + $2 - REPORT_INSET))
    echo $((start + (end - start) * $3 / 100))
}

# An application-mixer row's mute: the shell's circular glyph control, at the
# row's trailing edge and centred against the whole two-line block (scene.rs,
# `Layout::mute`). It used to be the leading badge, which is now the program's
# own picture and answers nothing at all.
mute_x() { # row_x row_width
    echo $(($1 + $2 - TRACK_INSET - CONTROL_SIZE / 2))
}
mute_box() { # row_x row_width row_top
    echo "$(($1 + $2 - TRACK_INSET - CONTROL_SIZE)) \
$(($3 + (ROW_HEIGHT - CONTROL_SIZE) / 2)) $CONTROL_SIZE $CONTROL_SIZE"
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
# The scan control's own centre. It is held off the trailing edge by the inset
# every plated row keeps, which it did not used to be — `wifi_scan_action` says
# so itself: "It used to sit flush against it, alone among them in touching the
# side of the panel." This kept aiming at where it was flush, which is its right
# edge now: a press twelve pixels out, landing on the boundary pixel of a
# twenty-four pixel circle and missing. Both scan controls have been pressed and
# neither has started a scan for it.
RESCAN_X=$((CONTENT_X + CONTENT_W - TRACK_INSET - CONTROL_SIZE / 2))
rescan_y() { echo $(($1 + HEADING_HEIGHT / 2)); }
# The Bluetooth "Scan for devices" switch is a 44x24 switch on a full-width row.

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

# ---------------------------------------------------------------------------
# Content
#
# Coordinates derived from layout constants alone follow the constants but not
# what is on the screen. The old sweep aimed step 34 at an application-mixer row
# while the pointer landed on the "Output devices" heading, because
# "Application Volumes" had no rows that run — and it aimed its password-modal
# steps at a network this machine already knows, which joins outright and never
# asks anything, so the dialog it went on to drive was never there.
#
# The shell builds its rows out of what NetworkManager, BlueZ and the sound
# server report, so the same facts read here give the rows that will exist for
# THIS run. Where a list turns out to be empty, the step that would have
# pressed it is skipped with the reason rather than clicking where a row would
# have been.
# ---------------------------------------------------------------------------

# A device list's drawn height: DEVICE_HEIGHT each, ROW_GAP between, and a
# DEVICE_GAP frame on every list except the audio ones. Empty lists have no
# height at all and take no line, so they are simply not there.
devices_height() { # count audio?
    [ "$1" -gt 0 ] || {
        echo 0
        return
    }
    local total=$(($1 * DEVICE_HEIGHT + ($1 - 1) * ROW_GAP))
    [ "$2" -eq 1 ] || total=$((total + DEVICE_GAP * 2))
    echo "$total"
}

# A running cursor down an open section's rows, so each block's top is stated
# once, in the order the model builds them, instead of being re-derived by hand.
SEC_Y=0
SEC_TOP=0
SEC_HEIGHTS=""
sec_reset() {
    SEC_Y=$DETAIL_TOP
    SEC_HEIGHTS=""
}
# Leaves this block's top in SEC_TOP and steps past it. Deliberately not a
# command substitution: the cursor and the height list it keeps are the point,
# and a subshell would throw both away.
sec_take() { # height
    SEC_TOP=$SEC_Y
    # A list with nothing in it is drawn at no height and takes no line at all,
    # so it moves nothing below it and adds nothing to the panel.
    if [ "$1" -gt 0 ]; then
        SEC_Y=$((SEC_Y + $1 + ROW_GAP))
        SEC_HEIGHTS="$SEC_HEIGHTS $1"
    fi
}

# --- what this machine will make the panel show -----------------------------

WIRED_PRESENT=0
WIRED_UP=0
WIRELESS_PRESENT=0
WIRED_PROFILES=0
WIFI_KNOWN=0
WIFI_AVAILABLE=0
WIFI_TARGET_SSID=""
WIFI_TARGET_INDEX=-1
BT_CONNECTED=0
BT_PAIRED=0
SINKS=0
SOURCES=0
STREAMS=0
# A desktop has no backlight, and the shell knows: `can_act` refuses a
# Brightness slider whose value is None (model.rs:319-327), so the row is drawn
# inert and answers nothing. Pressing it and calling the silence a failure is
# blaming the shell for the hardware.
BACKLIGHT_PRESENT=0
[ -n "$(ls /sys/class/backlight 2>/dev/null)" ] && BACKLIGHT_PRESENT=1

discover_content() {
    if [ "$HAVE_NMCLI" -eq 1 ]; then
        nmcli -t -f DEVICE,TYPE device 2>/dev/null | grep -q ':ethernet$' && WIRED_PRESENT=1
        nmcli -t -f TYPE,STATE device 2>/dev/null | grep -q '^ethernet:connected$' && WIRED_UP=1
        nmcli -t -f DEVICE,TYPE device 2>/dev/null | grep -q ':wifi$' && WIRELESS_PRESENT=1
        WIRED_PROFILES=$(nmcli -t -f NAME,TYPE connection show 2>/dev/null |
            grep -c ':802-3-ethernet$')

        # The shell's "known networks" group is the networks in range that this
        # machine has a profile for, joined one at the top. Everything else is
        # the "Available networks" list underneath — and only a network in that
        # list, secured and not known, opens the password question when its
        # Connect pill is pressed. Anything else joins silently, which is what
        # made the old sweep drive a dialog that had never opened.
        local known_file="$OUT/.known-ssids" visible_file="$OUT/.visible-ssids"
        known_wifi_ssids >"$known_file"
        visible_wifi >"$visible_file"
        WIFI_KNOWN=$(cut -f1 "$visible_file" | grep -Fxf "$known_file" 2>/dev/null | grep -c .)
        WIFI_AVAILABLE=$(($(grep -c . "$visible_file") - WIFI_KNOWN))

        # The first secured network in the available group, and its position in
        # that group, because that is what a step has to aim at.
        local index=0 ssid security
        while IFS=$'\t' read -r ssid security; do
            [ -n "$ssid" ] || continue
            grep -qFx "$ssid" "$known_file" 2>/dev/null && continue
            if [ -z "$WIFI_TARGET_SSID" ] && [ -n "$security" ] &&
                [ "$security" != '--' ]; then
                WIFI_TARGET_SSID=$ssid
                WIFI_TARGET_INDEX=$index
            fi
            index=$((index + 1))
        done <"$visible_file"
    fi

    if [ "$HAVE_BLUETOOTHCTL" -eq 1 ]; then
        BT_CONNECTED=$(bluetoothctl devices Connected 2>/dev/null | grep -c '^Device ')
        BT_PAIRED=$(bluetoothctl devices Paired 2>/dev/null | grep -c '^Device ')
        # The panel's "Paired" group holds what is paired but not connected.
        BT_PAIRED=$((BT_PAIRED - BT_CONNECTED))
        [ "$BT_PAIRED" -lt 0 ] && BT_PAIRED=0
    fi

    SINKS=$(sink_count)
    SOURCES=$(source_count)
    STREAMS=$(sink_input_count)
}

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
SKIPPED=0
BLOCKED=0
PASSED=0
FAILED=0
FINDINGS=0
CHECKS_RUN=0
# The final table is built as the run goes, so it can be printed by a report
# that never has to remember the internals of any single check.
TABLE="$OUT/.table"
: >"$TABLE"
FINDINGS_FILE="$OUT/.findings"
: >"$FINDINGS_FILE"

# Frames are captured as binary PPM, which needs no decoder, and the PNG the
# report links to is written from that same capture — one grim call, so the
# picture a reader looks at is exactly the picture every assertion was made
# against. The PPMs are large and transient; only two live at a time, plus
# whatever a check explicitly keeps to compare a later frame with.
FRAME_A="$OUT/.frame-a.ppm"
FRAME_B="$OUT/.frame-b.ppm"
CURRENT_FRAME="$FRAME_A"
PREVIOUS_FRAME=""

probe() { python3 "$PROBE" "$@"; }

# Sets a frame aside under a name, so a later step can be compared with it —
# "opening revealed rows, closing removed them" is a claim about two frames
# that are many steps apart.
keep_frame() { # name
    [ -f "$CURRENT_FRAME" ] && cp "$CURRENT_FRAME" "$OUT/.keep-$1.ppm"
}
kept_frame() { printf '%s' "$OUT/.keep-$1.ppm"; }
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
# A cursor is drawn from its hotspot, and almost every shape draws down and
# right of it. Half a cursor up and left plus one down and right covers them
# without swallowing the control underneath: an earlier version masked a 72px
# box around the pointer, which hid the whole of a 38px badge and made every
# badge hover read as "only the cursor moved" even as the badge lit up.
CURSOR_SIZE=${XCURSOR_SIZE:-24}
MASK_BEFORE=$((CURSOR_SIZE / 2))
MASK_AFTER=$CURSOR_SIZE
POINTER_X=$((SCREEN_W / 2))
POINTER_Y=$((SCREEN_H / 2))

# The box the cursor could have been drawn in, as `x,y,w,h` for the probe.
cursor_mask() { # x y
    printf '%d,%d,%d,%d' \
        "$(($1 - MASK_BEFORE))" "$(($2 - MASK_BEFORE))" \
        "$((MASK_BEFORE + MASK_AFTER))" "$((MASK_BEFORE + MASK_AFTER))"
}

record() { printf '%s\n' "$1" | tee -a "$REPORT"; }

# ---------------------------------------------------------------------------
# Assertions
#
# The point of this harness is no longer "did anything change". Each of these
# states what it expected before it looks, prints what it actually found, and
# leaves a row in the final table. A failure that does not name both is not a
# failure anyone can act on.
# ---------------------------------------------------------------------------

STEP_LABEL="(before the first step)"

table_row() { # verdict label expected actual
    printf '%s\t%s\t%s\t%s\t%s\n' "$STEP_LABEL" "$1" "$2" "$3" "$4" >>"$TABLE"
}

# Once the shell is gone every check is being made against a screen with
# nothing on it, and reporting fifty of those as failures buries the one thing
# that actually broke. Each check says so and stops instead.
check_blocked() { # label
    [ "$PANEL_GONE" -eq 1 ] || return 1
    BLOCKED=$((BLOCKED + 1))
    record "$(printf '    ....  %-40s %s' "$1" \
        "not checked: the shell stopped running at step $PANEL_GONE_AT")"
    table_row '....' "$1" '-' "not checked: the shell went at step $PANEL_GONE_AT"
    return 0
}

pass() { # label expected actual
    check_blocked "$1" && return 0
    PASSED=$((PASSED + 1))
    CHECKS_RUN=$((CHECKS_RUN + 1))
    record "$(printf '    PASS  %-40s expected %s | actual %s' "$1" "$2" "$3")"
    table_row PASS "$1" "$2" "$3"
}

flunk() { # label expected actual
    check_blocked "$1" && return 1
    FAILED=$((FAILED + 1))
    CHECKS_RUN=$((CHECKS_RUN + 1))
    record "$(printf '    FAIL  %-40s expected %s | actual %s' "$1" "$2" "$3")"
    table_row FAIL "$1" "$2" "$3"
}

# A check that could not be made, which is not the same as one that failed.
# An empty list has nothing to click, and blind-clicking where a row would have
# been is how the old sweep reported pressing the "Output devices" heading as a
# working application-mixer row.
undecided() { # label expected reason
    check_blocked "$1" && return 0
    CHECKS_RUN=$((CHECKS_RUN + 1))
    SKIPPED=$((SKIPPED + 1))
    record "$(printf '    SKIP  %-40s expected %s | %s' "$1" "$2" "$3")"
    table_row SKIP "$1" "$2" "$3"
}

# Something true that is neither a pass nor a failure, and that a person has to
# decide about. Reported in its own section rather than folded into either
# column, because burying a design question among ninety passes hides it.
finding() { # label what
    FINDINGS=$((FINDINGS + 1))
    record "$(printf '    NOTE  %-40s %s' "$1" "$2")"
    printf '%s\t%s\t%s\n' "$STEP_LABEL" "$1" "$2" >>"$FINDINGS_FILE"
    table_row NOTE "$1" "-" "$2"
}

# The colour a box is painted in, against the role the theme says it should be.
# The box's dominant colour is what a fill reads as: a badge holds a glyph and
# a row holds text, so an average would be a colour the screen never contained.
expect_colour() { # label role x y [w h] [palette]
    local label=$1 role=$2 x=$3 y=$4 w=${5:-14} h=${6:-14} table=${7:-$PALETTE_FILL}
    local wanted
    eval "wanted=\${COLOR_$role:-}"
    if [ -z "$wanted" ]; then
        undecided "$label" "$role" "the theme in force states no \`$role\` colour"
        return 1
    fi
    local answer
    answer=$(probe classify "$CURRENT_FRAME" "$x" "$y" "$w" "$h" \
        --palette "$table" --expect "$role" --tolerance "$COLOUR_TOLERANCE" 2>&1)
    local actual nearest delta verdict
    actual=$(printf '%s' "$answer" | sed -n 's/^actual=\([0-9a-f]*\).*/\1/p')
    nearest=$(printf '%s' "$answer" | sed -n 's/.*nearest=\([a-z_]*\).*/\1/p' | head -1)
    delta=$(printf '%s' "$answer" | sed -n 's/.*expected_delta=\([0-9]*\).*/\1/p')
    verdict=$(printf '%s' "$answer" | sed -n 's/^verdict=\(.*\)/\1/p')
    if [ "$verdict" = match ]; then
        pass "$label" "$role #$wanted" "#$actual at ${x},${y} (off by ${delta:-0})"
        return 0
    fi
    flunk "$label" "$role #$wanted at ${x},${y}" \
        "#${actual:-?} — nearest role is ${nearest:-none}, off by ${delta:-?}"
    return 1
}

# Where a role is legitimately one of several — a badge that may be lit or
# hovered depending on where the pointer was left — this says so rather than
# picking one and calling the others a failure.
expect_colour_among() { # label x y w h role...
    local label=$1 x=$2 y=$3 w=$4 h=$5
    shift 5
    local table
    table=$(palette_of "$@")
    local answer actual nearest delta
    answer=$(probe classify "$CURRENT_FRAME" "$x" "$y" "$w" "$h" --palette "$table" 2>&1)
    actual=$(printf '%s' "$answer" | sed -n 's/^actual=\([0-9a-f]*\).*/\1/p')
    nearest=$(printf '%s' "$answer" | sed -n 's/.*nearest=\([a-z_]*\).*/\1/p' | head -1)
    delta=$(printf '%s' "$answer" | sed -n 's/.*delta=\([0-9]*\).*/\1/p' | head -1)
    if [ -n "$delta" ] && [ "$delta" -le "$COLOUR_TOLERANCE" ]; then
        pass "$label" "one of: $*" "$nearest #$actual at ${x},${y}"
        printf '%s' "$nearest"
        return 0
    fi
    flunk "$label" "one of: $*" "#${actual:-?} at ${x},${y}, matching none of them"
    return 1
}

# A plain fact against a plain fact — a machine state, a count, a name.
expect_value() { # label expected actual
    if [ "$2" = "$3" ]; then
        pass "$1" "$2" "$3"
        return 0
    fi
    flunk "$1" "$2" "$3"
    return 1
}

expect_at_least() { # label minimum actual
    if [ -n "$3" ] && [ "$3" -ge "$2" ] 2>/dev/null; then
        pass "$1" "at least $2" "$3"
        return 0
    fi
    flunk "$1" "at least $2" "${3:-nothing}"
    return 1
}

expect_changed() { # label region-x region-y region-w region-h
    local answer
    answer=$(frame_diff)
    case "$answer" in
        changed*)
            pass "$1" "the shell repaints" "$(diff_summary "$answer")"
            return 0
            ;;
    esac
    flunk "$1" "the shell repaints" "$(diff_summary "$answer")"
    return 1
}

expect_unchanged() { # label
    local answer
    answer=$(frame_diff)
    case "$answer" in
        changed*)
            flunk "$1" "nothing repaints" "$(diff_summary "$answer")"
            return 1
            ;;
    esac
    pass "$1" "nothing repaints" "$(diff_summary "$answer")"
    return 0
}

diff_summary() { # the probe's diff line
    set -- $1
    case "$1" in
        identical) printf 'the two frames are byte-identical' ;;
        cursor-only) printf 'only the pointer moved; the shell did not repaint' ;;
        changed) printf '%s pixels repainted, within %s,%s..%s,%s' "$2" "$3" "$4" "$5" "$6" ;;
        *) printf '%s' "$*" ;;
    esac
}

frame_diff() {
    [ -n "$PREVIOUS_FRAME" ] && [ -f "$PREVIOUS_FRAME" ] || {
        printf 'changed 0 0 0 0 0'
        return
    }
    probe diff "$PREVIOUS_FRAME" "$CURRENT_FRAME" \
        --mask "$(cursor_mask "$DIFF_FROM_X" "$DIFF_FROM_Y")" \
        --mask "$(cursor_mask "$POINTER_X" "$POINTER_Y")" 2>/dev/null
}

# The rows actually on the screen for this run, read off the panel rather than
# counted from a formula. A row plate is drawn in `row` on the panel's own
# floor, so a run-length scan down a column inside the content area IS the list
# of rows that exist — however many this machine's networks, devices and audio
# streams produced. This is what stops a step aiming at an application-mixer
# row that was never drawn.
row_bands() { # x y0 y1 [width]
    probe bands "$CURRENT_FRAME" "$1" "$2" "$3" \
        --width "${4:-6}" --minimum 8 --palette "$PALETTE_FILL" \
        --tolerance "$COLOUR_TOLERANCE" 2>/dev/null
}

# Only the bands that are a drawn surface, which is what "a row is here" means.
drawn_bands() { # x y0 y1 [width]
    row_bands "$@" | awk '$4 == "row" || $4 == "row_hover" || $4 == "accent" || $4 == "track"'
}

count_drawn_bands() { drawn_bands "$@" | grep -c . ; }

signature_of() { # x y w h
    probe signature "$CURRENT_FRAME" "$1" "$2" "$3" "$4" 2>/dev/null
}

# --- reading the panel off the screen ---------------------------------------
#
# The panel's height is the sum of everything it draws, so it is the cheapest
# assertion there is about content: a section that opened without revealing its
# rows leaves the panel the height it already was.

# Three columns, all clear of the avatar on the left of the header card. The
# nested compositor draws its cursor into the frame, and a cursor sitting on the
# probe column reads as the end of the panel — so the column nearest the pointer
# is left out and the furthest reading of the rest is taken.
# Columns to look down when asking how tall the panel is. Every one of them
# sits inside a card, and none in the six-pixel channel between the two: a
# column landing in that channel reads the seam between two surfaces, which
# belongs to no palette role, and the scan below stops at the first band that
# belongs to nothing. That is not a hypothetical. The set was 200, 300 and 370
# past the content's leading edge; the channel runs from 195 to 201; and the
# pointer-avoidance below disqualified the other two whenever the pointer was
# on the right-hand card. The one survivor read the seam, the scan stopped at
# the first row of cards, and a six-hundred-pixel panel measured a hundred and
# seventy-five. Three sections failed their height check for it, and the
# screenshots taken in the same breath show them drawn perfectly.
#
# Five rather than three, so the guard below can disqualify two and still leave
# a choice.
PANEL_PROBE_COLUMNS="$((CONTENT_X + 90)) $((CONTENT_X + 150)) $((CONTENT_X + 290)) \
$((CONTENT_X + 340)) $((CONTENT_X + 370))"

panel_bottom() {
    local column found="none" answer distance
    # The pointer is drawn into the frame, and its own pixels belong to no role,
    # so a column running through it stops the scan at the cursor. Columns near
    # it are left out — but never all of them: if the pointer disqualifies every
    # one, the furthest is used anyway, because a measurement taken through a
    # cursor is still better than no measurement at all, and returning "none"
    # here reads downstream as "the shell is gone".
    local usable="" furthest="" furthest_distance=-1
    for column in $PANEL_PROBE_COLUMNS; do
        distance=$((column - POINTER_X))
        [ "$distance" -lt 0 ] && distance=$((-distance))
        if [ "$distance" -gt "$furthest_distance" ]; then
            furthest_distance=$distance
            furthest=$column
        fi
        [ "$distance" -le 60 ] && continue
        usable="$usable $column"
    done
    [ -n "$usable" ] || usable="$furthest"
    for column in $usable; do
        answer=$(row_bands "$column" "$PANEL_Y" "$SCREEN_H" 1 |
            awk '$4 == "other" && $3 > 20 { exit } { last = $2 }
                 END { print (last == "" ? "none" : last) }')
        [ "$answer" = none ] && continue
        [ "$found" = none ] || [ "$answer" -gt "$found" ] && found=$answer
    done
    printf '%s' "$found"
}

panel_height_now() {
    local bottom
    bottom=$(panel_bottom)
    [ "$bottom" = none ] && {
        printf 'no panel on screen'
        return
    }
    printf '%d' $((bottom - PANEL_Y))
}

PANEL_HEIGHT_SLACK=4
expect_panel_height() { # label expected
    local actual gap
    actual=$(panel_height_now)
    case "$actual" in
        *[!0-9]*)
            flunk "$1" "$2 px tall" "$actual"
            return 1
            ;;
    esac
    gap=$((actual - $2))
    [ "$gap" -lt 0 ] && gap=$((-gap))
    # The panel's own edge is a blended hairline, so the reading moves by a
    # pixel either way. The smallest row this panel draws is 18 tall, so no
    # missing row can hide inside this.
    if [ "$gap" -le "$PANEL_HEIGHT_SLACK" ]; then
        pass "$1" "$2 px tall" "$actual px tall"
        return 0
    fi
    flunk "$1" "$2 px tall" "$actual px tall, out by $gap"
    return 1
}

expect_panel_gone() { # label
    expect_value "$1" 'no panel on screen' "$(panel_height_now)"
}

# The height scene.rs would give a panel holding these lines: the header card,
# a gap, everything the lines measure with a gap between each, and the padding
# under them — floored at 360 while nothing is open, and capped at
# PANEL_MAX_HEIGHT either way.
panel_height_for() { # open? line-height...
    local open=$1
    shift
    local measured=0 count=0 height
    for height in "$@"; do
        [ "$height" -gt 0 ] || continue # an empty list takes no line at all
        measured=$((measured + height))
        count=$((count + 1))
    done
    [ "$count" -gt 1 ] && measured=$((measured + (count - 1) * ROW_GAP))
    local natural=$((HEADER_HEIGHT + ROW_GAP + measured + PANEL_PADDING * 2))
    [ "$open" -eq 0 ] && [ "$natural" -lt "$PANEL_MIN_HEIGHT" ] && natural=$PANEL_MIN_HEIGHT
    [ "$natural" -gt "$PANEL_MAX_HEIGHT" ] && natural=$PANEL_MAX_HEIGHT
    echo "$natural"
}

# The top block's lines, which every section's height is measured on top of.
top_line_heights() {
    local index
    for index in $(seq 0 "$LAST_TOP_LINE"); do printf '%s ' "$ROW_HEIGHT"; done
}

# --- probing a card ---------------------------------------------------------
#
# Both boxes are placed where nothing but the surface itself is ever drawn: the
# badge above its own mark, the card in the strip above its title. Probing the
# middle of either would be probing a glyph.

badge_probe() { # row_x line -> "x y w h"
    printf '%d %d 14 5' $(($1 + 18)) $(($(line_top "$2") + 11))
}
plate_probe() { # row_x line -> "x y w h"
    printf '%d %d 40 5' $(($1 + 120)) $(($(line_top "$2") + 3))
}
expect_badge() { # label role row_x line
    expect_colour "$1" "$2" $(badge_probe "$3" "$4")
}
expect_plate() { # label role row_x line
    expect_colour "$1" "$2" $(plate_probe "$3" "$4")
}

# --- probing a list entry ---------------------------------------------------
#
# "Opening reveals the rows the section holds" is a claim about specific rows
# at specific places, so it is asserted one row at a time: entry N is a drawn
# card, and the entry after the last one is the panel's own floor.

entry_probe() { # entry_top -> "x y w h"
    printf '%d %d 40 5' $((CONTENT_X + 120)) $(($1 + 3))
}
expect_entry() { # label role entry_top
    expect_colour "$1" "$2" $(entry_probe "$3")
}

# A list entry's trailing capsule, probed along its top strip. Its word is
# drawn over it in `on_accent`, and in most themes `on_accent` is the panel's
# own floor — so a box across the middle of a hovered pill can read as the
# panel and report a lit control as dead. The capsule's top four rows carry no
# text at all.
pill_probe() { # pill_x entry_top -> "x y w h"
    printf '%d %d 40 4' $(($1 - 20)) $(($2 + 12))
}

# Which entry in a list is one a press can actually do something with. A device
# that is already the default carries the word "Active" and no capsule at all
# (scene.rs:419-435), so pressing it asks for nothing and nothing changes —
# which is exactly how the old sweep "pressed" an input device and then blamed
# the shell for the silence. A resting capsule is the panel's own floor sunk
# into the entry card, so finding one is finding a pressable row.
entry_with_action() { # list_top count audio? pill_x
    local index=0 top role
    while [ "$index" -lt "$2" ]; do
        if [ "$3" -eq 1 ]; then
            top=$(audio_entry_top "$1" "$index")
        else
            top=$(entry_top "$1" "$index")
        fi
        inside_panel $((top + DEVICE_HEIGHT)) || break
        # The entry itself has to be drawn, or the "capsule" found in it is
        # just the panel showing through where no row is.
        role=$(probe classify "$CURRENT_FRAME" $(entry_probe "$top") \
            --palette "$(palette_of panel row row_hover)" 2>/dev/null |
            sed -n 's/.*nearest=\([a-z_]*\).*/\1/p' | head -1)
        [ "$role" = row ] || { index=$((index + 1)); continue; }
        role=$(probe classify "$CURRENT_FRAME" $(pill_probe "$4" "$top") \
            --palette "$(palette_of panel row row_hover accent danger)" 2>/dev/null |
            sed -n 's/.*nearest=\([a-z_]*\).*/\1/p' | head -1)
        if [ "$role" = panel ]; then
            printf '%s' "$index"
            return 0
        fi
        index=$((index + 1))
    done
    return 1
}

# The top of entry N in a list whose block starts at $1. A non-audio list is
# inset by DEVICE_GAP; an audio list is not.
entry_top() { echo $(($1 + DEVICE_GAP + $2 * (DEVICE_HEIGHT + ROW_GAP))); }
audio_entry_top() { echo $(($1 + $2 * (DEVICE_HEIGHT + ROW_GAP))); }

# Nothing may be painted in the panel's own bottom padding. An open section
# clips its rows to the detail viewport on purpose, so a row cut at that edge
# is intended — a surface painted PAST it is a row the shell left hanging
# outside the region that owns it.
# How much of one role is present anywhere in a box, for the marks that are
# drawn OVER a surface rather than as one.
expect_ink() { # label role x y w h at-least
    local wanted
    eval "wanted=\${COLOR_$2:-}"
    if [ -z "$wanted" ]; then
        undecided "$1" "$2" "the theme in force states no \`$2\` colour"
        return 1
    fi
    local answer matched total
    answer=$(probe contains "$CURRENT_FRAME" "$3" "$4" "$5" "$6" \
        --colour "$wanted" --tolerance 24 --at-least "$7" 2>&1)
    matched=${answer%% *}
    total=${answer##* }
    if [ -n "$matched" ] && [ "$matched" -ge "$7" ] 2>/dev/null; then
        pass "$1" "at least $7 pixels of $2 (#$wanted)" "$matched of $total"
        return 0
    fi
    flunk "$1" "at least $7 pixels of $2 (#$wanted)" "${matched:-0} of ${total:-0}"
    return 1
}

expect_padding_clear() { # label
    local bottom
    bottom=$(panel_bottom)
    if [ "$bottom" = none ]; then
        undecided "$1" 'clear padding' 'there is no panel on screen to measure'
        return
    fi
    local spilled
    spilled=$(count_drawn_bands $((CONTENT_X + 120)) \
        $((bottom - PANEL_PADDING + 2)) $((bottom - 1)) 40)
    expect_value "$1" '0 surfaces painted in the panel padding' \
        "$spilled surfaces painted in the panel padding"
}

# The opposite of `expect_entry`: no card of any kind is painted here. Used for
# the row after a list's last one, which may be the panel's own floor or, when
# the list runs past the bottom of the panel, whatever is behind the panel —
# and neither of those is a row.
expect_no_card() { # label entry_top
    local answer actual delta
    answer=$(probe classify "$CURRENT_FRAME" $((CONTENT_X + 120)) $(($2 + 3)) 40 5 \
        --palette "$(palette_of row row_hover)" 2>&1)
    actual=$(printf '%s' "$answer" | sed -n 's/^actual=\([0-9a-f]*\).*/\1/p')
    delta=$(printf '%s' "$answer" | sed -n 's/.*delta=\([0-9]*\).*/\1/p' | head -1)
    if [ -n "$delta" ] && [ "$delta" -gt "$COLOUR_TOLERANCE" ]; then
        pass "$1" 'no row is drawn here' "#$actual, which is no row tone"
        return 0
    fi
    flunk "$1" 'no row is drawn here' "#${actual:-?} — a row is still drawn at y=$2"
    return 1
}

# The bottom edge of the region an open section draws into. Everything below it
# inside the panel is the panel's own padding.
detail_viewport_bottom() {
    local bottom
    bottom=$(panel_bottom)
    [ "$bottom" = none ] && {
        printf '0'
        return
    }
    printf '%d' $((bottom - PANEL_PADDING))
}

# A digest of everything an open section is showing, so two moments can be
# compared exactly — which is what "it came back to the top" means.
detail_signature() {
    local bottom
    bottom=$(detail_viewport_bottom)
    [ "$bottom" -gt "$DETAIL_TOP" ] || {
        printf 'nothing'
        return
    }
    signature_of "$CONTENT_X" "$DETAIL_TOP" "$CONTENT_W" $((bottom - DETAIL_TOP))
}

# Captures a fresh frame without writing a step into the report. Used where a
# check has to wait for the machine rather than for the shell — a scan running
# itself out, an adapter powering up.
recapture() {
    local frame="$FRAME_A"
    [ "$CURRENT_FRAME" = "$FRAME_A" ] && frame="$FRAME_B"
    nested grim -t ppm "$frame" 2>>"$OUT/grim.err" || return 1
    PREVIOUS_FRAME="$CURRENT_FRAME"
    CURRENT_FRAME="$frame"
}

# Re-reads the screen until a box wears the role it is waiting for, or until
# the time is up. Returns the role it settled on either way, so the caller can
# report what it actually found.
wait_for_role() { # role x y w h seconds
    local wanted=$1 x=$2 y=$3 w=$4 h=$5 limit=$6 elapsed=0 answer nearest
    while :; do
        answer=$(probe classify "$CURRENT_FRAME" "$x" "$y" "$w" "$h" \
            --palette "$PALETTE_FILL" --tolerance "$COLOUR_TOLERANCE" 2>&1)
        nearest=$(printf '%s' "$answer" | sed -n 's/.*nearest=\([a-z_]*\).*/\1/p' | head -1)
        [ "$nearest" = "$wanted" ] && break
        elapsed=$((elapsed + 1))
        [ "$elapsed" -ge "$limit" ] && break
        sleep 1
        recapture || break
    done
    printf '%s' "$nearest"
}

# --- pressing only what is actually there -----------------------------------
#
# A press outside the panel dismisses the shell, and everything after it is
# then aimed at an empty screen. That is not a hypothetical: the first run of
# this rewrite pressed an application-mixer row whose coordinate lay 90px below
# the bottom of the panel, the shell went away, and sixty-nine steps reported
# themselves blocked. So no press is sent until its target is known to be on
# the panel, and a target that is not says so instead.

inside_panel() { # y
    local bottom
    bottom=$(panel_bottom)
    [ "$bottom" = none ] && return 1
    [ "$1" -ge "$PANEL_Y" ] && [ "$1" -lt "$bottom" ]
}

press_guarded() { # step-name marks settle x y [expect]
    if ! inside_panel "$5"; then
        skip_step "$1" \
            "y=$5 is not on the panel, and a press there would dismiss the shell"
        return 1
    fi
    step "$1" "${6:-change}" "$2" "$3" -- "move $4 $5" "click left"
}

# The bottom-most APPLICATION LEVEL an open section is drawing, found by the
# shape one makes rather than by arithmetic. Those rows are the only plated
# sliders in the panel: a plate, then an 8px rail drawn straight across it 33
# pixels down, which is where `Layout::app_lines` puts the lower of its two
# lines. Nothing else looks like that — a device entry is one unbroken 48, and
# the quick levels above are plateless, so the band over THEIR rail is the
# panel's own floor rather than a row's plate. That is what picks a stream out
# of a scrolled mixer without knowing how far it scrolled.
#
# It reads the column 120 in from the row's left edge, which is inside the
# track and inside the words above it. The rail is matched by its height and by
# what is over it rather than by its colour: a level whose fill has already
# reached this column paints its rail in the accent and one that has not paints
# it in the outline tone, and both are the same rail. A knob parked across this
# exact column would still break the run — it does that for about five percent
# of the possible levels — and when it does the mixer steps skip rather than
# aim at a row that was never found.
SLIDER_RAIL_DROP=33   # scene.rs: APP_NAME_LINE + APP_LINE_GAP + (APP_TRACK_LINE - TRACK_HEIGHT)/2, off the row's top
SLIDER_RAIL_HEIGHT=8  # scene.rs: TRACK_HEIGHT
lowest_slider_row() { # viewport_bottom
    row_bands $((CONTENT_X + 120)) "$DETAIL_TOP" "$1" 40 |
        awk -v drop="$SLIDER_RAIL_DROP" -v rail="$SLIDER_RAIL_HEIGHT" '
            { top[NR] = $1; height[NR] = $3; role[NR] = $4 }
            END {
                for (row = 2; row <= NR; row++)
                    # One pixel either way: the seam between a plate and the
                    # rail on it is antialiased, and which side of it the scan
                    # lands on is not a fact about the layout.
                    if (height[row] >= rail - 1 && height[row] <= rail + 1 &&
                        (role[row - 1] == "row" || role[row - 1] == "row_hover"))
                        found = top[row] - drop
                if (found != "") print found
            }'
}

# The bottom-most full row the open section is drawing. After a section has
# been scrolled to its end this is the last row it holds, whatever the machine
# happened to put there — which is how a step reaches a list's tail without
# assuming how long the list is.
lowest_detail_row() {
    local bottom
    bottom=$(detail_viewport_bottom)
    [ "$bottom" -gt "$DETAIL_TOP" ] || return 1
    # Only a full-height row: a device entry is DEVICE_HEIGHT tall and a
    # control row is ROW_HEIGHT, and pressing the badge of an entry does
    # nothing at all, so picking the shorter one by accident looks exactly
    # like a control that does not answer.
    drawn_bands $((CONTENT_X + 120)) "$DETAIL_TOP" "$bottom" 40 |
        awk -v least=$((ROW_HEIGHT - 6)) '$3 >= least { top = $1; base = $2 }
             END { if (top != "") print top, base }'
}

# Gives a hover a moment to land before it is judged.
#
# A pointer move and the repaint that answers it are two different events, and
# on a busy machine the capture can fall between them. Waiting for the tone the
# check is about — rather than sleeping longer everywhere, or loosening the
# check — keeps a slow frame from reading as a control that does not light,
# and still fails in the time it takes to be sure.
settle_role() { # role x y w h [tries]
    local wanted=$1 tries=${6:-6} attempt=0 answer nearest
    while [ "$attempt" -lt "$tries" ]; do
        answer=$(probe classify "$CURRENT_FRAME" "$2" "$3" "$4" "$5" \
            --palette "$PALETTE_FILL" --tolerance "$COLOUR_TOLERANCE" 2>&1)
        nearest=$(printf '%s' "$answer" | sed -n 's/.*nearest=\([a-z_]*\).*/\1/p' | head -1)
        [ "$nearest" = "$wanted" ] && return 0
        attempt=$((attempt + 1))
        sleep 0.25
        recapture || return 1
    done
    return 1
}

# --- scrolling, held to one standard everywhere -----------------------------
#
# The requirement is that every scrollable region behaves the SAME way, so this
# asks the same four questions of each: does it move, does it stop at the end
# rather than running on, does it leave anything painted outside the panel, and
# does it come back to exactly where it started.
#
# A region short enough to fit answers "there was nothing to scroll", which is
# an answer, not a failure — the old sweep could not tell that apart from a
# scroll that was ignored.

# Keeps scrolling one way until the view stops changing, and answers with how
# many notches that took. Reaching the end is something to be OBSERVED, not a
# number to guess: a fixed twelve notches was not enough for a Wi-Fi list of
# seven networks, so the sweep reported a list that had merely not finished
# scrolling as one that would not stop, and every coordinate after it was
# measured against a view that had drifted.
scroll_until_still() { # notches-per-try region...
    local per=$1
    shift
    local region="$*" previous current tries=0
    previous=$(signature_of $region)
    while [ "$tries" -lt 24 ]; do
        inject "scroll $per"
        sleep 0.25
        recapture || break
        current=$(signature_of $region)
        tries=$((tries + 1))
        [ "$current" = "$previous" ] && break
        previous=$current
    done
    printf '%s' "$((tries * per))"
}

# Where an open section's rows sit, as a list of tops and heights. This is
# what "the view came back" has to be measured on: a pixel-exact digest of the
# Wi-Fi list also carries every signal-strength percentage in it, and those
# tick on their own while nothing is being scrolled at all.
detail_shape() { # viewport_bottom
    drawn_bands $((CONTENT_X + 120)) "$DETAIL_TOP" "$1" 40 |
        awk '{ printf "%s+%s ", $1, $3 }'
}

scroll_parity() { # name
    local name=$1 bottom region at_top at_end after_end back travelled

    bottom=$(detail_viewport_bottom)
    if [ "$bottom" -le "$DETAIL_TOP" ]; then
        undecided "$name scrolls the way every other section does" 'a region to scroll' \
            'no section was open to scroll'
        return
    fi
    # The region is fixed once, up front. Re-measuring it between scrolls would
    # let a one-pixel difference in the panel's own blended edge change the
    # digest, and then "it came back" would be a claim about the measurement
    # rather than about the shell.
    region="$CONTENT_X $DETAIL_TOP $CONTENT_W $((bottom - DETAIL_TOP))"

    # Two things have to be true before the starting point is recorded, or
    # "it came back" is a claim about neither the scroll nor the shell. The
    # view has to actually BE at the top — the Output section is reached
    # already scrolled down to its mixer — and nothing may be hovered, because
    # a scroll clears the pointer's hover (runtime.rs:2066-2074) and a lit row
    # in the first digest could never appear in the second.
    inject "move $PARK_X $PARK_Y"
    POINTER_X=$PARK_X
    POINTER_Y=$PARK_Y
    sleep 0.3
    recapture
    scroll_until_still -4 "$region" >/dev/null

    at_top=$(detail_shape "$bottom")
    step "$name-scroll-to-end" any plain 0.9 -- "scroll 6"
    travelled=$(scroll_until_still 4 "$region")
    at_end=$(detail_shape "$bottom")

    step "$name-scroll-past-end" any plain 0.8 -- "scroll 8"
    after_end=$(detail_shape "$bottom")

    if [ "$at_end" = "$at_top" ]; then
        undecided "$name reaches the end of its list" 'the view moves and then stops' \
            'this section fits in the panel, so there was nothing to scroll'
    else
        expect_value "$name stops at the end instead of running on" \
            "its rows stay at [ $at_end]" \
            "$([ "$at_end" = "$after_end" ] && echo "its rows stay at [ $at_end]" ||
                echo "they moved on, to [ $after_end]")"
    fi

    expect_padding_clear "$name paints nothing outside the panel while scrolled"

    step "$name-scroll-back-to-top" any plain 0.9 -- "scroll -6"
    scroll_until_still -4 "$region" >/dev/null
    back=$(detail_shape "$bottom")
    expect_value "$name comes back to exactly where it started" \
        "its rows back at [ $at_top]" \
        "$([ "$at_top" = "$back" ] && echo "its rows back at [ $at_top]" ||
            echo "they settled at [ $back] instead")"
}

# How far a probed pixel may sit from the theme's own value and still count as
# that role. Not zero: the panel is composited and the fills come back rounded,
# so an exact match would fail for a reason that has nothing to do with the
# shell. Far tighter than the gap between any two roles in a palette, so it can
# never turn one role into another — the report prints the measured distance
# beside every colour, and a distance creeping toward this is worth reading.
COLOUR_TOLERANCE=6

# Where the pointer was when the previous frame was captured, so a diff can
# discount the cursor at both ends of a move.
DIFF_FROM_X=$POINTER_X
DIFF_FROM_Y=$POINTER_Y

# step <name> <expect: change|any|cursor> <marks: plain|STATE> <settle> -- <commands...>
#
#   change   the step is meant to make the shell repaint; not repainting is a
#            failure and says so
#   any      the step may or may not repaint, and neither is wrong
#   cursor   the ONLY feedback this control gives is the pointer's shape. A
#            screenshot cannot show that, so the step is recorded as not
#            observable here instead of being reported as a suspect miss. Nine
#            of these used to be counted as failures of the shell; they were
#            failures of the harness's eyesight.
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
        STEP_LABEL="$label"
        BLOCKED=$((BLOCKED + 1))
        record "$(printf '%-34s %-8s %-12s%s' "$label" blocked - \
            "the shell was no longer running (it went at step $PANEL_GONE_AT)")"
        return 0
    fi

    STEP_LABEL="$label"
    # When this step began, on the wall clock, so the sampler running beside it
    # can be sliced by step afterwards. One line, appended: measuring must not
    # be able to change what the step below does or how long it takes.
    printf '%s\t%s\n' "$(date +%s.%N)" "$label" >>"$COST_TIMELINE" 2>/dev/null

    local before_err
    before_err=$(wc -l <"$OUT/wayface.err")

    # Where the pointer was when the previous frame was captured, so the diff
    # can discount the cursor at both ends of the move this step makes.
    DIFF_FROM_X=$POINTER_X
    DIFF_FROM_Y=$POINTER_Y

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

    # One capture serves both the assertion and the picture: the PPM is what
    # every probe reads, and the PNG the report links to is written from those
    # exact bytes. Capturing twice would mean asserting against a frame nobody
    # can look at.
    local shot="$OUT/$label.png"
    local frame="$FRAME_A"
    [ "$CURRENT_FRAME" = "$FRAME_A" ] && frame="$FRAME_B"
    if ! nested grim -t ppm "$frame" 2>>"$OUT/grim.err"; then
        FAILED=$((FAILED + 1))
        record "$(printf '%-34s %-8s %-12s%s' "$label" FAILED - 'grim could not capture the nested output')"
        return 0
    fi
    PREVIOUS_FRAME="$CURRENT_FRAME"
    CURRENT_FRAME="$frame"
    probe topng "$frame" "$shot" 2>>"$OUT/grim.err"

    local notes=""
    [ "$marks" = STATE ] && notes=" [CHANGES-STATE]"

    # Three outcomes, not two: the frame is identical, only the cursor moved,
    # or the shell really repainted something.
    local diff screen=changed
    diff=$(frame_diff)
    case "$diff" in
        identical*) screen="NO CHANGE" ;;
        cursor-only*) screen="cursor only" ;;
        *) screen=changed ;;
    esac

    # A frame that is one flat colour means the surface never painted.
    [ "$(probe uniform "$frame" 2>/dev/null)" = flat ] &&
        notes="$notes [the frame is a single flat colour]"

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
            flunk 'the shell stays running' 'a live shell' \
                "it was killed by signal $((status - 128))"
        elif [ "$status" -ne 0 ]; then
            notes="$notes [the shell exited with status $status]"
            flunk 'the shell stays running' 'a live shell' "it exited with status $status"
        else
            notes="$notes [the shell exited]"
        fi
    fi

    local verdict=ok
    case "$expect" in
        change)
            if [ "$screen" != changed ]; then
                verdict=FAILED
                notes="$notes [expected the shell to repaint; $(diff_summary "$diff")]"
                FAILED=$((FAILED + 1))
                table_row FAIL "the shell repaints" "a repaint" "$(diff_summary "$diff")"
            else
                PASSED=$((PASSED + 1))
                table_row PASS "the shell repaints" "a repaint" "$(diff_summary "$diff")"
            fi
            CHECKS_RUN=$((CHECKS_RUN + 1))
            ;;
        cursor)
            # The pointer's shape is the whole of this control's feedback, and
            # grim does not capture what the shape was. Saying so is honest;
            # calling it a suspect miss is what the old sweep did nine times.
            verdict='n/a'
            notes="$notes [cursor-only feedback, not observable here]"
            table_row NOTE "cursor-only feedback" "a pointer shape" "not observable in a capture"
            ;;
        *)
            [ -n "$notes" ] && verdict=note
            ;;
    esac
    [ -n "$notes" ] && [ "$verdict" = ok ] && verdict=note

    record "$(printf '%-34s %-8s %-12s%s' "$label" "$verdict" "$screen" "$notes")"
}

# Records a step that was never run, so the numbering stays honest.
skip_step() {
    STEP_INDEX=$((STEP_INDEX + 1))
    SKIPPED=$((SKIPPED + 1))
    record "$(printf '%02d-%-31s %-8s %-12s%s' "$STEP_INDEX" "$1" skipped - "$2")"
}

# The cost of every step, sampled beside it rather than around it.
#
# One sampler for the whole run, and the timeline above says which step each
# reading belongs to. The alternative — starting and stopping a sampler per step
# — would put a process spawn inside the very measurement it is taking, and this
# sweep has over a hundred steps.
cost_sampling_start() {
    [ -z "$COST_PID" ] || return 0
    : >"$COST_TIMELINE"
    python3 "$REPO/scripts/sample-proc.py" "$WAYFACE_BIN" "$ROOT/run" \
        "$COST_SAMPLES" 3600 >/dev/null 2>&1 &
    COST_PID=$!
}

open_panel() {
    cost_sampling_start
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
    # The PPM is kept here as well as the PNG: --render-check is also how the
    # layout of a section is read off a real screen before a scenario is
    # trusted to aim at it, and that reading is done with the probe.
    shot() {
        nested grim -t ppm "$OUT/$1.ppm" 2>>"$OUT/grim.err"
        probe topng "$OUT/$1.ppm" "$OUT/$1.png" 2>>"$OUT/grim.err"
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

    # The rescan control at rest, which no other frame catches: opening the
    # section starts a scan, and a running scan is the one state this control
    # fills in. Taken here rather than after the modal steps, because those
    # leave the adapter off and a control centre with Wi-Fi off draws no
    # "Available networks" heading to photograph. Waiting the burst out
    # (SCAN_BURST, 25s in runtime.rs) also settles the list the modal step
    # below then aims into.
    inject "move $PARK_X $PARK_Y"
    sleep 28
    shot render-4-wifi-rescan-at-rest

    # The password modal, which is also where the keyboard questions live.
    inject "move $PILL_X $(list_entry_y "$HEADING_AFTER_INFO" 0)"
    sleep 0.3
    inject "click left"
    sleep 5
    shot render-5-password-modal

    # --- the three steps that reported NO CHANGE in the last sweep ----------
    #
    # Typing and the reveal control. Each is captured on its own so the answer
    # is visible rather than argued: if the field fills, the injector delivers
    # keys and the shell accepts them.
    inject "move $MODAL_FIELD_X $MODAL_FIELD_MID"
    sleep 0.3
    inject "click left"
    sleep 0.6
    shot render-6-modal-field-focused

    inject "type Sweep-Test_2026"
    sleep 1.0
    shot render-7-modal-typed

    inject "move $MODAL_REVEAL_X $MODAL_FIELD_MID"
    sleep 0.5
    shot render-8-modal-reveal-hover

    inject "click left"
    sleep 1.0
    shot render-9-modal-revealed

    inject "click left"
    sleep 1.0
    shot render-10-modal-hidden-again

    # Leave the machine as it was found: abandon the question, close the panel.
    inject "move $MODAL_CANCEL_X $MODAL_ANSWERS_Y"
    sleep 0.3
    inject "click left"
    sleep 1.5
    shot render-11-modal-cancelled
    inject "key escape"
    sleep 1.0
    shot render-12-panel-closed

    # --- the application mixer ---------------------------------------------
    #
    # The per-application levels are the panel's only two-line control — a
    # program's picture, its name over its own track, and the mute at the
    # trailing edge — and they live at the bottom of the Output section, which
    # is taller than the panel. So this opens that section and scrolls it to its
    # end, which is where the streams are. With nothing playing the shell draws
    # its "no application audio" card there instead, and that is worth a look
    # too.
    if [ "$AUDIO_PRESENT" -eq 1 ]; then
        open_panel
        inject "move $(body_x "$COL0_X") $(line_mid $LINE_AUDIO)"
        sleep 0.3
        inject "click left"
        sleep 2.5
        shot render-13-output-section-expanded
        # A notch at a time with the section's own settle between them. One
        # twelve-notch burst is coalesced into far less than twelve lines, and
        # the mixer is the last thing in the tallest section this panel has.
        local notch=0
        while [ "$notch" -lt 16 ]; do
            inject "scroll 2"
            sleep 0.25
            notch=$((notch + 1))
        done
        sleep 1.0
        shot render-14-application-volumes
        inject "key escape"
        sleep 1.0
    else
        printf '  %-28s %s\n' render-14-application-volumes \
            'skipped: no sound server, so the panel draws no audio section at all'
    fi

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
# The starting state
#
# The old sweep was not idempotent, and one run poisoned the next. Its step 72
# was called `bluetooth-toggle-on` but it only PRESSED the toggle: the previous
# run had left the adapter powered, so the press turned it OFF, which emptied
# the section, which put every later click outside a now-shorter panel, which
# dismissed the shell and blocked nineteen steps. The report blamed the
# coordinates.
#
# So: read the machine, drive it to a known value through its own tools, assert
# it arrived, and only then let the scenario press anything. Every step that
# sets state now drives TOWARD a value and asserts it got there, rather than
# flipping whatever it happened to find.
#
# What the machine was when this started is remembered and put back at the end,
# because a test that leaves the Bluetooth radio on is a test that changed the
# user's machine.
# ---------------------------------------------------------------------------

ENTRY_BLUETOOTH=""
ENTRY_WIFI=""
ENTRY_SINK=""
ENTRY_SOURCE=""
ENTRY_VOLUME=""
STATE_RESTORED=0

# Drives the adapter to a value and waits for it to arrive. bluetoothctl
# answers before BlueZ has finished, and a check made against the answer rather
# than against the adapter is a check of the wrong thing.
drive_bluetooth() { # on|off
    [ "$HAVE_BLUETOOTHCTL" -eq 1 ] || return 1
    [ "$(bluetooth_powered)" = "$1" ] && return 0
    bluetoothctl power "$1" >/dev/null 2>&1
    local _
    for _ in $(seq 1 40); do
        [ "$(bluetooth_powered)" = "$1" ] && return 0
        sleep 0.25
    done
    return 1
}

drive_wifi() { # on|off
    [ "$HAVE_NMCLI" -eq 1 ] || return 1
    [ "$(wifi_radio)" = "$1" ] && return 0
    nmcli radio wifi "$([ "$1" = on ] && echo on || echo off)" >/dev/null 2>&1
    local _
    for _ in $(seq 1 40); do
        [ "$(wifi_radio)" = "$1" ] && return 0
        sleep 0.25
    done
    return 1
}

# Waits for a machine fact to reach a value, then reports what it actually is.
# Used by every state assertion, so a slow adapter is never mistaken for a
# control that did nothing.
settle_to() { # reader expected seconds
    local reader=$1 wanted=$2 limit=${3:-6} elapsed=0
    while :; do
        [ "$("$reader")" = "$wanted" ] && break
        # Bash has no sub-second arithmetic, so this counts tenths.
        elapsed=$((elapsed + 1))
        [ "$elapsed" -ge $((limit * 10)) ] && break
        sleep 0.1
    done
    "$reader"
}

# Waits for a machine fact to stop being what it was, then reports it. The
# other direction — waiting for it to BECOME something — is `settle_to`, and
# using that one here returns instantly with the old value still in hand, which
# is how "pressing an input device makes it the default" reported a failure
# against a change that had simply not landed yet.
settle_from() { # reader was seconds
    local reader=$1 was=$2 limit=${3:-6} elapsed=0
    while :; do
        [ "$("$reader")" = "$was" ] || break
        elapsed=$((elapsed + 1))
        [ "$elapsed" -ge $((limit * 10)) ] && break
        sleep 0.1
    done
    "$reader"
}

# Where each of an open section's rows sits once it has been scrolled to its
# end. The shell scrolls by whole LINES and clamps at the last page that fills
# the viewport (scroll.rs:26-41), so this is arithmetic, not a guess — and it
# is the only way to press a row that only exists once the list has been
# scrolled down to it.
scrolled_tops() { # viewport_height height...
    python3 -c '
import sys

room = int(sys.argv[1])
heights = [int(value) for value in sys.argv[2:]]
GAP = 6
starts, y = [], 0
for height in heights:
    starts.append(y)
    y += height + GAP
total = y - GAP if heights else 0
# `last_page_first`: the first line whose own start is at or past the point
# where the tail of the list exactly fills the room there is for it.
offset = max(0, total - room)
first = 0
for index, start in enumerate(starts):
    if start >= offset:
        first = index
        break
for index in range(first, len(heights)):
    print(index, starts[index] - starts[first], heights[index])
' "$@"
}

# Every application stream the sound server is carrying, as "index mute" lines.
# Muting one is a machine fact, so it is checked as one rather than inferred
# from a repaint.
# Whether this machine's sound server will let a default be moved AT ALL.
#
# WirePlumber keeps its own preferred device and can re-assert it the instant
# anything else picks another, so `pactl set-default-source` is accepted and
# then quietly undone. A panel that asked correctly is then indistinguishable
# from one that did nothing — and reporting that as a broken control is the
# harness blaming the shell for the session's policy. So it is asked directly,
# with the same command the shell itself runs, and put back afterwards.
default_move_sticks() { # sink | source
    local reader setter list original other landed
    if [ "$1" = sink ]; then
        reader=default_sink
        setter=set-default-sink
        list=sinks
    else
        reader=default_source
        setter=set-default-source
        list=sources
    fi
    original=$("$reader")
    [ -n "$original" ] || {
        printf 'unknown'
        return
    }
    other=$(PULSE_SERVER="$PULSE_ADDRESS" pactl list short "$list" 2>/dev/null |
        grep -v '\.monitor' | awk -v held="$original" '$2 != held { print $2 }' | head -1)
    [ -n "$other" ] || {
        printf 'unknown'
        return
    }
    PULSE_SERVER="$PULSE_ADDRESS" pactl "$setter" "$other" >/dev/null 2>&1
    sleep 1.2
    landed=$("$reader")
    PULSE_SERVER="$PULSE_ADDRESS" pactl "$setter" "$original" >/dev/null 2>&1
    sleep 0.5
    [ "$landed" = "$original" ] && printf 'no' || printf 'yes'
}

# Whether one particular stream is muted, by id.
stream_mute_of() { # id
    stream_mutes | awk -v wanted="$1" '$1 == wanted { print $2 }'
}

stream_mutes() {
    [ "$AUDIO_PRESENT" -eq 1 ] || return 0
    PULSE_SERVER="$PULSE_ADDRESS" pactl list sink-inputs 2>/dev/null |
        awk '/^Sink Input #/ { id = $3 } /^\tMute:/ { print id, $2 }'
}

establish_starting_state() {
    STEP_LABEL="00-starting-state"
    record ''
    record 'Starting state — established before anything is pressed, and asserted.'

    ENTRY_BLUETOOTH=$(bluetooth_powered)
    ENTRY_WIFI=$(wifi_radio)
    ENTRY_SINK=$(default_sink)
    ENTRY_SOURCE=$(default_source)
    ENTRY_VOLUME=$(sink_volume)

    if [ "$HAVE_BLUETOOTHCTL" -eq 0 ]; then
        undecided 'bluetooth starts off' off 'bluetoothctl is not on PATH'
    elif [ "$SAFE" -eq 1 ]; then
        undecided 'bluetooth starts off' off '--safe: the adapter is left exactly as found'
    elif drive_bluetooth off; then
        expect_value 'bluetooth starts off' off "$(bluetooth_powered)"
    else
        flunk 'bluetooth starts off' off \
            "$(bluetooth_powered) — the adapter refused to power down"
    fi

    if [ "$HAVE_NMCLI" -eq 0 ]; then
        undecided 'wi-fi radio starts on' on 'nmcli is not on PATH'
    elif [ "$SAFE" -eq 1 ] && [ "$ENTRY_WIFI" != on ]; then
        undecided 'wi-fi radio starts on' on '--safe: the radio is left exactly as found'
    elif drive_wifi on; then
        expect_value 'wi-fi radio starts on' on "$(wifi_radio)"
    else
        flunk 'wi-fi radio starts on' on "$(wifi_radio) — the radio refused to come up"
    fi

    record "$(printf '    ....  %-40s %s' 'remembered, to be put back at the end' \
        "bluetooth=$ENTRY_BLUETOOTH wifi=$ENTRY_WIFI volume=${ENTRY_VOLUME:-n/a}")"
    record ''
}

restore_starting_state() {
    [ "$STATE_RESTORED" -eq 1 ] && return
    STATE_RESTORED=1
    [ "$SAFE" -eq 1 ] && return

    # Only what this sweep is known to have moved, and only back to what it was.
    [ -n "$ENTRY_BLUETOOTH" ] && [ "$ENTRY_BLUETOOTH" != unknown ] &&
        drive_bluetooth "$ENTRY_BLUETOOTH"
    [ -n "$ENTRY_WIFI" ] && [ "$ENTRY_WIFI" != unknown ] && drive_wifi "$ENTRY_WIFI"
    if [ -n "$ENTRY_SINK" ] && [ "$ENTRY_SINK" != "$(default_sink)" ]; then
        PULSE_SERVER="$PULSE_ADDRESS" pactl set-default-sink "$ENTRY_SINK" >/dev/null 2>&1
    fi
    if [ -n "$ENTRY_SOURCE" ] && [ "$ENTRY_SOURCE" != "$(default_source)" ]; then
        PULSE_SERVER="$PULSE_ADDRESS" pactl set-default-source "$ENTRY_SOURCE" >/dev/null 2>&1
    fi
    if [ -n "$ENTRY_VOLUME" ]; then
        PULSE_SERVER="$PULSE_ADDRESS" pactl set-sink-volume @DEFAULT_SINK@ \
            "${ENTRY_VOLUME}%" >/dev/null 2>&1
    fi
    return 0
}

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

establish_starting_state
discover_content

{
    printf 'What this machine gives the panel to draw — every coordinate below is\n'
    printf 'derived from these, not from a remembered screenshot:\n\n'
    printf '  wired adapter       %s%s\n' \
        "$([ "$WIRED_PRESENT" -eq 1 ] && echo present || echo absent)" \
        "$([ "$WIRED_UP" -eq 1 ] && echo ', link up' || echo ', link down')"
    printf '  wireless adapter    %s\n' \
        "$([ "$WIRELESS_PRESENT" -eq 1 ] && echo present || echo absent)"
    printf '  wired profiles      %s\n' "$WIRED_PROFILES"
    printf '  wi-fi networks      %s known, %s available\n' "$WIFI_KNOWN" "$WIFI_AVAILABLE"
    if [ -n "$WIFI_TARGET_SSID" ]; then
        printf '  password modal      will press Connect on entry %s of the available\n' \
            "$WIFI_TARGET_INDEX"
        printf '                      group, which this machine does NOT know, so the\n'
        printf '                      question is actually asked\n'
    else
        printf '  password modal      no secured, unknown network is in range\n'
    fi
    printf '  bluetooth devices   %s connected, %s paired\n' "$BT_CONNECTED" "$BT_PAIRED"
    printf '  audio               %s sinks, %s sources, %s application streams\n' \
        "$SINKS" "$SOURCES" "$STREAMS"
    printf '\n'
} | tee -a "$REPORT"

# --- opening ----------------------------------------------------------------

step baseline any plain 0.3 -- "move $PARK_X $PARK_Y"
expect_panel_gone 'nothing is on screen before the panel is asked for'

open_panel
step panel-opens change plain 0.8 -- "move $PARK_X $PARK_Y"
CLOSED_HEIGHT=$(panel_height_for 0 $(top_line_heights))
expect_panel_height 'the panel opens at its resting height' "$CLOSED_HEIGHT"
# The header card is the one surface the panel always draws, so it is what
# "the panel is on screen" means. Probed along its top strip, clear of the
# avatar on the left and of both lines of text below.
expect_colour 'the header card is drawn' row \
    $((CONTENT_X + 200)) $((PANEL_Y + PANEL_PADDING + 3)) 60 5

# --- B2: every active thing wears the accent ---------------------------------
#
# The rule the panel is held to: a lit badge is the accent, an unlit one is the
# panel's own floor, and a hovered one is the hover tone (scene.rs:1600-1617).
# Each of these is checked against the machine's real state, so the assertion
# is "the badge agrees with the adapter", not "the badge is some colour".

if [ "$WIRED_PRESENT" -eq 1 ]; then
    if [ "$WIRED_UP" -eq 1 ]; then
        expect_badge 'ethernet badge with the link up' accent "$COL0_X" "$LINE_NETWORK"
    else
        expect_badge 'ethernet badge with the link down' panel "$COL0_X" "$LINE_NETWORK"
    fi
fi

if [ "$WIRELESS_PRESENT" -eq 1 ]; then
    if [ "$(wifi_radio)" = on ]; then
        expect_badge 'wi-fi badge with the radio on' accent "$COL1_X" "$LINE_NETWORK"
    else
        expect_badge 'wi-fi badge with the radio off' panel "$COL1_X" "$LINE_NETWORK"
    fi
fi

if [ "$AUDIO_PRESENT" -eq 1 ]; then
    expect_badge 'output badge with a working sink' accent "$COL0_X" "$LINE_AUDIO"
    expect_badge 'input badge with a working source' accent "$COL1_X" "$LINE_AUDIO"
fi

# Bluetooth was driven off before anything was pressed, so its badge must be
# the panel's own floor. This is the check the old sweep had no way to make,
# and its absence is what let a run start from whatever the last one left.
if [ "$HAVE_BLUETOOTHCTL" -eq 1 ] && [ "$SAFE" -eq 0 ]; then
    expect_badge 'bluetooth badge with the adapter off' panel "$COL0_X" "$LINE_BLUETOOTH"
fi

# --- B3: a card's badge and its body have separate hovers --------------------
#
# By design the badge toggles and the body opens, so each must light only its
# own region. A badge that lit with the body would be promising a press it does
# not take.

# The step's own verdict is deliberately `any`: whether the frame differed is
# not the question any more, because the two assertions under each step say
# exactly which region took which tone. A badge that lights entirely inside the
# box masked around the pointer would otherwise report a miss while visibly
# working.
hover_pair() { # name row_x line resting-badge-role
    local name=$1 row_x=$2 line=$3 resting=$4

    step "hover-$name-badge" any plain 0.5 -- \
        "move $(badge_x "$row_x") $(line_mid "$line")"
    settle_role row_hover $(badge_probe "$row_x" "$line")
    expect_badge "$name badge lights under the pointer" row_hover "$row_x" "$line"
    expect_plate "$name card stays unlit while its badge is hovered" row "$row_x" "$line"

    step "hover-$name-body" any plain 0.5 -- \
        "move $(body_x "$row_x") $(line_mid "$line")"
    settle_role row_hover $(plate_probe "$row_x" "$line")
    expect_plate "$name card lights under the pointer" row_hover "$row_x" "$line"
    expect_badge "$name badge keeps its own state while the body is hovered" \
        "$resting" "$row_x" "$line"
}

if [ "$WIRED_PRESENT" -eq 1 ]; then
    hover_pair ethernet "$COL0_X" "$LINE_NETWORK" \
        "$([ "$WIRED_UP" -eq 1 ] && echo accent || echo panel)"
fi
if [ "$WIRELESS_PRESENT" -eq 1 ]; then
    hover_pair wifi "$COL1_X" "$LINE_NETWORK" \
        "$([ "$(wifi_radio)" = on ] && echo accent || echo panel)"
fi
if [ "$AUDIO_PRESENT" -eq 1 ]; then
    hover_pair output "$COL0_X" "$LINE_AUDIO" accent
    hover_pair input "$COL1_X" "$LINE_AUDIO" accent
fi
if [ "$HAVE_BLUETOOTHCTL" -eq 1 ] && [ "$SAFE" -eq 0 ]; then
    hover_pair bluetooth "$COL0_X" "$LINE_BLUETOOTH" panel
fi

# --- A3: the controls whose only feedback is the pointer's shape -------------
#
# `highlighted(ControlTarget::Track(..))` appears nowhere in the drawing code,
# so a slider track has no hover visual at all: `hovered_cursor` gives it
# PointerCursor::Pointer and nothing repaints (runtime.rs:1915-1938). The old
# sweep called nine of these SUSPECT and they were all correct — the fault was
# in what the harness could see, not in the shell.

if [ "$AUDIO_PRESENT" -eq 1 ]; then
    step hover-volume-track cursor plain 0.4 -- \
        "move $(track_x "$COL0_X" "$HALF_W" 50) $(line_mid $LINE_SLIDERS)"
    step hover-brightness-track cursor plain 0.4 -- \
        "move $(track_x "$COL1_X" "$HALF_W" 50) $(line_mid $LINE_SLIDERS)"
else
    step hover-brightness-track cursor plain 0.4 -- \
        "move $(track_x "$COL0_X" "$CONTENT_W" 50) $(line_mid $LINE_SLIDERS)"
fi
# What CAN be verified about a track is that hovering it really does leave the
# panel alone, which is the claim the cursor-shape story rests on.
expect_unchanged 'hovering a slider track repaints nothing at all'

step park-pointer any plain 0.3 -- "move $PARK_X $PARK_Y"

# --- the keyboard walk -------------------------------------------------------
#
# Tab steps the focus ring through every target in layout order; Home and End
# jump to the first and the last. The focus ring lights the same regions the
# pointer does, so End must land on the last card and Home back on the first.

# The very first key of a run goes to `end` rather than to a step that is
# being judged. A first key that is swallowed on the way in would otherwise be
# indistinguishable from a first Tab the shell ignores, and the two want
# entirely different answers.
step keyboard-wake any plain 0.4 -- "key end"
step keyboard-tab-1 change plain 0.4 -- "key tab"
step keyboard-tab-2 change plain 0.4 -- "key tab"
step keyboard-tab-3 change plain 0.4 -- "key tab"
step keyboard-end change plain 0.4 -- "key end"
step keyboard-home change plain 0.4 -- "key home"
step keyboard-escape-focus any plain 0.4 -- "move $PARK_X $PARK_Y"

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
if [ "$BACKLIGHT_PRESENT" -eq 0 ]; then
    skip_step brightness-drag 'this machine has no backlight, so the row is drawn inert'
    skip_step brightness-click 'this machine has no backlight, so the row is drawn inert'
    undecided 'the brightness slider moves the backlight' 'a new backlight level' \
        'no device under /sys/class/backlight; the shell draws the row muted and refuses the press'
else
step brightness-drag change STATE 0.7 -- \
    "move $(track_x "$BRIGHT_ROW_X" "$BRIGHT_ROW_W" 30) $(line_mid $LINE_SLIDERS)" \
    "press left" \
    "move $(track_x "$BRIGHT_ROW_X" "$BRIGHT_ROW_W" 50) $(line_mid $LINE_SLIDERS)" \
    "move $(track_x "$BRIGHT_ROW_X" "$BRIGHT_ROW_W" 70) $(line_mid $LINE_SLIDERS)" \
    "release left"
step brightness-click change STATE 0.7 -- \
    "move $(track_x "$BRIGHT_ROW_X" "$BRIGHT_ROW_W" 45) $(line_mid $LINE_SLIDERS)" \
    "click left"
fi

# A slider is only working if the value behind it moved, and for the output
# volume that value is a machine fact the sound server will state. Pressing at
# a known fraction of the track asks for a known percentage, so this asserts
# the number the shell set, not merely that something repainted.
if [ "$AUDIO_PRESENT" -eq 1 ]; then
    VOLUME_BEFORE=$(sink_volume)
    step volume-click change STATE 0.9 -- \
        "move $(track_x "$COL0_X" "$HALF_W" 40) $(line_mid $LINE_SLIDERS)" "click left"
    VOLUME_AFTER=$(sink_volume)
    if [ -z "$VOLUME_BEFORE" ] || [ -z "$VOLUME_AFTER" ]; then
        undecided 'pressing the volume track moves the sink' 'a new volume' \
            'the sound server would not state a volume'
    elif [ "$VOLUME_BEFORE" = "$VOLUME_AFTER" ]; then
        flunk 'pressing the volume track moves the sink' \
            "a volume other than ${VOLUME_BEFORE}%" "still ${VOLUME_AFTER}%"
    else
        pass 'pressing the volume track moves the sink' \
            "a volume other than ${VOLUME_BEFORE}%" "${VOLUME_AFTER}%"
    fi

    VOLUME_BEFORE=$VOLUME_AFTER
    step volume-arrow-keys change STATE 0.8 -- "key right" "key right" "key right"
    VOLUME_AFTER=$(sink_volume)
    if [ -z "$VOLUME_BEFORE" ] || [ -z "$VOLUME_AFTER" ]; then
        undecided 'the arrow keys move the focused slider' 'a new volume' \
            'the sound server would not state a volume'
    elif [ "$VOLUME_AFTER" -gt "$VOLUME_BEFORE" ] 2>/dev/null; then
        pass 'the arrow keys move the focused slider up' \
            "more than ${VOLUME_BEFORE}%" "${VOLUME_AFTER}%"
    else
        flunk 'the arrow keys move the focused slider up' \
            "more than ${VOLUME_BEFORE}%" "${VOLUME_AFTER}%"
    fi
fi

# --- the audio sections: device lists and the application mixer --------------

if [ "$AUDIO_PRESENT" -eq 1 ]; then
    # The Output section, laid out from what the sound server reports rather
    # than from a formula: heading, the output slider, heading, one entry per
    # sink, heading, then one slider per application stream — or the "no
    # application audio" row when there are none. That last case is what the
    # old sweep walked straight into: it aimed three steps at mixer rows that
    # were never drawn, and pressed the "Output devices" heading instead.
    sec_reset
    sec_take $HEADING_HEIGHT
    OUT_VOLUME_HEADING=$SEC_TOP
    sec_take $ROW_HEIGHT
    OUT_SLIDER=$SEC_TOP
    sec_take $HEADING_HEIGHT
    OUT_DEVICES_HEADING=$SEC_TOP
    if [ "$SINKS" -gt 0 ]; then
        sec_take "$(devices_height "$SINKS" 1)"
    else
        sec_take $EMPTY_HEIGHT
    fi
    OUT_DEVICE_LIST=$SEC_TOP
    sec_take $HEADING_HEIGHT
    OUT_MIXER_HEADING=$SEC_TOP
    OUT_MIXER_TOP=$SEC_Y
    if [ "$STREAMS" -gt 0 ]; then
        stream=0
        while [ "$stream" -lt "$STREAMS" ]; do
            sec_take $ROW_HEIGHT
            stream=$((stream + 1))
        done
    else
        sec_take $EMPTY_HEIGHT
    fi
    OUTPUT_HEIGHT=$(panel_height_for 1 $(top_line_heights) $SEC_HEIGHTS)

    step open-output-section change plain 1.6 -- \
        "move $(body_x "$COL0_X") $(line_mid $LINE_AUDIO)" "click left"
    expect_panel_height 'opening Output grows the panel by exactly its rows' \
        "$OUTPUT_HEIGHT"
    # Every sink the server reports must be a drawn entry, and the row after
    # the last one must not be.
    VISIBLE_BOTTOM=$(detail_viewport_bottom)
    sink=0
    while [ "$sink" -lt "$SINKS" ]; do
        top=$(audio_entry_top "$OUT_DEVICE_LIST" "$sink")
        if [ "$top" -lt "$VISIBLE_BOTTOM" ]; then
            expect_entry "output device $((sink + 1)) of $SINKS is drawn" row "$top"
        else
            undecided "output device $((sink + 1)) of $SINKS is drawn" 'a row' \
                'it is scrolled below the panel, which is where the shell puts it'
        fi
        sink=$((sink + 1))
    done
    top=$(audio_entry_top "$OUT_DEVICE_LIST" "$SINKS")
    [ "$top" -lt "$VISIBLE_BOTTOM" ] &&
        expect_no_card 'there is no output device beyond the last one' "$top"

    step hover-output-slider-track cursor plain 0.4 -- \
        "move $(track_x "$CONTENT_X" "$CONTENT_W" 50) $((OUT_SLIDER + ROW_HEIGHT / 2))"

    step hover-output-device change plain 0.5 -- \
        "move $ENTRY_BODY_X $(($(audio_entry_top "$OUT_DEVICE_LIST" 0) + DEVICE_HEIGHT / 2))"

    # Picking a different sink is a machine fact, so it is checked as one.
    if [ "$SINKS" -gt 1 ] && PICK=$(entry_with_action "$OUT_DEVICE_LIST" "$SINKS" 1 "$AUDIO_PILL_X"); then
        PICK_TOP=$(audio_entry_top "$OUT_DEVICE_LIST" "$PICK")
        record "$(printf '    ....  %-40s %s' 'the output press aims at' \
            "entry $((PICK + 1)) of $SINKS, the first one drawing a pressable capsule, at y=$PICK_TOP")"
        step hover-output-device-pill any plain 0.5 -- \
            "move $AUDIO_PILL_X $((PICK_TOP + DEVICE_HEIGHT / 2))"
        settle_role row_hover $(pill_probe "$AUDIO_PILL_X" "$PICK_TOP")
    expect_colour 'the output device pill lights under the pointer' row_hover \
            $(pill_probe "$AUDIO_PILL_X" "$PICK_TOP") \
            "$(palette_of panel row row_hover accent danger)"
        SINK_BEFORE=$(default_sink)
        press_guarded press-output-device STATE 1.6 "$AUDIO_PILL_X" \
            "$((PICK_TOP + DEVICE_HEIGHT / 2))" any
        SINK_AFTER=$(settle_from default_sink "$SINK_BEFORE" 4)
        if [ "$SINK_AFTER" = "$SINK_BEFORE" ]; then
            if [ "$(default_move_sticks sink)" = no ]; then
                undecided 'pressing an output device makes it the default' \
                    "a sink other than $SINK_BEFORE" \
                    "this machine's sound server will not move its default sink at all — running \`pactl set-default-sink\` directly does not stick either, so the panel cannot be judged on it"
            else
                flunk 'pressing an output device makes it the default' \
                    "a sink other than $SINK_BEFORE" "still $SINK_BEFORE"
            fi
        else
            pass 'pressing an output device makes it the default' \
                "a sink other than $SINK_BEFORE" "$SINK_AFTER"
        fi
    else
        skip_step press-output-device \
            "no output device on the panel offers a press: with $SINKS sink(s), the only ones drawn are already active"
        undecided 'pressing an output device makes it the default' 'a different sink' \
            "no drawn output row carried a pressable action"
    fi

    # The application mixer sits at the bottom of a section far taller than the
    # panel, so it has to be scrolled to before it can be pressed. Its row is
    # then found where it actually is rather than where a formula says it would
    # be — which is the whole difference between this and the old sweep, whose
    # mixer steps landed on the "Output devices" heading when no application
    # was playing, and 90 pixels below the panel when one was.
    step output-scroll-to-mixer any plain 1.0 -- "scroll 12"
    if [ "$STREAMS" -eq 0 ]; then
        for name in hover-app-mixer-track press-app-mixer-slider \
            press-app-mixer-mute press-app-mixer-unmute; do
            skip_step "$name" \
                'no application is playing, so "Application Volumes" holds no rows'
        done
        undecided 'the application mixer answers a press' 'a stream slider to press' \
            'no application was playing; the shell draws its "no application audio" row instead'
    else
        # The last line of the section is the last application stream, and
        # where it lands once the list is scrolled to its end is arithmetic the
        # shell does too. Hunting for it in the pixels does not work: a slider
        # draws its own rail across the row, so the row is not one unbroken
        # band of colour to find.
        # The list has to be all the way down before its last row can be
        # found, and twelve notches is a guess. This goes until it stops.
        scroll_until_still 4 "$CONTENT_X" "$DETAIL_TOP" "$CONTENT_W" \
            $(($(detail_viewport_bottom) - DETAIL_TOP)) >/dev/null
        MIXER_TOP=$(lowest_slider_row "$(detail_viewport_bottom)")
        if [ -z "$MIXER_TOP" ]; then
            for name in hover-app-mixer-track press-app-mixer-slider \
                press-app-mixer-mute press-app-mixer-unmute; do
                skip_step "$name" 'the scrolled section showed no stream row to press'
            done
        else
            MIXER_MID=$((MIXER_TOP + ROW_HEIGHT / 2))
            record "$(printf '    ....  %-40s %s' 'the mixer steps aim at' \
                "the last application stream, at y=$MIXER_TOP once the section is scrolled to its end")"

            step hover-app-mixer-track cursor plain 0.5 -- \
                "move $(track_x "$CONTENT_X" "$CONTENT_W" 50) $MIXER_MID"

            # The pointer is parked off the row first, so the digest that
            # follows measures the slider rather than the cursor sitting on it.
            press_guarded press-app-mixer-slider STATE 1.0 \
                "$(track_x "$CONTENT_X" "$CONTENT_W" 35)" "$MIXER_MID"
            step park-off-mixer any plain 0.5 -- "move $PARK_X $PARK_Y"
            MIXER_AFTER=$(signature_of "$CONTENT_X" "$MIXER_TOP" "$CONTENT_W" "$ROW_HEIGHT")

            MUTES_BEFORE=$(stream_mutes)
            press_guarded press-app-mixer-mute STATE 1.2 \
                "$(mute_x "$CONTENT_X" "$CONTENT_W")" "$MIXER_MID"
            MUTES_AFTER=$(stream_mutes)
            # Which stream changed, by id. Applications start and stop playing
            # while a sweep runs, so a new stream appearing between two
            # readings must not read as the pressed one having changed — and
            # the stream this pressed is the only one the next check is about.
            MUTED_STREAM=$(python3 -c '
import sys

def table(text):
    entries = {}
    for line in text.splitlines():
        parts = line.split()
        if len(parts) == 2:
            entries[parts[0]] = parts[1]
    return entries

was, now = table(sys.argv[1]), table(sys.argv[2])
# Only a stream that was there before and is there now: one that appeared in
# between is an application that started playing, not the press taking effect.
for name, state in now.items():
    if name in was and was[name] != state:
        print(name, was[name], state)
        break
' "$MUTES_BEFORE" "$MUTES_AFTER")
            # All three, not just the identity. The branch below reads the state
            # a stream ended in, and under --safe the press that would have
            # changed one never ran — so nothing was ever read into it, and the
            # whole run ended on an unbound variable two checks later instead of
            # reporting the skip it was in the middle of.
            MUTED_ID=""
            MUTED_WAS=""
            MUTED_NOW=""
            if [ -z "$MUTED_STREAM" ]; then
                flunk "pressing a stream's mute control flips that stream" \
                    'one stream changes its mute state' \
                    "none did: the sound server reports $(printf '%s' "$MUTES_AFTER" | tr '\n' ' ')"
            else
                read -r MUTED_ID MUTED_WAS MUTED_NOW <<<"$MUTED_STREAM"
                pass "pressing a stream's mute control flips that stream" \
                    "one stream changes its mute state" \
                    "stream $MUTED_ID went muted=$MUTED_WAS to muted=$MUTED_NOW"
            fi
            # A muted stream says so at the control that silenced it, which now
            # sits at the row's trailing edge rather than at its leading one:
            # the leading slot is the program's own picture. What proves it is
            # how much accent is inside that control's box.
            step park-off-mixer-again any plain 0.4 -- "move $PARK_X $PARK_Y"
            # Muting is a toggle the user switched on, so the control fills with
            # the accent every other engaged control in this panel wears
            # (scene.rs, `draw_app_level`). Which way the press went depends on
            # what the application was already doing, so it is checked against
            # the state the stream is actually in.
            MUTE_BOX=$(mute_box "$CONTENT_X" "$CONTENT_W" "$MIXER_TOP")
            if [ "$MUTED_NOW" = yes ]; then
                # A filled 24px circle, less its mark: well over a hundred
                # pixels of accent even before the tolerance.
                # shellcheck disable=SC2086
                expect_ink 'a muted stream wears the accent on its mute control' \
                    accent $MUTE_BOX 100
            elif [ -n "$MUTED_ID" ]; then
                # shellcheck disable=SC2086
                ACCENT_INK=$(probe contains "$CURRENT_FRAME" $MUTE_BOX \
                    --colour "$COLOR_accent" --tolerance 24 2>/dev/null)
                expect_value 'an unmuted stream carries no accent on its mute control' \
                    '0 pixels of accent' "${ACCENT_INK%% *} pixels of accent"
            else
                undecided 'the control follows the stream'"'"'s mute state' 'a control to read' \
                    'no stream changed, so there is no state for it to follow'
            fi

            press_guarded press-app-mixer-unmute STATE 1.2 \
                "$(mute_x "$CONTENT_X" "$CONTENT_W")" "$MIXER_MID"
            if [ -z "${MUTED_ID:-}" ]; then
                undecided 'pressing it again gives the stream back' 'the stream unmutes' \
                    'no stream was muted in the first place, so there is nothing to give back'
            else
                expect_value 'pressing it again puts that stream back' \
                    "stream $MUTED_ID at muted=$MUTED_WAS" \
                    "stream $MUTED_ID at muted=$(stream_mute_of "$MUTED_ID")"
            fi
        fi
    fi

    scroll_parity output
    step close-output-section change plain 1.3 -- \
        "move $(body_x "$COL0_X") $(line_mid $LINE_AUDIO)" "click left"
    expect_panel_height 'closing Output takes those rows away again' "$CLOSED_HEIGHT"
    expect_no_card 'the output device list is gone once the section is closed' \
        "$(audio_entry_top "$OUT_DEVICE_LIST" 0)"

    # --- Input -------------------------------------------------------------
    sec_reset
    sec_take $HEADING_HEIGHT
    IN_VOLUME_HEADING=$SEC_TOP
    sec_take $ROW_HEIGHT
    IN_SLIDER=$SEC_TOP
    sec_take $HEADING_HEIGHT
    IN_DEVICES_HEADING=$SEC_TOP
    if [ "$SOURCES" -gt 0 ]; then
        sec_take "$(devices_height "$SOURCES" 1)"
    else
        sec_take $EMPTY_HEIGHT
    fi
    IN_DEVICE_LIST=$SEC_TOP
    INPUT_HEIGHT=$(panel_height_for 1 $(top_line_heights) $SEC_HEIGHTS)

    step open-input-section change plain 1.6 -- \
        "move $(body_x "$COL1_X") $(line_mid $LINE_AUDIO)" "click left"
    expect_panel_height 'opening Input grows the panel by exactly its rows' \
        "$INPUT_HEIGHT"

    VISIBLE_BOTTOM=$(detail_viewport_bottom)
    source=0
    while [ "$source" -lt "$SOURCES" ]; do
        top=$(audio_entry_top "$IN_DEVICE_LIST" "$source")
        if [ "$top" -lt "$VISIBLE_BOTTOM" ]; then
            expect_entry "input device $((source + 1)) of $SOURCES is drawn" row "$top"
        else
            undecided "input device $((source + 1)) of $SOURCES is drawn" 'a row' \
                'it is scrolled below the panel'
        fi
        source=$((source + 1))
    done
    top=$(audio_entry_top "$IN_DEVICE_LIST" "$SOURCES")
    [ "$top" -lt "$VISIBLE_BOTTOM" ] &&
        expect_no_card 'there is no input device beyond the last one' "$top"

    step hover-input-slider-track cursor plain 0.4 -- \
        "move $(track_x "$CONTENT_X" "$CONTENT_W" 50) $((IN_SLIDER + ROW_HEIGHT / 2))"
    step hover-input-device change plain 0.5 -- \
        "move $ENTRY_BODY_X $(($(audio_entry_top "$IN_DEVICE_LIST" 0) + DEVICE_HEIGHT / 2))"

    if [ "$SOURCES" -gt 1 ] && PICK=$(entry_with_action "$IN_DEVICE_LIST" "$SOURCES" 1 "$AUDIO_PILL_X"); then
        PICK_TOP=$(audio_entry_top "$IN_DEVICE_LIST" "$PICK")
        record "$(printf '    ....  %-40s %s' 'the input press aims at' \
            "entry $((PICK + 1)) of $SOURCES, the first one drawing a pressable capsule, at y=$PICK_TOP")"
        # Hovering it first proves the pointer really is on a live control, so
        # a press that then changes nothing is the shell's answer rather than a
        # coordinate that missed.
        step hover-input-device-pill any plain 0.5 -- \
            "move $AUDIO_PILL_X $((PICK_TOP + DEVICE_HEIGHT / 2))"
        settle_role row_hover $(pill_probe "$AUDIO_PILL_X" "$PICK_TOP")
    expect_colour 'the input device pill lights under the pointer' row_hover \
            $(pill_probe "$AUDIO_PILL_X" "$PICK_TOP") \
            "$(palette_of panel row row_hover accent danger)"
        SOURCE_BEFORE=$(default_source)
        press_guarded press-input-device STATE 1.4 "$AUDIO_PILL_X" \
            "$((PICK_TOP + DEVICE_HEIGHT / 2))" any
        SOURCE_AFTER=$(settle_from default_source "$SOURCE_BEFORE" 5)
        if [ "$SOURCE_AFTER" = "$SOURCE_BEFORE" ]; then
            if [ "$(default_move_sticks source)" = no ]; then
                undecided 'pressing an input device makes it the default' \
                    "a source other than $SOURCE_BEFORE" \
                    "this machine's sound server will not move its default source at all — running \`pactl set-default-source\` directly does not stick either, so the panel cannot be judged on it"
            else
                flunk 'pressing an input device makes it the default' \
                    "a source other than $SOURCE_BEFORE" "still $SOURCE_BEFORE"
            fi
        else
            pass 'pressing an input device makes it the default' \
                "a source other than $SOURCE_BEFORE" "$SOURCE_AFTER"
        fi
    else
        skip_step press-input-device \
            "no input device on the panel offers a press: with $SOURCES source(s), the only ones drawn are already active"
        undecided 'pressing an input device makes it the default' 'a different source' \
            "no drawn input row carried a pressable action"
    fi

    scroll_parity input
    step close-input-section change plain 1.3 -- \
        "move $(body_x "$COL1_X") $(line_mid $LINE_AUDIO)" "click left"
    expect_panel_height 'closing Input takes those rows away again' "$CLOSED_HEIGHT"
    expect_no_card 'the input device list is gone once the section is closed' \
        "$(audio_entry_top "$IN_DEVICE_LIST" 0)"
fi

# --- Wi-Fi: the list, the long scroll, the rescan, the modal -----------------

# Opening the Wi-Fi section starts a scan by itself (runtime.rs:1333-1341), so
# the busy look of the rescan control can be checked before anything is pressed.
step open-wifi-section change plain 2.0 -- \
    "move $(body_x "$COL1_X") $(line_mid $LINE_NETWORK)" "click left"

# The layout is recomputed here rather than before the section opened, because
# the scan the opening started is what settles the list this section will draw.
wifi_layout() {
    sec_reset
    sec_take $HEADING_HEIGHT
    WIFI_INFO_HEADING=$SEC_TOP
    sec_take $INFO_HEIGHT
    WIFI_ADAPTER=$SEC_TOP
    if [ "$WIFI_KNOWN" -gt 0 ]; then
        sec_take $HEADING_HEIGHT
        WIFI_KNOWN_HEADING=$SEC_TOP
        sec_take "$(devices_height "$WIFI_KNOWN" 0)"
        WIFI_KNOWN_LIST=$SEC_TOP
    fi
    sec_take $HEADING_HEIGHT
    WIFI_SCAN_ROW=$SEC_TOP
    sec_take "$(devices_height "$WIFI_AVAILABLE" 0)"
    WIFI_AVAILABLE_LIST=$SEC_TOP
    WIFI_HEIGHT=$(panel_height_for 1 $(top_line_heights) $SEC_HEIGHTS)
}
wifi_layout

# B6: the rescan control's three looks. At rest it carries no disc at all — the
# mark stands on the panel, the way the heading beside it does — under the
# pointer it takes the hover tone, and while a scan runs it fills with the row's
# own tone, the one state that gives it a surface, because a running scan
# refuses a press (scene.rs, the `WifiScan` branch of `draw_row`).
RESCAN_BOX="$((CONTENT_X + CONTENT_W - TRACK_INSET - CONTROL_SIZE)) \
$((WIFI_SCAN_ROW - 3)) $CONTROL_SIZE $CONTROL_SIZE"

expect_colour 'opening Wi-Fi puts the rescan mark to work' row $RESCAN_BOX
SPIN_ONE=$(signature_of $RESCAN_BOX)
sleep 0.6
recapture
SPIN_TWO=$(signature_of $RESCAN_BOX)
if [ "$SPIN_ONE" = "$SPIN_TWO" ]; then
    flunk 'the busy mark actually turns' 'two moments that differ' \
        "both read $SPIN_ONE — the mark is not moving"
else
    pass 'the busy mark actually turns' 'two moments that differ' \
        "$SPIN_ONE then $SPIN_TWO"
fi

# The scan runs itself out after SCAN_BURST (25s, runtime.rs:49-50); waiting is
# how the resting look gets checked at all.
RESCAN_SETTLED=$(wait_for_role panel $RESCAN_BOX 32)
expect_value 'the rescan control returns to its resting look' panel "$RESCAN_SETTLED"

# Only now is the network list settled, so only now is it worth measuring.
discover_content
wifi_layout
expect_panel_height 'opening Wi-Fi grows the panel by exactly its rows' "$WIFI_HEIGHT"

VISIBLE_BOTTOM=$(detail_viewport_bottom)
if [ "$WIFI_AVAILABLE" -eq 0 ]; then
    undecided 'the available networks are drawn' 'one row per network' \
        'no unknown network was in range'
else
    entry=0
    drawn=0
    while [ "$entry" -lt "$WIFI_AVAILABLE" ]; do
        top=$(entry_top "$WIFI_AVAILABLE_LIST" "$entry")
        [ "$top" -lt "$VISIBLE_BOTTOM" ] || break
        drawn=$((drawn + 1))
        entry=$((entry + 1))
    done
    expect_at_least 'the available network list draws the rows that fit' 1 "$drawn"
    expect_entry 'the first available network is a drawn row' row \
        "$(entry_top "$WIFI_AVAILABLE_LIST" 0)"
    if [ "$drawn" -lt "$WIFI_AVAILABLE" ]; then
        finding 'the Wi-Fi list is taller than the panel' \
            "NetworkManager reports $WIFI_AVAILABLE networks in range and $drawn fit in the panel at once; the rest are reached by scrolling, which is checked below."
    fi
fi

step hover-wifi-adapter any plain 0.4 -- \
    "move $ENTRY_BODY_X $((WIFI_ADAPTER + INFO_HEIGHT / 2))"

if [ "$WIFI_AVAILABLE" -gt 0 ] &&
    FIRST_ENTRY_MID=$(($(entry_top "$WIFI_AVAILABLE_LIST" 0) + DEVICE_HEIGHT / 2)) &&
    inside_panel "$FIRST_ENTRY_MID"; then
    step hover-wifi-network-row any plain 0.5 -- "move $ENTRY_BODY_X $FIRST_ENTRY_MID"
    step hover-wifi-connect-pill any plain 0.5 -- "move $PILL_X $FIRST_ENTRY_MID"
    # A pill lights on its own, in the hover tone, exactly like a badge does.
    settle_role row_hover $(pill_probe "$PILL_X" "$(entry_top "$WIFI_AVAILABLE_LIST" 0)")
    expect_colour 'the Connect pill lights under the pointer' row_hover \
        $(pill_probe "$PILL_X" "$(entry_top "$WIFI_AVAILABLE_LIST" 0)") \
        "$(palette_of panel row row_hover accent danger)"
else
    skip_step hover-wifi-network-row 'no available network row is on the panel'
    skip_step hover-wifi-connect-pill 'no available network row is on the panel'
fi

# The rescan control and the password question are both aimed at coordinates
# derived from where the section's rows sit, so they run BEFORE anything is
# scrolled. Checking them on a scrolled view was how the previous run reported
# a working rescan control as dead: the list had moved under it.
#
# Now the rescan control itself, at rest, hovered, and pressed.
step hover-wifi-rescan change plain 0.6 -- "move $RESCAN_X $((WIFI_SCAN_ROW + HEADING_HEIGHT / 2))"
settle_role row_hover $RESCAN_BOX
    expect_colour 'the rescan control lights under the pointer' row_hover $RESCAN_BOX

step wifi-rescan change STATE 1.5 -- "click left"
expect_colour 'pressing rescan puts the control to work' row $RESCAN_BOX
SPIN_ONE=$(signature_of $RESCAN_BOX)
sleep 0.6
recapture
SPIN_TWO=$(signature_of $RESCAN_BOX)
if [ "$SPIN_ONE" = "$SPIN_TWO" ]; then
    flunk 'the mark turns while the pressed scan runs' 'two moments that differ' \
        "both read $SPIN_ONE"
else
    pass 'the mark turns while the pressed scan runs' 'two moments that differ' \
        "$SPIN_ONE then $SPIN_TWO"
fi
step wifi-after-rescan any plain 2.0 -- "move $PARK_X $PARK_Y"
RESCAN_SETTLED=$(wait_for_role panel $RESCAN_BOX 32)
expect_value 'the pressed rescan returns to its resting look' panel "$RESCAN_SETTLED"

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

# The accept pill is `background` while the question has no answer typed into
# it and `primary` the moment it does (prompt.rs:549-599), so it is also the
# cheapest proof that the dialog on screen is the dialog and not a repaint.
MODAL_ACCEPT_BOX="$((MODAL_CONTENT_X + MODAL_CONTENT_W - 54)) $((MODAL_ANSWERS_Y - 4)) 30 8"
MODAL_PALETTE=$(palette_of panel row row_hover accent danger track)

if [ -z "$WIFI_TARGET_SSID" ]; then
    # Every network in range is one this machine already has a profile for, so
    # pressing Connect on any of them joins outright and no question is ever
    # asked. That is exactly the trap the old sweep fell into: it pressed
    # Connect on a known network and then drove nine steps against a dialog
    # that had never opened.
    for name in modal-open modal-hover-field modal-click-field modal-type \
        modal-hover-reveal modal-reveal-on modal-reveal-off modal-hover-cancel \
        modal-hover-close modal-escape modal-reopen modal-type-again \
        modal-press-scrim modal-reopen-again modal-cancel; do
        skip_step "$name" \
            'no secured network out of this machine'"'"'s reach is in range, so nothing asks for a password'
    done
    undecided 'the password question opens for an unknown network' 'a dialog' \
        'every network in range is one this machine already knows, and joining one of those asks nothing'
else
    CONNECT_PILL_Y=$(($(entry_top "$WIFI_AVAILABLE_LIST" "$WIFI_TARGET_INDEX") + DEVICE_HEIGHT / 2))
    record "$(printf '    ....  %-40s %s' 'the modal steps aim at' \
        "\"$WIFI_TARGET_SSID\", entry $WIFI_TARGET_INDEX of the available group, which this machine does not know")"

    press_guarded modal-open STATE "$MODAL_WAIT" "$PILL_X" "$CONNECT_PILL_Y"
    expect_colour 'the password question opens with its accept button unlit' panel \
        $MODAL_ACCEPT_BOX "$MODAL_PALETTE"

    # A field lifts when it takes FOCUS, not when the pointer crosses it: the
    # only hover feedback here is the pointer turning into a text caret
    # (runtime.rs:1918-1927), which a capture cannot show.
    step modal-hover-field cursor plain 0.4 -- "move $MODAL_FIELD_X $MODAL_FIELD_MID"
    step modal-click-field any plain 0.5 -- "click left"
    expect_colour 'the field lifts when it takes focus' track \
        $((MODAL_CONTENT_X + 120)) $((MODAL_FIELD_Y + 4)) 40 5 "$MODAL_PALETTE"

    step modal-type change plain 0.8 -- "type Sweep-Test_2026"
    expect_colour 'the accept button lights once something is typed' accent \
        $MODAL_ACCEPT_BOX "$MODAL_PALETTE"

    step modal-hover-reveal any plain 0.5 -- "move $MODAL_REVEAL_X $MODAL_FIELD_MID"
    # No pill, no plate: hovering the reveal control only recolours its mark
    # from the muted ink to the accent, which is a change too small to survive
    # the box masked around the pointer. The ink is what says it happened.
    expect_ink 'the reveal control takes the accent under the pointer' accent \
        $((MODAL_REVEAL_X - CONTROL_SIZE / 2)) $((MODAL_FIELD_MID - CONTROL_SIZE / 2)) \
        "$CONTROL_SIZE" "$CONTROL_SIZE" 8
    REVEAL_HIDDEN=$(signature_of $((MODAL_CONTENT_X + 20)) $((MODAL_FIELD_MID - 8)) 200 16)
    step modal-reveal-on change plain 0.8 -- "click left"
    REVEAL_SHOWN=$(signature_of $((MODAL_CONTENT_X + 20)) $((MODAL_FIELD_MID - 8)) 200 16)
    if [ "$REVEAL_HIDDEN" = "$REVEAL_SHOWN" ]; then
        flunk 'revealing the password changes what the field shows' \
            'the field reads differently' "both read $REVEAL_HIDDEN"
    else
        pass 'revealing the password changes what the field shows' \
            'the field reads differently' "$REVEAL_HIDDEN then $REVEAL_SHOWN"
    fi
    step modal-reveal-off change plain 0.8 -- "click left"
    # Not compared against the original: a focused field draws a blinking
    # caret, so two frames of the same hidden password are not the same
    # picture. What hiding has to do is stop showing the password, and that is
    # a difference from the REVEALED frame.
    REVEAL_HIDDEN_AGAIN=$(signature_of $((MODAL_CONTENT_X + 20)) $((MODAL_FIELD_MID - 8)) 200 16)
    if [ "$REVEAL_HIDDEN_AGAIN" = "$REVEAL_SHOWN" ]; then
        flunk 'hiding it again stops showing the password' \
            'the field stops reading as it did revealed' \
            "it still reads $REVEAL_SHOWN"
    else
        pass 'hiding it again stops showing the password' \
            'the field stops reading as it did revealed' \
            "$REVEAL_SHOWN became $REVEAL_HIDDEN_AGAIN"
    fi

    step modal-hover-cancel change plain 0.4 -- "move $MODAL_CANCEL_X $MODAL_ANSWERS_Y"
    step modal-hover-close change plain 0.4 -- "move $MODAL_CLOSE_X $MODAL_CLOSE_Y"

    # Three ways out, and each must actually take the dialog away.
    # With the question up, its scrim dims the whole panel and the panel can no
    # longer be measured at all. Measuring it again IS the proof the question
    # went away, and it is a stronger one than any single pixel.
    step modal-escape change plain 1.6 -- "key escape"
    expect_panel_height 'Escape takes the question away and gives the panel back' \
        "$WIFI_HEIGHT"

    press_guarded modal-reopen STATE "$MODAL_WAIT" "$PILL_X" "$CONNECT_PILL_Y"
    step modal-type-again change plain 0.8 -- "type second-attempt"
    step modal-press-scrim change plain 1.6 -- "move $SCRIM_X $SCRIM_Y" "click left"

    press_guarded modal-reopen-again STATE "$MODAL_WAIT" "$PILL_X" "$CONNECT_PILL_Y"
    step modal-cancel change plain 1.6 -- \
        "move $MODAL_CANCEL_X $MODAL_ANSWERS_Y" "click left"
fi

# Scrolling is checked last, once nothing else needs the rows to hold still.
scroll_parity wifi

step close-wifi-section change plain 1.4 -- \
    "move $(body_x "$COL1_X") $(line_mid $LINE_NETWORK)" "click left"
expect_panel_height 'closing Wi-Fi takes those rows away again' "$CLOSED_HEIGHT"
[ "$WIFI_AVAILABLE" -gt 0 ] &&
    expect_no_card 'the network list is gone once the section is closed' \
        "$(entry_top "$WIFI_AVAILABLE_LIST" 0)"

# --- Bluetooth: the switch, the section, the scan ----------------------------

# The adapter was driven OFF before the scenario began and asserted to be off,
# so this press has one job: turn it on. The old sweep's step of this name only
# PRESSED the toggle, which meant a run that inherited a powered adapter turned
# it off, emptied the section, and put every later click outside a panel that
# was suddenly shorter. Driving toward a value and asserting arrival is what
# makes the run repeatable.
if [ "$HAVE_BLUETOOTHCTL" -eq 0 ] || [ "$SAFE" -eq 1 ]; then
    for name in bluetooth-toggle-on open-bluetooth-section hover-bluetooth-adapter \
        bluetooth-discoverable hover-bluetooth-scan-switch bluetooth-scan-on \
        bluetooth-scan-results bluetooth-scroll-to-end hover-bluetooth-device \
        bluetooth-scroll-back bluetooth-scan-off close-bluetooth-section \
        bluetooth-toggle-off; do
        skip_step "$name" \
            "$([ "$SAFE" -eq 1 ] && echo '--safe: this would power the adapter' ||
                echo 'bluetoothctl is not on PATH, so no state could be asserted')"
    done
else
    step bluetooth-toggle-on change STATE 2.5 -- \
        "move $(badge_x "$COL0_X") $(line_mid $LINE_BLUETOOTH)" "click left"
    expect_value 'pressing the Bluetooth badge powers the adapter on' on \
        "$(settle_to bluetooth_powered on 6)"
    expect_badge 'and the badge takes the accent once it is on' accent \
        "$COL0_X" "$LINE_BLUETOOTH"

    # A powered adapter draws: heading, the adapter report, an "Available"
    # heading, the scan switch, and — with nothing known at all — the shell's
    # own "no devices found" row.
    discover_content
    sec_reset
    sec_take $HEADING_HEIGHT
    BT_INFO_HEADING=$SEC_TOP
    sec_take $INFO_HEIGHT
    BT_ADAPTER=$SEC_TOP
    if [ "$BT_CONNECTED" -gt 0 ]; then
        sec_take $HEADING_HEIGHT
        sec_take "$(devices_height "$BT_CONNECTED" 0)"
    fi
    if [ "$BT_PAIRED" -gt 0 ]; then
        sec_take $HEADING_HEIGHT
        sec_take "$(devices_height "$BT_PAIRED" 0)"
    fi
    # "Available devices", with the scan control on the heading's own trailing
    # end — the same shape the Wi-Fi list's rescan has, and the same one this
    # model gives it. It was two rows here: a heading, then a row of its own for
    # the switch, then a row saying nothing had been found. Neither of those two
    # is drawn any more, and the model kept charging the panel a hundred and
    # twenty-one pixels for them — which put the switch below the panel's real
    # bottom, where the press guard refused to click it. The Bluetooth scan went
    # unmeasured for exactly that.
    sec_take $HEADING_HEIGHT
    BT_AVAILABLE_HEADING=$SEC_TOP
    BT_SCAN_ROW=$BT_AVAILABLE_HEADING
    BLUETOOTH_HEIGHT=$(panel_height_for 1 $(top_line_heights) $SEC_HEIGHTS)

    step open-bluetooth-section change plain 2.5 -- \
        "move $(body_x "$COL0_X") $(line_mid $LINE_BLUETOOTH)" "click left"
    expect_panel_height 'opening Bluetooth grows the panel by exactly its rows' \
        "$BLUETOOTH_HEIGHT"
    step hover-bluetooth-adapter any plain 0.4 -- \
        "move $ENTRY_BODY_X $((BT_ADAPTER + INFO_HEIGHT / 2))"
    press_guarded bluetooth-discoverable STATE 1.5 \
        "$((CONTENT_X + REPORT_INSET + QUICK_ICON_WIDTH / 2))" "$((BT_ADAPTER + INFO_HEIGHT / 2))"

    # The heading's own middle, and the control at its trailing end: the switch
    # is drawn on the heading rather than under it.
    BT_SCAN_SWITCH_Y=$((BT_SCAN_ROW + HEADING_HEIGHT / 2))
    # The toggle itself has no hovered look (scene.rs:1825-1841) — what lights
    # when the pointer is on this row is the row's own badge, so that is what
    # gets asserted rather than the switch.
    step hover-bluetooth-scan-switch any plain 0.5 -- "move $RESCAN_X $BT_SCAN_SWITCH_Y"

    press_guarded bluetooth-scan-on STATE 3.0 "$RESCAN_X" "$BT_SCAN_SWITCH_Y"
    expect_value 'the scan switch really starts a discovery' on \
        "$(settle_to bluetooth_discovering on 8)"
    # A discovering adapter's badge is the same spoked mark the Wi-Fi scan
    # turns, and it turns for the same reason.
    SPIN_ONE=$(signature_of $((CONTENT_X + 6)) $((BT_SCAN_ROW + 8)) 38 38)
    sleep 0.6
    recapture
    SPIN_TWO=$(signature_of $((CONTENT_X + 6)) $((BT_SCAN_ROW + 8)) 38 38)
    if [ "$SPIN_ONE" = "$SPIN_TWO" ]; then
        flunk 'the scanning badge turns while discovery runs' 'two moments that differ' \
            "both read $SPIN_ONE"
    else
        pass 'the scanning badge turns while discovery runs' 'two moments that differ' \
            "$SPIN_ONE then $SPIN_TWO"
    fi

    step bluetooth-scan-results any plain 5.0 -- "move $PARK_X $PARK_Y"
    if BT_FOUND_ROW=$(lowest_detail_row); then
        step hover-bluetooth-device any plain 0.5 -- \
            "move $ENTRY_BODY_X $((${BT_FOUND_ROW%% *} + DEVICE_HEIGHT / 2))"
    else
        skip_step hover-bluetooth-device 'the scan turned up no device row to hover'
    fi

    press_guarded bluetooth-scan-off STATE 2.5 "$RESCAN_X" "$BT_SCAN_SWITCH_Y"
    expect_value 'pressing it again stops the discovery' off \
        "$(settle_to bluetooth_discovering off 8)"

    # Only once discovery has stopped, or the list would still be growing
    # underneath and "it kept moving" would be about the radio, not the scroll.
    scroll_parity bluetooth

    step close-bluetooth-section change plain 1.4 -- \
        "move $(body_x "$COL0_X") $(line_mid $LINE_BLUETOOTH)" "click left"
    expect_panel_height 'closing Bluetooth takes those rows away again' "$CLOSED_HEIGHT"
    expect_no_card 'the scan row is gone once the section is closed' "$BT_SCAN_ROW"

    step bluetooth-toggle-off change STATE 2.5 -- \
        "move $(badge_x "$COL0_X") $(line_mid $LINE_BLUETOOTH)" "click left"
    expect_value 'pressing the badge again powers the adapter down' off \
        "$(settle_to bluetooth_powered off 6)"
    expect_badge 'and the badge drops back to the panel floor' panel \
        "$COL0_X" "$LINE_BLUETOOTH"
fi

# --- Ethernet: the section and its connection-profile rows -------------------
#
# Opening the section and hovering its rows only reads. Pressing an
# Enable/Disable pill really brings a wired link up or down, so that stays
# behind --live-ethernet.

if [ "$WIRED_PRESENT" -eq 0 ]; then
    for name in open-ethernet-section hover-ethernet-adapter hover-ethernet-profile \
        hover-ethernet-profile-pill ethernet-scroll ethernet-scroll-back \
        ethernet-profile-toggle ethernet-badge-toggle close-ethernet-section; do
        skip_step "$name" 'this machine has no wired adapter, so the card is not drawn'
    done
else
    sec_reset
    sec_take $HEADING_HEIGHT
    ETH_INFO_HEADING=$SEC_TOP
    sec_take $INFO_HEIGHT
    ETH_ADAPTER=$SEC_TOP
    if [ "$WIRED_PROFILES" -gt 0 ]; then
        sec_take $HEADING_HEIGHT
        ETH_PROFILES_HEADING=$SEC_TOP
        sec_take "$(devices_height "$WIRED_PROFILES" 0)"
        ETH_PROFILE_LIST=$SEC_TOP
    fi
    ETHERNET_HEIGHT=$(panel_height_for 1 $(top_line_heights) $SEC_HEIGHTS)

    step open-ethernet-section change plain 2.0 -- \
        "move $(body_x "$COL0_X") $(line_mid $LINE_NETWORK)" "click left"
    expect_panel_height 'opening Ethernet grows the panel by exactly its rows' \
        "$ETHERNET_HEIGHT"

    step hover-ethernet-adapter any plain 0.4 -- \
        "move $ENTRY_BODY_X $((ETH_ADAPTER + INFO_HEIGHT / 2))"

    if [ "$WIRED_PROFILES" -gt 0 ]; then
        VISIBLE_BOTTOM=$(detail_viewport_bottom)
        PROFILE_MID=$(($(entry_top "$ETH_PROFILE_LIST" 0) + DEVICE_HEIGHT / 2))
        expect_entry 'the first connection profile is a drawn row' row \
            "$(entry_top "$ETH_PROFILE_LIST" 0)"
        profile=1
        while [ "$profile" -lt "$WIRED_PROFILES" ]; do
            top=$(entry_top "$ETH_PROFILE_LIST" "$profile")
            [ "$top" -lt "$VISIBLE_BOTTOM" ] || break
            expect_entry "connection profile $((profile + 1)) of $WIRED_PROFILES is drawn" \
                row "$top"
            profile=$((profile + 1))
        done

        step hover-ethernet-profile any plain 0.5 -- "move $ENTRY_BODY_X $PROFILE_MID"
        step hover-ethernet-profile-pill any plain 0.5 -- "move $PILL_X $PROFILE_MID"
        settle_role row_hover $(pill_probe "$PILL_X" "$(entry_top "$ETH_PROFILE_LIST" 0)")
    expect_colour 'a profile pill lights under the pointer' row_hover \
            $(pill_probe "$PILL_X" "$(entry_top "$ETH_PROFILE_LIST" 0)") \
            "$(palette_of panel row row_hover accent danger)"
    else
        skip_step hover-ethernet-profile 'this machine has no wired connection profiles'
        skip_step hover-ethernet-profile-pill 'this machine has no wired connection profiles'
    fi

    scroll_parity ethernet

    if [ "$LIVE_ETHERNET" -eq 1 ] && [ "$WIRED_PROFILES" -gt 0 ]; then
        WIRED_BEFORE=$WIRED_UP
        press_guarded ethernet-profile-toggle STATE 4.0 "$PILL_X" "$PROFILE_MID"
        discover_content
        expect_value 'pressing a profile pill changes the wired link' \
            "not $WIRED_BEFORE" "$([ "$WIRED_UP" = "$WIRED_BEFORE" ] &&
                echo "still $WIRED_UP" || echo "not $WIRED_BEFORE")"
        step ethernet-badge-toggle change STATE 4.0 -- \
            "move $(badge_x "$COL0_X") $(line_mid $LINE_NETWORK)" "click left"
    else
        skip_step ethernet-profile-toggle 'pass --live-ethernet to exercise it'
        skip_step ethernet-badge-toggle 'pass --live-ethernet to exercise it'
        undecided 'pressing a wired profile brings the link up or down' \
            'the link changes state' \
            'not run: it can drop the wired connection. Pass --live-ethernet to exercise it.'
    fi

    step close-ethernet-section change plain 1.4 -- \
        "move $(body_x "$COL0_X") $(line_mid $LINE_NETWORK)" "click left"
    expect_panel_height 'closing Ethernet takes those rows away again' "$CLOSED_HEIGHT"
fi

# --- scrolling with nothing open ---------------------------------------------
#
# With no section open it is the whole body that scrolls, and the shell scrolls
# it by whole LINES so that no row is ever half-drawn — overlay text carries no
# clip, and a row hanging over the top would print its name through the card
# above it (scene.rs:199-205). A panel whose rows all fit has nothing to move,
# and that is the assertion: the shell holds still rather than drifting.

step park-before-collapsed-scroll any plain 0.4 -- "move $PARK_X $PARK_Y"
# Where the body's rows sit, not what they say: the header card above them
# carries the machine's uptime and it ticks while nothing is being scrolled.
collapsed_shape() {
    drawn_bands $((CONTENT_X + 120)) "$BODY_TOP" $((PANEL_Y + CLOSED_HEIGHT)) 40 |
        awk '{ printf "%s+%s ", $1, $3 }'
}
COLLAPSED_BEFORE=$(collapsed_shape)
step collapsed-scroll-down any plain 0.8 -- "scroll 4"
COLLAPSED_DOWN=$(collapsed_shape)
step collapsed-scroll-up any plain 0.8 -- "scroll -8"
COLLAPSED_BACK=$(collapsed_shape)
if [ "$COLLAPSED_BEFORE" = "$COLLAPSED_DOWN" ]; then
    pass 'a panel whose rows all fit does not scroll at all' \
        "its rows stay at [ $COLLAPSED_BEFORE]" "they stayed at [ $COLLAPSED_DOWN]"
else
    expect_value 'the closed panel scrolls back to exactly where it started' \
        "its rows at [ $COLLAPSED_BEFORE]" "its rows at [ $COLLAPSED_BACK]"
fi
expect_padding_clear 'the closed panel paints nothing in its own padding'

# --- closing -----------------------------------------------------------------

step press-outside-panel change plain 1.4 -- "move $OUTSIDE_X $OUTSIDE_Y" "click left"
step panel-gone any plain 0.8 -- "move $OUTSIDE_X $OUTSIDE_Y"
expect_panel_gone 'pressing outside the panel dismisses it'

# Reopen once and close with Escape, so both exits are covered.
open_panel
step reopen-panel change plain 0.9 -- "move $PARK_X $PARK_Y"
expect_panel_height 'the panel reopens at the same resting height' "$CLOSED_HEIGHT"
step escape-closes-panel change plain 1.4 -- "key escape"
expect_panel_gone 'Escape dismisses the panel'

# ---------------------------------------------------------------------------
# Report
# ---------------------------------------------------------------------------

inject "quit"
sleep 0.4

restore_starting_state

{
    printf -- '-------------------------------------------------------------------------------\n\n'
    printf '%d steps, %d checks: %d passed, %d failed, %d not decidable here, %d for you to judge\n' \
        "$STEP_INDEX" "$CHECKS_RUN" "$PASSED" "$FAILED" "$SKIPPED" "$FINDINGS"
    if [ "$BLOCKED" -gt 0 ]; then
        printf '\n%d step(s) were blocked. They are not failures of their own: the shell\n' "$BLOCKED"
        printf 'stopped running at step %d and everything after it had nothing to aim at.\n' \
            "$PANEL_GONE_AT"
    fi
    printf '\n'

    # ---- the table -------------------------------------------------------
    #
    # One row per check, saying what was expected and what was found. Readable
    # without knowing anything about how any of it was measured.
    printf 'EVERY CHECK\n\n'
    printf '%-30s %-6s %-34s %s\n' STEP RESULT EXPECTED ACTUAL
    printf -- '-------------------------------------------------------------------------------------------------------\n'
    if [ -s "$TABLE" ]; then
        while IFS=$'\t' read -r step_label result label expected actual; do
            printf '%-30s %-6s %-34s %s\n' \
                "$step_label" "$result" "$label: $expected" "$actual"
        done <"$TABLE"
    else
        printf '(no checks were run)\n'
    fi
    printf -- '-------------------------------------------------------------------------------------------------------\n\n'

    # ---- what failed -----------------------------------------------------
    if [ "$FAILED" -gt 0 ]; then
        printf 'WHAT FAILED\n\n'
        awk -F'\t' '$2 == "FAIL" {
            printf "  %s\n      expected  %s: %s\n      actual    %s\n\n", $1, $3, $4, $5
        }' "$TABLE"
    else
        printf 'Nothing failed.\n\n'
    fi

    # ---- what could not be decided --------------------------------------
    if [ "$SKIPPED" -gt 0 ]; then
        printf 'WHAT COULD NOT BE CHECKED HERE\n\n'
        printf 'Not failures. Each says why the check could not be made on this machine,\n'
        printf 'so an empty list is never mistaken for a working one.\n\n'
        awk -F'\t' '$2 == "SKIP" { printf "  %-28s %s: %s\n", $1, $3, $5 }' "$TABLE"
        printf '\n'
    fi

    # ---- findings --------------------------------------------------------
    if [ -s "$FINDINGS_FILE" ]; then
        printf 'FOR YOU TO DECIDE\n\n'
        printf 'True, deliberate, and not something this harness should rule on.\n\n'
        awk -F'\t' '{ printf "  %s\n      %s\n      %s\n\n", $1, $2, $3 }' "$FINDINGS_FILE"
    fi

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

    if [ -s "$COST_SAMPLES" ] && [ -s "$COST_TIMELINE" ]; then
        printf '\nWhat each step cost\n'
        python3 "$REPO/scripts/step-cost.py" "$COST_SAMPLES" "$COST_TIMELINE" 12
    fi

    printf '\nKnown coverage gap: the control centre has no power-profile row. Power\n'
    printf 'profiles are a bar module (src/bar/model.rs), not a panel control, so no\n'
    printf 'step here can reach them. The Ethernet connection-profile rows are what\n'
    printf 'this sweep covers instead.\n'
    printf '\nScreenshots and logs: %s\n' "$OUT"
    printf 'Every check above was made against the frame its step'"'"'s PNG was written from.\n'
} | tee -a "$REPORT"

rm -f "$TABLE" "$FINDINGS_FILE"

printf '\nReport written to %s\n' "$REPORT"
[ "$FAILED" -gt 0 ] && exit 1
exit 0
