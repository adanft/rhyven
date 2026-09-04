# Rhyven

A session-scoped Wayland shell client for Hyprland, written in Rust 2024 with no
third-party Rust crates. It is not a compositor, a display manager, or a
privileged daemon: it is a client of a compositor somebody else wrote, and every
system library it touches is reached through explicit FFI it maintains by hand.

It is two shapes of process. One resident service stays up for the session and
owns everything that has to be there when nobody asked — the bar, the
notification server, the wallpaper. Everything a person opens deliberately is a
short-lived process of its own, one per invocation, that exits when dismissed.
The lock screen is a third shape, living exactly as long as the screen is
covered.

## Documentation

| | |
| --- | --- |
| **[docs/USAGE.md](docs/USAGE.md)** | Installing, running, and configuring it |
| **[docs/DEVELOPING.md](docs/DEVELOPING.md)** | Working on the source |
| **[AGENTS.md](AGENTS.md)** | The rules this codebase is held to |
| **[docs/plans/](docs/plans/)** | Phase plans for the notification server and the bar |

## What it does

**The resident service** (`rhyven`, started once, no autostart shipped): a
status bar on every output arranged from a file — three lanes, plates or
floating islands, 18 named modules; a freedesktop notification server with
toasts, a centre, do-not-disturb, markup and actions, and bounded persistent
history; the desktop wallpaper; a StatusNotifier watcher and host; a BlueZ
pairing agent; and screen locking on logind's `Lock` signal, before suspend, and
after a configurable idle period.

**Overlay sessions**, one process per invocation, dismissed by Escape or an
outside click: an application launcher over XDG desktop entries; a control
centre with per-application volume, device switching, brightness, Wi-Fi
including enterprise secrets, wired profiles and Bluetooth; screenshots; a
wallpaper gallery; a power menu; a theme selector; and tray item menus.

**The lock screen** (`rhyven lock`), on `ext-session-lock-v1`: one surface per
output, the wallpaper under a scrim, the clock, the keyboard layout and a
password field. Authentication runs in a child forked before this process
connects to Wayland, so the process that draws never runs a PAM module; the
password lives in one locked, undumpable page that is zeroed by hand and never
in a `String`.

> **The lock screen has not yet been exercised against a live compositor.**
> Every claim above is backed by the source and the test suite, and the lock's
> Wayland lifecycle is covered only by unit tests over its pure decisions. Keep
> a TTY reachable the first time you run it.

## Quick start

Requires a compositor with `zwlr_layer_shell_v1` and `ext-session-lock-v1`
(Hyprland has both), and the system libraries listed in
[docs/USAGE.md](docs/USAGE.md#requirements).

```sh
cargo build --release
./install.sh                                  # installs to /usr/local/bin
sudo install -m 644 pam/rhyven /etc/pam.d/rhyven
rhyven                                        # the resident service
```

```text
rhyven launcher | screenshot | wallpaper | powermenu | notifications
rhyven controlcenter [X] [CARD]
rhyven lock
rhyven theme [list|NAME]
```

Configuration is two optional files in `$XDG_CONFIG_HOME/rhyven/` — `bar.toml`
for what the bar shows and how it sits, `rhyven.toml` for when the screen locks.
Both are read by a bounded subset of TOML written by hand. An absent file is
this shell's own answer; a name the parser does not know costs that name and a
log line, never the whole file. See
[docs/USAGE.md](docs/USAGE.md#configuration-files).

## Architecture

```text
platform  The FFI boundary: Wayland, xkbcommon, Pango/Cairo, D-Bus, PAM, logind,
          WirePlumber, image decoding — each ABI owned by exactly one module
features  Model, policy, and pure layout, one directory per behaviour, named for
          the behaviour and never the technology
runtime   Which process hosts what: the resident service, overlay sessions, and
          the lock session
render    EGL/GLES resources and the drawing of UI primitives; it mutates no
          application state
shared/ui Reusable geometry and style, independent of Wayland and OpenGL
```

`platform::wayland` is the only module that knows Wayland opcodes and C ABI
details; hand-written protocol metadata is checked by a test against the XML
vendored under `protocols/`, which fails rather than skipping. The event loop
uses `wl_display_prepare_read`/`read_events`/`cancel_read`/`dispatch_pending`
with a `timerfd`, never blocking dispatch and never busy polling. Blocking
work — image decoding, D-Bus round trips, icon resolution — runs on workers that
wake the loop through `eventfd` and return bounded, generation-tagged messages.

[docs/DEVELOPING.md](docs/DEVELOPING.md) takes that apart properly.
`AGENTS.md` carries the rules, and is the place to start before changing
anything.

## Credits

The bar's workspace pill behavior, the Hyprland workspace-to-output mapping
rule, icon resolution, the CPU sensor ladder, scroll handling and several
notification behaviors were worked out by reading
[Noctalia](https://github.com/noctalia-dev/noctalia) (MIT), and are
attributed at each site in the source. Rhyven reimplements them in its own
architecture; no Noctalia code is distributed here.
