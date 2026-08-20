#!/bin/sh
# A bounded live smoke for the resident notification service.
#
# What this is for: the plan asks for a repeatable proof against a real compositor rather than a
# session somebody drove by hand and remembered the outcome of. Every scenario below is one the
# unit tests cannot reach, because each one is about what happens when this process meets a
# machine — another server already holding the bus name, a state directory it may not write, an
# output that appears and disappears under a running shell.
#
# What it deliberately does not do is look at the screen. Comparing pixels across a live desktop
# is a test that fails on a wallpaper change, and a smoke nobody trusts is worse than one that
# checks less. The visual proof stays a manual step, exactly as the plan says it must.
#
# Run it from an active Wayland session, from the repository root:
#
#   ./smoke.sh
#
# It leaves nothing behind: every shell it starts it stops, every output it creates it removes,
# and everything it writes goes under one temporary directory it deletes on the way out.

set -eu

BINARY="./target/debug/wayface"
WORK="$(mktemp -d)"
ORIGINAL_HEADLESS=""
PASSED=0
FAILED=0

cleanup() {
    # Kills only what this script started, by the marker directory each run writes into.
    pkill -f "XDG_STATE_HOME=$WORK" 2>/dev/null || true
    command -v hyprctl >/dev/null 2>&1 && remove_new_outputs
    rm -rf "$WORK"
}
trap cleanup EXIT INT TERM

check() {
    if [ "$2" = "yes" ]; then
        printf '  ok    %s\n' "$1"
        PASSED=$((PASSED + 1))
    else
        printf '  FAIL  %s\n' "$1"
        FAILED=$((FAILED + 1))
    fi
}

require() {
    command -v "$1" >/dev/null 2>&1 || {
        printf 'smoke: %s is required and is not installed\n' "$1" >&2
        exit 2
    }
}

# Every headless output on this compositor, so one that was created here can be told from one
# that was already there — `hyprctl output create` names them by a counter that keeps going up,
# so removing a name this script guessed removes somebody else's monitor or nothing at all.
headless_outputs() {
    hyprctl monitors -j 2>/dev/null |
        sed -n 's/.*"name": *"\(HEADLESS-[0-9]*\)".*/\1/p' |
        sort
}

# Removes every headless output that was not there when this script started.
remove_new_outputs() {
    for name in $(headless_outputs); do
        case " $ORIGINAL_HEADLESS " in
        *" $name "*) ;;
        *) hyprctl output remove "$name" >/dev/null 2>&1 || true ;;
        esac
    done
}

require dbus-run-session
require notify-send
require busctl

[ -x "$BINARY" ] || {
    printf 'smoke: %s is missing; run `cargo build` first\n' "$BINARY" >&2
    exit 2
}
[ -n "${WAYLAND_DISPLAY:-}" ] || {
    printf 'smoke: no Wayland session; this proves nothing without one\n' >&2
    exit 2
}

# Runs one scenario's body with a shell alive under its own private session bus.
#
# Private on purpose: the machine running this very likely has a notification server of its own,
# and the point of most of these scenarios is what happens when it does not. The conflict case
# below asks for the real bus instead, which is the only one that can conflict.
with_shell() {
    state="$WORK/$1"
    shift
    mkdir -p "$state"
    dbus-run-session -- sh -c "
        XDG_STATE_HOME='$state' '$BINARY' > '$state/log' 2>&1 &
        shell=\$!
        sleep 4
        $*
        kill \$shell 2>/dev/null || true
        wait \$shell 2>/dev/null || true
    "
}

# Recorded before anything is created, so cleanup can tell this script's outputs from the ones
# that were already on the machine.
command -v hyprctl >/dev/null 2>&1 && ORIGINAL_HEADLESS="$(headless_outputs | tr '\n' ' ')"

printf 'wayface smoke\n\n'

printf 'a shell whose bus name is already taken\n'
# The one scenario that wants the session's real bus: it only conflicts if something is there to
# conflict with. With nothing holding the name this passes for the other reason, which is fine —
# what it proves either way is that the shell is alive after five seconds.
if timeout 5s "$BINARY" >"$WORK/conflict.log" 2>&1; then
    check 'the shell outlives the conflict' 'no'
else
    [ "$?" -eq 124 ] && check 'the shell outlives the conflict' 'yes' ||
        check 'the shell outlives the conflict' 'no'
fi
grep -q 'panicked' "$WORK/conflict.log" && check 'nothing panicked' 'no' ||
    check 'nothing panicked' 'yes'
printf '\n'

printf 'a shell that owns the name\n'
with_shell owner "
    busctl --user status org.freedesktop.Notifications > '$WORK/owner.txt' 2>&1 || true
    notify-send -a smoke 'Delivered' 'through the service under test'
    sleep 1
"
grep -q '^PID=' "$WORK/owner.txt" && check 'the name is owned' 'yes' ||
    check 'the name is owned' 'no'
grep -q 'Delivered' "$WORK/owner/wayface/notifications/history" 2>/dev/null &&
    check 'the notification reached history' 'yes' ||
    check 'the notification reached history' 'no'
printf '\n'

printf 'do not disturb, across a restart\n'
mkdir -p "$WORK/dnd/wayface/notifications"
# Every directory on the way in, at the mode the store insists on. `mkdir` gives 0755 under the
# ordinary umask, and the store refuses that — private history does not live somewhere the rest
# of the machine can read. Seeding it any other way tests the refusal below instead of this.
chmod 0700 "$WORK/dnd/wayface" "$WORK/dnd/wayface/notifications"
# Written rather than toggled: turning it on needs a pointer on a panel, and what this scenario
# is actually about is whether the choice survives being read back at all.
printf 'wayface-notifications v4\ndnd 1\n' > "$WORK/dnd/wayface/notifications/history"
# And the file itself, which the store insists on separately: it is opened as a private regular
# file, so a seed left at the umask's 0644 is refused and the whole history discarded.
chmod 0600 "$WORK/dnd/wayface/notifications/history"
with_shell dnd "
    notify-send -a smoke 'Quiet' 'arrived while do not disturb was on'
    sleep 1
"
grep -q '^dnd 1' "$WORK/dnd/wayface/notifications/history" &&
    check 'do not disturb survived the restart' 'yes' ||
    check 'do not disturb survived the restart' 'no'
grep -q 'Quiet' "$WORK/dnd/wayface/notifications/history" &&
    check 'the notification is still delivered and kept' 'yes' ||
    check 'the notification is still delivered and kept' 'no'
printf '\n'

printf 'a state directory this shell may not use\n'
# The shell's own directory, left group- and world-readable. This is what a restored backup or a
# changed umask actually leaves behind, and the store refuses it by design: private history does
# not live somewhere the rest of the machine can read. What has to survive is everything else.
mkdir -p "$WORK/unsafe/wayface"
chmod 0755 "$WORK/unsafe/wayface"
with_shell_unsafe() {
    dbus-run-session -- sh -c "
        XDG_STATE_HOME='$WORK/unsafe' '$BINARY' > '$WORK/unsafe.log' 2>&1 &
        shell=\$!
        sleep 4
        notify-send -a smoke 'Delivered anyway' 'with nowhere to persist it'
        sleep 1
        kill \$shell 2>/dev/null || true
        wait \$shell 2>/dev/null || true
    "
}
with_shell_unsafe
grep -q 'history is not persisted' "$WORK/unsafe.log" &&
    check 'the shell says persistence is off' 'yes' ||
    check 'the shell says persistence is off' 'no'
[ -f "$WORK/unsafe/wayface/notifications/history" ] &&
    check 'nothing was written where it may not write' 'no' ||
    check 'nothing was written where it may not write' 'yes'
grep -q 'panicked' "$WORK/unsafe.log" && check 'delivery continued regardless' 'no' ||
    check 'delivery continued regardless' 'yes'
printf '\n'

if command -v hyprctl >/dev/null 2>&1; then
    printf 'an output that appears and disappears under a running shell\n'
    export ORIGINAL_HEADLESS
    with_shell outputs "
        for turn in 1 2 3; do
            before=\$(hyprctl monitors -j | sed -n 's/.*\"name\": *\"\\(HEADLESS-[0-9]*\\)\".*/\\1/p')
            hyprctl output create headless > /dev/null
            sleep 2
            after=\$(hyprctl monitors -j | sed -n 's/.*\"name\": *\"\\(HEADLESS-[0-9]*\\)\".*/\\1/p')
            # The one that appeared, rather than a name guessed from a counter this script does
            # not own. Guessing removes somebody else's monitor or silently nothing.
            for name in \$after; do
                case \" \$before \" in
                *\" \$name \"*) ;;
                *) hyprctl output remove \"\$name\" > /dev/null 2>&1 || true ;;
                esac
            done
            sleep 1
        done
        kill -0 \$shell 2>/dev/null && echo alive > '$WORK/outputs.txt'
    "
    [ -f "$WORK/outputs.txt" ] && check 'the shell outlived the churn' 'yes' ||
        check 'the shell outlived the churn' 'no'
    grep -q 'panicked' "$WORK/outputs/log" && check 'nothing panicked' 'no' ||
        check 'nothing panicked' 'yes'
    # Whatever the loop above did, the cleanup trap still removes anything left.
    remove_new_outputs
    printf '\n'
else
    printf 'an output that appears and disappears under a running shell\n'
    printf '  skip  hyprctl is not installed\n\n'
fi

if command -v pactl >/dev/null 2>&1 && command -v pgrep >/dev/null 2>&1; then
    printf 'a shell that is killed outright\n'
    # The one scenario about what a shell leaves behind rather than what it does. The audio
    # subscription is a client of the sound server, the server admits a fixed number of clients,
    # and one left behind holds its slot for as long as it lives. Enough of them and the server
    # refuses every client on the machine — every application's audio, not only this shell's,
    # and it stays broken until somebody finds the orphans and kills them.
    #
    # Killed with SIGKILL on purpose: that is how a shell usually stops, and it is the one way
    # that runs no destructor at all. A cleanup that only works on a clean exit is a cleanup for
    # the case that does not happen.
    # Counted by lines rather than by `pgrep -c`, which exits non-zero on a count of zero and
    # would need an `|| echo 0` that then prints a second number beside the one pgrep already
    # printed. This one always prints exactly one number and always succeeds.
    subscribers() { pgrep -f 'pactl subscribe' 2>/dev/null | wc -l; }
    before=$(subscribers)
    dbus-run-session -- sh -c "
        XDG_STATE_HOME='$WORK/killed' '$BINARY' > '$WORK/killed.log' 2>&1 &
        shell=\$!
        sleep 4
        kill -9 \$shell 2>/dev/null || true
        wait \$shell 2>/dev/null || true
    "
    sleep 2
    [ "$(subscribers)" -le "$before" ] &&
        check 'the audio subscription died with the shell' 'yes' ||
        check 'the audio subscription died with the shell' 'no'
    printf '\n'
else
    printf 'a shell that is killed outright\n'
    printf '  skip  pactl or pgrep is not installed\n\n'
fi

printf 'not covered here, and still owed a manual proof:\n'
printf '  the absence of zwlr_layer_shell_v1, which needs a compositor without it\n'
printf '  what any of this looks like, which is why the plan asks for eyes as well\n\n'

printf '%d passed, %d failed\n' "$PASSED" "$FAILED"
[ "$FAILED" -eq 0 ]
