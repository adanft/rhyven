# Wayface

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

## What it does

**The resident service** (`wayface`, started once, no autostart shipped):

- A status bar on every output, arranged from a file: three lanes, plates or
  floating islands, and 18 named modules — `processor`, `ram`, `temperature`,
  `throughput`, `wifi`, `bluetooth`, `sound`, `microphone`, `backlight`,
  `battery`, `date`, `clock`, `workspaces`, `window-title`, `notifications`,
  `tray`, `control-center`, `power-profile`.
- A freedesktop notification server: toasts with expansion and departure
  animation, a notification centre, do-not-disturb, body markup with link
  extraction, actions, and bounded persistent history under
  `$XDG_STATE_HOME/wayface/notifications`.
- The desktop wallpaper, painted on a `background`-layer surface.
- A StatusNotifier watcher and host, so tray items have somewhere to register.
- A BlueZ pairing agent, for a device that asks to be trusted.
- Screen locking: it answers logind's `Lock` signal, holds a delay inhibitor so
  the machine cannot sleep before the screen is actually covered, and locks on
  its own after a configurable idle period through `ext-idle-notify-v1`.

**Overlay sessions**, one process per invocation, dismissed by Escape or an
outside click:

- An application launcher over XDG desktop entries, with icon-theme tiles.
- A control centre: output and input volume with per-application streams,
  device switching, brightness, Wi-Fi with PSK and enterprise secret prompts,
  wired profiles, and Bluetooth.
- Screenshots (area, window, monitor, everything), with delay and cursor
  options.
- A wallpaper gallery over `~/Wallpapers`.
- A power menu, a theme selector, and tray item menus.

**The lock screen** (`wayface lock`), built on `ext-session-lock-v1`: one
surface per output, the selected wallpaper under a scrim, the clock and a
localized date, the keyboard layout's name, and a password field. Authentication
runs in a child forked before this process connects to Wayland, so the process
that draws never runs a PAM module; the password lives in one locked,
undumpable page that is zeroed by hand and never in a `String`.

**The lock screen has not yet been exercised against a live compositor.** Every
claim above is backed by the source and the test suite, and the lock's Wayland
lifecycle is covered only by unit tests over its pure decisions. Keep a TTY
reachable the first time you run it.

## Commands

```text
wayface                       The resident service: bar, notifications, wallpaper
wayface launcher              Application launcher
wayface controlcenter [X] [CARD]  Quick controls, optionally opened on one card
wayface screenshot            Screenshot options
wayface wallpaper             Wallpaper gallery
wayface powermenu             Session and power actions
wayface lock                  Cover the session until the password opens it
wayface notifications         Open the resident notification centre
wayface theme [list|NAME]     Theme chooser, listing, or selection
wayface traymenu SVC PATH [X Y]   A tray item's own menu
```

## Configuration

Both files live in `$XDG_CONFIG_HOME/wayface/`, are parsed by a bounded subset
of TOML written by hand, and are optional: an absent file is this shell's own
answer, and a name the parser does not know costs that name and a log line
rather than the whole file.

`bar.toml` — what the bar shows and how it sits:

```toml
[bar]
left   = ["workspaces", "processor", "ram", "temperature", "tray"]
center = ["control-center", ["clock"], "power-profile"]
right  = ["throughput", "wifi", "bluetooth", "sound", "battery", "notifications", "date"]

background = false   # true paints the bar's own ground instead of islands
rounded    = 12      # pixels; the default is a capsule

[bar.margin]
top = 9
bottom = 3

[bar.spacing]
plate = 6
module = 12
```

A nested list is one plate under everything it holds. `bare` names the modules
nothing is drawn under. Every measure is bounded and independent.

`wayface.toml` — when the screen locks:

```toml
[session]
idle_lock_minutes = 10     # 0 never locks on idle; the default is 10
lock_before_suspend = true # holds a logind delay inhibitor until the screen is covered
```

Themes are selected with `wayface theme` and persist in the same directory; a
user catalogue in `themes.json` is read alongside the built-in palettes.

## Requirements

- A Rust toolchain, and a Wayland session whose compositor implements
  `zwlr_layer_shell_v1` (the bar and every overlay) and `ext-session-lock-v1`
  (the lock, which has no substitute). Hyprland provides both.
- System libraries: `wayland-client`, `wayland-egl`, `EGL`, `GLESv2`, `pango`,
  `pangocairo`, `cairo`, `xkbcommon`, `glib-2.0`, `gio-2.0`, `gobject-2.0`,
  `librsvg-2.0`, `libpng`, `libjpeg-turbo`, `libwebp`, `wireplumber-0.5`, and
  `pam`. Fontconfig and FreeType are reached underneath Pango rather than
  declared here.

```sh
pkg-config --modversion wayland-client wayland-egl egl glesv2 pango pangocairo \
  cairo xkbcommon glib-2.0 gio-2.0 gobject-2.0 librsvg-2.0 libpng libturbojpeg \
  libwebp wireplumber-0.5 pam
```

Optional at runtime, each degrading only its own feature: `wp_viewporter` and
`wp_fractional_scale_v1` (overlays and the lock; the resident's surfaces are
integer-scaled), `wl_data_device_manager` (clipboard), `ext_idle_notifier_v1`
(idle locking), `hyprland_focus_grab_manager_v1`, and logind (every lock
trigger except the command itself). Screenshots shell out to `grim`, `slurp`,
`hyprctl` and `wl-copy`.

## Build and install

```sh
cargo build --release
./install.sh          # builds, then installs to /usr/local/bin
```

Install `pam/wayface` to `/etc/pam.d/wayface` so the lock screen asks a stack of
its own; where that file is absent it asks `login` instead and says so in the
log.

Before completing a change:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build
```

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

`AGENTS.md` carries the rules this codebase is held to and is the place to start
before changing anything.

## Probes

`WAYFACE_TIMING_IMAGE=<path>` makes the icon decoder emit bounded timing records
for that image to stderr. Records carry event names, counts and microsecond
durations, never image content. `WAYFACE_LOG_LEVEL=debug` raises the log level.

Wallpaper previews persist only bounded RGBA thumbnails in
`$XDG_CACHE_HOME/wayface/wallpaper-thumbnails` (or a validated `$HOME/.cache`
fallback). Source images are never cached; stale or invalid entries are
discarded and the cache is capped at 16 MiB.
