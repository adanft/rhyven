# Rhyven Agent Guide

Rhyven is a session-scoped Wayland shell client for an existing compositor. It is not a compositor, display manager, or privileged daemon.

## Project constraints

- Write Rust 2024 without third-party Rust crates.
- Native authentication additionally permits `polkit-agent-1` and `polkit-gobject-1` through `src/platform/polkit/ffi.rs`. This is an unprivileged native agent boundary, not a custom D-Bus agent, direct helper transport, or a change to the lock screen's PAM policy. `src/platform/secret.rs` owns shared protected response storage; `pam` re-exports its existing lock API. See `docs/authentication-backend.md` for native allocation and cleanup limits.
- System libraries are allowed through explicit FFI: `wayland-client`, `wayland-egl`, `EGL`, `GLESv2`, `pango-1.0`, `pangocairo-1.0`, `xkbcommon`, `glib-2.0`, `gio-2.0`, `gobject-2.0`, `rsvg-2`, `cairo`, `png16`, `turbojpeg`, `webp`, `wireplumber-0.5`, and `pam`. Fontconfig and FreeType are named nowhere in this tree: family resolution and rasterization reach them underneath Pango, which is the boundary this shell actually declares, and a `#[link]` for either would claim an ABI no module here spells. GLib/GIO provide schema-safe icon-theme policy access; `src/platform/font.rs` owns Pango/PangoCairo and text-specific Cairo FFI; `src/platform/cairo.rs` owns shared Cairo image-surface and context ABI details; librsvg/Cairo, libpng, libjpeg-turbo, and libwebp only perform bounded local image decoding; `src/platform/wireplumber.rs` owns the WirePlumber ABI, which is how this shell reaches PipeWire at all; `src/platform/pam.rs` owns the libpam ABI, and authentication runs in a child forked before the Wayland connection exists, so the rendering process never runs a PAM module. `pam/rhyven` is the stack that child asks, installed to `/etc/pam.d/rhyven`; where it is absent the child asks `login` and the shell logs the fallback.
- `zwlr_layer_shell_v1` is required for the launcher. Report a clear unsupported error when it is absent; do not pretend that `xdg_toplevel` is equivalent. `xdg_wm_base` is required for the file manager, which is an ordinary window and never a layer surface. `ext-session-lock-v1` is required for the lock in the same way, and there is no substitute at all: a layer surface over the outputs is a picture of a lock screen, not one, because the compositor neither blanks behind it nor keeps it up when the client dies.
- Keep the initial architecture proportional. Do not add a toolkit, ECS, Tokio, plugins, or a scene graph until a concrete feature needs one.

## Protocol source and compatibility

- Hyprland is the initial target compositor. Treat behavior not guaranteed by Wayland or `wlr-layer-shell` as compositor-specific and document it.
- Verify manually maintained opcodes, signatures, and interface versions against the upstream Wayland protocol XML before changing FFI. Where a protocol's XML is vendored under `protocols/`, a test compares the hand-written tables against that copy and fails rather than skipping, so the check does not depend on what a machine happens to have installed.
- Prefer `wayland-scanner` generated bindings when protocol coverage grows enough that manual metadata becomes risky.
- Detect optional protocols at runtime and define feature-local degradation. Do not claim support for a compositor or protocol that has not been validated.
- Clipboard uses core `wl_data_device_manager` and is feature-local: missing global disables Ctrl+C/Ctrl+X/Ctrl+V without affecting editing. A selection request is issued only from a current seat input serial and that serial must be discarded on focus, capability, or seat loss. Limit what is received and close every transferred descriptor. Content other than text goes whole or not at all: a list of files cut short is another list. A feature asks for it through `OverlayClipboardIntent::{Offer, Fetch, Clear, Drag}` and never sees a proxy; dragging is the same transfers in `src/runtime/overlay/session/drag.rs`, where Hyprland says a drag left right after it says it was dropped; which formats mean files is `features/files/clipboard.rs`'s to know, and `src/platform/uri.rs`'s how a path is written in them.

## Module boundaries

- `src/platform/wayland.rs`: the only module that knows Wayland protocol opcodes, Wayland C ABI
  details, and the enumerated values the protocols define. Both runtimes used to declare the
  layer, anchor, keyboard-interactivity, seat-capability, key-state, axis and button values for
  themselves; the rule below — check a manually maintained value against the upstream XML — can
  only be kept where the values live.
- `src/platform/font.rs`: the only module that knows Fontconfig/FreeType/Pango/PangoCairo and text-specific Cairo C ABI details. Resolve text families through Pango descriptions and system fallback; never hardcode font paths.
- `src/platform/cairo.rs`: the only module that knows shared Cairo image-surface and context C ABI
  details used by text and icon rasterization. Its surface and context destroy themselves, and its
  pixel bytes arrive bounded to the rows Cairo allocated; no consumer destroys a Cairo object by
  hand or rebuilds a slice from a pointer and a stride.
- `src/platform/xkb.rs`: the only module that knows the xkbcommon C ABI details.
- `src/platform/pam.rs`: the only module that knows the libpam C ABI, and the only one that
  forks. The checker child is spawned before this process connects to Wayland, fed one password
  at a time through a pipe, and answers accepted, rejected or failed; the password on this side
  lives in a `Secret`, one locked page zeroed by hand, and never in a `String`.
- `src/platform/descriptor.rs`: the only module that spells `open(2)`'s flags, and the only one
  that makes a descriptor it was handed non-blocking. `eventfd`, `timerfd_create`, `inotify_init1`
  and `socket` each document the two creation flags under their own prefix, and `openat2` takes the
  whole set in a wider field; they are one set of numbers either way. Each module keeps its own
  syscall ABI and names the flags from here rather than writing the octal again, widening at the
  one call whose ABI asks for it; a module that needs `O_NONBLOCK` on a descriptor it did not open
  calls `set_nonblocking` rather than spelling the `fcntl` read-modify-write for itself.
- `src/platform/timer.rs`: the only module that knows Linux `timerfd`/`poll` C ABI details.
- `src/platform/wake.rs`: the only module that knows Linux `eventfd` C ABI details. Every worker
  that wakes the loop from its thread owns a `WakeChannel` and calls `signal`/`drain`; none of them
  opens a descriptor, writes a counter, or spells the flags itself.
- `src/platform/gvariant.rs`: the only module that knows how to read a `GVariant`. Its accessors
  check the variant's type before reading it, so a read that would be undefined answers `None`
  instead of depending on the caller having checked first. Getting the pointer is the bus client's
  job; making sense of it is this module's.
- `src/platform/logind.rs`: the only module that knows the `org.freedesktop.login1` interfaces —
  the session's own object path, its `Lock` and `Unlock` signals, the manager's `PrepareForSleep`,
  and the descriptor a delay inhibitor is. It locks nothing itself: what it provides is who asked
  and what is waiting, and the inhibitor's whole mechanism is that the descriptor stays open, so
  the hold is a value somebody owns rather than a promise to call something later. Signals follow
  the shell's rule for every bus client — the signal says something moved and a property read says
  what, which is why a suspend that began and ended between two turns reads as awake rather than
  as two events to replay.
- `src/runtime/resident/`: the resident `rhyven` service (started once, no autostart), `ResidentRuntime` in `mod.rs`, with the bar's hosting in `bar.rs`, the desktop wallpaper in `wallpaper.rs`, and the lock supervisor in `lock.rs`. Notifications are its reason to exist: D-Bus, storage, and the toast/center surfaces. Everything else here is a passenger, and they are passengers for one reason — they share this runtime's Wayland connection, its bus, its Hyprland sockets and its one listener table, and none of them is worth a process of its own. The status bar has no logic in common with notifications. Neither has the wallpaper it paints under everything, the StatusNotifier watcher and host that feed the tray module, the BlueZ pairing agent that answers a device asking to be trusted, or the logind and idle supervisor that starts `rhyven lock` — the last of which cannot live any closer to the lock than this, because a lock forks its password checker before touching Wayland and this runtime has been connected since it started.
- `src/runtime/lock/`: the session lock (`rhyven lock`), one process for as long as the screen is covered. A sibling of the overlay session rather than a kind of one: a lock surface has its own role, takes no focus grab, and cannot be dismissed — the reasons an overlay exists are the reasons a lock must not. It owns one model for every output and one surface, renderer and pacing per output, and it shares with the overlay only what any Wayland session needs — the keyboard and its repeat, the poll transaction, render eligibility, a bound global beside its registry name. The checker is forked in `run()` before this process connects to anything, and the order is the design: everything else can only follow it.
- `src/runtime/overlay/session.rs`: the short-lived overlay session (`rhyven launcher|screenshot|wallpaper`), one process per invocation acquired through `platform::control`. Owns its own Wayland lifecycle, input, and render pacing; shares no runtime state with the resident service.
- `src/runtime/overlay/role.rs`: the only thing that differs between a panel and an ordinary window. `OverlaySession::window` hosts a feature on an `xdg_toplevel` with the same input, scaling, pacing and drawing; a window holds no control slot, so each `rhyven files` is one more window.
- `src/platform/files.rs`: the only module that lists directories and reads files for the file manager, one thread for folders and previews and up to four for thumbnails, none of it writing to what it reads. `src/platform/thumbnail.rs` owns the decoded-preview disk cache it shares with the wallpaper gallery; `src/platform/places.rs` finds the user's configured folders and removable mounts, never creating one; `src/platform/details.rs` describes files and adds up what folders hold, one thread for as long as somebody is looking; `src/platform/drives.rs` is the only module that knows GIO's volume monitor, on a thread of its own that owns GLib's default main context, because a question to it may wait for a disk; `src/platform/names.rs` owns how file names compare, accents aside for a search and by the system's language for an order, through a locale of its own rather than `setlocale`; `src/platform/gio.rs` asks GIO which icon each entry has, with no table of kinds or folders here, and opens a file with its default application. `src/platform/file_manager1.rs` is the only module that knows `org.freedesktop.FileManager1`, answered by a short-lived process the bus starts (`features/files/service.rs`), not by the resident. `desktop/` holds the entry and the service file `install.sh` puts in place; choosing the default is the user's, through the desktop's own means, and nothing here does it for them.
- `src/platform/default_apps.rs`: which application opens each kind of thing, for every desktop and not for this shell alone. It writes only the common `mimeapps.list`, through GIO, and never a desktop's own `<desktop>-mimeapps.list`: that one is read first, so a choice it decides otherwise is reported with the file's name; `desktop_lists.rs` owns what those files are called. It also opens files, by GIO except for an application that runs in a terminal, which gets the user's own. `src/platform/terminal.rs` owns which terminal is the user's, `TERMINAL` and `xdg-terminals.list` included, because no type stands for one. A test build changes neither.
- `src/platform/file_ops.rs`: the only module that changes a user's files. It overwrites nothing, and deletes nothing for good but what is already in the trash, when told to empty it: what is in the way goes to the trash, every final step is a rename that refuses a taken name, a copy is made under a hidden name until it is whole, and an original on another disk goes only after its copy is flushed. Keep each of those held by a test. `src/platform/archive.rs` is the only module that knows `bsdtar`, run as a child and never linked because what it reads was made by strangers. `src/platform/trash.rs` puts things in the desktop's trash through GIO, finds where they went, and says what is in it, at home and on each disk; only it can make the `Trashed` that emptying takes, and it believes nothing a disk brings that leads off that disk. A test build never touches the real one.
- `src/runtime/auth_agent/`: the optional standalone `rhyven polkit` process. Owns its own layer-shell lifecycle without an overlay control slot or focus-grab dismissal. Native objects stay in `platform/polkit`'s owner thread; hidden input uses XKB borrowed delivery and protected storage, never `SessionInput`'s ordinary string/repeat cache. Authentication is not a secure desktop or proof of privileged-operation success.
- `src/features/`: model, policy, and pure layout for every capability this shell has, one directory per behaviour, named for the behaviour and never the technology (the pairing dialog is `pairing`, not "bluetooth"). Which process hosts a feature is `runtime`'s concern, not this directory's: the resident service hosts `bar`, `notifications` and `pairing`, and paints the desktop wallpaper besides; the overlay session hosts `launcher`, `screenshot`, `wallpaper`, `controlcenter`, `traymenu`, `powermenu` and `themeselector`, one process per invocation, and `files` in a window of its own; the lock session hosts `lockscreen`, one process for as long as the screen is covered. A feature's own bus agents belong to whoever hosts it, which is why the NetworkManager secret agent registers from the control center rather than the resident: it exists to answer a passphrase prompt nobody but that panel can put on screen.
- `src/render.rs`: owns EGL/GLES resources and consumes UI primitives; it must not mutate application state.
- `src/shared/ui/`: pure reusable geometry and style values shared across features. Keep it independent of Wayland and OpenGL where practical.

## Architecture principles

- Give each module one current reason to change. Keep related responsibilities cohesive; extract only when a real responsibility or dependency boundary exists.
- Keep dependencies directed toward stable owners and prevent cycles. Share behavior through a lower-level owner or a narrow contract, never through mutual imports.
- Make module APIs explicit and keep visibility private by default. Use `pub(super)` or `pub(crate)` only for actual consumers; prefer local value types over leaking raw primitives when they protect invariants.
- Compose concrete types by default. Introduce a small, caller-owned trait only at a volatile external boundary or a real test seam, never as speculative dependency-injection or service infrastructure.
- Apply the Law of Demeter: pass narrow values or capabilities across boundaries instead of traversing nested platform or session state.
- Keep functional core and imperative shell separate. Policy, layout, and cache helpers remain independent of Wayland, EGL, filesystem, processes, timers, and workers; their owning adapters perform effects.
- Do not use mutable globals. Give authoritative state one owner; parse and validate configuration at the platform or startup boundary, then pass typed values instead of scattering environment lookups. Retain legitimate XDG and system-adapter reads at their boundaries.
- Organize feature code by behavior while `platform`, runtime, and rendering remain technical ownership boundaries. Do not force DDD bounded contexts, a crate-per-module workspace, general Repository traits, third-party DI/config/error crates, or async frameworks without a current need: Rhyven forbids third-party Rust crates and rejects premature architecture.

## Render contract

- UI layout uses logical coordinates; `render` converts primitives to physical buffer coordinates using the active integer output scale.
- Output premultiplied alpha from GLES shaders so anti-aliased edges composite without halos.
- EGL/GLES is the visual backend. Do not introduce `wl_shm` as a parallel rendering path without a concrete fallback requirement.
- Typography layout stays logical in `src/shared/ui/`; the renderer scales text to physical pixels, shapes and rasterizes complete Pango/Cairo runs, and owns/deletes their GLES textures. Use grayscale alpha textures with premultiplied shader output.

## Wayland lifecycle rules

- Bind globals at `min(advertised_version, supported_version)`.
- Handle `wl_registry.global_remove` and only locally destroy dependent proxies after removal.
- Give every `wl_surface` exactly one role for its lifetime.
- Configure layer-surface properties before its initial null-buffer commit.
- Never attach/present the first buffer before the initial `configure` is acknowledged.
- Treat seat capabilities and outputs as dynamic; create and destroy dependent objects as they appear or disappear.
- Keep at most one pending `wl_surface.frame` callback. Render only when `dirty` and frame-ready.
- Integrate timer-driven input through Linux `timerfd` and `poll` with `wl_display_prepare_read`/`read_events`/`cancel_read`/`dispatch_pending`; never use blocking `wl_display_dispatch`, busy polling, or a worker thread. Keep keyboard repeat and caret blink event-driven and frame-paced; rearm one-shot deadlines after every input/lifecycle transition.
- Keep layout in logical coordinates. Apply integer output scale to buffer dimensions, UI primitives, radii, borders, and antialias softness together.
- Add fractional scaling only when both `wp_fractional_scale_v1` and `wp_viewporter` are implemented.

## FFI and Rust safety

- Keep unsafe blocks narrow and document their invariants with `SAFETY` comments.
- Never panic or use `expect` in an `extern "C"` callback. Mark the app unavailable or stop it cleanly instead.
- Close file descriptors transferred by Wayland protocols, including `wl_keyboard.keymap` FDs.
- Use C string literals (`c"..."`) for C API strings.
- Prefer value objects and pure helpers for UI geometry; validate or sanitize externally configurable visual values before rendering.

## Validation

Before debugging a startup or graphics failure, verify that the active Wayland session exposes the required system libraries:

```sh
pkg-config --modversion wayland-client wayland-egl egl glesv2 fontconfig freetype2 pango pangocairo xkbcommon glib-2.0 gio-2.0 gobject-2.0 librsvg-2.0 cairo libpng
```

Run before completing Rust changes:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build
```

For lifecycle/rendering changes, also run a bounded smoke test from an active Wayland session:

```sh
if timeout 5s cargo run --quiet; then
  exit 0 # The user dismissed the launcher normally.
else
  exit_code=$?
  test "$exit_code" -eq 124 # Expected: launcher stayed alive for five seconds.
fi
```

Exit code `124` is success only because `timeout` stopped a still-running launcher. Any other non-zero result is a startup or runtime failure.

## Current scope

The bar's arrangement is read from `$XDG_CONFIG_HOME/rhyven/bar.toml`, a `[bar]` table with a `left`, a `center` and a `right` list of module names. Order and presence only as far as content goes: what a module says is not configurable. How far apart things sit is — `[bar.spacing]` names `plate` (the seam between plates), `module` (between modules sharing one), `reading` (between a mark and its text), `padding` (inside a plate) and `pills` (between workspace pills), each bounded like the edges and each alone. Every gap separates a pair, so no measure puts air where there is only one thing: a mark-only module has no reading gap, a mark that is not drawn holds no slot open, and a reading that measures nothing is not a side either — the paint follows the same rule the width was measured by, and a plate hugs exactly what is on it — the two pixels of clipping insurance a measured reading carries ride in its paint box, never in the stored width, so the words end where the module does. The relations stay this shell's — a solo plate keeps six less padding than a run's and the pills' plate two less, floored at nothing, and tray icons keep half the module gap. `window-title` shows the focused window's name beside a mark drawn a size up in the theme's informational tone — the words stay reading-sized at prose weight, the one prose-weight text on the row — fed by Hyprland's own focus and title events — measured against the room its lane has left rather than against a count of characters, because its reading is the one a third party writes: it is the one module the row squeezes rather than drops, taking every pixel the lane has and ellipsized against that box, down to a floor of about sixteen characters of words under which it is dropped like anything else — a hundred and twenty characters is only what bounds the prose itself, so the one lane that squeezes nothing cannot be widened without limit by somebody else's title. Gone entirely while focus rests on no window, and following in-place renames only for the window actually holding focus. Every module goes in whichever lane names it, the clock and the workspaces included — both are modules like the rest, and a file that names one nowhere is a bar without it. The pills answer to the room their lane leaves them, showing fewer rather than none, and keep a plate nothing else may share. A list inside a lane is one plate under everything it holds, and `bare` is a list of its own naming the modules nothing is drawn under wherever they sit; a lane written flat keeps this shell's own rule for where the plates fall — the date and the clock open islands of their own, and the notification indicator seats with the readings, so this shell's right lane ends `…, microphone, notifications` on one plate and `date` alone at the edge. The narrow-bar guarantee is positional: whatever a lane puts last is the row's anchor and always drawn, and the file chooses what that is. A file that names no `bare` gets `model::floats_free`, the one owner of that answer — the tray, whose icons are somebody else's artwork, and the two marks the row draws a size up, the power profile and the door into the control center, neither of which is a reading. Naming `bare` replaces that answer rather than adding to it, the way naming a lane replaces that lane. Where a plate opens and whether there is one are stamped on the module as the lanes are arranged, so the layout — which never sees a file — reads one answer. The center is centered on the bar itself, not on the room its neighbours left over, and what is centered is the whole lane rather than one plate inside it. `background = true` paints the bar's own plate in the theme's floor instead of letting the wallpaper through, held in from the screen on all four sides, and moves the module plates one rung up to `surface` so the groups a file spells out stay legible on it; absent or `false` is the shell's own look, islands floating on whatever is behind them. A ground is the row it holds rather than a frame around it — the same height, painted under it — so turning one on costs the bar no room. The row is not held in from it either: the plate at each end begins and ends exactly where the ground does, so the two read as one shape in two tones. Each of those ends is therefore painted once — where a plate caps an end the ground stops a radius short of it and squares that corner, under the plate's own opaque middle, because two smoothed edges on the same pixels add their coverages rather than one covering the other. `rounded` is a number of pixels and nothing else, clamped to half the height it turns so anything past that is a capsule — which is why there is no word for one — and it turns the bar's own plate and every plate on it alike; the workspace pills keep their own capsule, being a size down and a shape of their own. `[bar.margin]` and `[bar.padding]` each name `top`, `bottom`, `left` and `right` in logical pixels, each bounded and each independent — the margin is outside the bar's own box and the padding inside it, holding the row in from its edge. A padding side nobody names is nothing, because the bar has never had air inside it for a shell answer to exist; a margin side nobody names takes this shell's own; that margin answer is not one answer — the islands hang nine above and three below, a plate hangs six and six, and either is a row of thirty in a bar of forty-two. The bar's height is derived from those margins rather than declared, and the room it reserves is the room it takes: a floating bar's margin is the wallpaper it floats on, not room for a window to reach into. `features/bar/config.rs` owns the names and the parser — a bounded subset of TOML written by hand, the way `theme/catalogue_file.rs` reads a catalogue, because this project ships no third-party crates. An absent file is the shell's own order; a name it does not know costs that one module and is written to the log, never the whole file.

`rhyven lock` covers every output with `ext-session-lock-v1` until the account's password opens it: the wallpaper this shell last applied under a veil in the theme's floor, the keyboard layout's name in one corner and the clock with its locale's own long date in the other, and down the middle the portrait, the field and the one line that says what the checker said. Every output shows it at its own size and there is one password between them. A compositor without the protocol is told so and nothing is covered; a second `rhyven lock` on a session that already has one exits without disturbing it, because a lock another process can dismiss is not one. It is not an overlay and holds no control slot. Three things can ask for it: the command, `loginctl lock-session` — which is what this shell's own power menu runs — and the machine going to sleep. The last two arrive as logind signals at the resident service, which starts `rhyven lock` as a child of its own, because a runtime that already holds a display, a GPU context and worker threads can no longer fork the checker that lock needs. Before a suspend the service holds a `delay` inhibitor and gives the child a pipe to answer on; the hold is released when the compositor has confirmed the screen is covered, or after four seconds, because a machine that cannot sleep is a worse failure than a suspend that beat the lock screen by a frame. `SetLockedHint` tells the rest of the session which it is. An `Unlock` request is deliberately not honoured: the only thing that opens this shell's lock screen is the password. Without logind none of that exists and the command still works, which is the same feature-local bargain every other daemon here is held to. A fourth thing can ask: the seat going quiet. The service holds one `ext-idle-notify-v1` notification against the seat and covers the screen when it fires, which is why this shell needs no idle daemon of its own — and the request it uses is the one that respects idle inhibitors, so a film holding one keeps the screen up under it. `$XDG_CONFIG_HOME/rhyven/rhyven.toml` is where the session's own two answers live, a `[session]` table read by `features/lockscreen/config.rs` in the same bounded hand-written TOML the bar's file gets: `idle_lock_minutes` is how long a quiet stretch has to be, ten by default and bounded at a day, where `0` is never and is the absence of a notification rather than one with a small number in it — the protocol reads a zero timeout as *at once*; and `lock_before_suspend` is whether the inhibitor is taken at all, true by default. An absent file is both of those answers; a key this shell does not know costs that key and is written to the log, never the whole file.

Bare `rhyven` is a resident notification-and-bar service; it has no systemd unit or autostart in the current scope. `rhyven launcher`, `rhyven screenshot`, `rhyven wallpaper`, `rhyven controlcenter`, and `rhyven notifications` are short-lived overlay sessions, one process per invocation, each a layer-shell overlay with outside-click and Escape dismissal. `rhyven notifications` opens the unified Control Center directly on its Notifications tab and syncs live history, DND, actions, and toast suppression with the resident service over `$XDG_RUNTIME_DIR/rhyven/notifications-panel-v1.sock`. Every panel a bar module opens — the unified control center, the calendar, and the tray menu — hangs the same hairline under that bar's own end; `shared/ui/seam.rs` owns that one number and each is pinned to it by a test of its own. The end itself the bar tells them, because separate processes cannot look it up and a hardcoded height breaks the first time `bar.toml` changes a margin. Preserve each surface's existing dismissal and lifecycle behavior while adding components. Add focused unit tests for pure UI/layout behavior; add nested-compositor tests before relying on hotplug, global-removal, or scaling behavior in releases.
